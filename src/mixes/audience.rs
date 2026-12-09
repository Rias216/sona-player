// Session co-listening data and curated genre identifiers from MetaBrainz.
// https://labs.api.listenbrainz.org/similar-recordings
// https://labs.api.listenbrainz.org/similar-artists
use super::ranking::{Taste, current_day, identity};
use crate::{
    core::network::NetClient,
    library::catalog::{Catalog, Track},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    thread,
    time::Duration,
};
use url::Url;

const RECORDING_MODEL: &str =
    "session_based_days_7500_session_300_contribution_5_threshold_15_limit_50_skip_30";
const ARTIST_MODEL: &str =
    "session_based_days_7500_session_300_contribution_5_threshold_10_limit_100_filter_True_skip_30";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Matches {
    pub day: u64,
    pub recordings: Vec<Track>,
    pub artists: Vec<String>,
    pub artist_tracks: Vec<Track>,
    pub tags: HashMap<String, Vec<String>>,
    #[serde(skip)]
    artist_genres: HashMap<String, Vec<String>>,
}

impl Matches {
    pub fn save(mut self, seed: String, taste: &mut Taste) {
        for (artist, tags) in self.artist_genres.drain() {
            if !tags.is_empty() {
                taste.genres.insert(artist, tags);
            }
        }
        if taste.audience.len() >= 32
            && !taste.audience.contains_key(&seed)
            && let Some(oldest) = taste
                .audience
                .iter()
                .min_by_key(|(id, data)| (data.day, *id))
                .map(|(id, _)| id.clone())
        {
            taste.audience.remove(&oldest);
        }
        taste.audience.insert(seed, self);
    }
}

const HEADERS: &[(&str, &str)] = &[(
    "user-agent",
    concat!(
        "Sona/",
        env!("CARGO_PKG_VERSION"),
        " (https://github.com/Rias216/sona-player)"
    ),
)];

fn metadata(entity: &str, ids: &[String]) -> Result<Value> {
    let mut url = Url::parse(&format!(
        "https://api.listenbrainz.org/1/metadata/{entity}/"
    ))?;
    url.query_pairs_mut()
        .append_pair(&format!("{entity}_mbids"), &ids.join(","))
        .append_pair("inc", "tag");
    let bytes = NetClient::shared()?.get_bytes(
        url.as_str(),
        HEADERS,
        1024 * 1024,
        Duration::from_secs(5),
    )?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn genres(tags: &Value) -> Vec<String> {
    let mut genres = Vec::new();
    for source in ["recording", "release_group", "artist"] {
        let mut votes: Vec<_> = tags[source]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["genre_mbid"].is_string() && t["count"].as_i64().unwrap_or(0) > 0)
            .collect();
        votes.sort_by_key(|t| std::cmp::Reverse(t["count"].as_i64()));
        for tag in votes {
            let name = identity(field(tag, "tag"));
            if !name.is_empty() && !genres.contains(&name) {
                genres.push(name);
            }
            if genres.len() == 8 {
                return genres;
            }
        }
    }
    genres
}

fn rows(endpoint: &str, args: &[(&str, &str)]) -> Result<Vec<Value>> {
    let mut url = Url::parse(&format!(
        "https://labs.api.listenbrainz.org/{endpoint}/json"
    ))?;
    url.query_pairs_mut().extend_pairs(args);
    let bytes = NetClient::shared()?.get_bytes(
        url.as_str(),
        HEADERS,
        256 * 1024,
        Duration::from_secs(5),
    )?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn field<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}

fn matches_artist(credit: &str, target: &str) -> bool {
    let credit = identity(credit);
    credit == target
        || [" & ", " feat. ", ", ", " featuring ", " ft. "]
            .iter()
            .any(|sep| {
                credit
                    .strip_prefix(target)
                    .is_some_and(|rest| rest.starts_with(sep))
            })
}

fn resolve(catalog: &Catalog, artist: &str, title: Option<&str>) -> Option<Track> {
    let query = title.map_or_else(|| artist.to_owned(), |title| format!("{artist} {title}"));
    let artist = identity(artist);
    catalog.search_songs(&query).ok()?.into_iter().find(|t| {
        (matches_artist(&t.artist, &artist) || t.credit_names().any(|c| identity(c) == artist))
            && title.is_none_or(|name| identity(name) == identity(&t.title))
    })
}

fn lookup(catalog: &Catalog, seed: &Track) -> Result<Matches> {
    let artist = seed.credit_names().next().unwrap_or(&seed.artist);
    let mut data = Matches {
        day: current_day(),
        ..Matches::default()
    };
    let canonical = rows(
        "acr-lookup",
        &[
            ("artist_credit_name", artist),
            ("recording_name", &seed.title),
        ],
    )?;
    let Some(row) = canonical.first() else {
        return Ok(data);
    };
    let artist_id = row["artist_mbids"][0].as_str().unwrap_or_default();
    let artist_key = identity(artist);
    let title_key = identity(&seed.title);
    let album_key = identity(&seed.album);
    let correct_recording = |r: &Value| {
        matches_artist(field(r, "artist_credit_name"), &artist_key)
            && identity(field(r, "recording_name")) == title_key
            && (album_key.is_empty() || identity(field(r, "release_name")) == album_key)
    };
    let recording_id = if correct_recording(row) {
        Some(field(row, "recording_mbid").to_owned())
    } else {
        // The canonical lookup sometimes picks a remix compilation. Bind song-level
        // evidence to the requested release whenever the player knows its name.
        rows(
            "recording-search",
            &[("query", &format!("{artist} {}", seed.title))],
        )
        .unwrap_or_default()
        .iter()
        .find(|r| correct_recording(r))
        .map(|r| field(r, "recording_mbid").to_owned())
    };
    let mut ids = HashSet::from([seed.id.clone()]);
    let mut tag_ids = Vec::new();
    if let Some(id) = recording_id.filter(|id| !id.is_empty()) {
        tag_ids.push((id.clone(), seed.id.clone()));
        let similar = rows(
            "similar-recordings",
            &[("recording_mbids", &id), ("algorithm", RECORDING_MODEL)],
        );
        for row in similar.unwrap_or_default().iter().take(6) {
            if let Some(track) = resolve(
                catalog,
                field(row, "artist_credit_name"),
                Some(field(row, "recording_name")),
            ) && ids.insert(track.id.clone())
            {
                tag_ids.push((field(row, "recording_mbid").to_owned(), track.id.clone()));
                data.recordings.push(track);
                if data.recordings.len() == 4 {
                    break;
                }
            }
        }
    }
    if !artist_id.is_empty() {
        let mut artist_ids = vec![artist_id.to_owned()];
        let related = rows(
            "similar-artists",
            &[("artist_mbids", artist_id), ("algorithm", ARTIST_MODEL)],
        );
        let related = match related {
            Ok(rows) => rows,
            Err(error) if data.recordings.is_empty() => return Err(error),
            Err(_) => Vec::new(),
        };
        for row in related.iter().take(12) {
            let name = field(row, "name");
            let key = identity(name);
            if key.is_empty() || key == artist_key || data.artists.contains(&key) {
                continue;
            }
            if data.artists.len() < 2
                && let Some(track) = resolve(catalog, name, None)
                && ids.insert(track.id.clone())
            {
                data.artist_tracks.push(track);
            }
            data.artists.push(key);
            artist_ids.push(field(row, "artist_mbid").to_owned());
        }
        if let Ok(metadata) = metadata("artist", &artist_ids) {
            for artist in metadata.as_array().into_iter().flatten() {
                data.artist_genres
                    .insert(identity(field(artist, "name")), genres(&artist["tag"]));
            }
        }
    }
    let ids: Vec<_> = tag_ids.iter().map(|(id, _)| id.clone()).collect();
    if !ids.is_empty()
        && let Ok(metadata) = metadata("recording", &ids)
    {
        for (id, track_id) in tag_ids {
            let tags = genres(&metadata[&id]["tag"]);
            if !tags.is_empty() {
                data.tags.insert(track_id, tags);
            }
        }
    }
    Ok(data)
}

pub fn worker<E: Send + 'static>(
    catalog: Catalog,
    updates: async_channel::Sender<E>,
    event: fn(String, Result<Matches>) -> E,
) -> async_channel::Sender<Track> {
    let (tx, rx) = async_channel::bounded::<Track>(1);
    thread::spawn(move || {
        while let Ok(seed) = rx.recv_blocking() {
            let matches = lookup(&catalog, &seed);
            if updates
                .send_blocking(event(seed.id.clone(), matches))
                .is_err()
            {
                break;
            }
        }
    });
    tx
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use crate::{
        library::Library,
        mixes::{MixDiscovery, SessionTaste, build_endless_queue},
    };

    #[test]
    #[ignore = "queries live ListenBrainz and YouTube Music catalogs"]
    fn endless_queue_resolves_live_listener_discoveries() -> Result<()> {
        let catalog = Catalog::new(NetClient::shared()?);
        let night: Vec<Track> =
            serde_json::from_slice(include_bytes!("../../assets/night-drive.json"))?;
        let home: Vec<Track> =
            serde_json::from_slice(include_bytes!("../../assets/home-tracks.json"))?;
        let mut lib = Library::default();
        let mut session = SessionTaste::default();
        let mut discovery = MixDiscovery::default();
        for seed in [&night[0], &home[0]] {
            let matches = lookup(&catalog, seed)?;
            eprintln!(
                "{}: related artists {:?}, co-listened songs {:?}, artist picks {:?}, tags {:?}",
                seed.title,
                matches.artists.iter().take(3).collect::<Vec<_>>(),
                matches
                    .recordings
                    .iter()
                    .map(|t| (&t.artist, &t.title))
                    .collect::<Vec<_>>(),
                matches
                    .artist_tracks
                    .iter()
                    .map(|t| (&t.artist, &t.title))
                    .collect::<Vec<_>>(),
                matches.tags.get(&seed.id)
            );
            assert!(!matches.artists.is_empty() && !matches.artist_tracks.is_empty());
            if seed.id == night[0].id {
                assert!(!matches.recordings.is_empty() && matches.tags.contains_key(&seed.id));
            }
            discovery
                .radio
                .insert(seed.id.clone(), catalog.radio_for(seed)?);
            matches.save(seed.id.clone(), &mut lib.taste);
            session.record_play(seed, true);
            let queue = build_endless_queue(
                &session,
                &lib,
                &discovery,
                &[],
                &home,
                &night,
                &Default::default(),
                &Default::default(),
                Some(seed),
                &[],
                5,
            );
            eprintln!(
                "Queue: {:?}",
                queue
                    .iter()
                    .map(|t| (&t.artist, &t.title))
                    .collect::<Vec<_>>()
            );
            let evidence = &lib.taste.audience[&seed.id];
            for salt in 0..32 {
                session.generation = salt;
                let queue = build_endless_queue(
                    &session,
                    &lib,
                    &discovery,
                    &[],
                    &home,
                    &night,
                    &Default::default(),
                    &Default::default(),
                    Some(seed),
                    &[],
                    5,
                );
                assert!(queue.iter().any(|t| {
                    t.credit_names()
                        .any(|credit| evidence.artists.contains(&identity(credit)))
                        || evidence.recordings.iter().any(|r| r.id == t.id)
                }));
            }
        }
        Ok(())
    }
}

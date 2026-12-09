use super::ranking::identity;
use anyhow::Result;
use serde_json::Value;
use std::{
    thread,
    time::{Duration, Instant},
};
use url::Url;

fn musicbrainz_json(mut endpoint: Url, last_request: &mut Option<Instant>) -> Result<Value> {
    const USER_AGENT: &str = concat!(
        "Sona/",
        env!("CARGO_PKG_VERSION"),
        " (https://github.com/Rias216/sona-player)"
    );
    if let Some(previous) = last_request {
        thread::sleep(Duration::from_millis(1100).saturating_sub(previous.elapsed()));
    }
    *last_request = Some(Instant::now());
    endpoint.query_pairs_mut().append_pair("fmt", "json");
    let raw = crate::core::network::NetClient::shared()?.get_bytes(
        endpoint.as_str(),
        &[("user-agent", USER_AGENT), ("accept", "application/json")],
        1024 * 1024,
        Duration::from_secs(7),
    )?;
    Ok(serde_json::from_slice(&raw)?)
}

fn musicbrainz_term(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn musicbrainz_genres(
    entity: &str,
    id: &str,
    last_request: &mut Option<Instant>,
) -> Result<Vec<String>> {
    let mut lookup = Url::parse(&format!("https://musicbrainz.org/ws/2/{entity}/{id}"))?;
    lookup.query_pairs_mut().append_pair("inc", "genres");
    let value = musicbrainz_json(lookup, last_request)?;
    let mut tags: Vec<_> = value["genres"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry["count"].as_i64()?, identity(entry["name"].as_str()?))))
        .filter(|(count, tag)| *count > 0 && !tag.is_empty())
        .collect();
    tags.sort_by(|a, b| b.cmp(a));
    Ok(tags.into_iter().take(5).map(|(_, name)| name).collect())
}

pub fn artist_genres(artist: &str, last_request: &mut Option<Instant>) -> Result<Vec<String>> {
    let mut endpoint = Url::parse("https://musicbrainz.org/ws/2/artist")?;
    let escaped = musicbrainz_term(artist);
    endpoint
        .query_pairs_mut()
        .append_pair("query", &format!("artist:\"{escaped}\""))
        .append_pair("limit", "5");
    let value = musicbrainz_json(endpoint, last_request)?;
    let key = identity(artist);
    let Some(id) = value["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|result| {
            result["name"]
                .as_str()
                .is_some_and(|name| identity(name) == key)
        })
        .and_then(|result| result["id"].as_str())
    else {
        return Ok(Vec::new());
    };
    musicbrainz_genres("artist", id, last_request)
}

pub(super) fn recording_genre(
    title: &str,
    artist: &str,
    last_request: &mut Option<Instant>,
) -> Result<Option<String>> {
    let mut endpoint = Url::parse("https://musicbrainz.org/ws/2/recording")?;
    let query = format!(
        "recording:\"{}\" AND artistname:\"{}\"",
        musicbrainz_term(title),
        musicbrainz_term(artist),
    );
    endpoint
        .query_pairs_mut()
        .append_pair("query", &query)
        .append_pair("limit", "5");
    let value = musicbrainz_json(endpoint, last_request)?;
    let (title, artist) = (identity(title), identity(artist));
    let Some(id) = value["recordings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|result| {
            result["title"]
                .as_str()
                .is_some_and(|name| identity(name) == title)
        })
        .find(|result| {
            result["artist-credit"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|credit| {
                    [credit["name"].as_str(), credit["artist"]["name"].as_str()]
                        .into_iter()
                        .flatten()
                        .any(|name| identity(name) == artist)
                })
        })
        .and_then(|result| result["id"].as_str())
    else {
        return Ok(None);
    };
    Ok(musicbrainz_genres("recording", id, last_request)?
        .into_iter()
        .next())
}

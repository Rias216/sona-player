use crate::{
    core::network::NetClient,
    library::catalog::{Catalog, Track},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{sync::Mutex, thread, time::Duration};
use url::Url;

const SPOTIFY_PREVIEW_LIMIT: usize = 100;
const SPOTIFY_SEARCH_WORKERS: usize = 6;

pub enum PlaylistLink {
    Spotify(String),
    YouTube(String),
}

impl PlaylistLink {
    pub fn service_name(&self) -> &'static str {
        match self {
            Self::Spotify(_) => "Spotify",
            Self::YouTube(_) => "YouTube Music",
        }
    }

    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        if let Some(id) = input.strip_prefix("spotify:playlist:")
            && valid_spotify_id(id)
        {
            return Ok(Self::Spotify(id.to_owned()));
        }
        if let Ok(url) = Url::parse(input)
            && matches!(url.scheme(), "http" | "https")
        {
            match url.host_str() {
                Some("open.spotify.com") => {
                    let mut path = url.path().trim_end_matches('/').rsplit('/');
                    if let (Some(id), Some("playlist")) = (path.next(), path.next())
                        && valid_spotify_id(id)
                    {
                        return Ok(Self::Spotify(id.to_owned()));
                    }
                }
                Some(
                    "music.youtube.com" | "www.youtube.com" | "youtube.com" | "m.youtube.com"
                    | "youtu.be",
                ) => {
                    if let Some((_, id)) = url.query_pairs().find(|(key, _)| key == "list")
                        && !id.is_empty()
                        && id.len() <= 128
                        && id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                    {
                        return Ok(Self::YouTube(id.into_owned()));
                    }
                }
                _ => {}
            }
        }
        bail!("Paste a Spotify or YouTube Music playlist link.")
    }
}

fn valid_spotify_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|c| c.is_ascii_alphanumeric())
}

pub struct ImportedPlaylist {
    pub name: String,
    pub tracks: Vec<Track>,
    pub skipped: usize,
    pub spotify_preview_limit_reached: bool,
}

#[derive(Clone, Copy)]
pub enum Progress {
    Fetching(usize),
    Matching {
        checked: usize,
        matched: usize,
        total: usize,
    },
}

pub fn fetch(
    catalog: &Catalog,
    link: PlaylistLink,
    cancelled: impl Fn() -> bool + Sync,
    progress: impl Fn(Progress) + Sync,
) -> Result<ImportedPlaylist> {
    ensure!(!cancelled(), "Playlist import cancelled.");
    match link {
        PlaylistLink::Spotify(id) => fetch_spotify(catalog, &id, &cancelled, &progress),
        PlaylistLink::YouTube(id) => {
            let (name, tracks, skipped) = catalog.fetch_playlist(&id, &cancelled, &|checked| {
                progress(Progress::Fetching(checked));
            })?;
            Ok(ImportedPlaylist {
                name,
                tracks,
                skipped,
                spotify_preview_limit_reached: false,
            })
        }
    }
}

#[derive(Deserialize)]
struct SpotifyPlaylist {
    name: String,
    #[serde(rename = "trackList")]
    entries: Vec<SpotifyEntry>,
}

#[derive(Deserialize)]
struct SpotifyEntry {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    subtitle: String,
    #[serde(default)]
    duration: u32,
}

fn fetch_spotify(
    catalog: &Catalog,
    id: &str,
    cancelled: &(impl Fn() -> bool + Sync),
    progress: &(impl Fn(Progress) + Sync),
) -> Result<ImportedPlaylist> {
    let url = format!("https://open.spotify.com/embed/playlist/{id}");
    let page = NetClient::shared()?
        .get_bytes(&url, &[], 4 * 1024 * 1024, Duration::from_secs(12))
        .context("Could not open the Spotify playlist. Check that the link is public.")?;
    let page = std::str::from_utf8(&page)?;
    // Spotify's public embed includes the playlist and up to 100 entries in its page data.
    let data = page
        .split_once(r#"<script id="__NEXT_DATA__""#)
        .and_then(|(_, rest)| rest.split_once('>'))
        .and_then(|(_, rest)| rest.split_once("</script>"))
        .map(|(data, _)| data)
        .context("Spotify did not return a playlist preview. Check that the link is public.")?;
    let mut data: Value =
        serde_json::from_str(data).context("Could not read the Spotify preview.")?;
    let entity = data
        .pointer_mut("/props/pageProps/state/data/entity")
        .filter(|entity| entity["type"] == "playlist")
        .context("Spotify did not return a playlist preview. Check that the link is public.")?;
    let playlist: SpotifyPlaylist =
        serde_json::from_value(entity.take()).context("Could not read the Spotify playlist.")?;

    let total = playlist.entries.len();
    progress(Progress::Matching {
        checked: 0,
        matched: 0,
        total,
    });
    let counts = Mutex::new((0, 0));
    let mut tracks = Vec::with_capacity(total);
    let mut search_failed = false;
    let chunk_size = total.div_ceil(SPOTIFY_SEARCH_WORKERS).max(1);
    thread::scope(|scope| {
        let workers: Vec<_> = playlist
            .entries
            .chunks(chunk_size)
            .map(|entries| {
                let counts = &counts;
                scope.spawn(move || {
                    entries
                        .iter()
                        .take_while(|_| !cancelled())
                        .map(|entry| {
                            let result = if entry.uri.starts_with("spotify:track:")
                                && !entry.title.trim().is_empty()
                                && !entry.subtitle.trim().is_empty()
                            {
                                match_spotify_track(catalog, entry)
                            } else {
                                Ok(None)
                            };
                            let (checked, matched) = &mut *counts.lock().unwrap();
                            *checked += 1;
                            *matched += usize::from(matches!(result, Ok(Some(_))));
                            progress(Progress::Matching {
                                checked: *checked,
                                matched: *matched,
                                total,
                            });
                            result
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for worker in workers {
            for result in worker.join().expect("Spotify match worker") {
                match result {
                    Ok(Some(track)) => tracks.push(track),
                    Ok(None) => {}
                    Err(_) => search_failed = true,
                }
            }
        }
    });
    ensure!(!cancelled(), "Playlist import cancelled.");
    if tracks.is_empty() && search_failed {
        bail!("Could not search YouTube Music for matches. Try importing again.");
    }
    ensure!(
        !tracks.is_empty(),
        "No songs from this Spotify playlist could be matched."
    );
    Ok(ImportedPlaylist {
        name: playlist.name,
        skipped: total - tracks.len(),
        tracks,
        spotify_preview_limit_reached: total >= SPOTIFY_PREVIEW_LIMIT,
    })
}

fn match_spotify_track(catalog: &Catalog, entry: &SpotifyEntry) -> Result<Option<Track>> {
    let query = format!("{} {}", entry.title, entry.subtitle);
    let title = match_key(&entry.title);
    let byline = match_key(&entry.subtitle);
    let artists: Vec<_> = entry.subtitle.split(",\u{a0}").map(match_key).collect();
    let duration = entry.duration / 1000;
    Ok(catalog
        .search_songs(&query)?
        .into_iter()
        .filter_map(|track| {
            if match_key(&track.title) != title {
                return None;
            }
            let artist_rank = if match_key(&track.artist) == byline {
                0
            } else {
                track
                    .credit_names()
                    .filter_map(|credit| {
                        let credit = match_key(credit);
                        artists.iter().position(|artist| *artist == credit)
                    })
                    .min()?
                    + 1
            };
            let distance = if duration == 0 || track.duration == 0 {
                u32::MAX
            } else {
                let difference = duration.abs_diff(track.duration);
                if difference > (duration / 20).clamp(8, 20) {
                    return None;
                }
                difference
            };
            Some(((artist_rank, distance), track))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, track)| track))
}

fn match_key(text: &str) -> String {
    let key: String = text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if key.is_empty() {
        text.trim().to_lowercase()
    } else {
        key
    }
}

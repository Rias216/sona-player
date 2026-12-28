//! Match another public upload of a recording without changing queue identity.
use super::source::{RETRY_WINDOW, ResolveFailure};
use crate::library::{catalog::Track, search::normalize};
use anyhow::Result;
use std::time::Instant;

fn known(track: &Track) -> bool {
    !track.title.trim().is_empty()
        && track.title != track.id
        && track.credit_names().next().is_some()
}

fn title_key(track: &Track) -> String {
    let artist = normalize(track.credit_names().next().unwrap_or_default());
    let title = track
        .title
        .split_once(" - ")
        .filter(|(prefix, _)| normalize(prefix) == artist)
        .map_or(track.title.as_str(), |(_, title)| title);
    let title = normalize(title);
    // Keep recording qualifiers such as live, remix, cover and instrumental.
    [
        " official music video",
        " official video",
        " official audio",
        " lyric video",
    ]
    .iter()
    .find_map(|suffix| title.strip_suffix(suffix))
    .unwrap_or(&title)
    .to_owned()
}

fn candidates(track: &Track, songs: Vec<Track>) -> Vec<Track> {
    let title = title_key(track);
    let artist = normalize(track.credit_names().next().unwrap_or_default());
    if !known(track) || title.is_empty() || artist.is_empty() {
        return Vec::new();
    }
    let mut ranked = Vec::new();
    for song in songs {
        if song.id.is_empty()
            || song.id == track.id
            || title_key(&song) != title
            || song
                .credit_names()
                .next()
                .is_none_or(|name| normalize(name) != artist)
        {
            continue;
        }
        let identified = !track.artist_id.is_empty() && !song.artist_id.is_empty();
        if identified && track.artist_id != song.artist_id {
            continue;
        }
        let distance = if track.duration > 0 && song.duration > 0 {
            let diff = track.duration.abs_diff(song.duration);
            if diff > (track.duration / 30).clamp(2, 6) {
                continue;
            }
            diff
        } else if identified {
            u32::MAX
        } else {
            continue;
        };
        let same_album = !track.album_id.is_empty() && song.album_id == track.album_id;
        ranked.push(((!identified, !same_album, distance), song));
    }
    ranked.sort_by_key(|(score, _)| *score);
    ranked.into_iter().map(|(_, song)| song).collect()
}

// Keep fallback outside the per-ID cache. Only explicit playback may change
// sources, and the original track always remains the queue and history key.
pub(super) fn resolve_playable<T>(
    track: Track,
    mut resolve: impl FnMut(&str) -> Result<T>,
    metadata: impl FnOnce(&str) -> Option<Track>,
    mut search: impl FnMut(&str, bool) -> Result<Vec<Track>>,
) -> Result<T> {
    let started = Instant::now();
    let error = match resolve(&track.id) {
        Ok(stream) => return Ok(stream),
        Err(error) => error,
    };
    let Some(details) = error
        .downcast_ref::<ResolveFailure>()
        .and_then(|failure| failure.unavailable.as_ref())
    else {
        return Err(error);
    };
    let mut track = track.with_known_metadata(details);
    if started.elapsed() < RETRY_WINDOW
        && (!known(&track) || (track.duration == 0 && track.artist_id.is_empty()))
        && let Some(details) = metadata(&track.id)
    {
        track = track.with_known_metadata(&details);
    }
    let title = title_key(&track);
    if !known(&track) || title.is_empty() {
        return Err(error);
    }
    let query = format!(
        "{title} {}",
        track.credit_names().next().unwrap_or_default()
    );
    let mut attempted = Vec::new();
    // Try the song shelf first. Only request the mixed shelf (which can
    // include official videos) if no candidate has worked yet.
    for mixed in [false, true] {
        if started.elapsed() >= RETRY_WINDOW {
            break;
        }
        let Ok(songs) = search(&query, mixed) else {
            continue;
        };
        for song in candidates(&track, songs) {
            if attempted.contains(&song.id) {
                continue;
            }
            if started.elapsed() >= RETRY_WINDOW {
                return Err(error);
            }
            if let Ok(stream) = resolve(&song.id) {
                return Ok(stream);
            }
            attempted.push(song.id.clone());
            if attempted.len() >= 2 {
                return Err(error);
            }
        }
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::super::source::validate;
    use super::*;
    use crate::library::catalog::TrackData;
    use serde_json::json;

    fn denied(id: &str, status: &str) -> anyhow::Error {
        let reply = json!({"playabilityStatus":{"status":status}});
        ResolveFailure::from_error(validate(&reply, id).unwrap_err()).into()
    }

    fn song(id: &str, title: &str, duration: u32) -> Track {
        TrackData {
            id: id.into(),
            title: title.into(),
            artist: "Vireo".into(),
            artist_id: "UCvireo".into(),
            duration,
            ..Default::default()
        }
        .into()
    }

    #[test]
    fn rejects_different_recordings_and_tries_the_next_public_match() {
        let original = song("selected", "Soft Orbit (Official Audio)", 200);
        let mut cover = song("cover", "Soft Orbit", 200);
        cover.artist = "Someone Else".into();
        let mut namesake = song("namesake", "Soft Orbit", 200);
        namesake.artist_id = "UCother".into();
        let songs = vec![
            original.clone(),
            cover,
            namesake,
            song("live", "Soft Orbit (Live)", 201),
            song("remix", "Soft Orbit Remix", 200),
            song("length", "Soft Orbit", 239),
            song("public", "Soft Orbit", 202),
            song("also-locked", "Soft Orbit", 200),
            song("third", "Soft Orbit", 204),
        ];
        let mut attempts = Vec::new();
        let resolved = resolve_playable(
            original.clone(),
            |id| {
                attempts.push(id.to_owned());
                if id == "public" {
                    Ok("playable")
                } else {
                    Err(denied(id, "LOGIN_REQUIRED"))
                }
            },
            |_| panic!("already have metadata"),
            |query, mixed| {
                assert_eq!(query, "soft orbit Vireo");
                assert!(!mixed);
                Ok(songs.clone())
            },
        )
        .unwrap();
        assert_eq!(resolved, "playable");
        assert_eq!(attempts, ["selected", "also-locked", "public"]);
        assert_eq!(original.id, "selected");
    }

    #[test]
    fn bare_link_uses_public_metadata_and_mixed_shelf_after_age_denial() {
        let link = Track::from_link("https://youtu.be/aaaaaaaaaaa").unwrap();
        let resolved = resolve_playable(
            link,
            |id| {
                if id == "alternate" {
                    Ok(id.to_owned())
                } else {
                    Err(denied(id, "AGE_CHECK_REQUIRED"))
                }
            },
            |id| Some(song(id, "Track", 180)),
            |_, mixed| {
                Ok(if mixed {
                    vec![song("alternate", "Vireo - Track (Official Video)", 181)]
                } else {
                    vec![song("aaaaaaaaaaa", "Track", 180)]
                })
            },
        )
        .unwrap();
        assert_eq!(resolved, "alternate");
    }

    #[test]
    fn generic_errors_and_successful_plays_never_substitute() {
        for failed in [false, true] {
            let result = resolve_playable(
                song("id", "Track", 200),
                |_| {
                    if failed {
                        anyhow::bail!("transport error")
                    }
                    Ok(())
                },
                |_| panic!("unexpected lookup"),
                |_, _| panic!("unexpected search"),
            );
            assert_eq!(result.is_err(), failed);
        }
    }

    #[test]
    fn missing_metadata_and_repeated_denials_are_bounded() {
        let mut weak = song("weak", "Track", 0);
        weak.artist_id.clear();
        let other = song("other", "Track", 200);
        assert!(candidates(&weak, vec![other.clone()]).is_empty());
        assert!(candidates(&Track::default(), vec![other.clone()]).is_empty());
        let target = song("selected", "Track", 200);
        let mut attempts = Vec::new();
        let result = resolve_playable::<()>(
            target,
            |id| {
                attempts.push(id.to_owned());
                Err(denied(id, "AGE_VERIFICATION_REQUIRED"))
            },
            |_| None,
            |_, mixed| {
                let mut songs = vec![other.clone()];
                if mixed {
                    songs.extend([song("second", "Track", 201), song("third", "Track", 202)]);
                }
                Ok(songs)
            },
        );
        assert!(result.unwrap_err().to_string().contains("age verification"));
        assert_eq!(attempts, ["selected", "other", "second"]);
    }
}

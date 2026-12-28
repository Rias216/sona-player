//! Validate provider replies and choose an audio source before caching it.
use super::{CachedTrack, Resolver, StartupMetadata, https_url, now_unix, url_expire_unix};
use crate::library::catalog::{Track, TrackData};
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    time::{Duration, Instant},
};
use url::Url;

const PLAYER_FIELDS: &str = "playabilityStatus(status,reason),streamingData(adaptiveFormats(mimeType,url,bitrate,contentLength,audioTrack,isDrc,drmFamilies),hlsManifestUrl),videoDetails(videoId,title,author,lengthSeconds),playerConfig(audioConfig(loudnessDb))";
const MAX_DIRECT: usize = 2;
// Leave time for the final request and decoder before the player's 35s timeout.
pub(super) const RETRY_WINDOW: Duration = Duration::from_secs(20);

fn transient(error: &anyhow::Error) -> bool {
    if let Some(status) = error.downcast_ref::<super::StreamStatusError>() {
        return matches!(status.0.as_u16(), 408 | 500 | 502 | 503 | 504);
    }
    error.is::<tokio::time::error::Elapsed>()
        || error.is::<hyper::Error>()
        || error
            .downcast_ref::<serde_json::Error>()
            .is_some_and(|e| e.is_eof())
        || error.downcast_ref::<std::io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::BrokenPipe
            )
        })
}

// Only retry idempotent playback lookups. A provider denial is a valid response.
fn lookup<T>(start: Instant, mut request: impl FnMut() -> Result<T>) -> Result<T> {
    match request() {
        Err(error) if start.elapsed() < RETRY_WINDOW && transient(&error) => request(),
        result => result,
    }
}

fn available_url(value: &Value) -> Option<Url> {
    https_url(value).filter(|url| url_expire_unix(url).is_none_or(|exp| exp > now_unix()))
}

// A warmup and a play request can share a failed resolve. Keep its kind and any
// public metadata intact when the result crosses the single-flight boundary.
#[derive(Clone, Debug)]
pub(super) struct ResolveFailure {
    message: String,
    pub(super) unavailable: Option<Track>,
}

impl std::fmt::Display for ResolveFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ResolveFailure {}

impl ResolveFailure {
    pub(super) fn from_error(error: anyhow::Error) -> Self {
        error.downcast::<Self>().unwrap_or_else(|error| Self {
            message: format!("{error:#}"),
            unavailable: None,
        })
    }
}

pub(super) fn validate(reply: &Value, id: &str) -> Result<()> {
    let details = &reply["videoDetails"];
    let status = &reply["playabilityStatus"];
    let code = status["status"].as_str();
    if code == Some("OK") {
        ensure!(
            details["videoId"] == id,
            "YouTube returned a different track"
        );
        return Ok(());
    }
    let reason = status["reason"].as_str().unwrap_or_default();
    let lower = reason.to_ascii_lowercase();
    let age = matches!(
        code,
        Some("AGE_CHECK_REQUIRED" | "AGE_VERIFICATION_REQUIRED" | "AGE_RESTRICTED")
    ) || [
        "confirm your age",
        "verify your age",
        "age-restricted",
        "age verification",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase));
    let login = code == Some("LOGIN_REQUIRED") || lower.contains("sign in");
    let message = if age {
        "YouTube requires age verification for this upload"
    } else if login {
        "YouTube requires sign-in for this upload"
    } else if !reason.is_empty() {
        reason
    } else {
        "YouTube could not play this track"
    };
    let unavailable = (age || login || code == Some("UNPLAYABLE")).then(|| {
        let mut track = TrackData {
            id: id.into(),
            ..Default::default()
        };
        if details["videoId"] == id {
            track.title = details["title"].as_str().unwrap_or_default().into();
            track.artist = details["author"]
                .as_str()
                .unwrap_or_default()
                .trim_end_matches(" - Topic")
                .into();
            track.duration = duration(details).unwrap_or_default();
        }
        track.into()
    });
    Err(ResolveFailure {
        message: message.to_owned(),
        unavailable,
    }
    .into())
}

fn duration(details: &Value) -> Option<u32> {
    let seconds = &details["lengthSeconds"];
    seconds
        .as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| seconds.as_u64()?.try_into().ok())
}

struct Direct {
    url: Url,
    length: Option<u64>,
}

fn formats(data: &Value) -> Vec<Direct> {
    let mut ranked: Vec<_> = data["adaptiveFormats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| {
            f["mimeType"]
                .as_str()
                .is_some_and(|s| s.starts_with("audio/mp4") && s.contains("mp4a"))
                && f["drmFamilies"].is_null()
        })
        .filter_map(|f| {
            let url = available_url(&f["url"])?;
            let length = f["contentLength"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .or_else(|| f["contentLength"].as_u64());
            let rank = (
                f["audioTrack"]["audioIsDefault"].as_bool().unwrap_or(true),
                f["isDrc"] != true,
                f["bitrate"].as_u64().unwrap_or(0),
            );
            Some((rank, Direct { url, length }))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| Reverse(*rank));
    let mut direct = Vec::<Direct>::new();
    for (rank, item) in ranked {
        // Never switch to a different language just because the default failed.
        if !rank.0 && !direct.is_empty() {
            break;
        }
        if !direct.iter().any(|d| d.url == item.url) {
            direct.push(item);
        }
        if direct.len() == MAX_DIRECT {
            break;
        }
    }
    direct
}

enum Source {
    Aac(Direct, Option<Url>),
    Playlist(Url),
}

fn open_first<T>(
    data: &Value,
    start: Instant,
    mut open: impl FnMut(Source) -> Result<T>,
) -> Result<T> {
    let alternate = available_url(&data["hlsManifestUrl"]);
    let mut failure = None;
    for direct in formats(data) {
        if failure.is_some() && start.elapsed() >= RETRY_WINDOW {
            break;
        }
        match open(Source::Aac(direct, alternate.clone())) {
            Ok(stream) => return Ok(stream),
            Err(error) => failure = Some(error),
        }
    }
    if let Some(master) = alternate
        && (failure.is_none() || start.elapsed() < RETRY_WINDOW)
    {
        return open(Source::Playlist(master));
    }
    Err(failure.unwrap_or_else(|| anyhow!("YouTube offered no playable audio-only stream")))
}

impl Resolver {
    pub(super) fn resolve_uncached(&self, id: &str, initial_fetch: usize) -> Result<CachedTrack> {
        let start = Instant::now();
        let visitor = lookup(start, || self.ensure_visitor_data())?;
        let player = |client_id, client| {
            self.post_raw(
                "player",
                PLAYER_FIELDS,
                client_id,
                client,
                json!({"videoId": id}),
                Some(&visitor),
            )
        };
        let primary = lookup(start, || player("101", self.core.base_client.clone()))?;
        // An access decision is final for this upload. Only the foreground
        // playback request may look for an independently playable recording.
        validate(&primary, id)?;
        let result = self.open_reply(id, &primary, initial_fetch, start);
        if result.is_ok() || start.elapsed() >= RETRY_WINDOW {
            return result;
        }
        // An authorized reply can lack formats supported by the native decoder.
        let fallback = player(
            "92",
            json!({
                "clientName": "IOS_PRODUCER",
                "clientVersion": "0.147.945",
                "hl": "en",
                "deviceMake": "Apple",
                "deviceModel": "iPhone16,2",
                "osName": "iPhone",
                "osVersion": "18.3.2.22D82",
                "userAgent": "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
            }),
        );
        match fallback {
            Ok(reply) => {
                validate(&reply, id)?;
                self.open_reply(id, &reply, initial_fetch, start)
            }
            Err(_) => result,
        }
    }

    fn open_reply(
        &self,
        id: &str,
        reply: &Value,
        initial_fetch: usize,
        start: Instant,
    ) -> Result<CachedTrack> {
        let details = &reply["videoDetails"];
        let title = details["title"].as_str().map(str::to_owned);
        let artist = details["author"].as_str().map(str::to_owned);
        let duration = duration(details).map(f64::from);
        let loudness_db = reply["playerConfig"]["audioConfig"]["loudnessDb"]
            .as_f64()
            .filter(|v| v.is_finite())
            .map(|v| v as f32);

        let (stream, hls_url, alternate, expires_at) =
            open_first(&reply["streamingData"], start, |source| {
                match source {
                    Source::Aac(Direct { url, length }, alternate) => {
                        let expires_at = url_expire_unix(&url);
                        let startup = expires_at.and(self.startup_path(id)).map(|_| {
                            (
                                id.to_owned(),
                                StartupMetadata {
                                    url: url.clone(),
                                    alternate: alternate.clone(),
                                    title: title.clone(),
                                    artist: artist.clone(),
                                    duration,
                                    loudness_db,
                                    total: 0,
                                },
                            )
                        });
                        let active = self.open_proxied(url, length, initial_fetch, startup)?;
                        Ok((Some(active), None, alternate, expires_at))
                    }
                    Source::Playlist(master) => {
                        let url = self
                            .audio_playlist(master)?
                            .url
                            .context("Missing HLS URL")?;
                        let expires_at = url_expire_unix(&url);
                        // The master is spent. Never retry it as its own alternate.
                        Ok((None, Some(url), None, expires_at))
                    }
                }
            })?;
        Ok(CachedTrack {
            id: id.into(),
            stream,
            hls_url,
            alternate,
            title,
            artist,
            duration,
            loudness_db,
            expires_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    fn aac(url: &str, bitrate: u64) -> Value {
        json!({"url": url, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "bitrate": bitrate})
    }

    #[test]
    fn transient_failures_retry_once_and_client_errors_stop() {
        use super::super::StreamStatusError;
        use http::StatusCode;
        for (code, attempts) in [
            (StatusCode::SERVICE_UNAVAILABLE, 2),
            (StatusCode::FORBIDDEN, 1),
            (StatusCode::TOO_MANY_REQUESTS, 1),
        ] {
            let mut count = 0;
            let _ = lookup::<()>(Instant::now(), || {
                count += 1;
                Err(StreamStatusError(code).into())
            });
            assert_eq!(count, attempts);
        }
        let mut count = 0;
        let result = lookup(Instant::now(), || {
            count += 1;
            if count == 1 {
                return Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into());
            }
            Ok("recovered")
        });
        assert_eq!(result.unwrap(), "recovered");
    }

    #[test]
    fn rejects_denials_and_mismatched_ids_before_opening_audio() {
        for (status, reason, expected) in [
            ("AGE_CHECK_REQUIRED", "", "age verification"),
            ("AGE_VERIFICATION_REQUIRED", "", "age verification"),
            (
                "LOGIN_REQUIRED",
                "Sign in to confirm your age",
                "age verification",
            ),
            ("LOGIN_REQUIRED", "", "sign-in"),
            ("UNPLAYABLE", "Track unavailable", "Track unavailable"),
            ("OK", "", "different track"),
        ] {
            let reply = json!({
                "playabilityStatus": {"status": status, "reason": reason},
                "videoDetails": {"videoId": "other"},
                "streamingData": {"adaptiveFormats": [aac("https://cdn.invalid/high", 256)]}
            });
            assert!(
                validate(&reply, "wanted")
                    .unwrap_err()
                    .to_string()
                    .contains(expected)
            );
        }
        let reply =
            json!({"playabilityStatus": {"status":"OK"}, "videoDetails": {"videoId":"wanted"}});
        validate(&reply, "wanted").unwrap();
    }

    #[test]
    fn access_denial_keeps_its_metadata_across_shared_resolution() {
        let reply = json!({"playabilityStatus":{"status":"LOGIN_REQUIRED"},
            "videoDetails":{"videoId":"selected","title":"Orbit","author":"Vireo - Topic","lengthSeconds":"204"}});
        let failure = ResolveFailure::from_error(validate(&reply, "selected").unwrap_err());
        let shared = anyhow::Error::from(failure.clone());
        let track = shared
            .downcast_ref::<ResolveFailure>()
            .unwrap()
            .unavailable
            .as_ref()
            .unwrap();
        assert_eq!(track.id, "selected");
        assert_eq!(track.title, "Orbit");
        assert_eq!(track.artist, "Vireo");
        assert_eq!(track.duration, 204);
        assert!(
            ResolveFailure::from_error(anyhow!("network offline"))
                .unavailable
                .is_none()
        );
    }

    #[test]
    fn prefers_default_non_drc_aac_and_stops_at_first_success() {
        let mut dubbed = aac("https://cdn.invalid/dub", 500);
        dubbed["audioTrack"] = json!({"audioIsDefault":false});
        let mut drc = aac("https://cdn.invalid/drc", 512);
        drc["isDrc"] = json!(true);
        let high = aac("https://cdn.invalid/high", 256);
        let mut low = aac("https://cdn.invalid/low", 128);
        low["contentLength"] = json!("2468");
        let data = json!({
            "adaptiveFormats": [dubbed, low, drc, high, high],
            "hlsManifestUrl":"https://cdn.invalid/master"
        });
        let mut attempts = Vec::new();
        let length = open_first(&data, Instant::now(), |source| {
            let Source::Aac(direct, master) = source else {
                panic!("unexpected HLS request")
            };
            assert_eq!(master.unwrap().path(), "/master");
            attempts.push(direct.url.path().to_owned());
            if direct.url.path() == "/high" {
                bail!("HTTP status 403");
            }
            Ok(direct.length)
        })
        .unwrap();
        assert_eq!(attempts, ["/high", "/low"]);
        assert_eq!(length, Some(2468));
    }

    #[test]
    fn skips_invalid_sources_and_falls_back_to_hls_once() {
        let mut drm = aac("https://cdn.invalid/drm", 500);
        drm["drmFamilies"] = json!(["restricted"]);
        let data = json!({
            "adaptiveFormats": [
                drm, aac("http://cdn.invalid/no-tls", 512), aac("https://cdn.invalid/old?expire=1", 500),
                {"mimeType":"video/mp4", "url":"https://cdn.invalid/video"},
                aac("https://cdn.invalid/a", 256), aac("https://cdn.invalid/b", 128),
                aac("https://cdn.invalid/c", 64)
            ],
            "hlsManifestUrl":"https://cdn.invalid/master"
        });
        let mut attempts = Vec::new();
        open_first(&data, Instant::now(), |source| match source {
            Source::Aac(direct, _) => {
                attempts.push(direct.url.path().to_owned());
                bail!("corrupt header")
            }
            Source::Playlist(url) => {
                attempts.push(url.path().to_owned());
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(attempts, ["/a", "/b", "/master"]);
    }

    #[test]
    fn slow_failure_does_not_start_another_request() {
        let data = json!({
            "adaptiveFormats":[aac("https://cdn.invalid/a", 256), aac("https://cdn.invalid/b", 128)],
            "hlsManifestUrl":"https://cdn.invalid/master"
        });
        let mut count = 0;
        let error = open_first::<()>(&data, Instant::now() - RETRY_WINDOW, |_| {
            count += 1;
            bail!("timed out")
        })
        .unwrap_err();
        assert_eq!(count, 1);
        assert_eq!(error.to_string(), "timed out");
    }
}

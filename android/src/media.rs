use crate::{catalog::Track, network::NetClient, stream::Resolver};
use anyhow::Result;
#[cfg(target_os = "android")]
use anyhow::{Context, anyhow, ensure};
use serde::Deserialize;
#[cfg(target_os = "android")]
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Instant,
};

static RESOLVER: OnceLock<Resolver> = OnceLock::new();
static ACTIVITY_EVENTS: Mutex<ActivityEvents> = Mutex::new(ActivityEvents {
    sender: None,
    pending_link: None,
    pending_qr: None,
});

struct ActivityEvents {
    sender: Option<async_channel::Sender<Event>>,
    pending_link: Option<String>,
    pending_qr: Option<String>,
}

pub(crate) enum Event {
    #[cfg(feature = "benchmark")]
    BenchmarkRefresh,
    Playback {
        snapshot: Snapshot,
        queue_changed: bool,
    },
    Back,
    SharedLink(String),
    QrScanned(String),
    QrScanFailed(String),
    HistoryChanged,
    Waveform {
        request: u64,
        waveform: Option<std::sync::Arc<crate::waveform::Waveform>>,
    },
    PlaybackError(String),
    ImagePicked {
        purpose: i32,
        request: u64,
        bytes: Vec<u8>,
    },
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Snapshot {
    pub queue: Vec<Track>,
    pub index: usize,
    pub playing: bool,
    pub wants_play: bool,
    pub buffering: bool,
    pub ended: bool,
    pub has_next: bool,
    pub position: u64,
    pub duration: u64,
    pub shuffle: bool,
    pub repeat: u8,
    pub error: Option<String>,
    #[serde(skip)]
    pub sampled_at: Option<Instant>,
}

impl Snapshot {
    pub fn track(&self) -> Option<&Track> {
        self.queue.get(self.index)
    }

    pub fn elapsed(&self) -> u64 {
        let advance = self
            .sampled_at
            .filter(|_| self.playing)
            .map_or(0, |time| time.elapsed().as_millis() as u64);
        let elapsed = self.position.saturating_add(advance);
        // Media3 can restore the position before it knows the duration.
        if self.duration == 0 {
            elapsed
        } else {
            elapsed.min(self.duration)
        }
    }
}

pub(crate) fn resolver(directory: &Path) -> Result<&'static Resolver> {
    if let Some(resolver) = RESOLVER.get() {
        return Ok(resolver);
    }
    let net = NetClient::shared()?;
    Ok(RESOLVER.get_or_init(|| Resolver::new_with(net, Some(directory.to_owned()))))
}

pub(crate) fn share_url(id: &str) -> url::Url {
    let mut url = url::Url::parse("https://music.youtube.com/watch").expect("valid share URL");
    url.query_pairs_mut().append_pair("v", id);
    url
}

pub(crate) fn subscribe() -> async_channel::Receiver<Event> {
    let (sender, receiver) = async_channel::unbounded();
    let mut activity = ACTIVITY_EVENTS.lock().unwrap();
    if let Some(link) = activity.pending_link.take() {
        let _ = sender.try_send(Event::SharedLink(link));
    }
    if let Some(code) = activity.pending_qr.take() {
        let _ = sender.try_send(Event::QrScanned(code));
    }
    activity.sender = Some(sender);
    receiver
}

pub(crate) fn emit(event: Event) {
    if let Some(sender) = ACTIVITY_EVENTS.lock().unwrap().sender.as_ref() {
        let _ = sender.try_send(event);
    }
}

#[cfg(target_os = "android")]
#[path = "android_media.rs"]
mod android;
#[cfg(target_os = "ios")]
pub(crate) use crate::ios::*;
pub(crate) use crate::waveform_sampler::request as request_waveform;
#[cfg(target_os = "android")]
pub(crate) use android::*;

pub(crate) static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
#[cfg(target_os = "android")]
#[derive(Serialize)]
pub(crate) struct MediaUri {
    pub uri: String,
    mime: &'static str,
    pub token: i64,
}

#[cfg(target_os = "android")]
pub(crate) fn resolve(directory: PathBuf, id: String, metadata: &str) -> Result<MediaUri> {
    ensure!(
        id.len() == 11
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "Invalid track ID"
    );
    if let Some(path) = crate::downloads::Downloads::new(&directory).path(&id) {
        let url = url::Url::from_file_path(path).map_err(|_| anyhow!("Invalid download path"))?;
        return Ok(MediaUri {
            uri: url.into(),
            mime: "audio/mp4",
            token: 0,
        });
    }
    let resolver = resolver(&directory)?;
    let track = serde_json::from_str::<Track>(metadata)
        .ok()
        .filter(|track| track.id == id)
        .unwrap_or_else(|| {
            crate::catalog::TrackData {
                title: id.clone(),
                id: id.clone(),
                ..Default::default()
            }
            .into()
        });
    let stream = resolver.resolve(crate::stream::Request::Track(track))?;
    crate::audio::resolved(&id, stream.loudness_db);
    if let Some(active) = stream.active {
        let (token, url) = resolver.register_fallback(&active)?;
        return Ok(MediaUri {
            uri: url.into(),
            mime: "audio/mp4",
            token: token as i64,
        });
    }
    Ok(MediaUri {
        uri: stream.url.context("No playable stream")?.into(),
        mime: "application/x-mpegURL",
        token: 0,
    })
}

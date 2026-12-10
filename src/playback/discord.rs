use super::player::Event;
use crate::{core::app::Desk, library::catalog::Track};
use bytes::{Buf, Bytes, BytesMut};
use gpui::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, watch},
    task::JoinSet,
    time::{Instant, sleep, sleep_until, timeout},
};

// Use the same Discord application as the Lyrica browser add-on.
const CLIENT_ID: &str = "1536957090235420682";
const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;
const MAX_FRAME: usize = 1024 * 1024;
const RPC_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_DELAY: Duration = Duration::from_secs(2);
const LYRIC_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub enabled: bool,
    pub lyrics: bool,
}

impl Desk {
    pub(crate) fn sync_discord(&mut self, cx: &mut Context<Self>) {
        let prefs = self.library.data.discord;
        let share_lyrics = prefs.enabled && prefs.lyrics && self.state.playing;
        if share_lyrics {
            self.ensure_lyrics(false);
            if self.discord_lyric_tick.is_none() {
                self.discord_lyric_tick = Some(cx.spawn(async move |desk, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let _ = desk.update(cx, |desk, cx| {
                        desk.discord_lyric_tick.take();
                        desk.sync_discord(cx);
                    });
                }));
            }
        } else {
            self.discord_lyric_tick.take();
        }

        let activity = if prefs.enabled && self.state.playing {
            self.state.track.as_ref().and_then(|track| {
                let elapsed = self.elapsed();
                let lyric = share_lyrics
                    .then(|| self.lyrics_version(track))
                    .flatten()
                    .and_then(|version| {
                        let prefs = &self.library.data.lyrics;
                        let offset = f64::from(prefs.offset(&track.id)) / 1000.;
                        let lead = f64::from(prefs.look.lead_ms.min(1000)) / 1000.;
                        let index = version.active_line(elapsed + lead - offset)?;
                        version.lines.get(index).map(|line| line.text.clone())
                    });
                Activity::new(track, elapsed, self.state.duration, lyric.as_deref())
            })
        } else {
            None
        };
        if activity.is_some() && self.discord.is_none() {
            match Service::start(self.events_tx.clone()) {
                Ok(service) => {
                    self.discord_status = Status::Connecting;
                    self.discord = Some(service);
                }
                Err(error) => {
                    eprintln!("Could not start Discord Rich Presence: {error}");
                    self.discord_status = Status::Unavailable;
                }
            }
        }
        if let Some(discord) = &self.discord {
            discord.update(prefs.enabled, activity);
        }
    }

    pub(crate) fn discord_status_text(&self) -> &'static str {
        if !self.library.data.discord.enabled {
            return "Off · Show what you’re listening to on Discord.";
        }
        if matches!(self.state.status.as_str(), "Paused" | "Player asleep") {
            return "Paused · Your activity is hidden.";
        }
        if !self.state.playing
            || self
                .state
                .track
                .as_ref()
                .is_none_or(|track| track.artist.trim().is_empty())
        {
            return "Waiting for playback.";
        }
        match self.discord_status {
            Status::Connecting => "Connecting to Discord desktop…",
            Status::Published => "Connected · Your listening activity is live.",
            Status::Unavailable => "Waiting for Discord desktop. Sona will retry automatically.",
            Status::Rejected => {
                "Discord couldn't show the activity. Sona will retry automatically."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Unavailable,
    Rejected,
    #[default]
    Connecting,
    Published,
}

#[derive(Clone, PartialEq)]
pub struct Activity {
    url: String,
    title: String,
    artist: String,
    album: String,
    artwork: String,
    lyric: String,
    timestamps: Option<(i64, i64)>,
}

impl Activity {
    pub fn new(track: &Track, position: f64, duration: f64, lyric: Option<&str>) -> Option<Self> {
        let title = label(&track.title);
        let (artist, byline_album) = track
            .artist
            .split_once(" • ")
            .or_else(|| track.artist.split_once(" · "))
            .unwrap_or((&track.artist, ""));
        let artist = label(artist);
        if title.is_empty() || artist.is_empty() {
            return None;
        }
        let url = format!("https://music.youtube.com/watch?v={}", track.id);
        Track::from_link(&url).filter(|parsed| parsed.id == track.id)?;
        let album = label(match track.album.trim() {
            "" | "Unknown Album" => byline_album,
            album => album,
        });
        let artwork = url::Url::parse(track.thumbnail.trim())
            .ok()
            .filter(|url| {
                url.scheme() == "https"
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.as_str().len() <= 2048
            })
            .map_or_else(
                || format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", track.id),
                |url| url.to_string(),
            );
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs_f64();
        let duration = duration.clamp(0., 86_400.);
        let position = position.clamp(0., 86_400.);
        let timestamps = (position < duration).then(|| {
            let start = (seconds - position).floor() as i64;
            (start, start + duration.round() as i64)
        });
        let lyric = label(lyric.unwrap_or_default());
        let lyric = if lyric.chars().count() >= 2 {
            lyric
        } else {
            String::new()
        };
        Some(Self {
            url,
            title,
            artist,
            album,
            artwork,
            lyric,
            timestamps,
        })
    }

    fn to_rpc(&self, omit_artwork: bool) -> Value {
        let mut activity = json!({
            "type": 2,
            "status_display_type": 0,
            "name": self.artist,
            "details": self.title,
            "details_url": self.url,
            "instance": false,
            "buttons": [{"label": "Listen on YouTube Music", "url": self.url}],
        });
        if !self.lyric.is_empty() {
            activity["state"] = json!(self.lyric);
            activity["state_url"] = json!(self.url);
        }
        if let Some((start, end)) = self.timestamps {
            activity["timestamps"] = json!({"start": start, "end": end});
        }
        if !omit_artwork && !self.artwork.is_empty() {
            let tooltip = if self.album.is_empty() {
                label(&format!("{} — {}", self.title, self.artist))
            } else {
                self.album.clone()
            };
            activity["assets"] = json!({
                "large_image": self.artwork,
                "large_text": tooltip,
                "large_url": self.url,
            });
        }
        activity
    }

    fn only_lyric_changed(&self, previous: &Self) -> bool {
        !self.lyric.is_empty()
            && !previous.lyric.is_empty()
            && self.url == previous.url
            && self.title == previous.title
            && self.artist == previous.artist
            && self.album == previous.album
            && self.artwork == previous.artwork
            && self.timestamps == previous.timestamps
    }
}

fn label(value: &str) -> String {
    value.trim().chars().take(128).collect()
}

#[derive(Clone, PartialEq)]
enum Desired {
    Off,
    Idle,
    Playing(Activity),
}

pub struct Service {
    desired: watch::Sender<Desired>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Service {
    pub fn start(events: async_channel::Sender<Event>) -> io::Result<Self> {
        let (desired, receiver) = watch::channel(Desired::Off);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let worker = thread::Builder::new()
            .name("sona-discord".into())
            .spawn(move || {
                runtime.block_on(supervise(receiver, events));
            })?;
        Ok(Self {
            desired,
            worker: Some(worker),
        })
    }

    pub fn update(&self, enabled: bool, activity: Option<Activity>) {
        let mut next = match (enabled, activity) {
            (false, _) => Desired::Off,
            (true, None) => Desired::Idle,
            (true, Some(activity)) => Desired::Playing(activity),
        };
        self.desired.send_if_modified(|current| {
            // Clock snapshots around a whole-second boundary can differ by a
            // second between ticks. Keep the accepted clock until a real seek.
            if let (Desired::Playing(old), Desired::Playing(new)) = (&*current, &mut next)
                && old.url == new.url
                && let (Some((start, end)), Some((new_start, new_end))) =
                    (old.timestamps, new.timestamps)
                && start.abs_diff(new_start) <= 1
                && end - start == new_end - new_start
            {
                new.timestamps = old.timestamps;
            }
            if *current == next {
                return false;
            }
            *current = next;
            true
        });
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.desired.send_replace(Desired::Off);
        // Closing the watch channel lets each pipe clear its own activity
        // before the runtime and application exit.
        let (closed, _) = watch::channel(Desired::Off);
        drop(std::mem::replace(&mut self.desired, closed));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn supervise(mut desired: watch::Receiver<Desired>, events: async_channel::Sender<Event>) {
    const SLOTS: usize = 10;
    let mut slots = [Status::Unavailable; SLOTS];
    let (reports, mut updates) = mpsc::unbounded_channel();
    let mut workers = JoinSet::new();
    for index in 0..SLOTS {
        let reports = reports.clone();
        workers.spawn(run_pipe(ipc_paths(index), desired.clone(), move |status| {
            let _ = reports.send((index, status));
        }));
    }
    drop(reports);
    let mut status = Status::Connecting;
    loop {
        tokio::select! {
            update = desired.changed() => if update.is_err() { break; },
            update = updates.recv() => {
                let Some((index, state)) = update else { break };
                slots[index] = state;
            }
        }
        let next = *slots.iter().max().unwrap();
        if next != status {
            status = next;
            let _ = events.try_send(Event::Discord(status));
        }
    }
    while workers.join_next().await.is_some() {}
}

#[cfg(target_os = "windows")]
fn ipc_paths(index: usize) -> Vec<PathBuf> {
    vec![format!(r"\\.\pipe\discord-ipc-{index}").into()]
}

#[cfg(target_os = "macos")]
fn ipc_paths(index: usize) -> Vec<PathBuf> {
    let name = format!("discord-ipc-{index}");
    let mut paths = Vec::new();
    for dir in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .chain([PathBuf::from("/tmp")])
    {
        let path = dir.join(&name);
        if path.is_absolute() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

#[cfg(target_os = "windows")]
async fn connect_pipe(path: &Path) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
    tokio::net::windows::named_pipe::ClientOptions::new().open(path)
}

#[cfg(target_os = "macos")]
async fn connect_pipe(path: &Path) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
    tokio::net::UnixStream::connect(path).await
}

async fn run_pipe(
    paths: Vec<PathBuf>,
    mut desired: watch::Receiver<Desired>,
    report: impl Fn(Status),
) {
    loop {
        if desired
            .wait_for(|value| matches!(value, Desired::Playing(_)))
            .await
            .is_err()
        {
            return;
        }
        for path in &paths {
            let stream = tokio::select! {
                result = timeout(RPC_TIMEOUT, connect_pipe(path)) => match result {
                    Ok(Ok(stream)) => stream,
                    _ => continue,
                },
                _ = desired.wait_for(|value| !matches!(value, Desired::Playing(_))) => break,
            };
            report(Status::Connecting);
            let mut rpc = Rpc::new(stream);
            let ready = tokio::select! {
                result = timeout(RPC_TIMEOUT, rpc.handshake()) => matches!(result, Ok(Ok(()))),
                _ = desired.wait_for(|value| !matches!(value, Desired::Playing(_))) => false,
            };
            if ready {
                let _ = serve(&mut rpc, &mut desired, &report).await;
                break;
            }
        }
        report(Status::Unavailable);
        tokio::select! {
            _ = sleep(RETRY_DELAY) => {}
            change = desired.wait_for(|value| !matches!(value, Desired::Playing(_))) => {
                if change.is_err() { return; }
            }
        }
    }
}

async fn serve(
    rpc: &mut Rpc<impl AsyncRead + AsyncWrite + Unpin>,
    desired: &mut watch::Receiver<Desired>,
    report: &impl Fn(Status),
) -> io::Result<()> {
    let mut published: Option<Activity> = None;
    let mut rejected_artwork = String::new();
    let mut last_sent = Instant::now();
    let mut retry_at = None;
    loop {
        let current = desired.borrow_and_update().clone();
        let activity = match current {
            Desired::Playing(activity) => Some(activity),
            Desired::Idle => None,
            Desired::Off => {
                if published.is_some() {
                    let _ = rpc.set_activity(None).await;
                }
                return Ok(());
            }
        };
        let changed = published != activity;
        let now = Instant::now();
        let deadline = match (&activity, &published) {
            (Some(activity), Some(previous)) if activity.only_lyric_changed(previous) => {
                last_sent + LYRIC_INTERVAL
            }
            _ => now,
        };
        let deadline = retry_at
            .filter(|_| activity.is_some())
            .map_or(deadline, |retry| deadline.max(retry));
        if changed && deadline <= now {
            if activity
                .as_ref()
                .is_some_and(|activity| activity.artwork != rejected_artwork)
            {
                rejected_artwork.clear();
            }
            let mut payload = activity
                .as_ref()
                .map(|activity| activity.to_rpc(activity.artwork == rejected_artwork));
            let mut accepted = rpc.set_activity(payload.as_ref()).await?;
            if !accepted
                && let Some(payload) = payload.as_mut()
                && let Some(activity) = activity.as_ref()
                && matches!(&*desired.borrow(), Desired::Playing(latest) if latest == activity)
                && payload.as_object_mut().unwrap().remove("assets").is_some()
            {
                rejected_artwork.clone_from(&activity.artwork);
                accepted = rpc.set_activity(Some(payload)).await?;
            }
            if accepted {
                report(if activity.is_some() {
                    Status::Published
                } else {
                    Status::Connecting
                });
                published = activity;
                last_sent = Instant::now();
                retry_at = None;
            } else if activity.is_none() {
                return Err(io::Error::other("Discord rejected the activity clear"));
            } else {
                report(Status::Rejected);
                retry_at = Some(Instant::now() + RETRY_DELAY);
            }
            continue;
        }
        tokio::select! {
            change = desired.changed() => {
                if change.is_err() {
                    if published.is_some() {
                        let _ = rpc.set_activity(None).await;
                    }
                    return Ok(());
                }
            }
            incoming = rpc.read() => {
                let (opcode, body) = incoming?;
                rpc.handle_control(opcode, &body).await?;
            }
            _ = sleep_until(deadline), if changed => {}
        }
    }
}

struct Rpc<T> {
    stream: T,
    incoming: BytesMut,
    sequence: u64,
}

impl<T: AsyncRead + AsyncWrite + Unpin> Rpc<T> {
    fn new(stream: T) -> Self {
        Self {
            stream,
            incoming: BytesMut::with_capacity(4096),
            sequence: 0,
        }
    }

    async fn handshake(&mut self) -> io::Result<()> {
        self.write(
            HANDSHAKE,
            &serde_json::to_vec(&json!({"v": 1, "client_id": CLIENT_ID}))?,
        )
        .await?;
        self.wait_for(None).await.map(|_| ())
    }

    async fn set_activity(&mut self, activity: Option<&Value>) -> io::Result<bool> {
        self.sequence += 1;
        let nonce = self.sequence.to_string();
        let payload = serde_json::to_vec(&json!({
            "cmd": "SET_ACTIVITY", "args": {"pid": std::process::id(), "activity": activity}, "nonce": nonce,
        }))?;
        timeout(RPC_TIMEOUT, async {
            self.write(FRAME, &payload).await?;
            self.wait_for(Some(&nonce)).await
        })
        .await?
    }

    async fn wait_for(&mut self, nonce: Option<&str>) -> io::Result<bool> {
        loop {
            let (opcode, body) = self.read().await?;
            if opcode != FRAME {
                self.handle_control(opcode, &body).await?;
                continue;
            }
            let frame: Value = serde_json::from_slice(&body)?;
            if let Some(nonce) = nonce {
                if frame["nonce"].as_str() == Some(nonce) {
                    return Ok(frame["evt"] != "ERROR");
                }
            } else if frame["evt"] == "READY" {
                return Ok(true);
            } else if frame["evt"] == "ERROR" {
                return Err(io::Error::other("Discord rejected the handshake"));
            }
        }
    }

    async fn handle_control(&mut self, opcode: u32, body: &[u8]) -> io::Result<()> {
        match opcode {
            PING => timeout(RPC_TIMEOUT, self.write(PONG, body)).await?,
            CLOSE => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Discord closed the pipe",
            )),
            _ => Ok(()),
        }
    }

    async fn write(&mut self, opcode: u32, body: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(body.len() + 8);
        frame.extend_from_slice(&opcode.to_le_bytes());
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(body);
        self.stream.write_all(&frame).await
    }

    // Keep partial frames when a new activity interrupts the read.
    async fn read(&mut self) -> io::Result<(u32, Bytes)> {
        loop {
            if self.incoming.len() >= 8 {
                let length = u32::from_le_bytes(self.incoming[4..8].try_into().unwrap()) as usize;
                if length > MAX_FRAME {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Discord frame too large",
                    ));
                }
                if self.incoming.len() >= length + 8 {
                    let opcode = self.incoming.get_u32_le();
                    self.incoming.advance(4);
                    return Ok((opcode, self.incoming.split_to(length).freeze()));
                }
            }
            if self.stream.read_buf(&mut self.incoming).await? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Discord pipe closed",
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::catalog::TrackData;
    #[cfg(target_os = "windows")]
    use tokio::net::windows::named_pipe::ServerOptions;

    #[tokio::test]
    async fn listening_card_respects_opt_in_and_clears_on_pause_and_disable() -> io::Result<()> {
        #[cfg(target_os = "windows")]
        let (path, server) = {
            let path: PathBuf = format!(
                r"\\.\pipe\sona-discord-test-{}-{}",
                std::process::id(),
                fastrand::u64(..)
            )
            .into();
            let server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&path)?;
            (path, server)
        };
        #[cfg(target_os = "macos")]
        let dir = tempfile::tempdir()?;
        #[cfg(target_os = "macos")]
        let (path, server) = {
            let path = dir.path().join("discord-ipc-test");
            let server = tokio::net::UnixListener::bind(&path)?;
            (path, server)
        };
        let (desired, receiver) = watch::channel(Desired::Off);
        let worker = tokio::spawn(run_pipe(vec![path], receiver, |_| {}));
        let track = TrackData {
            id: "abc123_XYZ9".into(),
            title: "Window Light".into(),
            artist: "Trial Artist • Trial Album".into(),
            thumbnail: "https://example.com/cover.png".into(),
            ..Default::default()
        }
        .into();
        let activity =
            Activity::new(&track, 39.0, 180.0, Some("An original line for testing.")).unwrap();
        let (start, end) = activity.timestamps.unwrap();
        assert_eq!(end - start, 180);
        #[cfg(target_os = "windows")]
        let accept = || server.connect();
        #[cfg(target_os = "macos")]
        let accept = || server.accept();
        assert!(timeout(Duration::from_millis(50), accept()).await.is_err());

        timeout(Duration::from_secs(8), async move {
            desired.send_replace(Desired::Playing(activity.clone()));
            #[cfg(target_os = "windows")]
            let stream = {
                server.connect().await?;
                server
            };
            #[cfg(target_os = "macos")]
            let (stream, _) = server.accept().await?;
            let mut client = Rpc::new(stream);
            let (opcode, body) = client.read().await?;
            assert_eq!(opcode, HANDSHAKE);
            assert_eq!(serde_json::from_slice::<Value>(&body)?, json!({"v": 1, "client_id": CLIENT_ID}));
            client.write(FRAME, br#"{"cmd":"DISPATCH","evt":"READY"}"#).await?;

            let first = request(&mut client).await?;
            assert_eq!(first["args"]["activity"], json!({
                "type": 2,
                "status_display_type": 0,
                "name": "Trial Artist",
                "details": "Window Light",
                "details_url": activity.url,
                "state": "An original line for testing.",
                "state_url": activity.url,
                "instance": false,
                "timestamps": {"start": start, "end": end},
                "assets": {"large_image": "https://example.com/cover.png", "large_text": "Trial Album", "large_url": activity.url},
                "buttons": [{"label": "Listen on YouTube Music", "url": activity.url}],
            }));
            reply(&mut client, &first, true).await?;
            let without_art = request(&mut client).await?;
            assert!(without_art["args"]["activity"].get("assets").is_none());
            reply(&mut client, &without_art, false).await?;

            client.write(PING, br#"{"health":"probe"}"#).await?;
            let (opcode, body) = client.read().await?;
            assert_eq!(opcode, PONG);
            assert_eq!(body.as_ref(), br#"{"health":"probe"}"#);

            let mut track_only = activity.clone();
            track_only.lyric.clear();
            desired.send_replace(Desired::Playing(track_only.clone()));
            let update = request(&mut client).await?;
            assert_eq!(update["args"]["activity"]["details"], "Window Light");
            assert!(update["args"]["activity"].get("state").is_none());
            reply(&mut client, &update, false).await?;

            desired.send_replace(Desired::Idle);
            let pause = request(&mut client).await?;
            assert!(pause["args"]["activity"].is_null());
            reply(&mut client, &pause, false).await?;

            desired.send_replace(Desired::Playing(track_only));
            let resume = request(&mut client).await?;
            assert_eq!(resume["args"]["activity"]["details"], "Window Light");
            reply(&mut client, &resume, false).await?;

            desired.send_replace(Desired::Off);
            let disable = request(&mut client).await?;
            assert!(disable["args"]["activity"].is_null());
            reply(&mut client, &disable, false).await?;
            assert_eq!(client.read().await.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
            drop(desired);
            worker.await?;
            Ok(())
        }).await?
    }

    async fn request(client: &mut Rpc<impl AsyncRead + AsyncWrite + Unpin>) -> io::Result<Value> {
        let (opcode, body) = client.read().await?;
        assert_eq!(opcode, FRAME);
        let request: Value = serde_json::from_slice(&body)?;
        assert_eq!(request["cmd"], "SET_ACTIVITY");
        assert_eq!(request["args"]["pid"], std::process::id());
        assert!(request["args"].get("activity").is_some());
        Ok(request)
    }

    async fn reply(
        client: &mut Rpc<impl AsyncRead + AsyncWrite + Unpin>,
        request: &Value,
        error: bool,
    ) -> io::Result<()> {
        let payload = serde_json::to_vec(&json!({
            "cmd": "SET_ACTIVITY", "evt": error.then_some("ERROR"), "nonce": request["nonce"],
        }))?;
        client.write(FRAME, &payload).await
    }
}

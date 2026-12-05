use super::{
    audio::{Audio, AudioEvent, WarmPlayer},
    engine::{AudioEngine, EngineEvent, PreparedAudio, TrackDecoder, Waveform, ensure_com_mta},
    stream::{ActiveStream, Request, Resolver, Stream},
};
use crate::{
    core::network::NetClient,
    library::{
        Collection, EqualizerPreferences, PlaybackSpan,
        catalog::{AlbumDetails, ArtistProfile, SearchResults, Track},
        downloads::Downloads,
        unix_time_ms,
    },
};
use anyhow::{Context, Result, bail};
use async_channel::Sender as UiSender;
use serde_json::json;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;
use windows::{
    Media::Playback::MediaPlaybackState,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

pub enum Message {
    Play(Track),
    Resume(Track, f64),
    SyncRoom(Option<RoomPlayback>),
    SetRoomActive(bool),
    SampleRoom,
    SetPlaying(bool),
    Download(Track),
    ReadWaveform(
        String,
        Arc<AtomicBool>,
        async_channel::Sender<Result<Arc<Waveform>>>,
    ),
    WarmTrack(Track),
    WarmSearch(Vec<String>),
    PrimeOutput,
    Preload(Option<Track>),
    Toggle,
    Seek(f64),
    SeekTo(f64),
    Volume(f64),
    Loudness {
        enabled: bool,
        target_lufs: f64,
        boost_quiet: bool,
    },
    Equalizer(EqualizerPreferences),
    SongBlend(u8),
    Sample,
    Resolved(u64, Result<Stream>),
    Preloaded(u64, Track, Result<Option<Stream>>),
    Audio(u64, AudioEvent),
    Engine(u64, EngineEvent),
    Quit,
}

pub struct RoomPlayback {
    pub track: Track,
    pub position: f64,
    pub duration: f64,
    pub playing: bool,
    pub sampled_at: Instant,
    pub valid_until: Instant,
}

impl RoomPlayback {
    fn position_at(&self, now: Instant) -> f64 {
        let advance = if self.playing {
            now.min(self.valid_until)
                .saturating_duration_since(self.sampled_at)
                .as_secs_f64()
        } else {
            0.
        };
        (self.position + advance).min(if self.duration > 0. {
            self.duration
        } else {
            f64::MAX
        })
    }

    fn playing_at(&self, now: Instant) -> bool {
        self.playing
            && now < self.valid_until
            && (self.duration == 0. || self.position_at(now) + 0.05 < self.duration)
    }
}

#[derive(Clone, Debug)]
pub struct State {
    pub track: Option<Track>,
    pub status: String,
    pub position: f64,
    pub duration: f64,
    pub playing: bool,
    pub sampled_at: Instant,
    meter: Option<Arc<std::sync::atomic::AtomicU32>>,
}

impl State {
    pub fn can_pause(&self) -> bool {
        self.playing
            || (self.track.is_some() && matches!(self.status.as_str(), "Loading" | "Buffering"))
    }

    pub fn audio_level(&self) -> f32 {
        self.meter.as_ref().map_or(0., |meter| {
            f32::from_bits(meter.load(std::sync::atomic::Ordering::Relaxed))
        })
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            track: None,
            status: "Ready".into(),
            position: 0.,
            duration: 0.,
            playing: false,
            sampled_at: Instant::now(),
            meter: None,
        }
    }
}

pub enum Event {
    AppUpdate(crate::core::update::Event),
    Player(State),
    Listen(Track),
    ListeningTime,
    PlaybackFailed(String),
    Download(Track, Result<()>),
    Ended,
    Blended(Track, Track),
    Search(u64, Result<SearchResults>),
    Artist(u64, Result<ArtistProfile>),
    Album(u64, Result<AlbumDetails>),
    Lyrics(
        u64,
        crate::playback::lyrics::Source,
        Result<Vec<Arc<crate::playback::lyrics::Version>>>,
    ),
    Discord(crate::playback::discord::Status),
    Social(u64, crate::social::NetworkEvent),
    Tempo(String, f32),
    MixRadio(String, Result<Vec<Track>>),
    Audience(String, Result<crate::mixes::audience::Matches>),
    MixGenres(String, Result<Vec<String>>),
    ListenerGenre(String, Result<Option<String>>),
    Bench(String),
}

#[derive(Clone, Copy)]
enum Timeout {
    Listening,
    Room,
    Opening,
    Paused,
}

enum Dispose {
    Audio(Audio),
    Flush(Sender<()>),
}

enum Backend {
    None,
    Engine,
    Media(Audio),
}

struct Standby {
    track: Track,
    generation: u64,
    audio: Audio,
    opened: bool,
    duration: f64,
    loudness_db: Option<f32>,
    format: &'static str,
    alternate: Option<Url>,
    bridge_token: Option<u64>,
    cached_stream: bool,
}

const MAX_PREPARED_TRACKS: usize = 6;
const PREPARED_LEAD_SECS: f64 = 0.25;

struct PreloadJob {
    sequence: u64,
    track: Track,
    lead_secs: f64,
    local_path: Option<PathBuf>,
}

struct PreparedCache {
    entries: Mutex<VecDeque<PreparedAudio>>,
}

impl PreparedCache {
    fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
        }
    }

    fn contains(&self, id: &str) -> bool {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.track_id == id && p.is_usable())
    }

    fn lead_frames(&self, id: &str, channels: usize, offline: bool) -> usize {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.track_id == id && (!offline || !p.from_cache) && p.is_usable())
            .map_or(0, |p| p.lead_pcm.len() / channels)
    }

    fn put(&self, item: PreparedAudio) {
        let mut g = self.entries.lock().unwrap();
        if let Some(pos) = g.iter().position(|p| p.track_id == item.track_id) {
            let previous = &g[pos];
            if previous.is_usable()
                && (item.from_cache && !previous.from_cache
                    || previous.from_cache == item.from_cache
                        && previous.lead_pcm.len() >= item.lead_pcm.len())
            {
                return;
            }
            g.remove(pos);
        }
        g.push_back(item);
        while g.len() > MAX_PREPARED_TRACKS {
            g.pop_front();
        }
    }

    fn take(&self, id: &str) -> Option<PreparedAudio> {
        let mut g = self.entries.lock().unwrap();
        let pos = g.iter().position(|p| p.track_id == id)?;
        g.remove(pos).filter(PreparedAudio::is_usable)
    }

    fn prepare(&self, id: &str, stream: &Stream, engine: Option<&AudioEngine>, lead_secs: f64) {
        if let (Some(active), Some(engine)) = (&stream.active, engine) {
            let mix = engine.mix_format();
            let frames = (lead_secs * f64::from(mix.sample_rate)) as usize;
            if self.lead_frames(id, mix.channels as usize, false) >= frames {
                return;
            }
            // Speculative decoding uses its own decoder so the active track always
            // gets first access to the prewarmed one.
            if let Ok(mut prepared) = PreparedAudio::from_mp4(
                id.to_owned(),
                Arc::clone(active),
                None,
                engine.mix_format(),
                stream.title.clone(),
                stream.artist.clone(),
                stream.duration,
                0.0,
                lead_secs,
                true,
            ) {
                prepared.loudness_db = stream.loudness_db;
                self.put(prepared);
            }
        }
    }
}

/// Maps a linear UI volume slider (`0.0..=1.0`) to a perceptual amplitude multiplier
/// using a 45 dB exponential taper so low slider positions remain quiet and smooth.
pub fn perceptual_volume(slider: f64) -> f64 {
    let v = if slider.is_finite() {
        slider.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if v <= 0.0 {
        0.0
    } else {
        const EXP_BASE: f64 = 2.25; // 45 dB dynamic range across 0%..100%
        let denom = 10.0_f64.powf(EXP_BASE) - 1.0;
        ((10.0_f64.powf(EXP_BASE * v) - 1.0) / denom).clamp(0.0, 1.0)
    }
}

/// Converts YouTube's `loudnessDb` (relative to -14 LUFS) into a normalization gain
/// according to the user's loudness normalization settings.
pub fn track_gain_for(
    loudness_db: Option<f32>,
    enabled: bool,
    target_lufs: f64,
    boost_quiet: bool,
) -> f64 {
    if !enabled {
        return 1.0;
    }
    let Some(db) = loudness_db.filter(|v| v.is_finite()) else {
        return 1.0;
    };
    let target = if target_lufs.is_finite() {
        target_lufs.clamp(-20.0, -8.0)
    } else {
        -14.0
    };
    let delta_db = (target + 14.0) - f64::from(db);
    let clamped_db = if boost_quiet {
        delta_db.clamp(-18.0, 6.0)
    } else {
        delta_db.clamp(-18.0, 0.0)
    };
    10.0_f64.powf(clamped_db / 20.0).clamp(0.12, 2.0)
}

pub(crate) const MIN_LISTEN_SECONDS: u64 = 20;

#[derive(Clone, Default)]
pub(crate) struct PlaybackLog(Arc<Mutex<PlaybackUpdates>>);

#[derive(Default)]
struct PlaybackUpdates {
    spans: Vec<(Track, PlaybackSpan)>,
    unreported_ms: u64,
}

impl PlaybackLog {
    fn record(&self, track: &Track, end_ms: u64, played_ms: u64) {
        let span = PlaybackSpan {
            track_id: Arc::from(track.id.as_str()),
            start_ms: end_ms.saturating_sub(played_ms),
            end_ms,
            played_ms,
        };
        let mut updates = self.0.lock().unwrap();
        updates.unreported_ms += played_ms;
        if !updates
            .spans
            .last_mut()
            .is_some_and(|(_, last)| last.merge(&span))
        {
            updates.spans.push((track.clone(), span));
        }
    }

    fn report_due(&self, flush: bool) -> bool {
        let mut updates = self.0.lock().unwrap();
        if updates.unreported_ms >= 5000 || (flush && updates.unreported_ms > 0) {
            updates.unreported_ms = 0;
            true
        } else {
            false
        }
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.0.lock().unwrap().spans.is_empty()
    }

    pub(crate) fn save(&self, library: &mut Collection) -> Result<bool> {
        let spans = std::mem::take(&mut self.0.lock().unwrap().spans);
        if spans.is_empty() {
            return Ok(false);
        }
        let result = library.edit(|library| {
            let listener = Arc::make_mut(&mut library.listener);
            for (track, span) in &spans {
                if !listener.tracks.contains_key(&track.id) {
                    listener.tracks.insert(track.id.clone(), track.clone());
                }
                if !listener
                    .playback_time
                    .last_mut()
                    .is_some_and(|last| last.merge(span))
                {
                    listener.playback_time.push(span.clone());
                }
            }
            Ok(())
        });
        if result.is_err() {
            let mut updates = self.0.lock().unwrap();
            updates.unreported_ms += spans.iter().map(|(_, span)| span.played_ms).sum::<u64>();
            let newer = std::mem::take(&mut updates.spans);
            updates.spans = spans.into_iter().chain(newer).collect();
        }
        result.map(|()| true)
    }
}

#[derive(Default)]
struct ListeningProgress {
    media_sample: Option<(Instant, f64)>,
    last_sample: Option<Instant>,
    engine_seconds: f64,
    seconds: f64,
    counted: bool,
    seeking: bool,
}

impl ListeningProgress {
    fn media_advance(&mut self, now: Instant, position: f64) -> f64 {
        let Some((at, prior)) = self.media_sample.replace((now, position)) else {
            return 0.;
        };
        let elapsed = now.duration_since(at).as_secs_f64();
        let advance = position - prior;
        if advance > 0. && advance <= elapsed + 0.35 {
            advance.min(elapsed + 0.05)
        } else {
            0.
        }
    }
}

struct Player {
    listening: ListeningProgress,
    playback_log: PlaybackLog,
    volume: f64,
    track_gain: f64,
    current_loudness_db: Option<f32>,
    loudness_enabled: bool,
    loudness_target_lufs: f64,
    loudness_boost: bool,
    blend_seconds: u8,
    room_active: bool,
    room_playback: Option<RoomPlayback>,
    room_seek_at: Option<Instant>,
    room_retry_at: Option<Instant>,
    room_failures: u32,
    engine: Option<Arc<AudioEngine>>,
    backend: Backend,
    active_token: Option<u64>,
    active_stream: Option<Arc<ActiveStream>>,
    active_from_cache: bool,
    retried_uncached: bool,
    opened: bool,
    autoplay: bool,
    advanced: Option<(Instant, f64)>,
    want_playing: bool,
    generation: u64,
    gen_counter: u64,
    warm_player: Option<WarmPlayer>,
    standby: Option<Standby>,
    resume_prepared: Option<(String, f64, PreparedAudio)>,
    prepared_cache: Arc<PreparedCache>,
    waveforms: Arc<Mutex<VecDeque<(String, Arc<Waveform>)>>>,
    preload_target: Option<Track>,
    preload_in_flight_id: Option<String>,
    preload_seq: u64,
    warm_seq: Arc<AtomicU64>,
    resolve: Sender<(u64, Request)>,
    preload_tx: Sender<PreloadJob>,
    warm_tx: Sender<String>,
    search_warm_tx: UiSender<Vec<String>>,
    download_tx: Sender<Track>,
    downloads: Option<Downloads>,
    disposal: Sender<Dispose>,
    resolver: Resolver,
    tx: Sender<Message>,
    ui: UiSender<Event>,
    state: State,
    alternate: Option<Url>,
    deadline: Option<(Instant, Timeout)>,
    fixture: Option<Url>,
    benchmark: bool,
}

impl Player {
    fn effective_volume(&self) -> f64 {
        (perceptual_volume(self.volume) * self.track_gain).clamp(0.0, 2.0)
    }

    fn effective_media_volume(&self) -> f64 {
        self.effective_volume().clamp(0.0, 1.0)
    }

    fn apply_volume(&self) -> Result<()> {
        match &self.backend {
            Backend::Engine => {
                if let Some(engine) = &self.engine {
                    engine.set_volume(self.effective_volume());
                }
            }
            Backend::Media(audio) => {
                audio.player.SetVolume(self.effective_media_volume())?;
            }
            Backend::None => {}
        }
        Ok(())
    }

    fn refresh_track_gain(&mut self) {
        self.track_gain = track_gain_for(
            self.current_loudness_db,
            self.loudness_enabled,
            self.loudness_target_lufs,
            self.loudness_boost,
        );
    }

    fn next_gen(&mut self) -> u64 {
        self.gen_counter += 1;
        self.gen_counter
    }

    fn audio_is_open(&self) -> bool {
        !matches!(self.backend, Backend::None)
    }

    fn publish(&self) {
        if self.benchmark {
            println!(
                "{}",
                json!({"event":"state","id":self.state.track.as_ref().map(|t| &t.id),
                "status":self.state.status,"position":self.state.position,"duration":self.state.duration,
                "playing":self.state.playing,"audioOpen":self.audio_is_open()})
            );
        }
        let mut state = self.state.clone();
        state.sampled_at = Instant::now();
        if matches!(self.backend, Backend::Engine) {
            state.meter = self.engine.as_ref().map(|engine| engine.meter());
        }
        let _ = self.ui.send_blocking(Event::Player(state));
    }

    fn status(&mut self, status: &str, timeout: Option<Timeout>) {
        self.state.playing = status == "Playing";
        self.state.status = status.into();
        self.deadline = timeout.map(|why| {
            let secs = match why {
                Timeout::Listening => 1,
                Timeout::Opening if self.room_playback.is_some() => 12,
                Timeout::Opening => 35,
                Timeout::Paused => 30,
                Timeout::Room => unreachable!(),
            };
            (Instant::now() + Duration::from_secs(secs), why)
        });
        self.publish();
    }

    fn release_active(&mut self, async_dispose: bool) {
        self.release_source(async_dispose, false);
    }

    fn release_source(&mut self, async_dispose: bool, keep_engine: bool) {
        self.listening.media_sample = None;
        self.listening.last_sample = None;
        self.listening.engine_seconds = 0.;
        self.listening.seeking = false;
        self.room_seek_at = None;
        // Ignore callbacks still in flight from the old source, including EOF.
        self.generation = self.next_gen();
        if let Some(tok) = self.active_token.take() {
            self.resolver.release_token(tok);
        }
        if let Some(active) = self.active_stream.take() {
            active.release_session();
        }
        match std::mem::replace(&mut self.backend, Backend::None) {
            Backend::None => {}
            Backend::Engine => {
                if !keep_engine && let Some(engine) = &self.engine {
                    engine.stop_and_clear();
                }
            }
            Backend::Media(audio) => {
                if async_dispose {
                    let _ = audio.player.SetVolume(0.0);
                    let _ = audio.player.Pause();
                    let _ = self.disposal.send(Dispose::Audio(audio));
                } else {
                    drop(audio);
                }
            }
        }
        self.opened = false;
        self.autoplay = false;
        self.advanced = None;
        self.alternate = None;
        self.active_from_cache = false;
    }

    fn release_standby(&mut self, async_dispose: bool) {
        if let Some(sb) = self.standby.take() {
            if let Some(tok) = sb.bridge_token {
                self.resolver.release_token(tok);
            }
            if async_dispose {
                let _ = sb.audio.player.SetVolume(0.0);
                let _ = self.disposal.send(Dispose::Audio(sb.audio));
            } else {
                drop(sb.audio);
            }
        }
    }

    fn flush_disposal(&self) {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.disposal.send(Dispose::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(3));
        }
    }

    fn idle(&mut self, status: &str) {
        self.release_active(true);
        self.want_playing = false;
        self.status(status, None);
    }

    fn idle_track(&mut self, track: Track, position: f64) {
        self.listening = ListeningProgress::default();
        self.retried_uncached = false;
        self.resume_prepared = None;
        self.state = State {
            duration: f64::from(track.duration).max(position),
            track: Some(track),
            position,
            ..Default::default()
        };
        self.idle("Paused");
    }

    fn open_media_fallback(
        &mut self,
        url: &Url,
        format: &str,
        token: Option<u64>,
        from_cache: bool,
    ) -> Result<()> {
        if self.benchmark {
            println!("{}", json!({"event":"source","format":format}));
        }
        let autoplay = self.state.position == 0.;
        self.autoplay = autoplay;
        self.active_token = token;
        self.active_from_cache = from_cache;
        self.backend = Backend::Media(Audio::open(
            self.warm_player.take(),
            url,
            self.generation,
            &self.tx,
            autoplay,
            self.effective_media_volume(),
        )?);
        Ok(())
    }

    fn adopt_prepared(
        &mut self,
        mut track: Track,
        prep: PreparedAudio,
        automatic_blend: Option<f64>,
    ) -> Result<()> {
        let blend_seconds = automatic_blend.unwrap_or_else(|| {
            if self.state.playing
                && prep.start_secs == 0.
                && self
                    .state
                    .track
                    .as_ref()
                    .is_some_and(|current| current.id != track.id)
            {
                f64::from(self.blend_seconds) * 0.2
            } else {
                0.
            }
        });
        if track.title == track.id
            && let Some(t) = &prep.title
        {
            track.title = t.clone();
        }
        if track.artist.is_empty()
            && let Some(a) = &prep.artist
        {
            track.artist = a.clone();
        }
        let duration = if prep.duration > 0. {
            prep.duration
        } else if track.duration > 0 {
            track.duration as f64
        } else {
            0.
        };
        let format = prep.format;
        let from_cache = prep.from_cache;
        let start_secs = prep.start_secs;
        if prep.loudness_db.is_some() || start_secs == 0.0 {
            self.current_loudness_db = prep.loudness_db;
            self.refresh_track_gain();
        }

        self.release_source(true, blend_seconds > 0.);
        self.state = State {
            track: Some(track),
            position: start_secs,
            duration,
            ..Default::default()
        };
        self.active_from_cache = from_cache;
        self.want_playing = true;
        if let crate::playback::engine::TrackDecoder::Mp4 { stream, .. } = &prep.decoder {
            stream.acquire_session();
            self.active_stream = Some(Arc::clone(stream));
        }
        if self.benchmark {
            println!(
                "{}",
                json!({"event":"source","format":format,"prepared":true})
            );
        }
        if let Some(engine) = &self.engine {
            self.backend = Backend::Engine;
            self.opened = true;
            engine.start_prepared(
                prep,
                self.generation,
                self.effective_volume(),
                blend_seconds,
            );
        } else {
            bail!("AudioEngine unavailable");
        }
        self.maybe_start_preload();
        Ok(())
    }

    fn load(&mut self) -> Result<()> {
        self.release_active(true);
        self.current_loudness_db = None;
        self.track_gain = 1.0;
        self.want_playing = true;
        let id = self
            .state
            .track
            .as_ref()
            .context("Choose a track")?
            .id
            .clone();

        if let Some(path) = self
            .downloads
            .as_ref()
            .and_then(|downloads| downloads.path(&id))
        {
            self.status("Loading offline audio", Some(Timeout::Opening));
            if let Some(engine) = self.engine.clone() {
                let active = self.resolver.open_local_aac(&path)?;
                active.acquire_session();
                self.active_stream = Some(Arc::clone(&active));
                self.backend = Backend::Engine;
                if self.benchmark {
                    println!("{}", json!({"event":"source","format":"offline AAC"}));
                }
                engine.start_cold_mp4(
                    active,
                    self.generation,
                    self.effective_volume(),
                    self.state.position,
                    None,
                );
            } else {
                let uri = Url::from_file_path(&path)
                    .ok()
                    .context("Invalid offline file path")?;
                self.open_media_fallback(&uri, "offline AAC", None, false)?;
            }
            return Ok(());
        }

        if id == "fixture" {
            let url = self
                .fixture
                .clone()
                .context("Benchmark fixture unavailable")?;
            if let Some(engine) = self.engine.clone()
                && let Ok(path) = url.to_file_path()
            {
                if self.benchmark {
                    println!("{}", json!({"event":"source","format":"local audio"}));
                }
                self.status("Loading", Some(Timeout::Opening));
                self.backend = Backend::Engine;
                engine.start_cold_wav(
                    path,
                    self.generation,
                    self.effective_volume(),
                    self.state.position,
                );
                return Ok(());
            }
            self.status("Loading", Some(Timeout::Opening));
            self.open_media_fallback(&url, "local audio", None, false)?;
            return Ok(());
        }

        if let Some(engine) = &self.engine {
            engine.wake();
        }
        self.status("Loading", Some(Timeout::Opening));
        self.resolve.send((self.generation, Request::Track(id)))?;
        if self.engine.is_none() && self.warm_player.is_none() {
            self.warm_player = WarmPlayer::new().ok();
        }
        Ok(())
    }

    fn offline_path(&self, id: &str) -> Option<PathBuf> {
        self.downloads
            .as_ref()
            .and_then(|downloads| downloads.path(id))
    }

    fn next_blend_seconds(&self) -> f64 {
        let (Some(engine), Some(next), Some(current)) = (
            self.engine.as_ref(),
            self.preload_target.as_ref(),
            self.state.track.as_ref(),
        ) else {
            return 0.;
        };
        if self.room_active
            || self.blend_seconds == 0
            || current.id == next.id
            || !matches!(self.backend, Backend::Engine)
        {
            return 0.;
        }
        let mix = engine.mix_format();
        let ready_seconds = self.prepared_cache.lead_frames(
            &next.id,
            mix.channels as usize,
            self.offline_path(&next.id).is_some(),
        ) as f64
            / f64::from(mix.sample_rate);
        // Keep some clean audio after the overlap, and leave most of a short track intact.
        let mut seconds = f64::from(self.blend_seconds).min(ready_seconds - 0.15);
        if next.duration > 0 {
            seconds = seconds.min(f64::from(next.duration) * 0.25);
        }
        if self.state.duration > 0. {
            seconds = seconds.min(self.state.duration * 0.25);
        }
        if seconds >= 0.15 { seconds } else { 0. }
    }

    fn sync_blend(&self) {
        if let Some(engine) = &self.engine {
            engine.arm_blend(self.next_blend_seconds());
        }
    }

    fn maybe_start_preload(&mut self) {
        self.sync_blend();
        let Some(target) = self.preload_target.clone() else {
            return;
        };
        let local_path = self.offline_path(&target.id);
        let lead_secs = if self.blend_seconds != 0
            && self.engine.is_some()
            && self
                .state
                .track
                .as_ref()
                .is_none_or(|current| current.id != target.id)
        {
            f64::from(self.blend_seconds) + 0.25
        } else {
            PREPARED_LEAD_SECS
        };
        if target.id == "fixture" || local_path.is_some() && lead_secs == PREPARED_LEAD_SECS {
            return;
        }
        if let Some(engine) = &self.engine {
            let mix = engine.mix_format();
            let requested = if target.duration > 0 {
                lead_secs.min(f64::from(target.duration))
            } else {
                lead_secs
            };
            if self.prepared_cache.lead_frames(
                &target.id,
                mix.channels as usize,
                local_path.is_some(),
            ) >= (requested * f64::from(mix.sample_rate)) as usize
            {
                return;
            }
        }
        if self
            .standby
            .as_ref()
            .is_some_and(|s| s.track.id == target.id)
            || self.preload_in_flight_id.as_deref() == Some(target.id.as_str())
        {
            return;
        }
        self.preload_seq += 1;
        self.preload_in_flight_id = Some(target.id.clone());
        self.warm_seq.store(self.preload_seq, Ordering::Release);
        let _ = self.preload_tx.send(PreloadJob {
            sequence: self.preload_seq,
            track: target,
            lead_secs,
            local_path,
        });
    }

    fn read_clock(&mut self) {
        if !self.opened {
            return;
        }
        match &self.backend {
            Backend::Engine => {
                if let Some(engine) = &self.engine {
                    self.state.position = engine.position();
                }
            }
            Backend::Media(audio) => {
                if let Ok(p) = audio.position() {
                    self.state.position = p;
                }
                if let Some(d) = audio.duration().ok().filter(|d| *d > 0.) {
                    self.state.duration = d;
                }
            }
            Backend::None => {}
        }
    }

    fn tracks_listening(&self) -> bool {
        self.opened
            && self.state.playing
            && !self.listening.seeking
            && self
                .state
                .track
                .as_ref()
                .is_some_and(|track| track.id != "fixture")
    }

    fn sample_listening(&mut self) {
        let Some(track) = self
            .state
            .track
            .clone()
            .filter(|track| track.id != "fixture")
        else {
            return;
        };
        let tracking = self.tracks_listening();
        if tracking {
            self.read_clock();
        }
        let now = Instant::now();
        self.listening.last_sample = tracking.then_some(now);
        let advance = match &self.backend {
            Backend::Engine => self
                .engine
                .as_ref()
                .and_then(|engine| engine.listened_seconds(self.generation))
                .map_or(0., |seconds| {
                    let prior = std::mem::replace(&mut self.listening.engine_seconds, seconds);
                    (seconds - prior).max(0.)
                }),
            Backend::Media(_) if tracking => self.listening.media_advance(now, self.state.position),
            _ => {
                self.listening.media_sample = None;
                0.
            }
        };
        let prior_ms = (self.listening.seconds * 1000.).round() as u64;
        self.listening.seconds += advance;
        let played_ms = (self.listening.seconds * 1000.).round() as u64 - prior_ms;
        if played_ms > 0 {
            self.playback_log.record(&track, unix_time_ms(), played_ms);
            self.report_listening_time(false);
        }
        if !self.listening.counted && self.listening.seconds >= MIN_LISTEN_SECONDS as f64 {
            self.listening.counted = true;
            let _ = self.ui.send_blocking(Event::Listen(track));
        }
    }

    fn report_listening_time(&self, flush: bool) {
        if self.playback_log.report_due(flush) {
            let _ = self.ui.send_blocking(Event::ListeningTime);
        }
    }

    fn failure(&mut self, reason: &str) {
        if self.active_from_cache
            && !self.retried_uncached
            && self.want_playing
            && let Some(id) = self.state.track.as_ref().map(|t| t.id.clone())
            && id != "fixture"
        {
            self.retried_uncached = true;
            self.resolver.invalidate(&id);
            self.release_active(true);
            self.status("Loading", Some(Timeout::Opening));
            if self
                .resolve
                .send((self.generation, Request::Track(id)))
                .is_ok()
            {
                return;
            }
        }
        if let Some(master) = self.alternate.take().filter(|_| self.want_playing) {
            self.read_clock();
            self.release_active(true);
            self.status("Loading audio playlist", Some(Timeout::Opening));
            if self
                .resolve
                .send((self.generation, Request::AudioPlaylist(master)))
                .is_ok()
            {
                return;
            }
        }
        let title = self
            .state
            .track
            .as_ref()
            .map_or("track", |track| track.title.as_str());
        if self.room_playback.is_none() || self.room_failures == 0 {
            let _ = self.ui.send_blocking(Event::PlaybackFailed(format!(
                "Could not play {title}: {reason}"
            )));
        }
        if self.room_playback.is_some() {
            self.room_failures = self.room_failures.saturating_add(1);
            self.room_retry_at =
                Some(Instant::now() + Duration::from_secs(1 << self.room_failures.min(4)));
        }
        self.idle(reason);
    }

    fn sync_playback_state(&mut self) -> Result<()> {
        let Backend::Media(audio) = &self.backend else {
            return Ok(());
        };
        if !self.opened {
            return Ok(());
        }
        let state = audio.session.PlaybackState()?;
        match state {
            MediaPlaybackState::Playing => {
                self.read_clock();
                if self.state.status != "Playing" {
                    self.advanced = Some((Instant::now(), self.state.position));
                    self.want_playing = true;
                    self.status("Playing", None);
                }
                self.maybe_start_preload();
                self.room_became_playable()?;
            }
            MediaPlaybackState::Paused if !self.want_playing || self.state.playing => {
                self.read_clock();
                self.want_playing = false;
                if self.state.status != "Paused" {
                    self.status("Paused", Some(Timeout::Paused));
                }
            }
            MediaPlaybackState::Buffering => {
                self.read_clock();
                if self.state.status != "Buffering" {
                    self.status("Buffering", Some(Timeout::Opening));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn audio_event(&mut self, event: AudioEvent) -> Result<()> {
        let Backend::Media(audio) = &self.backend else {
            return Ok(());
        };
        match event {
            AudioEvent::Opened => {
                self.opened = true;
                if let Some(d) = audio.duration().ok().filter(|d| *d > 0.) {
                    self.state.duration = d;
                }
                if let Some(target) = self.room_playback.as_ref() {
                    self.state.position = target.position_at(Instant::now());
                }
                if self.state.position > 0. {
                    audio.seek(self.state.position.min(self.state.duration))?;
                    audio.player.Play()?;
                } else {
                    if !self.autoplay && self.want_playing {
                        audio.player.Play()?;
                    }
                    self.sync_playback_state()?;
                }
                self.maybe_start_preload();
            }
            AudioEvent::StateChanged if self.opened => {
                self.sync_playback_state()?;
            }
            AudioEvent::Seeked => {
                self.listening.seeking = false;
                self.listening.media_sample = None;
                self.read_clock();
                self.advanced = Some((Instant::now(), self.state.position));
                if self.benchmark {
                    println!(
                        "{}",
                        json!({"event":"seeked","position":self.state.position})
                    );
                }
                self.publish();
            }
            AudioEvent::Ended => {
                let reached = self
                    .advanced
                    .map(|(at, p)| p + at.elapsed().as_secs_f64())
                    .unwrap_or(self.state.position);
                if self.state.duration > 0. && reached + 2. < self.state.duration {
                    self.state.position = reached.min(self.state.duration);
                    self.opened = false;
                    bail!("Audio stream ended early");
                }
                self.state.position = self.state.duration;
                self.idle("Ended");
                let _ = self.ui.send_blocking(Event::Ended);
            }
            AudioEvent::Failed(reason) => bail!("{reason}"),
            _ => {}
        }
        Ok(())
    }

    fn engine_event(&mut self, event: EngineEvent) -> Result<()> {
        if !matches!(self.backend, Backend::Engine) {
            return Ok(());
        }
        match event {
            EngineEvent::Opened { duration } => {
                self.opened = true;
                if let Some(d) = duration.filter(|d| *d > 0.) {
                    self.state.duration = d;
                }
                self.align_room_start()?;
                if let Some(engine) = &self.engine {
                    engine.replenish_warm_aac();
                }
                self.maybe_start_preload();
            }
            EngineEvent::Playing => {
                self.opened = true;
                self.read_clock();
                if self.state.status != "Playing" {
                    self.advanced = Some((Instant::now(), self.state.position));
                    self.want_playing = true;
                    self.status("Playing", None);
                }
                self.maybe_start_preload();
                self.room_became_playable()?;
            }
            EngineEvent::Buffering => {
                self.read_clock();
                if self.state.status != "Buffering" {
                    self.status("Buffering", Some(Timeout::Opening));
                }
            }
            EngineEvent::Seeked(actual) => {
                self.listening.seeking = false;
                self.listening.media_sample = None;
                self.state.position = actual;
                self.advanced = Some((Instant::now(), actual));
                if self.benchmark {
                    println!(
                        "{}",
                        json!({"event":"seeked","position":self.state.position})
                    );
                }
                self.publish();
            }
            EngineEvent::BlendReady => {
                let seconds = self.next_blend_seconds();
                if seconds > 0.
                    && self.want_playing
                    && self
                        .engine
                        .as_ref()
                        .is_some_and(|engine| engine.blend_ready())
                    && let (Some(old), Some(next)) =
                        (self.state.track.clone(), self.preload_target.clone())
                    && let Some(prepared) = self.prepared_cache.take(&next.id)
                {
                    self.listening = ListeningProgress::default();
                    self.adopt_prepared(next, prepared, Some(seconds))?;
                    let next = self.state.track.clone().unwrap();
                    let _ = self.ui.send_blocking(Event::Blended(old, next));
                }
            }
            EngineEvent::Ended => {
                self.state.position = self.state.duration;
                self.idle("Ended");
                let _ = self.ui.send_blocking(Event::Ended);
            }
            EngineEvent::Tempo(bpm) => {
                if let Some(track) = &self.state.track {
                    let _ = self.ui.send_blocking(Event::Tempo(track.id.clone(), bpm));
                }
            }
            EngineEvent::Failed(reason) => {
                if reason.contains("fallback player")
                    && let Some(active) = self.active_stream.clone()
                {
                    let (tok, local) = self.resolver.register_fallback(&active)?;
                    let from_cache = self.active_from_cache;
                    if let Some(engine) = &self.engine {
                        engine.stop_and_clear();
                    }
                    self.backend = Backend::None;
                    self.opened = false;
                    self.open_media_fallback(&local, "audio/mp4 (AAC)", Some(tok), from_cache)?;
                    return Ok(());
                }
                bail!("{reason}");
            }
        }
        Ok(())
    }

    fn standby_event(&mut self, event: AudioEvent) {
        let Some(sb) = self.standby.as_mut() else {
            return;
        };
        match event {
            AudioEvent::Opened => {
                sb.opened = true;
                if let Ok(d) = sb.audio.duration()
                    && d > 0.
                {
                    sb.duration = d;
                }
            }
            AudioEvent::Failed(_) => {
                self.release_standby(true);
            }
            _ => {}
        }
    }

    fn prepare_resume_slice(&mut self) {
        let Some(engine) = &self.engine else { return };
        let Some(track) = self.state.track.as_ref() else {
            return;
        };
        let pos = self.state.position;
        if pos <= 0. {
            return;
        }
        let id = track.id.clone();
        let mix = engine.mix_format();
        if id == "fixture" {
            if let Some(url) = &self.fixture
                && let Ok(path) = url.to_file_path()
                && let Ok(prep) = PreparedAudio::from_wav(id.clone(), &path, mix, pos, 1.0)
            {
                self.resume_prepared = Some((id, pos, prep));
            }
        } else if let Some(active) = &self.active_stream {
            let warm_aac = engine.take_warm_aac();
            if let Ok(prep) = PreparedAudio::from_mp4(
                id.clone(),
                Arc::clone(active),
                warm_aac,
                mix,
                Some(track.title.clone()),
                Some(track.artist.clone()),
                (self.state.duration > 0.).then_some(self.state.duration),
                pos,
                1.0,
                true,
            ) {
                self.resume_prepared = Some((id, pos, prep));
            }
            engine.replenish_warm_aac();
        }
    }

    fn sync_room(&mut self, desired: Option<RoomPlayback>) -> Result<()> {
        let now = Instant::now();
        let Some(desired) = desired.filter(|target| target.valid_until > now) else {
            self.room_playback = None;
            return self.handle(Message::SetPlaying(false));
        };
        let mut position = desired.position_at(now);
        let mut playing = desired.playing_at(now);
        let switching = self
            .state
            .track
            .as_ref()
            .is_none_or(|track| track.id != desired.track.id);
        if switching {
            self.room_failures = 0;
            self.room_retry_at = None;
            let mut track = desired.track.clone();
            track.duration = track.duration.max(desired.duration.ceil() as u32);
            if !desired.playing {
                self.handle(Message::WarmTrack(track.clone()))?;
            }
            self.room_playback = Some(desired);
            self.idle_track(track, position);
            return self.handle(Message::SetPlaying(playing));
        }
        self.room_playback = Some(desired);
        if self.state.duration > 0. {
            position = position.min(self.state.duration);
            if self.state.status == "Ended" && position + 0.15 >= self.state.duration {
                playing = false;
            }
        }
        if !playing {
            self.handle(Message::SetPlaying(false))?;
        }
        if self.room_retry_at.is_some_and(|retry| now < retry) {
            return Ok(());
        }

        if playing && self.want_playing && !self.state.playing {
            return Ok(()); // The latest position is applied when the source becomes ready.
        }
        self.read_clock();
        let tolerance = if playing && self.state.playing {
            0.20
        } else {
            0.08
        };
        if (self.state.position - position).abs() > tolerance
            && (!self.listening.seeking
                || self.room_seek_at.is_none_or(|at| {
                    now.saturating_duration_since(at) >= Duration::from_millis(750)
                }))
        {
            self.room_seek_at = Some(now);
            self.handle(Message::SeekTo(position))?;
        }
        if playing {
            self.handle(Message::SetPlaying(true))?;
        }
        Ok(())
    }

    fn update_room_start_position(&mut self) {
        if let Some(target) = &self.room_playback {
            self.state.position = target.position_at(Instant::now());
        }
    }

    fn align_room_start(&mut self) -> Result<()> {
        let now = Instant::now();
        let Some(target) = self
            .room_playback
            .as_ref()
            .filter(|target| self.state.duration > 0. && target.playing_at(now))
        else {
            return Ok(());
        };
        let position = target.position_at(now).min(self.state.duration);
        self.read_clock();
        if (self.state.position - position).abs() > 0.20 {
            self.room_seek_at = Some(now);
            self.handle(Message::SeekTo(position))?;
        }
        Ok(())
    }

    fn room_became_playable(&mut self) -> Result<()> {
        if self.room_playback.is_some() {
            self.room_failures = 0;
            self.room_retry_at = None;
            let desired = self.room_playback.take();
            self.sync_room(desired)?;
        }
        Ok(())
    }

    fn handle(&mut self, msg: Message) -> Result<()> {
        profile_scope!("handle");
        match msg {
            Message::Play(mut track) => {
                self.listening = ListeningProgress::default();
                self.retried_uncached = false;
                self.resume_prepared = None;

                let offline = self.offline_path(&track.id).is_some();
                if self.engine.is_some()
                    && let Some(prep) = self.prepared_cache.take(&track.id)
                    && (!offline || !prep.from_cache)
                {
                    self.adopt_prepared(track, prep, None)?;
                    return Ok(());
                }

                if offline {
                    self.state = State {
                        track: Some(track),
                        ..Default::default()
                    };
                    return self.load();
                }

                if self
                    .standby
                    .as_ref()
                    .is_some_and(|s| s.track.id == track.id)
                {
                    let sb = self.standby.take().unwrap();
                    if track.title == track.id && sb.track.title != sb.track.id {
                        track.title = sb.track.title.clone();
                    }
                    if track.artist.is_empty() && !sb.track.artist.is_empty() {
                        track.artist = sb.track.artist.clone();
                    }
                    let duration = if sb.duration > 0. {
                        sb.duration
                    } else if track.duration > 0 {
                        track.duration as f64
                    } else {
                        0.
                    };
                    self.release_active(true);
                    self.state = State {
                        track: Some(track),
                        duration,
                        ..Default::default()
                    };
                    self.generation = sb.generation;
                    self.opened = sb.opened;
                    self.autoplay = false;
                    self.backend = Backend::Media(sb.audio);
                    self.active_token = sb.bridge_token;
                    self.alternate = sb.alternate;
                    self.active_from_cache = sb.cached_stream;
                    self.current_loudness_db = sb.loudness_db;
                    self.refresh_track_gain();
                    self.want_playing = true;
                    if self.benchmark {
                        println!("{}", json!({"event":"source","format":sb.format}));
                    }
                    let eff = self.effective_media_volume();
                    if let Backend::Media(audio) = &self.backend {
                        audio.player.SetVolume(eff)?;
                        if self.opened {
                            audio.player.Play()?;
                            self.sync_playback_state()?;
                            if !self.state.playing && self.state.status != "Buffering" {
                                self.status("Loading", Some(Timeout::Opening));
                            }
                        } else {
                            self.status("Loading", Some(Timeout::Opening));
                        }
                    }
                    self.maybe_start_preload();
                } else {
                    self.state = State {
                        track: Some(track),
                        ..Default::default()
                    };
                    self.load()?;
                }
            }
            Message::Download(track) => {
                if let Err(error) = self.download_tx.send(track) {
                    let _ = self.ui.send_blocking(Event::Download(
                        error.0,
                        Err(anyhow::anyhow!("Download worker unavailable")),
                    ));
                }
            }
            Message::ReadWaveform(id, aborted, reply) => {
                let cached = {
                    let mut waveforms = self.waveforms.lock().unwrap();
                    waveforms
                        .iter()
                        .position(|(track, _)| *track == id)
                        .and_then(|index| waveforms.remove(index))
                        .map(|entry| {
                            let waveform = entry.1.clone();
                            waveforms.push_front(entry);
                            waveform
                        })
                };
                if let Some(waveform) = cached {
                    let _ = reply.try_send(Ok(waveform));
                } else if let Ok(net) = NetClient::shared() {
                    let resolver = self.resolver.clone();
                    let waveforms = self.waveforms.clone();
                    let local = self.offline_path(&id);
                    let fixture = if id == "fixture" {
                        self.fixture
                            .as_ref()
                            .and_then(|url| url.to_file_path().ok())
                    } else {
                        None
                    };
                    net.spawn_blocking(move || {
                        let waveform =
                            build_waveform(&resolver, &id, local, fixture, aborted).map(Arc::new);
                        if let Ok(waveform) = &waveform {
                            let mut waveforms = waveforms.lock().unwrap();
                            waveforms.retain(|(track, _)| *track != id);
                            waveforms.push_front((id, waveform.clone()));
                            waveforms.truncate(32);
                        }
                        let _ = reply.try_send(waveform);
                    });
                }
            }
            Message::SyncRoom(desired) => self.sync_room(desired)?,
            Message::SetRoomActive(active) => {
                self.room_active = active;
                if !active {
                    self.room_playback = None;
                    self.room_retry_at = None;
                    self.room_failures = 0;
                }
                self.sync_blend();
            }
            Message::SampleRoom => {
                if self.state.playing && self.opened && !self.listening.seeking {
                    self.read_clock();
                    self.publish();
                }
            }
            Message::Resume(track, position) => {
                self.listening = ListeningProgress::default();
                self.retried_uncached = false;
                self.resume_prepared = None;
                self.state = State {
                    track: Some(track),
                    position,
                    ..Default::default()
                };
                self.load()?;
            }
            Message::WarmTrack(track) => {
                if track.id != "fixture"
                    && !self.prepared_cache.contains(&track.id)
                    && !self
                        .downloads
                        .as_ref()
                        .is_some_and(|downloads| downloads.path(&track.id).is_some())
                {
                    let _ = self.warm_tx.send(track.id.clone());
                }
            }
            Message::WarmSearch(ids) => {
                let _ = self.search_warm_tx.force_send(ids);
            }
            Message::PrimeOutput if !self.want_playing && !self.audio_is_open() => {
                if let Some(engine) = &self.engine {
                    engine.wake();
                }
            }
            Message::Preload(next) => {
                let same =
                    self.preload_target.as_ref().map(|t| &t.id) == next.as_ref().map(|t| &t.id);
                if !same {
                    self.preload_target = next;
                    self.preload_in_flight_id = None;
                    if self.standby.as_ref().is_some_and(|s| {
                        self.preload_target
                            .as_ref()
                            .is_none_or(|t| t.id != s.track.id)
                    }) {
                        self.release_standby(true);
                    }
                    self.preload_seq += 1;
                    self.warm_seq.store(self.preload_seq, Ordering::Release);
                    self.maybe_start_preload();
                }
            }
            Message::Resolved(g, result) if g == self.generation => {
                let stream = match result {
                    Ok(s) => s,
                    Err(e) => return Err(e),
                };
                self.update_room_start_position();
                if self.engine.is_some()
                    && self.state.position == 0.0
                    && let Some(track) = self.state.track.clone()
                    && let Some(prep) = self.prepared_cache.take(&track.id)
                {
                    if let Some(tok) = stream.token {
                        self.resolver.release_token(tok);
                    }
                    self.adopt_prepared(track, prep, None)?;
                    return Ok(());
                }
                if let Some(t) = self.state.track.as_mut() {
                    if let Some(title) = stream.title.filter(|_| t.title == t.id) {
                        t.title = title;
                    }
                    if let Some(artist) = stream.artist.filter(|_| t.artist.is_empty()) {
                        t.artist = artist;
                    }
                }
                if let Some(d) = stream.duration {
                    self.state.duration = d;
                }
                self.alternate = stream.alternate;
                self.active_from_cache = stream.from_cache;
                self.current_loudness_db = stream.loudness_db;
                self.refresh_track_gain();

                if let Some(active) = stream.active.clone()
                    && let Some(engine) = self.engine.clone()
                {
                    active.acquire_session();
                    self.active_stream = Some(Arc::clone(&active));
                    if self.benchmark {
                        println!(
                            "{}",
                            json!({"event":"source","format":stream.format,
                            "cached":stream.from_cache,"resolveTiming":stream.timing})
                        );
                    }
                    self.backend = Backend::Engine;
                    engine.start_cold_mp4(
                        active,
                        self.generation,
                        self.effective_volume(),
                        self.state.position,
                        stream.duration,
                    );
                } else {
                    let url = match stream.url {
                        Some(u) => u,
                        None => {
                            let active = stream.active.context("Missing playback stream")?;
                            let (tok, local) = self.resolver.register_fallback(&active)?;
                            self.open_media_fallback(
                                &local,
                                stream.format,
                                Some(tok),
                                stream.from_cache,
                            )?;
                            return Ok(());
                        }
                    };
                    if let Err(e) = self.open_media_fallback(
                        &url,
                        stream.format,
                        stream.token,
                        stream.from_cache,
                    ) {
                        if let Some(tok) = stream.token {
                            self.resolver.release_token(tok);
                        }
                        return Err(e);
                    }
                }
            }
            Message::Resolved(_, Ok(stream)) => {
                if let Some(tok) = stream.token {
                    self.resolver.release_token(tok);
                }
            }
            Message::Preloaded(seq, mut track, result) => {
                let still_wanted = seq == self.preload_seq
                    && self
                        .preload_target
                        .as_ref()
                        .is_some_and(|t| t.id == track.id);
                if still_wanted {
                    self.preload_in_flight_id = None;
                    self.sync_blend();
                }
                match result {
                    Ok(Some(stream)) if still_wanted => {
                        let Some(url) = stream.url else { return Ok(()) };
                        self.release_standby(true);
                        if let Some(title) = stream.title.filter(|_| track.title == track.id) {
                            track.title = title;
                        }
                        if let Some(artist) = stream.artist.filter(|_| track.artist.is_empty()) {
                            track.artist = artist;
                        }
                        let sgen = self.next_gen();
                        let gain = track_gain_for(
                            stream.loudness_db,
                            self.loudness_enabled,
                            self.loudness_target_lufs,
                            self.loudness_boost,
                        );
                        let standby_vol = (perceptual_volume(self.volume) * gain).clamp(0.0, 1.0);
                        match Audio::open(None, &url, sgen, &self.tx, false, standby_vol) {
                            Ok(audio) => {
                                self.standby = Some(Standby {
                                    track,
                                    generation: sgen,
                                    audio,
                                    opened: false,
                                    duration: stream.duration.unwrap_or(0.),
                                    loudness_db: stream.loudness_db,
                                    format: stream.format,
                                    alternate: stream.alternate,
                                    bridge_token: stream.token,
                                    cached_stream: stream.from_cache,
                                });
                            }
                            Err(_) => {
                                if let Some(tok) = stream.token {
                                    self.resolver.release_token(tok);
                                }
                            }
                        }
                    }
                    Ok(Some(stream)) => {
                        if let Some(tok) = stream.token {
                            self.resolver.release_token(tok);
                        }
                    }
                    Ok(None) | Err(_) => {}
                }
            }
            Message::Toggle | Message::SetPlaying(_)
                if self.state.track.is_some()
                    && !matches!(msg, Message::SetPlaying(playing) if playing == self.want_playing) =>
            {
                if self.opened {
                    match &self.backend {
                        Backend::Engine => {
                            if let Some(engine) = &self.engine {
                                self.want_playing = !self.want_playing;
                                if self.want_playing {
                                    engine.resume();
                                    self.advanced = Some((Instant::now(), self.state.position));
                                    self.status("Playing", None);
                                } else {
                                    engine.pause();
                                    self.read_clock();
                                    self.status("Paused", Some(Timeout::Paused));
                                }
                            }
                        }
                        Backend::Media(audio) => {
                            self.want_playing = !self.want_playing;
                            if self.want_playing {
                                audio.player.Play()?;
                                self.status("Loading", Some(Timeout::Opening));
                            } else {
                                audio.player.Pause()?;
                                self.read_clock();
                                self.status("Paused", Some(Timeout::Paused));
                            }
                        }
                        Backend::None => {}
                    }
                } else if self.want_playing {
                    self.idle("Paused");
                } else {
                    if self.state.status == "Ended" && matches!(msg, Message::Toggle) {
                        self.state.position = 0.;
                    }
                    if let Some((rid, rpos, prep)) = &self.resume_prepared
                        && prep.is_usable()
                        && self.state.track.as_ref().is_some_and(|t| &t.id == rid)
                        && (self.state.position - *rpos).abs() < 0.05
                    {
                        let (_, _, prep) = self.resume_prepared.take().unwrap();
                        let track = self.state.track.clone().unwrap();
                        self.adopt_prepared(track, prep, None)?;
                    } else {
                        self.resume_prepared = None;
                        self.load()?;
                    }
                }
            }
            Message::Volume(volume) if volume.is_finite() => {
                self.volume = volume.clamp(0., 1.);
                self.apply_volume()?;
            }
            Message::Loudness {
                enabled,
                target_lufs,
                boost_quiet,
            } => {
                self.loudness_enabled = enabled;
                if target_lufs.is_finite() {
                    self.loudness_target_lufs = target_lufs.clamp(-20.0, -8.0);
                }
                self.loudness_boost = boost_quiet;
                self.refresh_track_gain();
                self.apply_volume()?;
            }
            Message::SongBlend(seconds) => {
                let seconds = seconds.min(crate::library::MAX_SONG_BLEND_SECONDS);
                if self.blend_seconds != seconds {
                    self.blend_seconds = seconds;
                    self.maybe_start_preload();
                }
            }
            Message::Equalizer(eq) => {
                if let Some(engine) = &self.engine {
                    engine.set_equalizer(eq);
                }
            }
            Message::Seek(delta) | Message::SeekTo(delta)
                if self.state.track.is_some() && delta.is_finite() =>
            {
                self.read_clock();
                let p = if matches!(msg, Message::SeekTo(_)) {
                    delta
                } else {
                    self.state.position + delta
                }
                .clamp(0., self.state.duration);
                if self.opened {
                    self.listening.media_sample = None;
                    self.listening.seeking = true;
                    match &self.backend {
                        Backend::Engine => {
                            if let Some(engine) = &self.engine {
                                engine.seek(p);
                            }
                        }
                        Backend::Media(audio) => {
                            audio.seek(p)?;
                        }
                        Backend::None => {}
                    }
                } else {
                    self.state.position = p;
                    self.publish();
                }
            }
            Message::Sample if self.benchmark => {
                self.read_clock();
                match &self.backend {
                    Backend::Engine => {
                        println!(
                            "{}",
                            json!({"event":"sample","position":self.state.position,
                            "duration":self.state.duration,"playing":self.state.playing})
                        );
                    }
                    Backend::Media(audio) => {
                        println!(
                            "{}",
                            json!({"event":"sample","position":audio.position()?,
                            "duration":audio.duration()?,"playing":audio.session.PlaybackState()? == MediaPlaybackState::Playing})
                        );
                    }
                    Backend::None => {}
                }
            }
            Message::Engine(g, event) if g == self.generation => self.engine_event(event)?,
            Message::Audio(g, event) if g == self.generation => self.audio_event(event)?,
            Message::Audio(g, event)
                if self.standby.as_ref().is_some_and(|s| s.generation == g) =>
            {
                self.standby_event(event);
            }
            _ => {}
        }
        Ok(())
    }

    fn run(mut self, rx: Receiver<Message>) {
        loop {
            let listening_deadline = self.tracks_listening().then(|| {
                (
                    self.listening
                        .last_sample
                        .map_or_else(Instant::now, |at| at + Duration::from_secs(1)),
                    Timeout::Listening,
                )
            });
            let room_deadline = self
                .room_playback
                .as_ref()
                .map(|target| (target.valid_until, Timeout::Room));
            let deadline = self
                .deadline
                .or(listening_deadline)
                .into_iter()
                .chain(room_deadline)
                .min_by_key(|(at, _)| *at);
            let msg = match deadline {
                Some((at, why)) => {
                    match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Ok(msg) => msg,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            match why {
                                Timeout::Listening => self.sample_listening(),
                                Timeout::Opening => self.failure("Audio playback timed out"),
                                Timeout::Room => {
                                    if let Err(error) = self.sync_room(None) {
                                        self.failure(&format!("{error:#}"));
                                    }
                                }
                                Timeout::Paused => {
                                    self.read_clock();
                                    self.prepare_resume_slice();
                                    self.release_standby(true);
                                    self.release_active(true);
                                    if let Some(engine) = &self.engine {
                                        engine.sleep();
                                    }
                                    self.flush_disposal();
                                    self.want_playing = false;
                                    self.status("Player asleep", None);
                                }
                            }
                            continue;
                        }
                    }
                }
                None => match rx.recv() {
                    Ok(msg) => msg,
                    Err(_) => break,
                },
            };
            if matches!(
                msg,
                Message::Play(_)
                    | Message::Resume(..)
                    | Message::SyncRoom(..)
                    | Message::Toggle
                    | Message::SetPlaying(_)
                    | Message::Seek(_)
                    | Message::SeekTo(_)
                    | Message::Engine(..)
                    | Message::Audio(..)
                    | Message::Quit
            ) {
                self.sample_listening();
            }
            if matches!(msg, Message::Quit) {
                break;
            }
            if !matches!(msg, Message::SyncRoom(_))
                && self
                    .room_playback
                    .as_ref()
                    .is_some_and(|target| target.valid_until <= Instant::now())
                && let Err(error) = self.sync_room(None)
            {
                self.failure(&format!("{error:#}"));
            }
            let was_playing = self.state.playing;
            let flush = matches!(
                msg,
                Message::Play(_)
                    | Message::Resume(..)
                    | Message::Seek(_)
                    | Message::SeekTo(_)
                    | Message::Engine(_, EngineEvent::BlendReady)
            );
            if let Err(e) = self.handle(msg) {
                self.failure(&format!("{e:#}"));
            }
            if !self.state.playing || !was_playing || self.listening.last_sample.is_none() {
                self.sample_listening();
            }
            if flush || (was_playing && !self.state.playing) {
                self.report_listening_time(true);
            }
        }
        self.report_listening_time(true);
        self.warm_player = None;
        self.resume_prepared = None;
        self.release_standby(false);
        self.release_active(false);
        self.flush_disposal();
    }
}

fn build_waveform(
    resolver: &Resolver,
    id: &str,
    local: Option<PathBuf>,
    fixture: Option<PathBuf>,
    aborted: Arc<AtomicBool>,
) -> Result<Waveform> {
    if aborted.load(Ordering::Relaxed) {
        bail!("Waveform cancelled");
    }
    if let Some(path) = fixture {
        let decoder = TrackDecoder::open_wav(&path, Waveform::MIX)?;
        return Waveform::decode(decoder, &aborted);
    }
    let active = if let Some(path) = local {
        resolver.open_local_aac(&path)?
    } else {
        resolver.open_waveform_stream(id)?
    };
    active.acquire_session();
    let result = TrackDecoder::open_mp4(active.clone(), None, Waveform::MIX, aborted.clone())
        .and_then(|decoder| Waveform::decode(decoder, &aborted));
    active.aborted.store(true, Ordering::Relaxed);
    active.release_session();
    active.wake_waiters();
    result
}

pub fn start(
    ui: UiSender<Event>,
    benchmark: bool,
    fixture: Option<Url>,
    net: NetClient,
    data_dir: Option<PathBuf>,
    playback_log: PlaybackLog,
) -> (Sender<Message>, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let worker_tx = tx.clone();
    let worker = thread::Builder::new()
        .name("sona-player".into())
        .spawn(move || {
            run_player(
                ui,
                benchmark,
                fixture,
                net,
                data_dir,
                playback_log,
                worker_tx,
                rx,
            )
        })
        .expect("start player");
    (tx, worker)
}

fn run_player(
    ui: UiSender<Event>,
    benchmark: bool,
    fixture: Option<Url>,
    net: NetClient,
    data_dir: Option<PathBuf>,
    playback_log: PlaybackLog,
    tx: Sender<Message>,
    rx: Receiver<Message>,
) {
    let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if let Err(error) = init {
        let _ = ui.send_blocking(Event::Player(State {
            status: format!("Could not initialize Windows audio: {error}"),
            ..State::default()
        }));
        return;
    }
    let (resolve, jobs) = mpsc::channel::<(u64, Request)>();
    let (preload_tx, preload_jobs) = mpsc::channel::<PreloadJob>();
    let (warm_tx, warm_jobs) = mpsc::channel::<String>();
    let (search_warm_tx, search_warm_jobs) = async_channel::bounded::<Vec<String>>(1);
    let (download_tx, download_jobs) = mpsc::channel::<Track>();
    let (disposal_tx, disposal_rx) = mpsc::channel::<Dispose>();
    let warm_seq = Arc::new(AtomicU64::new(0));
    let prepared_cache = Arc::new(PreparedCache::new());

    let downloads = data_dir.as_deref().map(Downloads::new);
    let resolver = Resolver::new_with(net, data_dir);
    let download_resolver = resolver.clone();
    let download_store = downloads.clone();
    let download_events = ui.clone();
    thread::spawn(move || {
        while let Ok(track) = download_jobs.recv() {
            let result = download_store
                .as_ref()
                .context("Downloads are unavailable")
                .and_then(|store| store.save(&track, &download_resolver));
            if download_events
                .send_blocking(Event::Download(track, result))
                .is_err()
            {
                break;
            }
        }
    });

    // WASAPI and Media Foundation can initialize while the UI opens.
    let engine = AudioEngine::start(tx.clone()).ok().map(Arc::new);

    // Dedicated MTA thread to close discarded MediaPlayers without stalling playback switches.
    let disposal_handle = thread::spawn(move || {
        let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        while let Ok(item) = disposal_rx.recv() {
            match item {
                Dispose::Audio(audio) => drop(audio),
                Dispose::Flush(ack) => {
                    let _ = ack.send(());
                }
            }
        }
        if init.is_ok() {
            unsafe { RoUninitialize() };
        }
    });

    // Let a new selection start resolving while a superseded request is still on the network.
    let active_jobs = Arc::new(Mutex::new(jobs));
    for _ in 0..2 {
        let reply = tx.clone();
        let resolver = resolver.clone();
        let jobs = active_jobs.clone();
        thread::spawn(move || {
            loop {
                let (generation, request) = {
                    let jobs = jobs.lock().unwrap();
                    let Ok(mut job) = jobs.recv() else { break };
                    while let Ok(next) = jobs.try_recv() {
                        job = next;
                    }
                    job
                };
                if reply
                    .send(Message::Resolved(generation, resolver.resolve(request)))
                    .is_err()
                {
                    break;
                }
            }
        });
    }

    // Hover work coalesces separately so it cannot discard or delay a queued preload.
    let warm_resolver = resolver.clone();
    let warm_prepared = prepared_cache.clone();
    let warm_engine = engine.clone();
    thread::spawn(move || {
        ensure_com_mta();
        warm_resolver.warm_up();
        while let Ok(mut id) = warm_jobs.recv() {
            while let Ok(next_id) = warm_jobs.try_recv() {
                id = next_id;
            }
            if !warm_prepared.contains(&id)
                && let Ok(stream) = warm_resolver.warm_track(&id)
            {
                warm_prepared.prepare(&id, &stream, warm_engine.as_deref(), PREPARED_LEAD_SECS);
            }
        }
    });

    let search_resolver = resolver.clone();
    let search_prepared = prepared_cache.clone();
    let search_engine = engine.clone();
    thread::spawn(move || {
        ensure_com_mta();
        while let Ok(ids) = search_warm_jobs.recv_blocking() {
            for id in ids {
                // An edit replaces the pending batch, including when the field is cleared.
                if search_warm_jobs.is_closed() || !search_warm_jobs.is_empty() {
                    break;
                }
                if !search_prepared.contains(&id)
                    && let Ok(stream) = search_resolver.warm_track(&id)
                {
                    search_prepared.prepare(
                        &id,
                        &stream,
                        search_engine.as_deref(),
                        PREPARED_LEAD_SECS,
                    );
                }
            }
        }
    });

    let preload_reply = tx.clone();
    let preload_resolver = resolver.clone();
    let preload_seq = warm_seq.clone();
    let preload_prepared = prepared_cache.clone();
    let preload_engine = engine.clone();
    thread::spawn(move || {
        ensure_com_mta();
        while let Ok(job) = preload_jobs.recv() {
            let PreloadJob {
                sequence: seq,
                track,
                lead_secs,
                local_path,
            } = job;
            if preload_seq.load(Ordering::Acquire) != seq {
                continue;
            }
            let result = if let (Some(path), Some(engine)) = (local_path, preload_engine.as_deref())
            {
                preload_resolver
                    .open_local_aac(&path)
                    .and_then(|stream| {
                        PreparedAudio::from_mp4(
                            track.id.clone(),
                            stream,
                            None,
                            engine.mix_format(),
                            None,
                            None,
                            None,
                            0.,
                            lead_secs,
                            false,
                        )
                    })
                    .map(|prepared| {
                        if preload_seq.load(Ordering::Acquire) == seq {
                            preload_prepared.put(prepared);
                        }
                        None
                    })
            } else {
                preload_resolver.warm_track(&track.id).map(|stream| {
                    if preload_seq.load(Ordering::Acquire) == seq {
                        preload_prepared.prepare(
                            &track.id,
                            &stream,
                            preload_engine.as_deref(),
                            lead_secs,
                        );
                    }
                    Some(stream)
                })
            };
            if preload_reply
                .send(Message::Preloaded(seq, track, result))
                .is_err()
            {
                break;
            }
        }
    });

    let player = Player {
        listening: ListeningProgress::default(),
        playback_log,
        volume: 1.,
        track_gain: 1.,
        current_loudness_db: None,
        loudness_enabled: true,
        loudness_target_lufs: -14.0,
        loudness_boost: false,
        blend_seconds: 0,
        room_active: false,
        room_playback: None,
        room_seek_at: None,
        room_retry_at: None,
        room_failures: 0,
        engine,
        backend: Backend::None,
        active_token: None,
        active_stream: None,
        active_from_cache: false,
        retried_uncached: false,
        opened: false,
        autoplay: false,
        advanced: None,
        want_playing: false,
        generation: 0,
        gen_counter: 0,
        warm_player: None,
        standby: None,
        resume_prepared: None,
        prepared_cache,
        waveforms: Arc::default(),
        preload_target: None,
        preload_in_flight_id: None,
        preload_seq: 0,
        warm_seq,
        resolve,
        preload_tx,
        warm_tx,
        search_warm_tx,
        download_tx,
        downloads,
        disposal: disposal_tx,
        resolver,
        tx: tx.clone(),
        ui,
        state: State::default(),
        alternate: None,
        deadline: None,
        fixture,
        benchmark,
    };

    player.run(rx);
    let _ = disposal_handle.join();
    unsafe { RoUninitialize() };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::catalog::TrackData;

    fn write_test_wav(path: &std::path::Path, seconds: u32) {
        let rate: u32 = 16000;
        let samples: u32 = rate * seconds;
        let mut bytes = Vec::with_capacity(44 + (samples * 2) as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + samples * 2).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(samples * 2).to_le_bytes());
        bytes.resize(44 + (samples * 2) as usize, 0);
        std::fs::write(path, &bytes).unwrap();
    }

    #[test]
    fn waveform_decodes_silence_and_a_louder_passage_at_the_right_time() {
        let path = std::env::temp_dir().join(format!("sona-waveform-{}.wav", fastrand::u64(..)));
        write_test_wav(&path, 2);
        let mut bytes = std::fs::read(&path).unwrap();
        for (index, sample) in bytes[44 + 32_000..].chunks_exact_mut(2).enumerate() {
            let amplitude = (20_000. * (index as f32 * 0.13).sin()) as i16;
            sample.copy_from_slice(&amplitude.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();
        let cancelled = AtomicBool::new(false);
        let waveform = Waveform::decode(
            TrackDecoder::open_wav(&path, Waveform::MIX).unwrap(),
            &cancelled,
        )
        .unwrap();
        assert_eq!(waveform.duration_ms, 2_000);
        assert!(waveform.peaks[..40].iter().all(|&peak| peak == 0));
        assert!(waveform.peaks[55..].iter().all(|&peak| peak > 240));
        cancelled.store(true, Ordering::Relaxed);
        assert!(
            Waveform::decode(
                TrackDecoder::open_wav(&path, Waveform::MIX).unwrap(),
                &cancelled
            )
            .is_err()
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn player_fixture_play_seek_pause_and_resume() {
        let wav_path = std::env::temp_dir().join("sona_unit_fixture.wav");
        write_test_wav(&wav_path, 10);
        let fixture_url = Url::from_file_path(&wav_path).unwrap();

        let (ui_tx, ui_rx) = async_channel::unbounded();
        let net = NetClient::new(crate::playback::stream::USER_AGENT).unwrap();
        let (tx, worker) = start(
            ui_tx,
            false,
            Some(fixture_url),
            net,
            None,
            PlaybackLog::default(),
        );

        let wait_until = |pred: &dyn Fn(&State) -> bool| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                while let Ok(ev) = ui_rx.try_recv() {
                    if let Event::Player(st) = ev
                        && pred(&st)
                    {
                        return st;
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
            panic!("timed out waiting for player state");
        };

        tx.send(Message::Play(
            TrackData {
                id: "fixture".into(),
                title: "Fixture".into(),
                ..Default::default()
            }
            .into(),
        ))
        .unwrap();
        let st = wait_until(&|s| s.playing);
        assert!((st.duration - 10.0).abs() < 0.5);

        tx.send(Message::SeekTo(4.0)).unwrap();
        let st = wait_until(&|s| s.position >= 3.5);
        assert!(st.position >= 3.5);

        tx.send(Message::Toggle).unwrap();
        let st = wait_until(&|s| s.status == "Paused");
        assert!(!st.playing);

        tx.send(Message::Toggle).unwrap();
        let st = wait_until(&|s| s.playing);
        assert!(st.playing);

        let now = Instant::now();
        tx.send(Message::SyncRoom(Some(RoomPlayback {
            track: st.track.unwrap(),
            position: 6.,
            duration: 10.,
            playing: false,
            sampled_at: now,
            valid_until: now + Duration::from_secs(5),
        })))
        .unwrap();
        let st = wait_until(&|s| s.status == "Paused" && (s.position - 6.).abs() < 0.1);
        assert!(!st.playing);
        let track = st.track.unwrap();
        let now = Instant::now();
        tx.send(Message::SyncRoom(Some(RoomPlayback {
            track: track.clone(),
            position: 2.,
            duration: 10.,
            playing: true,
            sampled_at: now - Duration::from_secs(1),
            valid_until: now + Duration::from_millis(900),
        })))
        .unwrap();
        let st = wait_until(&|s| s.playing && (3.0..3.8).contains(&s.position));
        assert!(st.position < 4.);
        // The player stops on its own when the room stops supplying fresh snapshots.
        assert!(!wait_until(&|s| s.status == "Paused").playing);
        let now = Instant::now();
        tx.send(Message::SyncRoom(Some(RoomPlayback {
            track,
            position: 7.,
            duration: 10.,
            playing: true,
            sampled_at: now,
            valid_until: now + Duration::from_secs(5),
        })))
        .unwrap();
        let st = wait_until(&|s| s.playing && s.position >= 6.8);
        assert!((st.position - 7.).abs() < 0.5);
        tx.send(Message::SetRoomActive(false)).unwrap();

        let _ = tx.send(Message::Quit);
        let _ = worker.join();
        let _ = std::fs::remove_file(&wav_path);
    }

    #[test]
    fn player_adopts_preloaded_prepared_and_standby_on_track_switch() {
        let wav_a = std::env::temp_dir().join("sona_standby_a.wav");
        let wav_b = std::env::temp_dir().join("sona_standby_b.wav");
        write_test_wav(&wav_a, 6);
        write_test_wav(&wav_b, 8);
        let url_a = Url::from_file_path(&wav_a).unwrap();
        let url_b = Url::from_file_path(&wav_b).unwrap();

        let (ui_tx, ui_rx) = async_channel::unbounded();
        let (tx, rx) = mpsc::channel();
        let (resolve, _jobs) = mpsc::channel::<(u64, Request)>();
        let (preload_tx, preload_jobs) = mpsc::channel();
        let (warm_tx, _warm_jobs) = mpsc::channel();
        let (search_warm_tx, _search_warm_jobs) = async_channel::bounded(1);
        let (disposal_tx, disposal_rx) = mpsc::channel::<Dispose>();
        let prepared_cache = Arc::new(PreparedCache::new());
        let engine = AudioEngine::start(tx.clone()).ok().map(Arc::new);
        let disposal_handle = thread::spawn(move || {
            let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            while let Ok(item) = disposal_rx.recv() {
                match item {
                    Dispose::Audio(audio) => drop(audio),
                    Dispose::Flush(ack) => {
                        let _ = ack.send(());
                    }
                }
            }
            if init.is_ok() {
                unsafe { RoUninitialize() };
            }
        });
        let player = Player {
            listening: ListeningProgress::default(),
            playback_log: PlaybackLog::default(),
            volume: 1.,
            track_gain: 1.,
            current_loudness_db: None,
            loudness_enabled: true,
            loudness_target_lufs: -14.0,
            loudness_boost: false,
            blend_seconds: 0,
            room_active: false,
            room_playback: None,
            room_seek_at: None,
            room_retry_at: None,
            room_failures: 0,
            engine: engine.clone(),
            backend: Backend::None,
            active_token: None,
            active_stream: None,
            active_from_cache: false,
            retried_uncached: false,
            opened: false,
            autoplay: false,
            advanced: None,
            want_playing: false,
            generation: 0,
            gen_counter: 0,
            warm_player: None,
            standby: None,
            resume_prepared: None,
            prepared_cache: Arc::clone(&prepared_cache),
            waveforms: Arc::default(),
            preload_target: None,
            preload_in_flight_id: None,
            preload_seq: 0,
            warm_seq: Arc::new(AtomicU64::new(0)),
            resolve,
            preload_tx,
            warm_tx,
            search_warm_tx,
            download_tx: mpsc::channel().0,
            downloads: None,
            disposal: disposal_tx,
            resolver: Resolver::new(),
            tx: tx.clone(),
            ui: ui_tx,
            state: State::default(),
            alternate: None,
            deadline: None,
            fixture: Some(url_a),
            benchmark: false,
        };
        let worker = thread::spawn(move || {
            unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.unwrap();
            player.run(rx);
            let _ = disposal_handle.join();
            unsafe { RoUninitialize() };
        });

        let wait_until = |pred: &dyn Fn(&State) -> bool| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                while let Ok(ev) = ui_rx.try_recv() {
                    if let Event::Player(st) = ev
                        && pred(&st)
                    {
                        return st;
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
            panic!("timed out waiting for player state");
        };

        tx.send(Message::Play(
            TrackData {
                id: "fixture".into(),
                title: "Track A".into(),
                ..Default::default()
            }
            .into(),
        ))
        .unwrap();
        wait_until(&|s| s.playing);

        let track_b: Track = TrackData {
            id: "standby_b".into(),
            title: "standby_b".into(),
            ..Default::default()
        }
        .into();
        tx.send(Message::Preload(Some(track_b.clone()))).unwrap();
        let job = preload_jobs.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(job.track.id, "standby_b");

        if let Some(eng) = &engine {
            let mut prep =
                PreparedAudio::from_wav("standby_b".into(), &wav_b, eng.mix_format(), 0.0, 1.5)
                    .unwrap();
            prep.title = Some("Track B Real Title".into());
            prep.artist = Some("Artist B".into());
            prepared_cache.put(prep);
        } else {
            tx.send(Message::Preloaded(
                job.sequence,
                track_b.clone(),
                Ok(Some(Stream {
                    active: None,
                    url: Some(url_b),
                    format: "local wav",
                    alternate: None,
                    title: Some("Track B Real Title".into()),
                    artist: Some("Artist B".into()),
                    duration: Some(8.0),
                    loudness_db: None,
                    token: None,
                    from_cache: false,
                    timing: None,
                })),
            ))
            .unwrap();
            thread::sleep(Duration::from_millis(200));
        }

        let switch_t0 = Instant::now();
        tx.send(Message::Play(track_b)).unwrap();
        let st =
            wait_until(&|s| s.playing && s.track.as_ref().is_some_and(|t| t.id == "standby_b"));
        let switch_elapsed = switch_t0.elapsed();
        assert_eq!(st.track.as_ref().unwrap().title, "Track B Real Title");
        assert_eq!(st.track.as_ref().unwrap().artist, "Artist B");
        assert!(
            switch_elapsed < Duration::from_millis(80),
            "standby switch took {switch_elapsed:?}"
        );

        if let Some(engine) = &engine {
            let next: Track = TrackData {
                id: "blend_return".into(),
                title: "Track A".into(),
                duration: 6,
                ..Default::default()
            }
            .into();
            prepared_cache.put(
                PreparedAudio::from_wav(next.id.clone(), &wav_a, engine.mix_format(), 0.0, 2.25)
                    .unwrap(),
            );
            tx.send(Message::SongBlend(2)).unwrap();
            tx.send(Message::Preload(Some(next.clone()))).unwrap();
            tx.send(Message::SeekTo(5.8)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                match ui_rx.try_recv() {
                    Ok(Event::Blended(old, new)) => {
                        assert_eq!(old.id, "standby_b");
                        assert_eq!(new.id, next.id);
                        break;
                    }
                    Ok(Event::Ended) => panic!("track ended before the prepared blend"),
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                    _ => {}
                }
                assert!(Instant::now() < deadline, "timed out waiting for blend");
            }
            wait_until(&|s| s.playing && s.track.as_ref().is_some_and(|t| t.id == next.id));
        }

        let _ = tx.send(Message::Quit);
        let _ = worker.join();
        let _ = std::fs::remove_file(&wav_a);
        let _ = std::fs::remove_file(&wav_b);
    }

    #[test]
    fn perceptual_volume_and_loudness_normalization_behave_smoothly() {
        assert_eq!(perceptual_volume(0.0), 0.0);
        assert_eq!(perceptual_volume(-0.5), 0.0);
        assert!((perceptual_volume(1.0) - 1.0).abs() < 1e-12);
        assert_eq!(perceptual_volume(2.0), 1.0);
        // 1% should be far quieter than linear 0.01 (-40 dB) so hot tracks aren't loud at 1%.
        let one_pct = perceptual_volume(0.01);
        assert!(one_pct > 0.0 && one_pct < 0.001, "1% was {one_pct}");
        assert!(perceptual_volume(0.25) < perceptual_volume(0.50));
        assert!(perceptual_volume(0.50) < perceptual_volume(0.75));
        assert!(perceptual_volume(0.75) < perceptual_volume(1.0));

        assert_eq!(track_gain_for(None, true, -14.0, false), 1.0);
        assert_eq!(track_gain_for(Some(8.0), false, -14.0, true), 1.0);
        assert_eq!(track_gain_for(Some(-4.0), true, -14.0, false), 1.0);
        assert_eq!(track_gain_for(Some(0.0), true, -14.0, false), 1.0);
        // +6.02 dB loud track at -14 LUFS target should be attenuated roughly by half (~0.5).
        let six_db = track_gain_for(Some(6.0206), true, -14.0, false);
        assert!((six_db - 0.5).abs() < 0.01, "+6dB gain was {six_db}");
        assert!(track_gain_for(Some(30.0), true, -14.0, false) >= 0.12);
        // Quiet track boost when enabled should lift a -18 LUFS track (+4 dB).
        let boost = track_gain_for(Some(-4.0), true, -14.0, true);
        assert!((boost - 10.0_f64.powf(4.0 / 20.0)).abs() < 0.01);
        // Target loudness tuning to -18 LUFS reduces a 0 dB (-14 LUFS) track by -4 dB.
        let lower_target = track_gain_for(Some(0.0), true, -18.0, false);
        assert!((lower_target - 10.0_f64.powf(-4.0 / 20.0)).abs() < 0.01);
    }
}

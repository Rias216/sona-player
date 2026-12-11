use crate::{
    catalog::Track,
    downloads::Downloads,
    network::NetClient,
    stream::{Request, Resolver},
};
use anyhow::{Context, Result, anyhow, ensure};
use gpui_mobile::android::jni as platform;
use jni::{
    EnvUnowned,
    objects::{JByteArray, JClass, JString, JValue},
    sys::{jint, jlong, jstring},
};
use serde::{Deserialize, Serialize};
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

pub(crate) fn open_device_scanner() -> Result<()> {
    platform::with_env(|env| {
        let activity = platform::activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("openDeviceScanner"),
            jni::jni_sig!("()V"),
            &[],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    })
    .map_err(|error| anyhow!(error))
}

pub(crate) fn request_waveform(id: &str, request: u64) -> Result<()> {
    platform::with_env(|env| {
        let activity = platform::activity(env)?;
        let id = env.new_string(id).map_err(|error| error.to_string())?;
        env.call_method(
            &activity,
            jni::jni_str!("prepareSongWaveform"),
            jni::jni_sig!("(Ljava/lang/String;J)V"),
            &[JValue::Object(id.as_ref()), JValue::Long(request as jlong)],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    })
    .map_err(|error| anyhow!(error))
}

pub(crate) fn pick_image(purpose: i32, request: u64) -> Result<()> {
    platform::with_env(|env| {
        let activity = platform::activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("pickSonaImage"),
            jni::jni_sig!("(IJ)V"),
            &[JValue::Int(purpose), JValue::Long(request as jlong)],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    })
    .map_err(|error| anyhow!(error))
}

pub(crate) fn keep_playback_controller(active: bool) {
    let _ = platform::with_env(|env| {
        let activity = platform::activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("setKeepPlaybackConnection"),
            jni::jni_sig!("(Z)V"),
            &[JValue::Bool(active)],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    });
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativePlaybackError<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    message: JString<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        emit(Event::PlaybackError(message.try_to_string(env)?));
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativeImagePicked<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    purpose: jint,
    request: jlong,
    image: JByteArray<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let bytes = if image.is_null() {
            Vec::new()
        } else {
            env.convert_byte_array(&image)?
        };
        emit(Event::ImagePicked {
            purpose,
            request: request as u64,
            bytes,
        });
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

pub(crate) fn share(id: &str) -> Result<()> {
    let mut url = url::Url::parse("https://music.youtube.com/watch").expect("valid share URL");
    url.query_pairs_mut().append_pair("v", id);
    platform::with_env(|env| {
        let activity = platform::activity(env)?;
        let url = env
            .new_string(url.as_str())
            .map_err(|error| error.to_string())?;
        env.call_method(
            &activity,
            jni::jni_str!("shareTrack"),
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(url.as_ref())],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    })
    .map_err(|error| anyhow!(error))
}

pub(crate) fn command(name: &str, payload: &str, value: u64) -> Result<()> {
    platform::with_env(|env| {
        let activity = platform::activity(env)?;
        let name = env.new_string(name).map_err(|error| error.to_string())?;
        let payload = env.new_string(payload).map_err(|error| error.to_string())?;
        env.call_method(
            &activity,
            jni::jni_str!("playbackCommand"),
            jni::jni_sig!("(Ljava/lang/String;Ljava/lang/String;J)V"),
            &[
                JValue::Object(name.as_ref()),
                JValue::Object(payload.as_ref()),
                JValue::Long(value.min(i64::MAX as u64) as jlong),
            ],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    })
    .map_err(|error| anyhow!(error))
}

pub(crate) fn back_enabled(enabled: bool) {
    let _ = platform::with_env(|env| {
        let activity = platform::activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("setSonaBackEnabled"),
            jni::jni_sig!("(Z)V"),
            &[JValue::Bool(enabled)],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    });
}

pub(crate) fn haptic(kind: i32) {
    let _ = platform::with_env(|env| {
        let activity = platform::activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("sonaHaptic"),
            jni::jni_sig!("(I)V"),
            &[JValue::Int(kind)],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    });
}

pub(crate) fn chrome_color(color: u32) {
    let _ = platform::with_env(|env| {
        let activity = platform::activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiSetChromeColor"),
            jni::jni_sig!("(I)V"),
            &[JValue::Int((0xff00_0000 | color) as i32)],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    });
}

pub(crate) fn complete_launch(reduce_motion: bool) {
    let _ = platform::with_env(|env| {
        let activity = platform::activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("completeSonaLaunch"),
            jni::jni_sig!("(Z)V"),
            &[JValue::Bool(reduce_motion.into())],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    });
}

#[derive(Serialize)]
struct MediaUri {
    uri: String,
    mime: &'static str,
    token: i64,
}

fn resolve(directory: PathBuf, id: String) -> Result<MediaUri> {
    ensure!(
        id.len() == 11
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "Invalid track ID"
    );
    if let Some(path) = Downloads::new(&directory).path(&id) {
        let url = url::Url::from_file_path(path).map_err(|_| anyhow!("Invalid download path"))?;
        return Ok(MediaUri {
            uri: url.into(),
            mime: "audio/mp4",
            token: 0,
        });
    }
    let resolver = resolver(&directory)?;
    let stream = resolver.resolve(Request::Track(id.clone()))?;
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

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeResolve<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    directory: JString<'local>,
    id: JString<'local>,
) -> jstring {
    env.with_env(|env| -> jni::errors::Result<_> {
        let directory = PathBuf::from(directory.try_to_string(env)?);
        #[cfg(feature = "benchmark")]
        let directory = crate::benchmark::directory(directory);
        let id = id.try_to_string(env)?;
        let result = match resolve(directory, id) {
            Ok(media) => serde_json::to_string(&media).expect("serialize resolved URI"),
            Err(error) => {
                log::warn!("Track resolution failed: {error:#}");
                serde_json::json!({"error": error.to_string()}).to_string()
            }
        };
        Ok(env.new_string(result)?.into_raw())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeRelease(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    token: jlong,
) {
    if token != 0
        && let Some(resolver) = RESOLVER.get()
    {
        resolver.release_token(token as u64);
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativePlaybackSnapshot<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    json: JString<'local>,
    queue: JString<'local>,
) -> jni::sys::jboolean {
    env.with_env(|env| {
        let received_at = Instant::now();
        let result = (|| -> Result<_> {
            let mut snapshot = serde_json::from_str::<Snapshot>(&json.try_to_string(env)?)?;
            let queue_changed = !queue.is_null();
            if queue_changed {
                snapshot.queue = serde_json::from_str(&queue.try_to_string(env)?)?;
            }
            snapshot.sampled_at = Some(received_at);
            Ok(Event::Playback {
                snapshot,
                queue_changed,
            })
        })();
        Ok::<_, jni::errors::Error>(match result {
            Ok(event) => {
                emit(event);
                jni::sys::JNI_TRUE
            }
            Err(error) => {
                log::error!("Invalid media-controller state: {error:#}");
                jni::sys::JNI_FALSE
            }
        })
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativeBack(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
) {
    emit(Event::Back);
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativeSharedLink<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let text = text.try_to_string(env)?;
        let mut activity = ACTIVITY_EVENTS.lock().unwrap();
        if let Some(sender) = &activity.sender
            && sender.try_send(Event::SharedLink(text.clone())).is_ok()
        {
            return Ok(());
        }
        activity.pending_link = Some(text);
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativeQrScanned<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    code: JString<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let code = code.try_to_string(env)?;
        let mut activity = ACTIVITY_EVENTS.lock().unwrap();
        if let Some(sender) = &activity.sender
            && sender.try_send(Event::QrScanned(code.clone())).is_ok()
        {
            return Ok(());
        }
        activity.pending_qr = Some(code);
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativeQrScanFailed<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    reason: JString<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let reason = reason.try_to_string(env)?;
        emit(Event::QrScanFailed(reason));
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

fn decode_qr_from_y(y: &[u8], width: usize, height: usize) -> Option<String> {
    let mut found_other = false;
    for step in [1usize, 2] {
        let w = width / step;
        let h = height / step;
        if w < 64 || h < 64 {
            continue;
        }
        let mut img = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y_pos| {
            if step == 1 {
                y[y_pos * width + x]
            } else {
                let r0 = (y_pos * 2) * width + x * 2;
                let r1 = r0 + width;
                let sum = u16::from(y[r0])
                    + u16::from(y[r0 + 1])
                    + u16::from(y[r1])
                    + u16::from(y[r1 + 1]);
                (sum / 4) as u8
            }
        });
        for grid in img.detect_grids() {
            if let Ok((_, content)) = grid.decode() {
                if crate::device_sync::qr_pairing_peer(&content).is_some() {
                    return Some(format!("valid:{content}"));
                }
                found_other = true;
            }
        }
    }
    found_other.then(|| "other".to_owned())
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_QrScannerActivity_nativeDecodeQr<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    y_data: JByteArray<'local>,
    width: jint,
    height: jint,
) -> jstring {
    env.with_env(|env| -> jni::errors::Result<_> {
        let Ok(w) = usize::try_from(width) else {
            return Ok(std::ptr::null_mut());
        };
        let Ok(h) = usize::try_from(height) else {
            return Ok(std::ptr::null_mut());
        };
        let Some(expected) = w.checked_mul(h) else {
            return Ok(std::ptr::null_mut());
        };
        let bytes = env.convert_byte_array(&y_data)?;
        if bytes.len() < expected || w == 0 || h == 0 {
            return Ok(std::ptr::null_mut());
        }
        let Some(result) = decode_qr_from_y(&bytes[..expected], w, h) else {
            return Ok(std::ptr::null_mut());
        };
        Ok(env.new_string(result)?.into_raw())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::decode_qr_from_y;

    #[test]
    fn qr_decoder_ignores_blank_frames() {
        let blank = vec![255u8; 128 * 128];
        assert!(decode_qr_from_y(&blank, 128, 128).is_none());
    }
}

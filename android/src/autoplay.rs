use crate::{
    catalog::Track,
    library::ShuffleMode,
    ranking::{self, Inputs, Mix, MixDiscovery, SessionTaste, Taste},
};
#[cfg(target_os = "android")]
use jni::{
    EnvUnowned,
    objects::{JClass, JString},
    sys::{jint, jstring},
};
use std::sync::{Arc, Mutex};

struct Library {
    recent: Vec<Track>,
    liked: Vec<Track>,
    taste: Taste,
    starters: Vec<Track>,
    mixes: [Mix; 3],
    stations: [Vec<Track>; 2],
}

#[derive(Default)]
struct Autoplay {
    library: Option<Arc<Library>>,
    mode: ShuffleMode,
    in_room: bool,
    session: SessionTaste,
    current: Option<(Track, i64)>,
}

static AUTOPLAY: std::sync::LazyLock<Mutex<Autoplay>> = std::sync::LazyLock::new(Mutex::default);

pub(crate) fn set_library(
    recent: &[Track],
    liked: &[Track],
    taste: &Taste,
    starters: &[Track],
    mixes: &[Mix; 3],
    stations: &[Vec<Track>; 2],
) {
    AUTOPLAY.lock().unwrap().library = Some(Arc::new(Library {
        recent: recent.to_vec(),
        liked: liked.to_vec(),
        taste: taste.clone(),
        starters: starters.to_vec(),
        mixes: mixes.clone(),
        stations: stations.clone(),
    }));
}

pub(crate) fn configure(mode: ShuffleMode, in_room: bool) {
    let mut autoplay = AUTOPLAY.lock().unwrap();
    autoplay.mode = mode;
    autoplay.in_room = in_room;
}

#[cfg(target_os = "android")]
pub(crate) fn in_room() -> bool {
    AUTOPLAY.lock().unwrap().in_room
}

pub(crate) fn selected(track: &Track) {
    AUTOPLAY.lock().unwrap().session.record_play(track, true);
}

pub(crate) fn liked(track: &Track, liked: bool) {
    AUTOPLAY.lock().unwrap().session.record_like(track, liked);
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeEndlessEnabled(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
) -> jni::sys::jboolean {
    enabled()
}

pub(crate) fn enabled() -> bool {
    let state = AUTOPLAY.lock().unwrap();
    state.mode == ShuffleMode::Endless && !state.in_room
}

pub(crate) fn should_extend(count: usize, index: usize, wants_play: bool, repeat: u8) -> bool {
    wants_play && repeat != 1 && index < count && count - index <= 3 && enabled()
}

pub(crate) fn sample(track: Option<&Track>, attempt: i64, listen_seconds: f64, ended: bool) {
    let mut state = AUTOPLAY.lock().unwrap();
    if let Some((current, previous)) = &state.current
        && *previous == attempt
        && track.is_some_and(|track| track.id == current.id)
    {
        return;
    }
    if let Some((previous, _)) = state.current.take() {
        state
            .session
            .record_outcome(&previous, listen_seconds, ended);
    }
    if let Some(track) = track {
        state.session.record_play(track, false);
        state.current = Some((track.clone(), attempt));
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeAutoplay<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    queue: JString<'local>,
    index: jint,
) -> jstring {
    env.with_env(|env| -> jni::errors::Result<_> {
        let queue: Vec<Track> = match serde_json::from_str(&queue.try_to_string(env)?) {
            Ok(queue) => queue,
            Err(_) => return Ok(std::ptr::null_mut()),
        };
        let tracks = extend(&queue,index as usize);
        Ok(env
            .new_string(serde_json::to_string(&tracks).expect("serializable tracks"))?
            .into_raw())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

pub(crate) fn extend(queue: &[Track],index:usize) -> Vec<Track> {
        let Some(current) = queue.get(index) else {
            return vec![];
        };
        let state = AUTOPLAY.lock().unwrap();
        let Some(library) = state.library.clone() else {
            return vec![];
        };
        if state.mode != ShuffleMode::Endless || state.in_room {
            return vec![];
        }
        let session = state.session.clone();
        drop(state);
        ranking::build_endless_queue(
            &session,
            Inputs {
                recent: &library.recent,
                liked: &library.liked,
                taste: &library.taste,
            },
            &MixDiscovery::default(),
            queue,
            &library.starters,
            &[],
            &library.mixes,
            &library.stations,
            Some(current),
            &queue[index + 1..],
            5,
        )
}

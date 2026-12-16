//! Media3 calls run on the controller's application looper.
use crate::{
    catalog::Track,
    commands::Command,
    media::{self, Event, Snapshot},
};
use anyhow::Result;
use jni::{
    Env, EnvUnowned,
    objects::{JClass, JObject, JString, JValue::*},
    sys::{jboolean, jlong},
};

macro_rules! call {
    ($env:ident,$object:expr,$method:literal,$sig:literal $(,$arg:expr)*) => {
        $env.call_method($object,jni::jni_str!($method),jni::jni_sig!($sig),&[$($arg),*])?
    }
}

fn items<'a>(env: &mut Env<'a>, tracks: &[Track]) -> Result<JObject<'a>> {
    let list = env.new_object(
        jni::jni_str!("java/util/ArrayList"),
        jni::jni_sig!("(I)V"),
        &[Int(tracks.len() as i32)],
    )?;
    for track in tracks {
        let json = serde_json::to_string(track)?;
        let artwork = if track.thumbnail.starts_with("https://") {
            track.thumbnail.clone()
        } else {
            format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", track.id)
        };
        env.with_local_frame(12,|env|->jni::errors::Result<()>{
            let args=[&track.id,&track.title,&track.artist,&track.album,&artwork,&json].map(|s|env.new_string(s).map(JObject::from));
            let [id,title,artist,album,art,json]=args;
            env.call_static_method(jni::jni_str!("app/sona/player/SonaActivity"),jni::jni_str!("addItem"),
                jni::jni_sig!("(Ljava/util/List;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"),
                &[Object(&list),Object(&id?),Object(&title?),Object(&artist?),Object(&album?),Object(&art?),Object(&json?)])?;
            Ok(())
        })?;
    }
    Ok(list)
}

fn queue(env: &mut Env, player: &JObject) -> Result<Vec<Track>> {
    let count = call!(env, player, "getMediaItemCount", "()I").i()?;
    (0..count)
        .map(|i| {
            let text = env.with_local_frame(4, |env| -> jni::errors::Result<String> {
                let value = env
                    .call_static_method(
                        jni::jni_str!("app/sona/player/SonaActivity"),
                        jni::jni_str!("trackJson"),
                        jni::jni_sig!("(Landroidx/media3/common/Player;I)Ljava/lang/String;"),
                        &[Object(player), Int(i)],
                    )?
                    .l()?;
                JString::cast_local(env, value)?.try_to_string(env)
            })?;
            Ok(serde_json::from_str(&text)?)
        })
        .collect()
}

fn run(env: &mut Env, activity: &JObject, p: &JObject, cmd: Command) -> Result<()> {
    use Command::*;
    const IDLE: i32 = 1;
    const ENDED: i32 = 4;
    let count = call!(env, p, "getMediaItemCount", "()I").i()? as usize;
    let index = call!(env, p, "getCurrentMediaItemIndex", "()I").i()?;
    let state = call!(env, p, "getPlaybackState", "()I").i()?;
    match cmd {
        Snapshot => {
            call!(env, activity, "refreshQueue", "()V");
        }
        Replace(tracks, i, pos, play) => {
            let list = items(env, &tracks)?;
            let start = pos.map_or(i64::MIN + 1, |ms| ms as i64); // C.TIME_UNSET
            call!(
                env,
                p,
                "setMediaItems",
                "(Ljava/util/List;IJ)V",
                Object(&list),
                Int(i as i32),
                Long(start)
            );
            call!(env, p, "setPlayWhenReady", "(Z)V", Bool(play));
            call!(env, p, "prepare", "()V");
        }
        Append(tracks, next) => {
            let list = items(env, &tracks)?;
            let at = if next && count > 0 {
                index + 1
            } else {
                count as i32
            };
            call!(
                env,
                p,
                "addMediaItems",
                "(ILjava/util/List;)V",
                Int(at),
                Object(&list)
            );
            if count == 0 {
                call!(env, p, "prepare", "()V");
            }
        }
        Jump(i) if i < count => {
            call!(env, p, "seekToDefaultPosition", "(I)V", Int(i as i32));
            if state == IDLE {
                call!(env, p, "prepare", "()V");
            }
            call!(env, p, "play", "()V");
        }
        Remove(i) if i < count => {
            call!(env, p, "removeMediaItem", "(I)V", Int(i as i32));
        }
        Move(i, j) if i < count && j < count => {
            call!(
                env,
                p,
                "moveMediaItem",
                "(II)V",
                Int(i as i32),
                Int(j as i32)
            );
        }
        ClearUpcoming if count > 0 => {
            call!(
                env,
                p,
                "removeMediaItems",
                "(II)V",
                Int((index + 1).max(0)),
                Int(count as i32)
            );
        }
        Toggle | Play => {
            if matches!(cmd, Toggle)
                && state != IDLE
                && state != ENDED
                && call!(env, p, "getPlayWhenReady", "()Z").z()?
            {
                call!(env, p, "pause", "()V");
            } else {
                if state == ENDED {
                    call!(env, p, "seekTo", "(J)V", Long(0));
                }
                if state == IDLE {
                    call!(env, p, "prepare", "()V");
                }
                call!(env, p, "play", "()V");
            }
        }
        Seek(ms) if (index as usize) < count => {
            if state == IDLE {
                call!(env, p, "prepare", "()V");
            }
            call!(env, p, "seekTo", "(IJ)V", Int(index), Long(ms as i64));
        }
        Pause => {
            call!(env, p, "pause", "()V");
        }
        Next => {
            call!(env, p, "seekToNextMediaItem", "()V");
        }
        Previous => {
            call!(env, p, "seekToPrevious", "()V");
        }
        Shuffle(enabled) => {
            call!(env, p, "setShuffleModeEnabled", "(Z)V", Bool(enabled));
        }
        Repeat(mode) => {
            call!(env, p, "setRepeatMode", "(I)V", Int(mode.into()));
        }
        Volume(level) => {
            call!(env, p, "setVolume", "(F)V", Float(level));
        }
        _ => {}
    }
    Ok(())
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_runCommand<'a>(
    mut env: EnvUnowned<'a>,
    activity: JObject<'a>,
    player: JObject<'a>,
    name: JString<'a>,
    payload: JString<'a>,
    value: jlong,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let name = name.try_to_string(env)?;
        let payload = payload.try_to_string(env)?;
        if let Err(e) = Command::parse(&name, &payload, value as u64)
            .and_then(|cmd| run(env, &activity, &player, cmd))
        {
            media::emit(Event::PlaybackError(e.to_string()));
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SonaActivity_nativePlaybackSnapshot<'a>(
    mut env: EnvUnowned<'a>,
    _: JClass<'a>,
    p: JObject<'a>,
    dirty: jboolean,
    error: JString<'a>,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<_> {
        let state = call!(env, &p, "getPlaybackState", "()I").i()?;
        let mut snapshot = Snapshot {
            index: call!(env, &p, "getCurrentMediaItemIndex", "()I")
                .i()?
                .max(0) as usize,
            playing: call!(env, &p, "isPlaying", "()Z").z()?,
            wants_play: call!(env, &p, "getPlayWhenReady", "()Z").z()?,
            buffering: state == 2,
            ended: state == 4,
            has_next: call!(env, &p, "hasNextMediaItem", "()Z").z()?,
            position: call!(env, &p, "getCurrentPosition", "()J").j()?.max(0) as u64,
            sampled_at: Some(std::time::Instant::now()),
            duration: call!(env, &p, "getDuration", "()J").j()?.max(0) as u64,
            shuffle: call!(env, &p, "getShuffleModeEnabled", "()Z").z()?,
            repeat: call!(env, &p, "getRepeatMode", "()I").i()? as u8,
            error: if error.is_null() {
                None
            } else {
                Some(error.try_to_string(env)?)
            },
            ..Default::default()
        };
        if dirty {
            match queue(env, &p) {
                Ok(q) => snapshot.queue = q,
                Err(e) => {
                    media::emit(Event::PlaybackError(e.to_string()));
                    return Ok(false);
                }
            }
        }
        media::emit(Event::Playback {
            snapshot,
            queue_changed: dirty,
        });
        Ok(true)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

use crate::{autoplay, history, resume};
use std::{
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, mpsc},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Service {
    directory: PathBuf,
    tracks: Arc<Vec<Track>>,
    index: usize,
    attempt: i64,
    retry: Option<Instant>,
}

static SERVICE: Mutex<Option<Service>> = Mutex::new(None);
struct Checkpoint {
    root: PathBuf,
    tracks: Arc<Vec<Track>>,
    index: usize,
    position: u64,
    dirty: bool,
}

// Writes are ordered across service restarts. Never block Media3's looper on fsync.
static WRITER: LazyLock<mpsc::Sender<Checkpoint>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel::<Checkpoint>();
    std::thread::spawn(move || {
        while let Ok(c) = rx.recv() {
            resume::save(&c.root, &c.tracks, c.index, c.position, c.dirty);
        }
    });
    tx
});

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeRestore<'a>(
    mut env: EnvUnowned<'a>,
    _: JClass<'a>,
    player: JObject<'a>,
    directory: JString<'a>,
    legacy: JString<'a>,
    index: i32,
    position: i64,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let directory = PathBuf::from(directory.try_to_string(env)?);
        #[cfg(feature = "benchmark")]
        let directory = crate::benchmark::directory(directory);
        let mut saved = resume::restore(&directory);
        if saved.is_none() && !directory.join("queue.json").exists() {
            let legacy = legacy.try_to_string(env)?;
            if let Ok(tracks) = serde_json::from_str::<Vec<Track>>(&legacy)
                && (index as usize) < tracks.len()
            {
                saved = Some((tracks, index as usize, position.max(0) as u64));
            }
        }
        let (tracks, index, position) = saved.unwrap_or_default();
        let tracks = Arc::new(tracks);
        *SERVICE.lock().unwrap() = Some(Service {
            directory,
            tracks: tracks.clone(),
            index,
            attempt: fastrand::i64(..),
            retry: None,
        });
        if !tracks.is_empty() {
            match items(env, &tracks) {
                Ok(list) => {
                    call!(
                        env,
                        &player,
                        "setMediaItems",
                        "(Ljava/util/List;IJ)V",
                        Object(&list),
                        Int(index as i32),
                        Long(position as i64)
                    );
                }
                Err(error) => log::warn!("Restoring playback: {error:#}"),
            }
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeSample<'a>(
    mut env: EnvUnowned<'a>,
    _: JClass<'a>,
    p: JObject<'a>,
    dirty: bool,
    transition: bool,
    ended: bool,
    closing: bool,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<bool> {
        let index = call!(env, &p, "getCurrentMediaItemIndex", "()I")
            .i()?
            .max(0) as usize;
        let playing = call!(env, &p, "isPlaying", "()Z").z()?;
        let wants_play = call!(env, &p, "getPlayWhenReady", "()Z").z()?;
        let repeat = call!(env, &p, "getRepeatMode", "()I").i()? as u8;
        let position = if call!(env, &p, "getPlaybackState", "()I").i()? == 4 {
            0
        } else {
            call!(env, &p, "getCurrentPosition", "()J").j()?.max(0) as u64
        };
        let updated = if dirty {
            match queue(env, &p) {
                Ok(q) => Some(Arc::new(q)),
                Err(error) => {
                    log::warn!("Queue metadata: {error:#}");
                    return Ok(false);
                }
            }
        } else {
            None
        };
        let mut guard = SERVICE.lock().unwrap();
        let Some(s) = guard.as_mut() else {
            return Ok(false);
        };
        if let Some(tracks) = updated {
            s.tracks = tracks;
        }
        s.index = index;
        if transition {
            s.attempt = s.attempt.wrapping_add(1);
            s.retry = None;
        }
        let track = if closing {
            None
        } else {
            s.tracks.get(index).cloned()
        };
        history::listen(&s.directory, track, s.attempt, playing && !closing, ended);
        let _ = WRITER.send(Checkpoint {
            root: s.directory.clone(),
            tracks: s.tracks.clone(),
            index,
            position,
            dirty,
        });
        let extend = !closing
            && s.retry.is_none_or(|at| Instant::now() >= at)
            && autoplay::should_extend(s.tracks.len(), index, wants_play, repeat);
        if closing {
            *guard = None;
        }
        Ok(extend)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeEndlessEnabled(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
) -> bool {
    autoplay::enabled()
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeAutoplay<'a>(
    mut env: EnvUnowned<'a>,
    _: JClass<'a>,
) -> jni::sys::jobject {
    env.with_env(|env| -> jni::errors::Result<_> {
        let (tracks, index) = {
            let service = SERVICE.lock().unwrap();
            let Some(s) = service.as_ref() else {
                return Ok(std::ptr::null_mut());
            };
            (s.tracks.clone(), s.index)
        };
        let additions = autoplay::extend(&tracks, index);
        if additions.is_empty() {
            if let Some(s) = SERVICE.lock().unwrap().as_mut()
                && Arc::ptr_eq(&tracks, &s.tracks)
                && s.index == index
            {
                s.retry = Some(Instant::now() + Duration::from_secs(8));
            }
            return Ok(std::ptr::null_mut());
        }
        Ok(items(env, &additions).map_or(std::ptr::null_mut(), |list| list.into_raw()))
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

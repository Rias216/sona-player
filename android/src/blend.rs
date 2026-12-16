use jni::{
    EnvUnowned,
    objects::{JClass, JObject, JString, JValue},
};
use std::cell::RefCell;

#[derive(Default)]
struct Blend {
    pair: Option<(String, String)>,
    window: i64,
    handoff: Option<i64>,
    fade_back: Option<i64>,
    reset: bool,
}
thread_local! {
    static BLEND: RefCell<Blend> = RefCell::default();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SongBlend_nativeTransition<'a>(
    mut env: EnvUnowned<'a>,
    _: JClass<'a>,
    automatic: bool,
    id: JString<'a>,
    overlap: bool,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let id = id.try_to_string(env)?;
        BLEND.with_borrow_mut(|b| {
            if automatic
                && overlap
                && b.window > 0
                && b.pair.as_ref().is_some_and(|(_, next)| *next == id)
            {
                b.handoff = Some(0);
            } else {
                b.reset = true;
            }
        });
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SongBlend_nativeSeek(_: EnvUnowned<'_>, _: JClass<'_>) {
    BLEND.with_borrow_mut(|b| {
        if b.handoff.is_none() {
            b.reset = true;
        }
    });
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SongBlend_nativeStep<'a>(
    mut env: EnvUnowned<'a>,
    host: JObject<'a>,
    now: i64,
    position: i64,
    duration: i64,
    playing: bool,
    wants_play: bool,
    current: JString<'a>,
    next: JString<'a>,
    overlap: bool,
    ready: bool,
    preview_duration: i64,
    preview_position: i64,
    volume: f32,
) -> i32 {
    env.with_env(|env| -> jni::errors::Result<i32> {
        macro_rules! invoke {
            ($name:literal) => {
                env.call_method(&host, jni::jni_str!($name), jni::jni_sig!("()V"), &[])?
            };
        }
        macro_rules! levels {
            ($main:expr,$other:expr) => {
                env.call_method(
                    &host,
                    jni::jni_str!("levels"),
                    jni::jni_sig!("(FF)V"),
                    &[
                        JValue::Float(volume * ($main)),
                        JValue::Float(volume * ($other)),
                    ],
                )?
            };
        }
        let length = crate::audio::blend_time();
        let idle = if playing { 1000 } else { -1 };
        // Media3 can call nativeSeek synchronously. End each borrow before entering Java.
        let (reset, handoff, window) = BLEND.with_borrow(|b| (b.reset, b.handoff, b.window));
        if reset || !wants_play || length == 0 || (handoff.is_some() && !overlap) {
            BLEND.set(Blend::default());
            invoke!("discardPreview");
            return Ok(if reset { 0 } else { idle });
        }
        if let Some(since) = handoff {
            if since == 0 {
                BLEND.with_borrow_mut(|b| b.handoff = Some(now));
                levels!(0., 1.);
                invoke!("alignPlayback");
                return Ok(30);
            }
            let fade = BLEND.with_borrow_mut(|b| {
                if now - since >= 1500 || playing && position.abs_diff(preview_position) < 350 {
                    b.fade_back.get_or_insert(now);
                }
                b.fade_back
            });
            let Some(start) = fade else { return Ok(30) };
            let progress = ((now - start) as f32 / 90.).clamp(0., 1.);
            levels!(progress, 1. - progress);
            if progress < 1. {
                return Ok(20);
            }
            BLEND.set(Blend::default());
            invoke!("discardPreview");
            return Ok(0);
        }
        let length = length.min(duration / 3);
        let remaining = duration.saturating_sub(position);
        let current = current.try_to_string(env)?;
        let next = next.try_to_string(env)?;
        if !playing
            || length < 350
            || current.is_empty()
            || next.is_empty()
            || next == current
            || remaining > length + 5000
        {
            BLEND.set(Blend::default());
            invoke!("discardPreview");
            return Ok(if playing && length >= 350 && !next.is_empty() {
                (remaining - length - 5000).clamp(100, 1000) as i32
            } else {
                idle
            });
        }
        let pair = (current, next);
        if BLEND.with_borrow(|b| b.pair.as_ref() != Some(&pair)) {
            invoke!("discardPreview");
            BLEND.set(Blend {
                pair: Some(pair),
                ..Default::default()
            });
            invoke!("preparePreview");
            return Ok(100);
        }
        if ready && (350..=length.min(preview_duration / 3)).contains(&remaining) {
            invoke!("startPreview");
        }
        if !overlap {
            return Ok(100);
        }
        let window = if window > 0 {
            window
        } else {
            BLEND.with_borrow_mut(|b| {
                b.window = remaining.max(1);
                b.window
            })
        };
        let phase = crate::dsp::blend_smooth(1. - remaining as f32 / window as f32);
        levels!((1. - phase).sqrt(), phase.sqrt());
        Ok(30)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

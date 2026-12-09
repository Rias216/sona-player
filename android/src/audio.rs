use crate::{
    dsp::{EqProcessor, blend_smooth, track_gain_for},
    library::{MAX_SONG_BLEND_SECONDS, PlaybackPreferences},
};
use jni::{
    EnvUnowned,
    objects::{JByteBuffer, JClass, JString},
    sys::{jboolean, jfloat, jint},
};
use std::{
    collections::VecDeque,
    sync::{LazyLock, Mutex},
};

#[derive(Default)]
struct Audio {
    settings: PlaybackPreferences,
    revision: u64,
    loudness: VecDeque<(String, f32)>,
    streams: [Processor; 2],
}

#[derive(Default)]
struct Processor {
    sample_rate: i32,
    track: String,
    equalizer: EqProcessor,
    samples: Vec<f32>,
    gain: Option<f32>,
}

static AUDIO: LazyLock<Mutex<Audio>> = LazyLock::new(Mutex::default);

pub(crate) fn configure(settings: PlaybackPreferences) {
    let mut audio = AUDIO.lock().unwrap();
    if audio.settings.equalizer != settings.equalizer {
        audio.revision = audio.revision.wrapping_add(1);
    }
    audio.settings = settings;
}

pub(crate) fn resolved(id: &str, loudness: Option<f32>) {
    if let Some(loudness) = loudness.filter(|db| db.is_finite()) {
        let mut audio = AUDIO.lock().unwrap();
        audio.loudness.retain(|(track, _)| track != id);
        audio.loudness.push_front((id.to_owned(), loudness));
        audio.loudness.truncate(128);
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeAudioTrack<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    slot: jint,
    id: JString<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let track = id.try_to_string(env)?;
        if let Some(stream) = AUDIO.lock().unwrap().streams.get_mut(slot as usize) {
            stream.track = track;
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeAudioFlush(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    slot: jint,
) {
    if let Some(stream) = AUDIO.lock().unwrap().streams.get_mut(slot as usize) {
        stream.equalizer.reset();
        stream.gain = None;
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_PlaybackService_nativeAudioProcess<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    slot: jint,
    input: JByteBuffer<'local>,
    offset: jint,
    output: JByteBuffer<'local>,
    bytes: jint,
    hz: jint,
    channels: jint,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<jboolean> {
        let (Ok(offset), Ok(bytes), Ok(channels)) = (
            usize::try_from(offset),
            usize::try_from(bytes),
            usize::try_from(channels),
        ) else {
            return Ok(false);
        };
        if hz <= 0
            || !(1..=8).contains(&channels)
            || bytes % (channels * 2) != 0
            || offset.checked_add(bytes).is_none_or(|end| {
                env.get_direct_buffer_capacity(&input)
                    .map_or(true, |capacity| end > capacity)
            })
            || bytes > env.get_direct_buffer_capacity(&output)?
        {
            return Ok(false);
        }
        let input = env.get_direct_buffer_address(&input)?;
        let output = env.get_direct_buffer_address(&output)?;
        if input.is_null() || output.is_null() {
            return Ok(false);
        }
        let mut audio = AUDIO.lock().unwrap();
        let Audio {
            settings,
            revision,
            loudness,
            streams,
        } = &mut *audio;
        let Some(stream) = streams.get_mut(slot as usize) else {
            return Ok(false);
        };
        let loudness = loudness
            .iter()
            .find(|(id, _)| id == &stream.track)
            .map(|(_, db)| *db);
        let target = track_gain_for(
            loudness,
            settings.loudness_normalization,
            settings.loudness_target_lufs,
            settings.loudness_boost,
        ) as f32;
        let mut gain = stream.gain.unwrap_or(target);
        if stream.equalizer.version != *revision || stream.sample_rate != hz {
            let revision = *revision;
            stream.sample_rate = hz;
            stream
                .equalizer
                .update(&settings.equalizer, hz as f32, revision);
        }
        if !stream.equalizer.active && (gain - 1.).abs() < 0.0001 && target == 1. {
            stream.gain = Some(1.);
            return Ok(false);
        }
        // ExoPlayer owns both direct buffers throughout the synchronous render callback.
        // Read the complete input before writing output so the two buffers never alias in Rust.
        let mut samples = std::mem::take(&mut stream.samples);
        samples.clear();
        let source = unsafe { std::slice::from_raw_parts(input.add(offset), bytes) };
        let step = (80. / hz as f32).min(1.);
        for frame in source.chunks_exact(channels * 2) {
            gain += (target - gain) * step;
            samples.extend(frame.chunks_exact(2).map(|sample| {
                f32::from(i16::from_le_bytes([sample[0], sample[1]])) * (gain / 32768.)
            }));
        }
        stream.gain = Some(gain);
        stream.equalizer.process_slice(channels, &mut samples);
        let destination = unsafe { std::slice::from_raw_parts_mut(output, bytes) };
        for (sample, out) in samples.iter().zip(destination.chunks_exact_mut(2)) {
            let pcm = (*sample * 32768.).round() as i16;
            out.copy_from_slice(&pcm.to_le_bytes());
        }
        stream.samples = samples;
        Ok(true)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SongBlend_nativeBlendTime(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
) -> jint {
    if crate::autoplay::in_room() {
        return 0;
    }
    jint::from(
        AUDIO
            .lock()
            .unwrap()
            .settings
            .song_blend_seconds
            .min(MAX_SONG_BLEND_SECONDS),
    ) * 1000
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_SongBlend_nativeBlendPhase(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    progress: jfloat,
) -> jfloat {
    blend_smooth(progress)
}

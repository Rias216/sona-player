use crate::{media, waveform::WaveformMeasure};
use jni::{
    EnvUnowned,
    objects::{JByteBuffer, JClass},
    sys::{jboolean, jint, jlong},
};
use std::sync::{Arc, Mutex};

static MEASURE: Mutex<Option<(i64, WaveformMeasure)>> = Mutex::new(None);

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_WaveformSampler_nativeSamples<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    generation: jlong,
    buffer: JByteBuffer<'local>,
    offset: jint,
    length: jint,
    hz: jint,
    channels: jint,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let (Ok(offset), Ok(length), Ok(channels)) = (
            usize::try_from(offset),
            usize::try_from(length),
            usize::try_from(channels),
        ) else {
            return Ok(());
        };
        if !(1..=8).contains(&channels)
            || !(8_000..=192_000).contains(&hz)
            || length % (channels * 2) != 0
            || offset.checked_add(length).is_none_or(|end| {
                env.get_direct_buffer_capacity(&buffer)
                    .map_or(true, |capacity| end > capacity)
            })
        {
            return Ok(());
        }
        let data = env.get_direct_buffer_address(&buffer)?;
        if data.is_null() {
            return Ok(());
        }
        // MediaCodec owns the output buffer until Java releases it after this callback.
        let bytes = unsafe { std::slice::from_raw_parts(data.add(offset), length) };
        let sample = |left, right| f32::from(i16::from_le_bytes([left, right])) / 32768.;
        let mut measure = MEASURE.lock().unwrap();
        if measure.as_ref().is_none_or(|(id, _)| *id != generation) {
            *measure = Some((generation, WaveformMeasure::new(hz as u32)));
        }
        measure
            .as_mut()
            .unwrap()
            .1
            .add(bytes.chunks_exact(channels * 2).map(|frame| {
                let left = sample(frame[0], frame[1]);
                let right = if channels > 1 {
                    sample(frame[2], frame[3])
                } else {
                    left
                };
                (left, right)
            }));
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_WaveformSampler_nativeFinish(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    generation: jlong,
    complete: jboolean,
) {
    let mut state = MEASURE.lock().unwrap();
    let measure = state.take_if(|(id, _)| *id == generation);
    drop(state);
    let waveform = measure
        .filter(|_| complete)
        .and_then(|(_, data)| data.finish(20 * 60 * 1000).ok())
        .map(Arc::new);
    media::emit(media::Event::Waveform {
        request: generation as u64,
        waveform,
    });
}

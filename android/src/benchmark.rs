use gpui::{ElementId, android_benchmark};
use jni::{
    EnvUnowned,
    objects::{JClass, JFloatArray, JLongArray, JString},
    sys::{jint, jlong},
};
use std::{path::PathBuf, sync::Mutex};

const STATE_SIZE: usize = 15;
static SNAPSHOT: Mutex<[i64; STATE_SIZE]> = Mutex::new([0; STATE_SIZE]);

pub fn directory(files: PathBuf) -> PathBuf {
    let fixture = files.join("benchmark-fixture");
    if fixture.is_dir() { fixture } else { files }
}

pub fn configure(directory: &std::path::Path) {
    let options = std::fs::read_to_string(directory.join("graphics")).unwrap_or_default();
    let mut lines = options.lines();
    android_benchmark::set_graphics(android_benchmark::GraphicsOptions {
        backend: lines.next().map(str::to_owned),
        present_mode: lines.next().map(str::to_owned),
    });
}

pub fn java_hash(text: &str) -> i64 {
    i64::from(text.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    }))
}

pub fn observe(state: [i64; STATE_SIZE - 1]) {
    let mut snapshot = SNAPSHOT.lock().unwrap();
    if snapshot[0] == 0 || snapshot[1..] != state {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // Android's System.nanoTime and SurfaceFlinger use CLOCK_MONOTONIC.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        snapshot[0] = now.tv_sec as i64 * 1_000_000_000 + now.tv_nsec as i64;
        snapshot[1..].copy_from_slice(&state);
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_bench_SonaBenchmark_findTarget<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    name: JString<'local>,
    index: jlong,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let name = name.try_to_string(env)?;
        let id = if index < 0 {
            ElementId::from(gpui::SharedString::from(name))
        } else {
            ElementId::NamedInteger(name.into(), index as u64)
        };
        android_benchmark::request_target(id);
        crate::media::emit(crate::media::Event::BenchmarkRefresh);
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_bench_SonaBenchmark_readTarget<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    output: JFloatArray<'local>,
) -> jint {
    env.with_env(|env| -> jni::errors::Result<_> {
        let Some(target) = android_benchmark::target() else {
            return Ok(0);
        };
        let Some(bounds) = target else {
            return Ok(-1);
        };
        output.set_region(
            env,
            0,
            &[
                bounds.origin.x.into(),
                bounds.origin.y.into(),
                bounds.size.width.into(),
                bounds.size.height.into(),
            ],
        )?;
        Ok(1)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_sona_player_bench_SonaBenchmark_readState<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    output: JLongArray<'local>,
) {
    let snapshot = *SNAPSHOT.lock().unwrap();
    env.with_env(|env| output.set_region(env, 0, &snapshot))
        .resolve::<jni::errors::LogErrorAndDefault>();
}

#![cfg(target_os = "android")]

#[path = "../../src/mixes/audience.rs"]
#[allow(dead_code)]
mod audience;
mod audio;
mod autoplay;
#[cfg(feature = "benchmark")]
mod benchmark;
#[path = "../../src/social/sync.rs"]
#[allow(dead_code)]
mod device_sync;
#[path = "../../src/playback/dsp.rs"]
#[allow(dead_code)]
mod dsp;
#[path = "../../src/social/profile.rs"]
#[allow(dead_code)]
mod friend_profile;
mod history;
#[path = "../../src/playback/lyrics_data.rs"]
#[allow(dead_code)]
mod lyrics_data;
mod media;
#[path = "../../src/mixes/metadata.rs"]
#[allow(dead_code)]
mod mix_metadata;
#[path = "../../src/mixes/ranking.rs"]
#[allow(dead_code)]
mod ranking;
mod social;
#[path = "../../src/social/transport.rs"]
#[allow(dead_code)]
mod transport;
mod ui;
#[path = "../../src/playback/waveform.rs"]
mod waveform;
mod waveform_sampler;

#[allow(dead_code)]
mod catalog {
    include!("../../src/library/catalog.rs");

    #[derive(Clone, Serialize, Deserialize)]
    pub(crate) struct HomeRelease {
        pub id: String,
        pub title: String,
        pub artist: String,
        pub cover: String,
        pub single: bool,
    }

    impl Catalog {
        pub(crate) fn new_releases(&self) -> Result<Vec<HomeRelease>> {
            let response =
                self.post_innertube("browse", json!({"browseId": "FEmusic_new_releases_albums"}))?;
            let mut albums = Vec::new();
            walk_album_hits(&response["contents"], &mut HashSet::new(), &mut albums);
            let mut counts = [0; 2];
            let mut releases = Vec::new();
            for hit in albums {
                let single = hit.release.subtitle.starts_with("Single");
                let count = &mut counts[usize::from(single)];
                if *count >= 10 || hit.release.thumbnail.is_empty() {
                    continue;
                }
                *count += 1;
                releases.push(HomeRelease {
                    id: hit.release.browse_id,
                    title: hit.release.title,
                    artist: hit.artist,
                    cover: hit.release.thumbnail,
                    single,
                });
            }
            ensure!(!releases.is_empty(), "No new releases available");
            Ok(releases)
        }
    }
}
#[path = "../../src/library/downloads.rs"]
#[rustfmt::skip]
mod downloads;
#[path = "../../src/core/network.rs"]
#[rustfmt::skip]
#[allow(dead_code, unexpected_cfgs, deprecated)]
mod network;
#[path = "../../src/library/playlist_import.rs"]
#[rustfmt::skip]
mod playlist_import;
#[path = "../../src/playback/stream.rs"]
#[rustfmt::skip]
#[allow(dead_code)]
mod stream;

mod core {
    pub(crate) use super::network;
}

mod library;

mod playback {
    pub(crate) use super::stream;
    pub(crate) use super::waveform;
}

use gpui::{WindowOptions, prelude::*};
use gpui_mobile::android::{host, jni as android_jni};
use jni::{
    EnvUnowned,
    objects::{JClass, JFloatArray, JObject, JString},
    sys::{JNI_FALSE, JNI_TRUE, jboolean, jfloat, jint},
};
use ndk::native_window::NativeWindow;
use std::{path::PathBuf, sync::Once};

// GPUI Mobile links NativeActivity glue in addition to the SurfaceView host.
// Android's dynamic loader needs to resolve this entry point even in host mode.
#[unsafe(no_mangle)]
fn android_main(_: android_activity::AndroidApp) {
    log::error!("Sona must be launched through GpuiInputActivity");
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_gpui_mobile_GpuiInputActivity_nativeStart<'local>(
    mut env: EnvUnowned<'local>,
    activity: JObject<'local>,
    files_directory: JString<'local>,
) {
    static START: Once = Once::new();

    env.with_env(|env| -> jni::errors::Result<()> {
        let directory = PathBuf::from(files_directory.try_to_string(env)?);
        #[cfg(feature = "benchmark")]
        let directory = benchmark::directory(directory);
        if let Err(error) = android_jni::set_host_activity(env, &activity) {
            log::error!("Could not attach the Android Activity: {error}");
            return Ok(());
        }
        START.call_once(|| {
            #[cfg(feature = "benchmark")]
            benchmark::configure(&directory);
            host::set_pipeline_cache_directory(directory.join("gpu-cache"));
            android_logger::init_once(
                android_logger::Config::default()
                    .with_max_level(log::LevelFilter::Info)
                    .with_tag("Sona"),
            );
            android_jni::install_panic_hook();
            host::start_with_assets(ui::Assets, move |cx| {
                if let Err(error) = cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| ui::Sona::new(Some(directory), cx))
                }) {
                    log::error!("Could not open Sona: {error:#}");
                }
            });
        });
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_gpui_mobile_GpuiInputActivity_nativeSurface<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    surface: JObject<'local>,
    scale: jfloat,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        // The Java callback supplies a live Surface. NativeWindow acquires its own reference.
        if let Some(window) =
            unsafe { NativeWindow::from_surface(env.get_raw().cast(), surface.as_raw().cast()) }
        {
            host::surface_created(window, scale);
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_gpui_mobile_GpuiInputActivity_nativeSurfaceDestroyed(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
) {
    host::surface_destroyed();
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_gpui_mobile_GpuiInputActivity_nativeSetResumed(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    resumed: jboolean,
) {
    if resumed == JNI_TRUE {
        host::resumed();
    } else {
        host::paused();
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_gpui_mobile_GpuiInputActivity_nativeRefreshRate(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    refresh_hz: jfloat,
) {
    host::set_refresh_rate_hz(refresh_hz);
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_gpui_mobile_GpuiInputActivity_nativeImeHeight(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    height: jfloat,
) {
    gpui_mobile::set_keyboard_height(height);
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_gpui_mobile_GpuiInputActivity_nativeTouch<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    action: jint,
    index: jint,
    count: jint,
    points: JFloatArray<'local>,
    age_ns: jni::sys::jlong,
    has_prediction: jboolean,
    pred_x: jfloat,
    pred_y: jfloat,
) -> jboolean {
    const MAX_POINTERS: usize = 32;
    env.with_env(|env| -> jni::errors::Result<_> {
        if count <= 0 || count as usize > MAX_POINTERS {
            return Ok(JNI_FALSE);
        }
        let count = count as usize;
        let mut packed = [0.; MAX_POINTERS * 3];
        points.get_region(env, 0, &mut packed[..count * 3])?;
        let mut pointers = [host::Pointer {
            id: 0,
            x: 0.,
            y: 0.,
        }; MAX_POINTERS];
        for (pointer, point) in pointers.iter_mut().zip(packed.chunks_exact(3)).take(count) {
            *pointer = host::Pointer {
                id: point[0] as i32,
                x: point[1],
                y: point[2],
            };
        }
        let age_ns = age_ns.max(0) as u64;
        let predicted = (has_prediction == JNI_TRUE && pred_x.is_finite() && pred_y.is_finite())
            .then_some((pred_x, pred_y));
        Ok(jboolean::from(host::motion_event_timed(
            action as u32,
            index as usize,
            &pointers[..count],
            age_ns,
            predicted,
        )))
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_gpui_mobile_GpuiInputActivity_nativeKey(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    code: jint,
    action: jint,
    meta_state: jint,
) {
    host::key(code, action, meta_state);
}

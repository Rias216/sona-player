use super::{asset_info, data_dir, data_dir_info, push, tls_info};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{env, path::PathBuf};

unsafe extern "C" {
    fn sona_macos_supported() -> bool;
    fn sona_metal_available() -> bool;
}

pub(super) fn collect(_installer_check: bool) -> Value {
    let mut checks = Vec::new();
    let mut ok = true;
    let supported = unsafe { sona_macos_supported() };
    let metal = unsafe { sona_metal_available() };
    let aac = crate::playback::engine::check_aac_decoder();
    let audio = crate::playback::engine::check_audio_output();
    let (data_ok, data_detail) = data_dir_info();
    let (tls_ok, tls_detail) = tls_info();
    let (assets_ok, assets_detail) = asset_info();

    for (name, passed, waiver, detail) in [
        (
            "macos_version",
            supported,
            None,
            "Requires macOS 13 or later".into(),
        ),
        (
            "metal",
            metal,
            Some("SONA_COMPAT_ALLOW_NO_GPU"),
            if metal {
                "Metal device available"
            } else {
                "No Metal device available"
            }
            .into(),
        ),
        (
            "audio_toolbox",
            aac.is_ok(),
            None,
            aac.err().map_or_else(
                || "Native AAC decoder produced PCM".into(),
                |e| format!("{e:#}"),
            ),
        ),
        (
            "audio_endpoint",
            audio.is_ok(),
            Some("SONA_COMPAT_ALLOW_NO_AUDIO"),
            audio.err().map_or_else(
                || "Default Core Audio output available".into(),
                |e| format!("{e:#}"),
            ),
        ),
        ("data_directory", data_ok, None, data_detail),
        ("tls", tls_ok, None, tls_detail),
        ("bundled_assets", assets_ok, None, assets_detail),
    ] {
        let status = if passed {
            "pass"
        } else if waiver.is_some_and(|var| env::var_os(var).is_some()) {
            "warn"
        } else {
            "fail"
        };
        push(&mut checks, &mut ok, name, status, detail);
    }

    json!({
        "ok": ok,
        "application": {
            "name": "Sona",
            "version": env!("CARGO_PKG_VERSION"),
            "architecture": env::consts::ARCH,
            "executable": env::current_exe().ok(),
        },
        "gpu": { "available": metal },
        "data_dir": { "path": data_dir().ok(), "writable": data_ok },
        "checks": checks,
    })
}

pub(super) fn default_data_dir() -> Result<PathBuf> {
    let home = env::home_dir().context("macOS home directory is missing")?;
    Ok(home.join("Library/Application Support/Sona"))
}

pub fn emit_console(text: &str) {
    println!("{text}");
}

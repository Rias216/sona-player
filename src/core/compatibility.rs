//! Headless environment diagnostics used by release smoke tests.
//!
//! Run `sona --compat-check` on a clean machine.  The command never opens
//! a window and writes a JSON report next to the application data (or to the
//! path in `SONA_COMPAT_REPORT`).  Exit code 0 means every required check
//! passed.  `SONA_COMPAT_ALLOW_NO_GPU=1` and `SONA_COMPAT_ALLOW_NO_AUDIO=1`
//! downgrade those checks to warnings for headless CI runners.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{env, fs, io::Write, path::PathBuf, sync::Arc};

#[cfg(target_os = "macos")]
#[path = "compatibility/macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "compatibility/windows.rs"]
mod platform;
pub use platform::emit_console;

pub fn run() -> i32 {
    run_check(report_path(), false)
}

/// Setup requires graphics and media support, but permits installation before
/// an audio endpoint is connected. Environment test waivers do not apply.
#[cfg(target_os = "windows")]
pub fn run_installer(path: PathBuf) -> i32 {
    run_check(Some(path), true)
}

fn run_check(path: Option<PathBuf>, installer_check: bool) -> i32 {
    let report = platform::collect(installer_check);
    let text = serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into());

    if let Some(path) = path {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(error) = fs::write(&path, &text) {
            eprintln!("could not write {}: {error}", path.display());
            return 1;
        }
    }
    emit_console(&text);

    if report["ok"].as_bool().unwrap_or(false) {
        0
    } else {
        1
    }
}

fn push(checks: &mut Vec<Value>, ok: &mut bool, name: &str, status: &str, detail: String) {
    if status == "fail" {
        *ok = false;
    }
    checks.push(json!({"name": name, "status": status, "detail": detail}));
}

fn data_dir_info() -> (bool, String) {
    let dir = match data_dir() {
        Ok(dir) => dir,
        Err(error) => return (false, error.to_string()),
    };
    let probe = dir.join(format!(".compat-write-test-{}", std::process::id()));
    let result = fs::create_dir_all(&dir)
        .and_then(|()| fs::write(&probe, b"ok"))
        .and_then(|()| fs::remove_file(&probe));
    match result {
        Ok(()) => (true, format!("writable: {}", dir.display())),
        Err(error) => (false, format!("{} is not writable: {error}", dir.display())),
    }
}

fn tls_info() -> (bool, String) {
    // Validate the ring provider and root store without doing network I/O.
    let result = (|| -> Result<()> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let _ = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .context("TLS protocol versions")?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(())
    })();
    match result {
        Ok(()) => (
            true,
            format!(
                "rustls/ring initialized with {} bundled roots",
                webpki_roots::TLS_SERVER_ROOTS.len()
            ),
        ),
        Err(error) => (false, format!("TLS initialization failed: {error:#}")),
    }
}

fn asset_info() -> (bool, String) {
    use crate::ui::artwork::EmbeddedAssets;
    use crate::ui::fonts::{EMBEDDED_FONT_COUNT, embedded};
    use gpui::AssetSource;
    let logo = EmbeddedAssets.load("logo.svg").ok().flatten();
    let icon = crate::ui::icons::svg_bytes("icons/play.svg");
    let fonts = embedded();
    let fonts_ok = fonts.len() == EMBEDDED_FONT_COUNT
        && fonts
            .iter()
            .all(|bytes| bytes.starts_with(b"\0\x01\0\0") || bytes.starts_with(b"OTTO"));
    let json_ok = [
        include_bytes!("../../assets/night-drive.json").as_slice(),
        include_bytes!("../../assets/home-tracks.json").as_slice(),
    ]
    .iter()
    .all(|bytes| serde_json::from_slice::<Value>(bytes).is_ok());
    let ok = logo.as_ref().is_some_and(|bytes| !bytes.is_empty())
        && icon.is_some()
        && fonts_ok
        && json_ok;
    (
        ok,
        format!(
            "logo.svg={} bytes; icons={}; fonts={} valid={fonts_ok}; seed JSON valid={json_ok}",
            logo.map_or(0, |bytes| bytes.len()),
            if icon.is_some() {
                "embedded"
            } else {
                "missing"
            },
            fonts.len()
        ),
    )
}

pub fn data_dir() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("SONA_DATA_DIR") {
        return Ok(PathBuf::from(dir));
    }
    platform::default_data_dir()
}

fn report_path() -> Option<PathBuf> {
    if let Some(path) = env::var_os("SONA_COMPAT_REPORT") {
        return Some(PathBuf::from(path));
    }
    data_dir().ok().map(|dir| dir.join("compat-report.json"))
}

pub fn log_path() -> Option<PathBuf> {
    if let Ok(dir) = data_dir() {
        return Some(dir.join("logs").join("sona.log"));
    }
    Some(env::temp_dir().join("sona.log"))
}

pub fn append_log(text: &str) {
    let Some(path) = log_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(text.as_bytes());
        if !text.ends_with('\n') {
            let _ = file.write_all(b"\n");
        }
    }
}

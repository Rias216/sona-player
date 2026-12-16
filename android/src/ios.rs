//! UIKit owns the main run loop. Audio, queue state and I/O live off that loop.
use crate::{
    commands::Command,
    library::PlaybackPreferences,
    media::{self, Event},
    network::NetClient,
    playback::player::{self, Message},
    ui,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::{Application, WindowOptions, prelude::*};
use gpui_mobile::ios::ffi;
use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char, c_void},
    path::PathBuf,
    sync::{OnceLock, mpsc::Sender},
};

#[path = "ios_queue.rs"]
mod queue;

thread_local! {
    static APP: RefCell<Option<gpui::ApplicationHandle>> = const { RefCell::new(None) };
}
static PLAYER: OnceLock<Sender<Message>> = OnceLock::new();
static EVENTS: OnceLock<async_channel::Sender<player::Event>> = OnceLock::new();

unsafe extern "C" {
    fn sona_store_identity(account: *const c_char, secret: *const u8) -> i32;
    fn sona_read_identity(account: *const c_char, secret: *mut u8) -> i32;
    fn sona_copy(text: *const c_char);
    fn sona_paste() -> *mut c_char;
    fn sona_scan() -> bool;
    fn sona_pick(purpose: i32, request: u64) -> bool;
    fn sona_share(link: *const c_char) -> bool;
    fn sona_feedback(kind: i32);
    fn sona_back_enabled(enabled: bool);
    fn sona_ready();
    fn sona_page(name: *const c_char);
    fn sona_activate() -> bool;
    fn sona_now_playing(metadata: *const c_char, position: f64, duration: f64, playing: bool);
}

// Called once by the first UIWindowScene. The directory is borrowed only for this call.
#[unsafe(no_mangle)]
unsafe extern "C" fn sona_start(path: *const c_char) -> *mut c_void {
    let directory = PathBuf::from(unsafe { CStr::from_ptr(path) }.to_string_lossy().as_ref());
    if media::DIRECTORY.set(directory.clone()).is_err() {
        return ffi::gpui_ios_get_window();
    }
    let Ok(net) = NetClient::shared() else {
        return std::ptr::null_mut();
    };
    let (events, rx) = async_channel::unbounded();
    let (tx, _) = player::start(events.clone(), net, Some(directory.clone()));
    let _ = EVENTS.set(events);
    let _ = PLAYER.set(tx.clone());
    let root = directory.clone();
    std::thread::Builder::new()
        .name("sona-queue".into())
        .spawn(move || queue::run(root, tx, rx))
        .expect("start queue");

    let app = ffi::gpui_ios_initialize();
    ffi::gpui_ios_set_embedded();
    let application = Application::with_platform(gpui_mobile::ios::current_platform(false))
        .with_assets(ui::Assets)
        .run_embedded(move |cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| ui::Sona::new(Some(directory), cx))
            })
            .expect("open Sona");
            cx.activate(true);
        });
    APP.with(|slot| *slot.borrow_mut() = Some(application));
    ffi::gpui_ios_did_finish_launching(app);
    ffi::gpui_ios_get_window()
}

pub(crate) fn configure(settings: PlaybackPreferences) {
    if let Some(tx) = PLAYER.get() {
        let _ = tx.send(Message::Equalizer(settings.equalizer));
        let _ = tx.send(Message::SongBlend(settings.song_blend_seconds));
        let _ = tx.send(Message::Loudness {
            enabled: settings.loudness_normalization,
            target_lufs: settings.loudness_target_lufs,
            boost_quiet: settings.loudness_boost,
        });
    }
}

pub(crate) fn keep_playback_controller(active: bool) {
    if let Some(tx) = PLAYER.get() {
        let _ = tx.send(Message::SetRoomActive(active));
    }
}

pub(crate) fn command(name: &str, payload: &str, value: u64) -> Result<()> {
    let cmd = Command::parse(name, payload, value)?;
    EVENTS
        .get()
        .context("Player unavailable")?
        .try_send(player::Event::Command(cmd))
        .map_err(|_| anyhow::anyhow!("Playback stopped"))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn sona_remote(name: *const c_char, value: u64) -> bool {
    unsafe { CStr::from_ptr(name) }
        .to_str()
        .is_ok_and(|s| command(s, "", value).is_ok())
}

pub(crate) fn protected_identity(value: &str, encrypt: bool) -> Result<String> {
    let mut secret = [0; 32];
    if encrypt {
        ensure!(
            STANDARD.decode_slice(value, &mut secret)? == 32,
            "Invalid identity"
        );
        let digest = ring::digest::digest(&ring::digest::SHA256, &secret);
        let id = format!("ios-{}", STANDARD.encode(digest));
        let account = CString::new(id.as_str())?;
        let status = unsafe { sona_store_identity(account.as_ptr(), secret.as_ptr()) };
        secret.fill(0);
        // The account is content-addressed. A previously linked key may already exist.
        ensure!(
            status == 0 || status == -25299,
            "Keychain write failed ({status})"
        );
        Ok(id)
    } else {
        ensure!(value.starts_with("ios-"), "Unknown identity");
        let account = CString::new(value)?;
        let status = unsafe { sona_read_identity(account.as_ptr(), secret.as_mut_ptr()) };
        ensure!(status == 0, "Keychain read failed ({status})");
        let payload = STANDARD.encode(secret);
        secret.fill(0);
        Ok(payload)
    }
}

pub(crate) fn copy_code(text: &str) -> bool {
    CString::new(text).is_ok_and(|s| {
        unsafe { sona_copy(s.as_ptr()) };
        true
    })
}
pub(crate) fn read_code() -> Result<String> {
    let ptr = unsafe { sona_paste() };
    ensure!(!ptr.is_null(), "Empty clipboard");
    let text = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    unsafe { libc::free(ptr.cast()) };
    Ok(text)
}
pub(crate) fn open_device_scanner() -> Result<()> {
    ensure!(unsafe { sona_scan() }, "Camera unavailable");
    Ok(())
}
pub(crate) fn pick_image(purpose: i32, request: u64) -> Result<()> {
    ensure!(
        unsafe { sona_pick(purpose, request) },
        "Photo picker unavailable"
    );
    Ok(())
}
pub(crate) fn share(id: &str) -> Result<()> {
    let url = CString::new(media::share_url(id).as_str())?;
    ensure!(unsafe { sona_share(url.as_ptr()) }, "Sharing unavailable");
    Ok(())
}
pub(crate) fn back_enabled(enabled: bool) {
    unsafe { sona_back_enabled(enabled) }
}
pub(crate) fn haptic(kind: i32) {
    unsafe { sona_feedback(kind) }
}
pub(crate) fn complete_launch(_: bool) {
    unsafe { sona_ready() }
}
pub(crate) fn page(label: &str) {
    if let Ok(name) = CString::new(label) {
        unsafe { sona_page(name.as_ptr()) };
    }
}
pub(crate) fn chrome_color(color: u32) {
    use gpui_mobile::StatusBarContentStyle::{Dark, Light};
    let brightness = ((color >> 16) & 255) * 299 + ((color >> 8) & 255) * 587 + (color & 255) * 114;
    gpui_mobile::ios::set_status_bar_style(if brightness < 150000 { Light } else { Dark });
}

#[unsafe(no_mangle)]
extern "C" fn sona_back() {
    media::emit(Event::Back);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn sona_link(value: *const c_char, qr: bool) {
    let text = unsafe { CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned();
    media::emit(if !qr {
        Event::SharedLink(text)
    } else if text.is_empty() {
        Event::QrScanFailed("Camera unavailable. Paste a device code instead.".into())
    } else {
        Event::QrScanned(text)
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn sona_image(purpose: i32, request: u64, data: *const u8, size: usize) {
    // PHPicker owns the JPEG until this callback returns.
    let bytes = if data.is_null() || size > 16 * 1024 * 1024 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(data, size) }.to_vec()
    };
    media::emit(Event::ImagePicked {
        purpose,
        request,
        bytes,
    });
}

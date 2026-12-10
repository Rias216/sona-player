#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
compile_error!("Sona desktop supports Windows and macOS");

mod core;
#[path = "social/sync.rs"]
mod device_sync;
mod library;
mod mixes;
mod playback;
mod social;
#[path = "social/transport.rs"]
mod transport;
mod ui;

fn main() {
    core::launch();
}

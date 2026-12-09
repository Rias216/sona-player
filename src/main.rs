#![windows_subsystem = "windows"]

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

#[cfg(target_vendor = "apple")]
#[path = "audio/macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "audio/windows.rs"]
mod platform;

pub use platform::{Audio, AudioThread, WarmPlayer};

#[derive(Clone)]
pub enum AudioEvent {
    Opened,
    StateChanged,
    Seeked,
    Ended,
    Failed(String),
}

pub enum PlaybackState {
    Opening,
    Buffering,
    Paused,
    Playing,
}

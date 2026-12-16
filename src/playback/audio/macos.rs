use super::{AudioEvent, PlaybackState};
use crate::playback::player::Message;
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::NonNull,
    sync::mpsc::Sender,
};
use url::Url;

unsafe extern "C" {
    fn sona_player_new() -> *mut c_void;
    fn sona_player_close(player: *mut c_void);
    fn sona_player_open(
        player: *mut c_void,
        url: *const c_char,
        autoplay: bool,
        volume: f64,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, i32, *const c_char),
        release: unsafe extern "C" fn(*mut c_void),
    ) -> bool;
    fn sona_player_play(player: *mut c_void, playing: bool);
    fn sona_player_volume(player: *mut c_void, volume: f64);
    fn sona_player_state(player: *mut c_void) -> i32;
    fn sona_player_time(player: *mut c_void, duration: bool) -> f64;
    fn sona_player_seek(player: *mut c_void, seconds: f64);
}

struct Observer {
    tx: Sender<Message>,
    generation: u64,
}

unsafe extern "C" fn audio_event(context: *mut c_void, event: i32, error: *const c_char) {
    let observer = unsafe { &*context.cast::<Observer>() };
    let event = match event {
        0 => AudioEvent::Opened,
        1 => AudioEvent::StateChanged,
        2 => AudioEvent::Seeked,
        3 => AudioEvent::Ended,
        4 => AudioEvent::Failed(if error.is_null() {
            "AVPlayer could not play the audio stream".into()
        } else {
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        }),
        _ => return,
    };
    let _ = observer.tx.send(Message::Audio(observer.generation, event));
}

unsafe extern "C" fn release_observer(context: *mut c_void) {
    drop(unsafe { Box::from_raw(context.cast::<Observer>()) });
}

pub struct AudioThread;

impl AudioThread {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }
}

pub struct WarmPlayer(NonNull<c_void>);

// AVPlayer accepts calls on background threads. Sona transfers sole ownership
// of the player to the disposal thread, and observation only sends messages.
unsafe impl Send for WarmPlayer {}

impl WarmPlayer {
    pub fn new() -> Result<Self> {
        Ok(Self(
            NonNull::new(unsafe { sona_player_new() }).context("Creating AVPlayer")?,
        ))
    }
}

impl Drop for WarmPlayer {
    fn drop(&mut self) {
        unsafe { sona_player_close(self.0.as_ptr()) };
    }
}

pub struct Audio(WarmPlayer);

impl Audio {
    pub fn open(
        warm: Option<WarmPlayer>,
        url: &Url,
        generation: u64,
        tx: &Sender<Message>,
        autoplay: bool,
        volume: f64,
    ) -> Result<Self> {
        let player = match warm {
            Some(player) => player,
            None => WarmPlayer::new()?,
        };
        let url = CString::new(url.as_str())?;
        let observer = Box::new(Observer {
            tx: tx.clone(),
            generation,
        });
        ensure!(
            unsafe {
                sona_player_open(
                    player.0.as_ptr(),
                    url.as_ptr(),
                    autoplay,
                    volume,
                    Box::into_raw(observer).cast(),
                    audio_event,
                    release_observer,
                )
            },
            "Opening the AVPlayer stream failed"
        );
        Ok(Self(player))
    }

    fn player(&self) -> *mut c_void {
        self.0.0.as_ptr()
    }

    pub fn play(&self) -> Result<()> {
        unsafe { sona_player_play(self.player(), true) };
        Ok(())
    }

    pub fn pause(&self) -> Result<()> {
        unsafe { sona_player_play(self.player(), false) };
        Ok(())
    }

    pub fn set_volume(&self, volume: f64) -> Result<()> {
        unsafe { sona_player_volume(self.player(), volume) };
        Ok(())
    }

    pub fn position(&self) -> Result<f64> {
        Ok(self.time(false))
    }

    pub fn duration(&self) -> Result<f64> {
        Ok(self.time(true))
    }

    fn time(&self, duration: bool) -> f64 {
        let seconds = unsafe { sona_player_time(self.player(), duration) };
        if seconds.is_finite() {
            seconds.max(0.)
        } else {
            0.
        }
    }

    pub fn state(&self) -> Result<PlaybackState> {
        Ok(match unsafe { sona_player_state(self.player()) } {
            1 => PlaybackState::Paused,
            2 => PlaybackState::Buffering,
            3 => PlaybackState::Playing,
            _ => PlaybackState::Opening,
        })
    }

    pub fn seek(&self, seconds: f64) -> Result<()> {
        unsafe { sona_player_seek(self.player(), seconds) };
        Ok(())
    }
}

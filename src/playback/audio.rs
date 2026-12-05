use crate::playback::player::Message;
use anyhow::Result;
use std::sync::mpsc::Sender;
use url::Url;
use windows::{
    Foundation::{TimeSpan, TypedEventHandler, Uri},
    Media::{
        Core::MediaSource,
        Playback::{MediaPlaybackSession, MediaPlayer, MediaPlayerFailedEventArgs},
    },
    core::{HSTRING, IInspectable, RuntimeType},
};

#[derive(Clone)]
pub enum AudioEvent {
    Opened,
    StateChanged,
    Seeked,
    Ended,
    Failed(String),
}

fn notify<T: RuntimeType + 'static>(
    tx: &Sender<Message>,
    generation: u64,
    event: AudioEvent,
) -> TypedEventHandler<T, IInspectable> {
    let tx = tx.clone();
    TypedEventHandler::new(move |_, _| {
        let _ = tx.send(Message::Audio(generation, event.clone()));
        Ok(())
    })
}

/// Pre-allocated WinRT `MediaPlayer` shell created while network I/O is in flight.
pub struct WarmPlayer {
    inner: Option<(MediaPlayer, MediaPlaybackSession)>,
}

impl WarmPlayer {
    pub fn new() -> Result<Self> {
        let player = MediaPlayer::new()?;
        let session = player.PlaybackSession()?;
        Ok(Self {
            inner: Some((player, session)),
        })
    }

    fn into_parts(mut self) -> (MediaPlayer, MediaPlaybackSession) {
        self.inner.take().expect("WarmPlayer already consumed")
    }
}

impl Drop for WarmPlayer {
    fn drop(&mut self) {
        if let Some((player, _)) = self.inner.take() {
            let _ = player.Close();
        }
    }
}

pub struct Audio {
    pub player: MediaPlayer,
    pub session: MediaPlaybackSession,
}

impl Audio {
    /// Open `url` on an optional pre-allocated `WarmPlayer` shell.
    pub fn open(
        warm: Option<WarmPlayer>,
        url: &Url,
        generation: u64,
        tx: &Sender<Message>,
        autoplay: bool,
        volume: f64,
    ) -> Result<Self> {
        profile_scope!("open");
        let (player, session) = match warm {
            Some(w) => w.into_parts(),
            None => WarmPlayer::new()?.into_parts(),
        };
        let audio = Self { player, session };
        audio.player.SetAutoPlay(autoplay)?;
        audio.player.SetVolume(volume)?;
        audio
            .player
            .MediaOpened(&notify(tx, generation, AudioEvent::Opened))?;
        audio
            .player
            .MediaEnded(&notify(tx, generation, AudioEvent::Ended))?;
        audio
            .session
            .PlaybackStateChanged(&notify(tx, generation, AudioEvent::StateChanged))?;
        audio
            .session
            .SeekCompleted(&notify(tx, generation, AudioEvent::Seeked))?;
        let tx = tx.clone();
        audio.player.MediaFailed(
            &TypedEventHandler::<MediaPlayer, MediaPlayerFailedEventArgs>::new(move |_, args| {
                let reason = args
                    .as_ref()
                    .map(|a| {
                        let message = a.ErrorMessage().unwrap_or_default();
                        let code = a.ExtendedErrorCode().unwrap_or_default();
                        format!("Windows audio error {code:?} {message}")
                            .trim()
                            .to_owned()
                    })
                    .unwrap_or_else(|| "Windows could not open the audio stream".into());
                let _ = tx.send(Message::Audio(generation, AudioEvent::Failed(reason)));
                Ok(())
            }),
        )?;
        let uri = Uri::CreateUri(&HSTRING::from(url.as_str()))?;
        audio.player.SetSource(&MediaSource::CreateFromUri(&uri)?)?;
        Ok(audio)
    }

    pub fn position(&self) -> Result<f64> {
        Ok(self.session.Position()?.Duration as f64 / 10_000_000.)
    }

    pub fn duration(&self) -> Result<f64> {
        Ok(self.session.NaturalDuration()?.Duration as f64 / 10_000_000.)
    }

    pub fn seek(&self, seconds: f64) -> Result<()> {
        Ok(self.session.SetPosition(TimeSpan {
            Duration: (seconds * 10_000_000.) as i64,
        })?)
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.player.Close();
    }
}

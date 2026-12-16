use crate::catalog::Track;
use anyhow::{Result, bail, ensure};

pub(crate) enum Command {
    Snapshot,
    Replace(Vec<Track>, usize, Option<u64>, bool),
    Append(Vec<Track>, bool),
    Jump(usize),
    Remove(usize),
    Move(usize, usize),
    ClearUpcoming,
    Toggle,
    Seek(u64),
    Play,
    Pause,
    Next,
    Previous,
    Shuffle(bool),
    Repeat(u8),
    Volume(f32),
}

impl Command {
    pub fn parse(name: &str, payload: &str, value: u64) -> Result<Self> {
        let tracks = || serde_json::from_str::<Vec<Track>>(payload);
        let index = usize::try_from(value)?;
        Ok(match name {
            "snapshot" => Self::Snapshot,
            "replace" => {
                let items = tracks()?;
                ensure!(index < items.len(), "Invalid queue index");
                Self::Replace(items, index, None, true)
            }
            "syncPlay" | "syncPause" => {
                let items = tracks()?;
                ensure!(items.len() == 1, "Expected a single synced track");
                Self::Replace(items, 0, Some(value), name == "syncPlay")
            }
            "append" | "playNext" => Self::Append(tracks()?, name == "playNext"),
            "jump" => Self::Jump(index),
            "remove" => Self::Remove(index),
            "move" => Self::Move(payload.parse()?, index),
            "clearUpcoming" => Self::ClearUpcoming,
            "toggle" => Self::Toggle,
            "seek" => Self::Seek(value),
            "play" => Self::Play,
            "pause" => Self::Pause,
            "next" => Self::Next,
            "previous" => Self::Previous,
            "shuffle" => Self::Shuffle(value != 0),
            "repeat" if value <= 2 => Self::Repeat(value as u8),
            "volume" => Self::Volume(value.min(1000) as f32 / 1000.),
            _ => bail!("Unknown playback command: {name}"),
        })
    }
}

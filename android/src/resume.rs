//! The queue is infrequently edited. Checkpoint the cursor separately to avoid
//! serializing an entire playlist on every history tick.
use crate::catalog::Track;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Serialize, Deserialize)]
struct Cursor {
    index: usize,
    id: String,
    position: u64,
}

pub(crate) fn restore(dir: &Path) -> Option<(Vec<Track>, usize, u64)> {
    let tracks: Vec<Track> =
        serde_json::from_slice(&fs::read(dir.join("queue.json")).ok()?).ok()?;
    let cursor: Option<Cursor> = fs::read(dir.join("cursor.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if let Some(c) = cursor
        && tracks.get(c.index).is_some_and(|t| t.id == c.id)
    {
        return Some((tracks, c.index, c.position));
    }
    (!tracks.is_empty()).then_some((tracks, 0, 0))
}

pub(crate) fn save(dir: &Path, tracks: &[Track], index: usize, position: u64, dirty: bool) {
    let write = |name: &str, data: Vec<u8>| {
        let path = dir.join(name);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, data).and_then(|_| fs::rename(tmp, path))
    };
    let result = (|| -> anyhow::Result<()> {
        if dirty {
            write("queue.json", serde_json::to_vec(tracks)?)?;
        }
        let cursor = Cursor {
            index,
            id: tracks.get(index).map(|t| t.id.clone()).unwrap_or_default(),
            position,
        };
        write("cursor.json", serde_json::to_vec(&cursor)?)?;
        Ok(())
    })();
    if let Err(error) = result {
        log::warn!("Could not checkpoint playback: {error:#}");
    }
}

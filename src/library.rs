use crate::catalog::Track;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DailySnapshot {
    pub day: u64,
    pub mixes: [crate::mixes::Mix; 3],
    pub stations: [Vec<Track>; 3],
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub liked: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub night_drive_saved: bool,
    pub recent: Vec<Track>,
    pub resume: Option<ResumePoint>,
    pub followed_artists: Vec<FollowedArtist>,
    pub sidebar: SidebarPreferences,
    pub lyrics: crate::lyrics::Preferences,
    pub discord: crate::discord::Preferences,
    pub taste: crate::mixes::Taste,
    pub daily: DailySnapshot,
    pub playback: PlaybackPreferences,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShuffleMode {
    #[default]
    Off,
    On,
    Endless,
}

impl ShuffleMode {
    pub fn is_active(self) -> bool {
        self != Self::Off
    }

    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::On,
            Self::On => Self::Endless,
            Self::Endless => Self::Off,
        }
    }
}

fn deserialize_shuffle_mode<'de, D>(deserializer: D) -> std::result::Result<ShuffleMode, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Bool(bool),
        Mode(ShuffleMode),
    }
    Ok(match Raw::deserialize(deserializer)? {
        Raw::Bool(false) => ShuffleMode::Off,
        Raw::Bool(true) => ShuffleMode::On,
        Raw::Mode(mode) => mode,
    })
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaybackPreferences {
    pub volume: f64,
    pub audible_volume: f64,
    #[serde(deserialize_with = "deserialize_shuffle_mode")]
    pub shuffle: ShuffleMode,
    pub repeat: Repeat,
}

impl Default for PlaybackPreferences {
    fn default() -> Self {
        Self {
            volume: 1.,
            audible_volume: 1.,
            shuffle: ShuffleMode::Off,
            repeat: Repeat::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SidebarItem {
    Home,
    Search,
    Queue,
    Liked,
    Playlists,
    Albums,
    Artists,
    Radio,
    Mixes,
    Downloads,
    Recent,
    NightDrive,
    Playlist(u64),
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPreferences {
    #[serde(alias = "hidden")]
    pub collapsed: bool,
    pub width: Option<f32>,
    pub order: Vec<SidebarItem>,
    pub hidden_items: Vec<SidebarItem>,
}

impl Library {
    pub fn sidebar_items(&self) -> Vec<SidebarItem> {
        use SidebarItem::*;
        let mut available = vec![
            Home, Search, Queue, Liked, Playlists, Albums, Artists, Radio, Mixes, Downloads, Recent,
        ];
        if self.night_drive_saved {
            available.push(NightDrive);
        }
        available.extend(self.playlists.iter().map(|playlist| Playlist(playlist.id)));
        let mut seen = std::collections::HashSet::new();
        self.sidebar
            .order
            .iter()
            .copied()
            .filter(|item| available.contains(item))
            .chain(available.iter().copied())
            .filter(|item| seen.insert(*item))
            .collect()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct FollowedArtist {
    pub name: String,
    #[serde(default)]
    pub browse_id: String,
    #[serde(default)]
    pub thumbnail: String,
}

#[derive(Serialize, Deserialize)]
pub struct ResumePoint {
    pub track_id: String,
    pub position: f64,
}

#[derive(Serialize, Deserialize)]
pub struct Playlist {
    pub id: u64,
    pub name: String,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub favorite: bool,
}

pub struct Collection {
    pub data: Library,
    path: PathBuf,
}

impl Collection {
    pub fn open(path: PathBuf) -> Result<Self> {
        Ok(Self {
            data: Self::read(&path)?,
            path,
        })
    }

    fn read(path: &Path) -> Result<Library> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Library::default()),
            Err(e) => return Err(e.into()),
        };
        let first = bytes
            .iter()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace());
        if first != Some(b'[') {
            return serde_json::from_slice(&bytes).context("Could not read the Sona library");
        }

        // Earlier versions stored Saved tracks as a bare JSON array.
        let mut tracks: Vec<Track> =
            serde_json::from_slice(&bytes).context("Could not read the Sona library")?;
        for track in &mut tracks {
            let mut parts = track.artist.split(" • ");
            if let (Some(artist), Some(album), Some(length)) =
                (parts.next(), parts.next(), parts.last())
            {
                track.album = album.to_owned();
                track.duration = length
                    .split_once(':')
                    .and_then(|(m, s)| {
                        m.parse::<u32>()
                            .ok()?
                            .checked_mul(60)?
                            .checked_add(s.parse().ok()?)
                    })
                    .unwrap_or(0);
                track.artist = artist.to_owned();
            }
        }
        Ok(Library {
            liked: tracks,
            ..Default::default()
        })
    }

    pub fn edit<T>(&mut self, change: impl FnOnce(&mut Library) -> Result<T>) -> Result<T> {
        // Serialize updates from multiple windows and publish only complete files.
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut data = Self::read(&self.path)?;
        let result = change(&mut data)?;
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(&data)?)?;
        fs::rename(tmp, &self.path)?;
        self.data = data;
        Ok(result)
    }
}

impl Library {
    pub fn playlist_mut(&mut self, id: u64) -> Result<&mut Playlist> {
        self.playlists
            .iter_mut()
            .find(|p| p.id == id)
            .context("Playlist no longer exists")
    }

    pub fn create(&mut self, name: String, track: Option<Track>) -> Result<u64> {
        ensure!(!name.trim().is_empty(), "Enter a playlist name");
        let id = self
            .playlists
            .iter()
            .map(|p| p.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .context("Too many playlists")?;
        self.playlists.push(Playlist {
            id,
            name: name.trim().into(),
            tracks: track.into_iter().collect(),
            favorite: false,
        });
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_preferences_deserialize_legacy_bool_and_endless() {
        let off: PlaybackPreferences = serde_json::from_str(r#"{"shuffle":false}"#).unwrap();
        assert_eq!(off.shuffle, ShuffleMode::Off);
        let on: PlaybackPreferences = serde_json::from_str(r#"{"shuffle":true}"#).unwrap();
        assert_eq!(on.shuffle, ShuffleMode::On);
        let endless: PlaybackPreferences =
            serde_json::from_str(r#"{"shuffle":"Endless"}"#).unwrap();
        assert_eq!(endless.shuffle, ShuffleMode::Endless);
        assert_eq!(ShuffleMode::Off.next(), ShuffleMode::On);
        assert_eq!(ShuffleMode::On.next(), ShuffleMode::Endless);
        assert_eq!(ShuffleMode::Endless.next(), ShuffleMode::Off);
    }
}

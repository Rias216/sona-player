use crate::catalog::Track;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub liked: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub night_drive_saved: bool,
    pub recent: Vec<Track>,
    pub resume: Option<ResumePoint>,
    pub followed_artists: Vec<FollowedArtist>,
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
        // Earlier versions stored Saved tracks as a bare JSON array.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Current(Library),
            Legacy(Vec<Track>),
        }
        Ok(
            match serde_json::from_slice(&bytes).context("Could not read the Sona library")? {
                Stored::Current(library) => library,
                Stored::Legacy(mut tracks) => {
                    for track in &mut tracks {
                        let parts: Vec<_> = track.artist.split(" • ").collect();
                        if parts.len() >= 3 {
                            track.album = parts[1].to_owned();
                            track.duration = parts
                                .last()
                                .and_then(|s| s.split_once(':'))
                                .and_then(|(m, s)| {
                                    Some(
                                        m.parse::<u32>()
                                            .ok()?
                                            .checked_mul(60)?
                                            .checked_add(s.parse().ok()?)?,
                                    )
                                })
                                .unwrap_or(0);
                            track.artist = parts[0].to_owned();
                        }
                    }
                    Library {
                        liked: tracks,
                        ..Default::default()
                    }
                }
            },
        )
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

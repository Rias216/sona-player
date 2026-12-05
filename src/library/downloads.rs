use crate::{library::catalog::Track, playback::stream::Resolver};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{BufWriter, ErrorKind, Write},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Downloads {
    directory: PathBuf,
}

impl Downloads {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join("downloads"),
        }
    }

    fn media_path(&self, id: &str) -> Option<PathBuf> {
        let valid = id.len() == 11
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
        valid.then(|| self.directory.join(format!("{id}.m4a")))
    }

    pub fn path(&self, id: &str) -> Option<PathBuf> {
        self.media_path(id)
            .filter(|path| path.is_file() && path.with_extension("json").is_file())
    }

    pub fn tracks(&self) -> Vec<Track> {
        profile_scope!("tracks");
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        let mut tracks: Vec<Track> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension()?.to_str()? != "json" {
                    return None;
                }
                let track: Track = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
                (path.file_stem()?.to_str()? == track.id && self.media_path(&track.id)?.is_file())
                    .then_some(track)
            })
            .collect();
        tracks.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.id.cmp(&b.id)));
        tracks
    }

    pub fn save(&self, track: &Track, resolver: &Resolver) -> Result<()> {
        profile_scope!("save");
        let media = self.media_path(&track.id).context("Invalid track ID")?;
        fs::create_dir_all(&self.directory)?;
        let _lock = Self::locked(&media)?;
        if self.path(&track.id).is_some() {
            return Ok(());
        }

        let audio_tmp = media.with_extension("m4a.part");
        let metadata_tmp = media.with_extension("json.part");
        let result = (|| {
            let mut output = BufWriter::new(File::create(&audio_tmp)?);
            resolver.download_aac(&track.id, &mut output)?;
            output.flush()?;
            output.get_ref().sync_all()?;
            drop(output);
            fs::write(&metadata_tmp, serde_json::to_vec(track)?)?;
            fs::rename(&audio_tmp, &media)?;
            if let Err(error) = fs::rename(&metadata_tmp, media.with_extension("json")) {
                let _ = fs::remove_file(&media);
                return Err(error.into());
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(audio_tmp);
            let _ = fs::remove_file(metadata_tmp);
        }
        result
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        profile_scope!("remove");
        let media = self.media_path(id).context("Invalid track ID")?;
        let _lock = Self::locked(&media)?;
        for path in [media.with_extension("m4a"), media.with_extension("json")] {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn locked(media: &Path) -> Result<File> {
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(media.with_extension("lock"))?;
        ensure!(
            lock.try_lock().is_ok(),
            "Another window is updating this download"
        );
        Ok(lock)
    }
}

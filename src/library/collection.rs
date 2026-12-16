use super::FollowedArtist;
use super::search_history::deserialize_search_history;
pub use super::{
    appearance::*,
    playback_preferences::*,
    search_history::{SearchHistoryEntry, push_search_history},
    shared::{OverviewPanel, ProfileImageBytes, Shared},
};
use crate::library::catalog::{Track, TrackData};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashSet,
    fmt, fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DailySnapshot {
    pub day: u64,
    pub mixes: [crate::mixes::Mix; 3],
    #[serde(deserialize_with = "deserialize_stations")]
    pub stations: [Vec<Track>; 2],
}

fn deserialize_stations<'de, D>(deserializer: D) -> Result<[Vec<Track>; 2], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let mut stations = Vec::<Vec<Track>>::deserialize(deserializer)?;
    if stations.len() == 3 {
        stations.remove(0);
    }
    Ok(stations.try_into().unwrap_or_default())
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub liked: Shared<Vec<Track>>,
    pub playlists: Shared<Vec<Playlist>>,
    pub recent: Shared<Vec<Track>>,
    pub listener: Arc<ListenerProfile>,
    pub resume: Option<ResumePoint>,
    pub followed_artists: Shared<Vec<FollowedArtist>>,
    pub sidebar: SidebarPreferences,
    pub ui_font: crate::ui::fonts::UiFont,
    pub theme: Theme,
    pub dark_accent: Option<u32>,
    pub custom_theme: CustomTheme,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub theme_presets: Shared<Vec<ThemePreset>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_theme_preset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    builtin_theme_positions: Option<[usize; 2]>,
    pub lyrics: crate::playback::lyrics::Preferences,
    pub discord: crate::playback::discord::Preferences,
    #[serde(skip_serializing_if = "crate::social::Preferences::is_empty")]
    pub social: Arc<crate::social::Preferences>,
    pub taste: crate::mixes::Taste,
    pub daily: Shared<DailySnapshot>,
    pub playback: PlaybackPreferences,
    #[serde(deserialize_with = "deserialize_search_history")]
    pub search_history: Vec<SearchHistoryEntry>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ListenerProfile {
    pub username: String,
    #[serde(skip_serializing_if = "ProfileImageBytes::is_empty")]
    pub avatar: ProfileImageBytes,
    #[serde(skip_serializing_if = "ProfileImageBytes::is_empty")]
    pub banner: ProfileImageBytes,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub banner_position: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "ProfileImageBytes::is_empty")]
    pub banner_collage: ProfileImageBytes,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub banner_style: Option<ListenerBanner>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overview_order: Vec<OverviewPanel>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overview_full_width: Vec<OverviewPanel>,
    #[serde(skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub overview_custom_width: std::collections::HashMap<OverviewPanel, u8>,
    pub tracks: Shared<std::collections::HashMap<String, Track>>,
    #[serde(skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub recording_genres: Shared<std::collections::HashMap<String, Option<String>>>,
    #[serde(alias = "scrobbles", deserialize_with = "deserialize_listens")]
    pub listens: Shared<Vec<Listen>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub playback_time: Shared<Vec<PlaybackSpan>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenerBanner {
    Default,
    Uploaded,
    Collage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OverviewWidth {
    Automatic,
    Full,
    Custom(u8),
}

impl OverviewWidth {
    pub const MIN: u8 = 30;
    pub const MAX: u8 = 95;
    pub const STEP: u8 = 5;
    pub const DEFAULT_CUSTOM: u8 = 50;
}

impl ListenerProfile {
    pub fn overview_width(&self, panel: OverviewPanel) -> OverviewWidth {
        if self.overview_full_width.contains(&panel) {
            OverviewWidth::Full
        } else if let Some(&width) = self.overview_custom_width.get(&panel) {
            OverviewWidth::Custom(width.clamp(OverviewWidth::MIN, OverviewWidth::MAX))
        } else {
            OverviewWidth::Automatic
        }
    }

    pub fn overview_order(&self) -> Vec<OverviewPanel> {
        OverviewPanel::ordered(&self.overview_order)
    }

    pub fn active_banner(&self) -> ListenerBanner {
        match self.banner_style {
            None | Some(ListenerBanner::Uploaded) if !self.banner.is_empty() => {
                ListenerBanner::Uploaded
            }
            Some(ListenerBanner::Collage) if !self.banner_collage.is_empty() => {
                ListenerBanner::Collage
            }
            _ => ListenerBanner::Default,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Listen {
    #[serde(default, skip_serializing_if = "crate::device_sync::is_local")]
    pub origin: u64,
    pub track_id: Arc<str>,
    pub played_at: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PlaybackSpan {
    #[serde(default, skip_serializing_if = "crate::device_sync::is_local")]
    pub origin: u64,
    pub track_id: Arc<str>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub played_ms: u64,
}

impl PlaybackSpan {
    pub fn merge(&mut self, next: &Self) -> bool {
        if self.origin != next.origin
            || self.track_id != next.track_id
            || next.end_ms <= self.end_ms
            || self.end_ms.abs_diff(next.start_ms) > 125
        {
            return false;
        }
        self.end_ms = next.end_ms;
        self.played_ms = self.played_ms.saturating_add(next.played_ms);
        true
    }

    pub fn time_between(&self, start_ms: u64, end_ms: u64) -> u64 {
        let duration = self.end_ms.saturating_sub(self.start_ms);
        if duration == 0 || start_ms >= end_ms || end_ms <= self.start_ms || start_ms >= self.end_ms {
            return 0;
        }
        // Only spans crossing an interval boundary need proportional division.
        if start_ms <= self.start_ms && self.end_ms <= end_ms {
            return self.played_ms;
        }
        let elapsed = |at: u64| {
            let offset = at.saturating_sub(self.start_ms).min(duration);
            (u128::from(self.played_ms) * u128::from(offset) / u128::from(duration)) as u64
        };
        elapsed(end_ms) - elapsed(start_ms)
    }
}

fn deserialize_listens<'de, D: serde::Deserializer<'de>>(
    data: D,
) -> Result<Shared<Vec<Listen>>, D::Error> {
    #[derive(Deserialize)]
    struct Entry<'a> {
        #[serde(borrow)]
        track_id: Cow<'a, str>,
        played_at: u64,
        #[serde(default)]
        origin: u64,
    }

    struct Listens;
    impl<'de> serde::de::Visitor<'de> for Listens {
        type Value = Shared<Vec<Listen>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of listening events")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut ids = HashSet::<Arc<str>>::new();
            let mut listens = Vec::new();
            while let Some(entry) = seq.next_element::<Entry<'de>>()? {
                let track_id = if let Some(id) = ids.get(entry.track_id.as_ref()) {
                    id.clone()
                } else {
                    let id: Arc<str> = Arc::from(entry.track_id.as_ref());
                    ids.insert(id.clone());
                    id
                };
                listens.push(Listen {
                    track_id,
                    played_at: entry.played_at,
                    origin: entry.origin,
                });
            }
            Ok(listens.into())
        }
    }
    data.deserialize_seq(Listens)
}

pub fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn unix_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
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
    // Older sidebar preferences can still contain the former Profile shortcut.
    Profile,
    NightDrive, // Legacy sidebar preference, omitted by `sidebar_items`.
    Playlist(u64),
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPreferences {
    #[serde(alias = "hidden")]
    pub collapsed: bool,
    pub width: Option<f32>,
    pub order: Vec<SidebarItem>,
    pub hidden_items: Vec<SidebarItem>,
}

impl ThemeColors {
    pub fn apply(self, library: &mut Library) {
        let (theme, custom, dark_accent) = self.selection();
        library.theme = theme;
        match theme {
            Theme::Sona => {}
            Theme::Dark => library.dark_accent = dark_accent,
            Theme::Custom => library.custom_theme = custom,
        }
    }
}

impl Library {
    pub(crate) fn theme_order(&self) -> Vec<ThemeChoice> {
        let mut order: Vec<_> = self
            .theme_presets
            .iter()
            .map(|preset| ThemeChoice::Preset(preset.key()))
            .collect();
        let [sona, dark] = self.builtin_theme_positions.unwrap_or([0, 1]);
        let mut builtins = [(sona, ThemeChoice::Sona), (dark, ThemeChoice::Dark)];
        builtins.sort_by_key(|&(index, _)| index);
        let mut next = 0;
        for (index, choice) in builtins {
            let index = index.clamp(next, order.len());
            order.insert(index, choice);
            next = index + 1;
        }
        order
    }

    fn save_builtin_theme_positions(&mut self, order: &[ThemeChoice]) {
        let position = |choice| order.iter().position(|&item| item == choice).unwrap();
        let positions = [position(ThemeChoice::Sona), position(ThemeChoice::Dark)];
        self.builtin_theme_positions = (positions != [0, 1]).then_some(positions);
    }

    pub(crate) fn theme_preset_index(&self, key: u64) -> Option<usize> {
        self.theme_presets
            .iter()
            .position(|preset| preset.key() == key)
    }

    pub(crate) fn reorder_theme(&mut self, from: ThemeChoice, to: ThemeChoice) -> Result<()> {
        let mut order = self.theme_order();
        let source = order
            .iter()
            .position(|&item| item == from)
            .context("Theme changed")?;
        let target = order
            .iter()
            .position(|&item| item == to)
            .context("Theme changed")?;
        order.remove(source);
        order.insert(target, from);
        if let ThemeChoice::Preset(key) = from {
            let active = self
                .selected_theme_preset()
                .map(|index| self.theme_presets[index].key());
            let source = self
                .theme_preset_index(key)
                .context("Theme preset changed")?;
            let target = order[..target]
                .iter()
                .filter(|item| matches!(item, ThemeChoice::Preset(_)))
                .count();
            if source != target {
                let preset = self.theme_presets.remove(source);
                self.theme_presets.insert(target, preset);
                self.active_theme_preset = active.and_then(|key| self.theme_preset_index(key));
            }
        }
        self.save_builtin_theme_positions(&order);
        Ok(())
    }

    pub(crate) fn remove_theme_preset(&mut self, key: u64) -> Result<bool> {
        let index = self
            .theme_preset_index(key)
            .context("Theme preset changed")?;
        let mut order = self.theme_order();
        let position = order
            .iter()
            .position(|&item| item == ThemeChoice::Preset(key))
            .context("Theme preset changed")?;
        order.remove(position);
        self.save_builtin_theme_positions(&order);
        let was_active = self.selected_theme_preset() == Some(index);
        self.theme_presets.remove(index);
        self.active_theme_preset = match self.active_theme_preset {
            Some(active) if active == index => None,
            Some(active) if active > index => Some(active - 1),
            active => active,
        };
        if was_active {
            if self.theme_presets.is_empty() {
                let neighbor = order[position.min(order.len() - 1)];
                self.theme = if neighbor == ThemeChoice::Dark {
                    Theme::Dark
                } else {
                    Theme::Sona
                };
            } else {
                let replacement = index.min(self.theme_presets.len() - 1);
                self.theme_presets[replacement].colors.apply(self);
                self.active_theme_preset = Some(replacement);
            }
        }
        Ok(was_active)
    }

    pub fn sidebar_items(&self) -> Vec<SidebarItem> {
        use SidebarItem::*;
        let mut available = vec![
            Home, Search, Queue, Liked, Playlists, Albums, Artists, Radio, Mixes, Downloads, Recent,
        ];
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
pub struct ResumePoint {
    pub track_id: String,
    pub position: f64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub id: u64,
    #[serde(default)]
    pub(crate) sync_id: u64,
    pub name: String,
    pub tracks: Shared<Vec<Track>>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "PlaylistCover::is_empty")]
    pub cover: PlaylistCover,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlaylistCover {
    bytes: ProfileImageBytes,
    #[serde(skip)]
    image: Arc<OnceLock<Arc<gpui::Image>>>,
}

impl PlaylistCover {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes: bytes.into(),
            ..Self::default()
        }
    }

    pub(crate) fn sync_bytes(&self) -> ProfileImageBytes {
        self.bytes.clone()
    }

    pub(crate) fn from_sync(bytes: ProfileImageBytes) -> Self {
        Self {
            bytes,
            ..Self::default()
        }
    }

    fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn image(&self) -> Option<&Arc<gpui::Image>> {
        (!self.is_empty()).then(|| {
            self.image.get_or_init(|| {
                Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Jpeg,
                    self.bytes.bytes().to_vec(),
                ))
            })
        })
    }
}

type FileStamp = Option<(SystemTime, u64)>;

fn file_stamp(path: &Path) -> FileStamp {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

struct WriterState {
    pending: Option<(u64, Library)>,
    submitted: u64,
    flushed: u64,
    stamp: FileStamp,
    quit: bool,
}

const SAVE_BATCH_WINDOW: Duration = Duration::from_millis(100);

pub struct Collection {
    pub data: Library,
    pub revision: u64,
    path: PathBuf,
    writer: Arc<(Mutex<WriterState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl Collection {
    pub fn open(path: PathBuf) -> Result<Self> {
        let data = Self::read(&path)?;
        let stamp = file_stamp(&path);
        let writer = Arc::new((
            Mutex::new(WriterState {
                pending: None,
                submitted: 0,
                flushed: 0,
                stamp,
                quit: false,
            }),
            Condvar::new(),
        ));
        let w_shared = Arc::clone(&writer);
        let w_path = path.clone();
        let worker = thread::Builder::new()
            .name("sona-library".into())
            .spawn(move || {
                let lock_path = w_path.with_extension("lock");
                let tmp_path = w_path.with_extension("tmp");
                loop {
                    let (seq, snapshot) = {
                        let mut g = w_shared.0.lock().unwrap();
                        while g.pending.is_none() && !g.quit {
                            g = w_shared.1.wait(g).unwrap();
                        }
                        if !g.quit {
                            // Batch rapid edits without extending the deadline on each edit.
                            (g, _) = w_shared
                                .1
                                .wait_timeout_while(g, SAVE_BATCH_WINDOW, |state| !state.quit)
                                .unwrap();
                        }
                        let Some(pending) = g.pending.take() else {
                            break;
                        };
                        pending
                    };
                    let new_stamp = { Self::write(&snapshot, &w_path, &lock_path, &tmp_path) };
                    let mut g = w_shared.0.lock().unwrap();
                    if let Ok(st) = new_stamp {
                        g.stamp = st;
                    }
                    g.flushed = g.flushed.max(seq);
                }
            })?;
        Ok(Self {
            data,
            revision: 0,
            path,
            writer,
            worker: Some(worker),
        })
    }

    fn write(data: &Library, path: &Path, lock_path: &Path, tmp: &Path) -> Result<FileStamp> {
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.lock()?;
        let mut output = BufWriter::new(fs::File::create(tmp)?);
        serde_json::to_writer(&mut output, data)?;
        output.flush()?;
        drop(output);
        fs::rename(tmp, path)?;
        Ok(file_stamp(path))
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
            let mut library: Library =
                Track::with_shared_metadata(|| serde_json::from_slice(&bytes))
                    .context("Could not read the Sona library")?;
            library.restore_theme_selection();
            return Ok(library);
        }

        // Earlier versions stored Saved tracks as a bare JSON array.
        let mut tracks: Vec<TrackData> =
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
            liked: tracks
                .into_iter()
                .map(Track::from)
                .collect::<Vec<_>>()
                .into(),
            ..Default::default()
        })
    }

    pub fn edit<T>(&mut self, change: impl FnOnce(&mut Library) -> Result<T>) -> Result<T> {
        // Reload only if an external window modified the file on disk since our last sync.
        let external_change = {
            let g = self.writer.0.lock().unwrap();
            g.pending.is_none()
                && g.submitted == g.flushed
                && g.stamp.is_some()
                && file_stamp(&self.path) != g.stamp
        };
        if external_change {
            let mut data = Self::read(&self.path)?;
            let result = Self::apply_edit(&mut data, change)?;
            let stamp = Self::write(
                &data,
                &self.path,
                &self.path.with_extension("lock"),
                &self.path.with_extension("tmp"),
            )?;
            self.data = data;
            self.revision = self.revision.wrapping_add(1);
            let mut g = self.writer.0.lock().unwrap();
            g.stamp = stamp;
            return Ok(result);
        }

        let result = Self::apply_edit(&mut self.data, change)?;
        self.revision = self.revision.wrapping_add(1);
        let snapshot = self.data.clone();
        let mut g = self.writer.0.lock().unwrap();
        g.submitted += 1;
        let seq = g.submitted;
        let previous = g.pending.replace((seq, snapshot));
        drop(g);
        if previous.is_none() {
            self.writer.1.notify_one();
        }
        Ok(result)
    }

    fn apply_edit<T>(
        data: &mut Library,
        change: impl FnOnce(&mut Library) -> Result<T>,
    ) -> Result<T> {
        let liked = data.liked.clone();
        let playlists = data.playlists.clone();
        let result = change(data)?;
        data.capture_collection_edits(
            !liked.same_snapshot(&data.liked) || !playlists.same_snapshot(&data.playlists),
        );
        Ok(result)
    }
}

impl Drop for Collection {
    fn drop(&mut self) {
        {
            let mut g = self.writer.0.lock().unwrap();
            g.quit = true;
            self.writer.1.notify_one();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Library {
    pub fn theme_colors(&self) -> ThemeColors {
        ThemeColors::capture(self.theme, self.custom_theme, self.dark_accent)
    }

    pub fn selected_theme_preset(&self) -> Option<usize> {
        let colors = self.theme_colors();
        self.active_theme_preset.filter(|&index| {
            self.theme_presets
                .get(index)
                .is_some_and(|preset| preset.colors == colors)
        })
    }

    pub fn edit_theme_colors(&mut self, edit: impl FnOnce(&mut CustomTheme, &mut Option<u32>)) {
        let selected = self.selected_theme_preset();
        edit(&mut self.custom_theme, &mut self.dark_accent);
        if let Some(index) = selected {
            let colors = self.theme_colors();
            self.theme_presets[index].colors = colors;
        }
    }

    fn restore_theme_selection(&mut self) {
        if self.theme != Theme::Custom || self.selected_theme_preset().is_some() {
            return;
        }
        let colors = self.theme_colors();
        let existing = self
            .theme_presets
            .iter()
            .position(|preset| preset.colors == colors);
        let index = existing.unwrap_or_else(|| {
            let index = self.theme_presets.len();
            self.theme_presets.push(ThemePreset {
                name: "My theme".into(),
                colors,
                key: next_theme_preset_key(),
            });
            index
        });
        self.active_theme_preset = Some(index);
    }

    pub fn playlist_mut(&mut self, id: u64) -> Result<&mut Playlist> {
        self.playlists
            .iter_mut()
            .find(|p| p.id == id)
            .context("Playlist no longer exists")
    }

    pub fn create(&mut self, name: String, tracks: impl IntoIterator<Item = Track>) -> Result<u64> {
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
            sync_id: crate::device_sync::playlist_id(),
            name: name.trim().into(),
            tracks: tracks.into_iter().collect::<Vec<_>>().into(),
            favorite: false,
            cover: PlaylistCover::default(),
        });
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::catalog::RelatedArtist;

    #[test]
    fn deleting_active_theme_selects_a_neighbor() {
        let mut library = Library::default();
        for (name, accent) in [
            ("First", 0x221133),
            ("Second", 0x442244),
            ("Third", 0x663344),
        ] {
            let colors = ThemeColors::Custom {
                accent,
                background: 0x111111,
            };
            library
                .theme_presets
                .push(ThemePreset::new(name, colors).unwrap());
        }
        library.theme_presets[1].colors.apply(&mut library);
        library.active_theme_preset = Some(1);

        assert!(
            library
                .remove_theme_preset(library.theme_presets[1].key())
                .unwrap()
        );
        assert_eq!(library.selected_theme_preset(), Some(1));
        assert_eq!(library.theme_presets[1].name, "Third");

        assert!(
            library
                .remove_theme_preset(library.theme_presets[1].key())
                .unwrap()
        );
        assert_eq!(library.selected_theme_preset(), Some(0));
        assert_eq!(library.theme_presets[0].name, "First");

        assert!(
            library
                .remove_theme_preset(library.theme_presets[0].key())
                .unwrap()
        );
        assert_eq!(library.selected_theme_preset(), None);
        assert_eq!(library.theme, Theme::Dark);
    }

    #[test]
    fn theme_order_keeps_the_active_duplicate_through_reorder_and_reload() {
        let legacy = r#"{
            "theme": "dark",
            "active_theme_preset": 1,
            "theme_presets": [
                {"name": "Night", "colors": {"theme": "dark", "accent": null}},
                {"name": "Night", "colors": {"theme": "dark", "accent": null}}
            ]
        }"#;
        let mut library: Library = serde_json::from_str(legacy).unwrap();
        let first = ThemeChoice::Preset(library.theme_presets[0].key());
        let second = ThemeChoice::Preset(library.theme_presets[1].key());
        assert_ne!(first, second);
        assert_eq!(
            library.theme_order(),
            [ThemeChoice::Sona, ThemeChoice::Dark, first, second]
        );

        library.reorder_theme(first, ThemeChoice::Dark).unwrap();
        library.reorder_theme(second, ThemeChoice::Sona).unwrap();
        assert_eq!(
            library.theme_order(),
            [second, ThemeChoice::Sona, first, ThemeChoice::Dark]
        );
        assert_eq!(library.selected_theme_preset(), Some(0));
        let saved = serde_json::to_string(&library).unwrap();
        let mut restored: Library = serde_json::from_str(&saved).unwrap();
        let first_in_order = restored.theme_presets[0].key();
        let second_in_order = restored.theme_presets[1].key();
        assert_eq!(
            restored.theme_order(),
            [
                ThemeChoice::Preset(first_in_order),
                ThemeChoice::Sona,
                ThemeChoice::Preset(second_in_order),
                ThemeChoice::Dark
            ]
        );
        assert_eq!(restored.selected_theme_preset(), Some(0));
        assert!(!restored.remove_theme_preset(second_in_order).unwrap());
        assert_eq!(
            restored.theme_order(),
            [
                ThemeChoice::Preset(first_in_order),
                ThemeChoice::Sona,
                ThemeChoice::Dark
            ]
        );
        assert_eq!(restored.selected_theme_preset(), Some(0));
    }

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

    #[test]
    fn search_history_upgrades_plain_query_when_result_clicked() {
        let mut history = Vec::new();
        push_search_history(
            &mut history,
            SearchHistoryEntry {
                query: "lucki".into(),
                track: None,
                artist: None,
            },
        );
        assert_eq!(history.len(), 1);

        push_search_history(
            &mut history,
            SearchHistoryEntry {
                query: "lucki".into(),
                track: None,
                artist: Some(RelatedArtist {
                    browse_id: "UC123".into(),
                    name: "LUCKI".into(),
                    subtitle: "Artist".into(),
                    thumbnail: String::new(),
                }),
            },
        );
        // Plain query "lucki" should be replaced by the clicked LUCKI artist entry.
        assert_eq!(history.len(), 1);
        assert!(history[0].artist.is_some());

        // Subsequent plain submit of the same query must not duplicate behind LUCKI.
        push_search_history(
            &mut history,
            SearchHistoryEntry {
                query: "lucki".into(),
                track: None,
                artist: None,
            },
        );
        assert_eq!(history.len(), 1);
        assert!(history[0].artist.is_some());
    }
}

use crate::library::catalog::{RelatedArtist, Track, TrackData};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, display::Base64Display, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashSet,
    fmt, fs,
    io::{BufWriter, Write},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

// The writer holds immutable snapshots while edits copy only the collections they change.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Shared<T>(Arc<T>);

impl<T> Shared<T> {
    pub fn same_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Self(Arc::new(value))
    }
}

impl<T> Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

impl<'a, T> IntoIterator for &'a Shared<T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.0.as_ref().into_iter()
    }
}

#[derive(Clone, Default)]
pub struct ProfileImageBytes(Arc<[u8]>);

impl ProfileImageBytes {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn bytes(&self) -> Arc<[u8]> {
        self.0.clone()
    }
}

impl From<Vec<u8>> for ProfileImageBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes.into())
    }
}

impl From<Arc<[u8]>> for ProfileImageBytes {
    fn from(bytes: Arc<[u8]>) -> Self {
        Self(bytes)
    }
}

impl Serialize for ProfileImageBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&Base64Display::new(&self.0, &STANDARD))
    }
}

impl<'de> Deserialize<'de> for ProfileImageBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ImageVisitor;

        impl<'de> serde::de::Visitor<'de> for ImageVisitor {
            type Value = ProfileImageBytes;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("base64 image data or a byte array")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                STANDARD.decode(value).map(Into::into).map_err(E::custom)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut bytes = Vec::new();
                while let Some(byte) = seq.next_element::<u8>()? {
                    bytes.push(byte);
                }
                Ok(bytes.into())
            }
        }

        deserializer.deserialize_any(ImageVisitor)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DailySnapshot {
    pub day: u64,
    pub mixes: [crate::mixes::Mix; 3],
    pub stations: [Vec<Track>; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchHistoryEntry {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Track>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<RelatedArtist>,
}

/// Inserts `entry` at the front of `history` while deduplicating matching items and
/// upgrading any plain-text search entry whose query led to a clicked track or artist.
pub fn push_search_history(history: &mut Vec<SearchHistoryEntry>, mut entry: SearchHistoryEntry) {
    entry.query = entry.query.trim().to_owned();
    if entry.query == "fixture"
        || (entry.query.is_empty() && entry.track.is_none() && entry.artist.is_none())
    {
        return;
    }
    let is_rich = entry.track.is_some() || entry.artist.is_some();
    if !is_rich
        && history.iter().any(|existing| {
            (existing.track.is_some() || existing.artist.is_some())
                && existing.query.eq_ignore_ascii_case(&entry.query)
        })
    {
        // Keep the existing clicked track/artist instead of adding a redundant plain query.
        return;
    }
    history.retain(|existing| {
        if let (Some(a), Some(b)) = (&existing.track, &entry.track) {
            return a.id != b.id;
        }
        if let (Some(a), Some(b)) = (&existing.artist, &entry.artist) {
            if !a.browse_id.is_empty() && !b.browse_id.is_empty() {
                return a.browse_id != b.browse_id;
            }
            return !a.name.eq_ignore_ascii_case(&b.name);
        }
        if existing.track.is_none() && existing.artist.is_none() {
            if !is_rich {
                return !existing.query.eq_ignore_ascii_case(&entry.query);
            }
            if !entry.query.is_empty()
                && (existing.query.eq_ignore_ascii_case(&entry.query)
                    || entry
                        .query
                        .to_ascii_lowercase()
                        .starts_with(&existing.query.to_ascii_lowercase()))
            {
                return false;
            }
            if let Some(artist) = &entry.artist
                && existing.query.eq_ignore_ascii_case(&artist.name)
            {
                return false;
            }
            if let Some(track) = &entry.track
                && existing.query.eq_ignore_ascii_case(&track.title)
            {
                return false;
            }
        }
        true
    });
    history.insert(0, entry);
    history.truncate(12);
}

fn deserialize_search_history<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<SearchHistoryEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawEntry {
        Text(String),
        Rich(SearchHistoryEntry),
    }
    let raw = Vec::<RawEntry>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|entry| match entry {
            RawEntry::Text(query) => {
                let q = query.trim().to_owned();
                (!q.is_empty()).then_some(SearchHistoryEntry {
                    query: q,
                    track: None,
                    artist: None,
                })
            }
            RawEntry::Rich(mut item) => {
                item.query = item.query.trim().to_owned();
                (!item.query.is_empty() || item.track.is_some() || item.artist.is_some())
                    .then_some(item)
            }
        })
        .collect())
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub liked: Shared<Vec<Track>>,
    pub playlists: Shared<Vec<Playlist>>,
    pub night_drive_saved: bool,
    pub recent: Shared<Vec<Track>>,
    pub listener: Arc<ListenerProfile>,
    pub resume: Option<ResumePoint>,
    pub followed_artists: Shared<Vec<FollowedArtist>>,
    pub sidebar: SidebarPreferences,
    pub ui_font: crate::ui::fonts::UiFont,
    pub theme: Theme,
    pub dark_accent: Option<u32>,
    pub custom_theme: CustomTheme,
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

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewPanel {
    Activity,
    Habit,
    Genres,
    Tracks,
    Artists,
    History,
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
        use OverviewPanel::*;
        let mut order = Vec::with_capacity(6);
        for panel in self
            .overview_order
            .iter()
            .copied()
            .chain([Activity, Habit, Genres, Tracks, Artists, History])
        {
            if !order.contains(&panel) {
                order.push(panel);
            }
        }
        order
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
    pub track_id: Arc<str>,
    pub played_at: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PlaybackSpan {
    pub track_id: Arc<str>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub played_ms: u64,
}

impl PlaybackSpan {
    pub fn merge(&mut self, next: &Self) -> bool {
        if self.track_id != next.track_id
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
        if duration == 0 || start_ms >= end_ms {
            return 0;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    #[serde(alias = "violet")]
    Sona,
    #[serde(alias = "graphite", alias = "ocean", alias = "ember")]
    Dark,
    Custom,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomTheme {
    pub accent: u32,
    pub background: u32,
}

impl Default for CustomTheme {
    fn default() -> Self {
        Self {
            accent: 0x86dbc6,
            background: 0x101b1c,
        }
    }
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

pub const EQ_FREQS: [f32; 6] = [60., 150., 400., 1000., 2400., 15000.];
pub const EQ_LABELS: [&str; 6] = ["60 Hz", "150 Hz", "400 Hz", "1 kHz", "2.4 kHz", "15 kHz"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EqPreset {
    #[default]
    Flat,
    Acoustic,
    BassBoost,
    BassReducer,
    Classical,
    Dance,
    Deep,
    Electronic,
    HipHop,
    Jazz,
    Latin,
    Loudness,
    Lounge,
    Piano,
    Pop,
    Rnb,
    Rock,
    SmallSpeakers,
    SpokenWord,
    TrebleBoost,
    TrebleReducer,
    VocalBoost,
    Custom,
}

impl EqPreset {
    pub const ALL: [Self; 22] = [
        Self::Flat,
        Self::Acoustic,
        Self::BassBoost,
        Self::BassReducer,
        Self::Classical,
        Self::Dance,
        Self::Deep,
        Self::Electronic,
        Self::HipHop,
        Self::Jazz,
        Self::Latin,
        Self::Loudness,
        Self::Lounge,
        Self::Piano,
        Self::Pop,
        Self::Rnb,
        Self::Rock,
        Self::SmallSpeakers,
        Self::SpokenWord,
        Self::TrebleBoost,
        Self::TrebleReducer,
        Self::VocalBoost,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Acoustic => "Acoustic",
            Self::BassBoost => "Bass Booster",
            Self::BassReducer => "Bass Reducer",
            Self::Classical => "Classical",
            Self::Dance => "Dance",
            Self::Deep => "Deep",
            Self::Electronic => "Electronic",
            Self::HipHop => "Hip-Hop",
            Self::Jazz => "Jazz",
            Self::Latin => "Latin",
            Self::Loudness => "Loudness",
            Self::Lounge => "Lounge",
            Self::Piano => "Piano",
            Self::Pop => "Pop",
            Self::Rnb => "R&B",
            Self::Rock => "Rock",
            Self::SmallSpeakers => "Small Speakers",
            Self::SpokenWord => "Spoken Word",
            Self::TrebleBoost => "Treble Booster",
            Self::TrebleReducer => "Treble Reducer",
            Self::VocalBoost => "Vocal Booster",
            Self::Custom => "Custom",
        }
    }

    /// Gain values in dB for [60 Hz, 150 Hz, 400 Hz, 1 kHz, 2.4 kHz, 15 kHz].
    pub fn bands(self) -> [f32; 6] {
        match self {
            Self::Flat | Self::Custom => [0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            Self::Acoustic => [3.5, 2.0, 1.0, 1.5, 3.0, 2.5],
            Self::BassBoost => [6.5, 4.5, 1.5, 0.0, 0.0, 0.0],
            Self::BassReducer => [-6.5, -4.5, -2.0, 0.0, 0.0, 0.0],
            Self::Classical => [4.0, 2.5, -1.5, 0.0, 2.5, 4.0],
            Self::Dance => [4.5, 5.5, 1.0, 0.0, 3.5, 4.5],
            Self::Deep => [5.0, 3.5, 1.5, -1.0, -2.0, -3.5],
            Self::Electronic => [5.5, 3.5, -1.0, 1.5, 4.0, 5.0],
            Self::HipHop => [5.5, 4.0, 0.5, -1.0, 2.0, 3.0],
            Self::Jazz => [3.5, 2.0, -1.5, 2.0, 1.5, 3.5],
            Self::Latin => [4.0, 2.5, -1.0, -1.0, 2.5, 4.5],
            Self::Loudness => [5.5, 3.0, 0.0, -1.0, 3.0, 5.0],
            Self::Lounge => [-2.5, -1.0, 3.0, 2.0, -1.0, -2.0],
            Self::Piano => [2.5, 1.5, 0.0, 2.5, 3.5, 2.5],
            Self::Pop => [-1.5, 2.0, 4.0, 2.5, 0.5, -1.5],
            Self::Rnb => [4.5, 5.0, 1.5, -1.5, 2.0, 3.0],
            Self::Rock => [4.5, 2.5, -1.5, 1.0, 3.5, 4.5],
            Self::SmallSpeakers => [6.0, 4.0, 2.0, 0.5, 2.0, 3.5],
            Self::SpokenWord => [-4.5, -2.0, 2.0, 4.5, 3.5, -2.5],
            Self::TrebleBoost => [0.0, 0.0, 0.0, 1.5, 4.0, 6.5],
            Self::TrebleReducer => [0.0, 0.0, 0.0, -1.5, -4.0, -6.5],
            Self::VocalBoost => [-2.5, -1.0, 2.5, 4.5, 3.5, 0.5],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqualizerPreferences {
    pub enabled: bool,
    pub preset: EqPreset,
    pub bands: [f32; 6],
    pub preamp_db: f32,
    pub auto_headroom: bool,
}

impl Default for EqualizerPreferences {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: EqPreset::Flat,
            bands: [0.0; 6],
            preamp_db: 0.0,
            auto_headroom: true,
        }
    }
}

pub const MAX_SONG_BLEND_SECONDS: u8 = 6;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaybackPreferences {
    pub volume: f64,
    pub audible_volume: f64,
    #[serde(deserialize_with = "deserialize_shuffle_mode")]
    pub shuffle: ShuffleMode,
    pub repeat: Repeat,
    pub show_remaining: bool,
    pub loudness_normalization: bool,
    pub loudness_target_lufs: f64,
    pub loudness_boost: bool,
    pub song_blend_seconds: u8,
    pub equalizer: EqualizerPreferences,
}

impl Default for PlaybackPreferences {
    fn default() -> Self {
        Self {
            volume: 1.,
            audible_volume: 1.,
            shuffle: ShuffleMode::Off,
            repeat: Repeat::Off,
            show_remaining: false,
            loudness_normalization: true,
            loudness_target_lufs: -14.0,
            loudness_boost: false,
            song_blend_seconds: 0,
            equalizer: EqualizerPreferences::default(),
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
    // Older sidebar preferences can still contain the former Profile shortcut.
    Profile,
    NightDrive,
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

#[derive(Clone, Serialize, Deserialize)]
pub struct ResumePoint {
    pub track_id: String,
    pub position: f64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub id: u64,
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
        profile_scope!("open");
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
                    let new_stamp = {
                        profile_scope!("write");
                        Self::write(&snapshot, &w_path, &lock_path, &tmp_path)
                    };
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
            return Track::with_shared_metadata(|| serde_json::from_slice(&bytes))
                .context("Could not read the Sona library");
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
        profile_scope!("edit");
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
            let result = change(&mut data)?;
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

        let result = change(&mut self.data)?;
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

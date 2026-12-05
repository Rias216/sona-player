use super::player::Event;
use crate::{
    core::app::{Desk, Page},
    library::catalog::{Catalog, Track},
};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Native,
    Lrclib,
}

impl Source {
    fn index(self) -> usize {
        match self {
            Self::Native => 0,
            Self::Lrclib => 1,
        }
    }
}

#[derive(Clone)]
pub struct Line {
    pub time: Option<f64>,
    pub text: String,
}

pub struct Version {
    pub id: String,
    pub name: String,
    pub lines: Vec<Line>,
    pub instrumental: bool,
    sections: OnceLock<Vec<Section>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SectionKind {
    Verse,
    Chorus,
}

#[derive(Clone, Copy)]
pub(crate) struct Section {
    pub start: f64,
    pub end: Option<f64>,
    pub kind: SectionKind,
}

impl Version {
    pub fn synced(&self) -> bool {
        self.lines.first().is_some_and(|line| line.time.is_some())
    }

    pub fn active_line(&self, time: f64) -> Option<usize> {
        self.synced().then_some(())?;
        self.lines
            .partition_point(|line| line.time.is_some_and(|start| time >= start))
            .checked_sub(1)
    }

    pub(crate) fn sections(&self) -> &[Section] {
        self.sections.get_or_init(|| lyric_sections(&self.lines))
    }
}

fn lyric_sections(lines: &[Line]) -> Vec<Section> {
    let tagged: Vec<_> = lines
        .iter()
        .filter_map(|line| {
            let time = line.time?;
            let text = line.text.trim();
            let tag = text
                .strip_prefix('[')
                .and_then(|tag| tag.split_once(']'))
                .or_else(|| text.strip_prefix('(').and_then(|tag| tag.split_once(')')))?;
            let kind = match tag
                .0
                .trim()
                .split(|ch: char| ch.is_ascii_whitespace() || ch == ':')
                .next()?
                .to_ascii_lowercase()
                .as_str()
            {
                "verse" => Some(SectionKind::Verse),
                "chorus" => Some(SectionKind::Chorus),
                "intro" | "outro" | "bridge" | "pre-chorus" | "post-chorus" | "refrain"
                | "hook" | "instrumental" | "interlude" | "solo" | "break" | "breakdown" => None,
                _ => return None,
            };
            Some((time, kind))
        })
        .collect();
    if tagged.iter().any(|(_, kind)| kind.is_some()) {
        return tagged
            .iter()
            .enumerate()
            .filter_map(|(index, &(start, kind))| {
                Some(Section {
                    start,
                    end: tagged.get(index + 1).map(|&(time, _)| time),
                    kind: kind?,
                })
            })
            .collect();
    }

    let timed: Vec<_> = lines
        .iter()
        .filter_map(|line| {
            let time = line.time?;
            let words = plain_identity(&line.text);
            (words.chars().count() >= 8).then_some((time, words))
        })
        .collect();
    let mut pairs: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (index, pair) in timed.windows(2).enumerate() {
        let [(first_time, first), (second_time, second)] = pair else {
            continue;
        };
        if first != second && second_time - first_time <= 12. {
            pairs.entry((first, second)).or_default().push(index);
        }
    }
    let mut repeated = vec![false; timed.len()];
    for positions in pairs.values() {
        if timed[*positions.last().unwrap()].0 - timed[positions[0]].0 >= 15. {
            for &index in positions {
                repeated[index] = true;
            }
        }
    }

    let mut sections = Vec::new();
    let lyric_times: Vec<_> = lines.iter().filter_map(|line| line.time).collect();
    let mut verse_start = 0;
    let mut index = 0;
    while index < repeated.len() {
        if !repeated[index] {
            index += 1;
            continue;
        }
        let chorus_start = timed[index].0;
        if index.saturating_sub(verse_start) >= 3 && chorus_start - timed[verse_start].0 >= 8. {
            sections.push(Section {
                start: timed[verse_start].0,
                end: Some(chorus_start),
                kind: SectionKind::Verse,
            });
        }
        while repeated[index] {
            index += 1;
        }
        let last_line = timed[index].0;
        let next_line = lyric_times.partition_point(|&time| time <= last_line);
        index += 1;
        sections.push(Section {
            start: chorus_start,
            end: lyric_times.get(next_line).copied(),
            kind: SectionKind::Chorus,
        });
        verse_start = index;
    }
    sections
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Background {
    #[default]
    Fluid,
    Grid,
    Mosaic,
    Strips,
    Orbit,
    Aurora,
    Prism,
    Focus,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Blur {
    #[default]
    Gaussian,
    Directional,
    Liquid,
    Bloom,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Morph {
    #[default]
    Drift,
    Liquid,
    Wave,
    Ripple,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Scene {
    #[default]
    Artwork,
    Designed,
    Vivid,
    Minimal,
    Contrast,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Look {
    pub scene: Scene,
    pub background: Background,
    pub blur: Blur,
    pub morph: Morph,
    pub animated: bool,
    pub reactive: bool,
    pub interactive: bool,
    pub effect: u16,
    pub artwork_opacity: u16,
    pub artwork_blur: u16,
    pub speed: u16,
    pub depth: u16,
    pub reactive_strength: u16,
    pub shade: u16,
    pub fade_ms: u16,
    pub ambient_text: bool,
    pub font_size: u16,
    pub glow: u16,
    pub inactive_opacity: u16,
    pub lead_ms: u16,
    pub highlight_ms: u16,
    pub scroll_ms: u16,
    pub lines_before: u16,
    pub lines_after: u16,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            scene: Scene::Minimal,
            background: Background::Aurora,
            blur: Blur::Directional,
            morph: Morph::Liquid,
            animated: true,
            reactive: false,
            interactive: false,
            effect: 160,
            artwork_opacity: 73,
            artwork_blur: 58,
            speed: 13,
            depth: 94,
            reactive_strength: 29,
            shade: 68,
            fade_ms: 480,
            ambient_text: true,
            font_size: 42,
            glow: 18,
            inactive_opacity: 32,
            lead_ms: 125,
            highlight_ms: 180,
            scroll_ms: 260,
            lines_before: 5,
            lines_after: 5,
        }
    }
}

impl Look {
    const BALANCED: Self = Self {
        scene: Scene::Artwork,
        background: Background::Fluid,
        blur: Blur::Gaussian,
        morph: Morph::Drift,
        animated: true,
        reactive: true,
        interactive: false,
        effect: 100,
        artwork_opacity: 64,
        artwork_blur: 88,
        speed: 24,
        depth: 50,
        reactive_strength: 100,
        shade: 100,
        fade_ms: 560,
        ambient_text: true,
        font_size: 40,
        glow: 100,
        inactive_opacity: 68,
        lead_ms: 120,
        highlight_ms: 220,
        scroll_ms: 300,
        lines_before: 5,
        lines_after: 5,
    };

    pub fn presets() -> [(&'static str, Self); 4] {
        [
            ("Balanced", Self::BALANCED),
            (
                "Vivid",
                Self {
                    scene: Scene::Vivid,
                    background: Background::Prism,
                    effect: 150,
                    artwork_opacity: 78,
                    artwork_blur: 68,
                    speed: 16,
                    reactive_strength: 145,
                    shade: 82,
                    fade_ms: 480,
                    font_size: 42,
                    glow: 145,
                    inactive_opacity: 62,
                    highlight_ms: 180,
                    scroll_ms: 260,
                    ..Self::BALANCED
                },
            ),
            (
                "Minimal",
                Self {
                    scene: Scene::Minimal,
                    background: Background::Focus,
                    animated: false,
                    reactive: false,
                    effect: 55,
                    artwork_opacity: 30,
                    artwork_blur: 120,
                    speed: 48,
                    reactive_strength: 0,
                    fade_ms: 240,
                    ambient_text: false,
                    font_size: 38,
                    glow: 0,
                    inactive_opacity: 50,
                    highlight_ms: 160,
                    scroll_ms: 220,
                    lines_before: 3,
                    lines_after: 3,
                    ..Self::BALANCED
                },
            ),
            (
                "High contrast",
                Self {
                    scene: Scene::Contrast,
                    background: Background::Focus,
                    animated: false,
                    reactive: false,
                    effect: 45,
                    artwork_opacity: 20,
                    artwork_blur: 120,
                    speed: 48,
                    reactive_strength: 0,
                    fade_ms: 160,
                    ambient_text: false,
                    font_size: 48,
                    glow: 0,
                    inactive_opacity: 32,
                    lead_ms: 0,
                    highlight_ms: 100,
                    scroll_ms: 180,
                    lines_before: 3,
                    lines_after: 3,
                    ..Self::BALANCED
                },
            ),
        ]
    }

    pub fn preset_name(self) -> Option<&'static str> {
        if self == Self::default() {
            Some("Default")
        } else {
            Self::presets()
                .into_iter()
                .find_map(|(name, look)| (self == look).then_some(name))
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub look: Look,
    pub custom_look: Option<Look>,
    pub mini: bool,
    pub reduce_motion: bool,
    pub offset_ms: i32,
    pub tracks: Vec<TrackPreferences>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TrackPreferences {
    pub id: String,
    pub offset_ms: Option<i32>,
    pub version: Option<String>,
}

impl Preferences {
    pub fn track(&self, id: &str) -> Option<&TrackPreferences> {
        self.tracks.iter().find(|entry| entry.id == id)
    }

    pub fn offset(&self, id: &str) -> i32 {
        self.track(id)
            .and_then(|entry| entry.offset_ms)
            .unwrap_or(self.offset_ms)
            .clamp(-300_000, 300_000)
    }

    pub fn edit_track(&mut self, id: &str, edit: impl FnOnce(&mut TrackPreferences)) {
        let mut entry = self
            .tracks
            .iter()
            .position(|entry| entry.id == id)
            .map(|index| self.tracks.remove(index))
            .unwrap_or_else(|| TrackPreferences {
                id: id.into(),
                ..Default::default()
            });
        edit(&mut entry);
        if entry.offset_ms.is_some() || entry.version.is_some() {
            self.tracks.insert(0, entry);
        }
        self.tracks.truncate(100);
    }
}

pub struct Lyrics {
    request: u64,
    track: Track,
    providers: [ProviderLyrics; 2],
}

#[derive(Default)]
struct ProviderLyrics {
    versions: Vec<Arc<Version>>,
    pending: bool,
    failed: bool,
    skipped: bool,
}

impl Lyrics {
    pub fn versions(&self) -> impl Iterator<Item = &Arc<Version>> {
        self.providers
            .iter()
            .flat_map(|provider| &provider.versions)
    }

    pub fn loading(&self) -> bool {
        self.providers.iter().any(|provider| provider.pending)
    }

    pub fn failed(&self) -> bool {
        self.providers.iter().any(|provider| provider.failed)
    }
}

#[derive(Clone)]
struct Job {
    request: u64,
    track: Track,
}

pub struct Loader {
    senders: [async_channel::Sender<Job>; 2],
    request: u64,
    entries: VecDeque<Lyrics>,
}

impl Loader {
    pub fn new(catalog: Catalog, updates: async_channel::Sender<Event>) -> Self {
        let senders = [Source::Native, Source::Lrclib].map(|source| {
            let (tx, rx) = async_channel::bounded::<Job>(1);
            let updates = updates.clone();
            let catalog = catalog.clone();
            thread::spawn(move || {
                while let Ok(job) = rx.recv_blocking() {
                    let result = match source {
                        Source::Native => native(&catalog, &job.track),
                        Source::Lrclib => lrclib(&job.track),
                    }
                    .map(|versions| versions.into_iter().map(Arc::new).collect());
                    if updates
                        .send_blocking(Event::Lyrics(job.request, source, result))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            tx
        });
        Self {
            senders,
            request: 0,
            entries: VecDeque::new(),
        }
    }

    pub(crate) fn seed_profile(&mut self, track: Track) {
        self.entries.retain(|entry| entry.track.id != track.id);
        self.request += 1;
        let mut providers: [ProviderLyrics; 2] = Default::default();
        let lines = (0..120)
            .map(|i| Line {
                time: Some(i as f64 * 0.5),
                text: format!("Benchmark lyric line {i} for the theater"),
            })
            .collect();
        providers[0].versions.push(Arc::new(Version {
            id: "benchmark".into(),
            name: "Benchmark".into(),
            lines,
            instrumental: false,
            sections: OnceLock::new(),
        }));
        self.entries.push_front(Lyrics {
            request: self.request,
            track,
            providers,
        });
        self.entries.truncate(8);
    }

    pub fn entry(&self, id: &str) -> Option<&Lyrics> {
        self.entries.iter().find(|entry| entry.track.id == id)
    }

    pub fn load(&mut self, track: &Track, duration: f64, force: bool) {
        let existing = self
            .entries
            .iter()
            .position(|entry| entry.track.id == track.id);
        if !force
            && existing.is_some_and(|index| {
                let entry = &self.entries[index];
                entry.track.title == track.title
                    && entry.track.artist == track.artist
                    && !entry.providers.iter().any(|provider| provider.skipped)
            })
        {
            return;
        }
        let mut track = track.clone();
        if duration > 0. {
            track.duration = duration.round() as u32;
        }
        self.request += 1;
        let mut providers = existing
            .and_then(|index| self.entries.remove(index))
            .map_or_else(Default::default, |entry| entry.providers);
        for provider in &mut providers {
            provider.pending = true;
            provider.skipped = false;
            provider.failed = false;
        }
        self.entries.push_front(Lyrics {
            request: self.request,
            track: track.clone(),
            providers,
        });
        self.entries.truncate(8);
        let job = Job {
            request: self.request,
            track,
        };
        for (index, sender) in self.senders.iter().enumerate() {
            if let Ok(Some(dropped)) = sender.force_send(job.clone())
                && let Some(entry) = self
                    .entries
                    .iter_mut()
                    .find(|entry| entry.request == dropped.request)
            {
                entry.providers[index].pending = false;
                entry.providers[index].skipped = true;
            }
        }
    }

    pub fn receive(&mut self, request: u64, source: Source, result: Result<Vec<Arc<Version>>>) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.request == request)
        {
            let provider = &mut entry.providers[source.index()];
            provider.pending = false;
            match result {
                Ok(versions) if !versions.is_empty() => provider.versions = versions,
                Err(_) => provider.failed = true,
                _ => {}
            }
        }
    }
}

#[derive(Default)]
pub struct TheaterState {
    pub track_id: String,
    pub version: String,
    pub entered: Option<Instant>,
    pub last_frame: Option<Instant>,
    pub phase_track: String,
    pub phase: f32,
    pub scroll: gpui::ScrollHandle,
    pub active: Option<usize>,
    pub previous: Option<usize>,
    pub changed: Option<Instant>,
    pub follow_from: gpui::Pixels,
    pub follow_offset: gpui::Pixels,
    pub timing: bool,
    pub timing_scroll_to: Option<usize>,
    pub selected: Option<usize>,
    pub offset_input: Option<crate::ui::input::Input>,
    pub offset_invalid: bool,
    pub versions_open: bool,
    pub settings_open: bool,
    pub settings_tab: TheaterSettingsTab,
    pub settings_scroll: gpui::ScrollHandle,
    pub number_edit: Option<TheaterNumberEdit>,
    pub shaped_layout: Option<(gpui::Pixels, gpui::Pixels)>,
    pub shaped_version: Option<Arc<Version>>,
    pub shaped_lines: HashMap<usize, ShapedLyric>,
    pub shaped_offsets: Option<std::rc::Rc<[gpui::Pixels]>>,
    pub lyric_loading: Option<Instant>,
    pub lyric_reveal: Option<Instant>,
    pub version_changed_at: Option<Instant>,
    pub outgoing_lyrics: Vec<PaintedLyric>,
    pub painted_lyrics: std::rc::Rc<std::cell::RefCell<Vec<PaintedLyric>>>,
    pub advanced: bool,
    pub artwork: Option<crate::ui::artwork::TheaterArtwork>,
    pub artwork_task: Option<((gpui::ImageId, Blur, u16), gpui::Task<()>)>,
}

pub struct TheaterNumberEdit {
    pub label: &'static str,
    pub input: crate::ui::input::Input,
    pub range: (i32, i32),
    pub units_per_value: i32,
    pub suffix: &'static str,
    pub invalid: bool,
    pub apply: Box<dyn FnOnce(&mut Desk, i32)>,
}

impl TheaterNumberEdit {
    fn value(&self) -> Option<i32> {
        let text = self.input.value.trim();
        let text = text.strip_suffix(self.suffix.trim()).unwrap_or(text).trim();
        let value = text
            .replace(',', ".")
            .replace('−', "-")
            .parse::<f64>()
            .ok()?
            * f64::from(self.units_per_value);
        let rounded = value.round();
        let (min, max) = self.range;
        ((value - rounded).abs() < 1e-7 && (f64::from(min)..=f64::from(max)).contains(&rounded))
            .then_some(rounded as i32)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum TheaterSettingsTab {
    #[default]
    Presets,
    Artwork,
    Lyrics,
}

#[derive(Clone)]
pub struct PaintedLyric {
    pub active: bool,
    pub bounds: gpui::Bounds<gpui::Pixels>,
    pub viewport: gpui::Bounds<gpui::Pixels>,
    pub lyric: ShapedLyric,
    pub font_size: gpui::Pixels,
    pub line_height: gpui::Pixels,
    pub alpha: f32,
}

pub struct PrecomputedGlyph {
    pub row: u16,
    pub x: gpui::Pixels,
    pub font_id: gpui::FontId,
    pub glyph_id: gpui::GlyphId,
    pub is_emoji: bool,
}

pub struct PrecomputedLyric {
    pub line_count: usize,
    pub row_baselines: Vec<gpui::Pixels>,
    pub glyphs: Vec<PrecomputedGlyph>,
}

pub type ShapedLyric = std::rc::Rc<PrecomputedLyric>;

impl Desk {
    pub fn commit_theater_number(&mut self) {
        let Some(mut edit) = self.theater.number_edit.take() else {
            return;
        };
        if let Some(value) = edit.value() {
            (edit.apply)(self, value);
        } else {
            edit.invalid = true;
            self.theater.number_edit = Some(edit);
        }
    }

    pub fn toggle_lyrics(&mut self) {
        self.toggle_panel(Page::Lyrics);
    }

    pub fn commit_lyrics_offset(&mut self) {
        let Some(input) = self.theater.offset_input.as_ref() else {
            return;
        };
        let Some(id) = self.state.track.as_ref().map(|track| track.id.clone()) else {
            return;
        };
        if let Ok(seconds) = input.value.trim().replace(',', ".").parse::<f64>()
            && (-300. ..=300.).contains(&seconds)
        {
            self.theater.offset_input = None;
            self.theater.offset_invalid = false;
            self.set_lyrics_offset(&id, Some((seconds * 1000.).round() as i32));
        } else {
            self.theater.offset_invalid = true;
        }
    }

    pub fn ensure_lyrics(&mut self, force: bool) {
        if let Some(track) = &self.state.track {
            if force
                && self
                    .lyrics
                    .entry(&track.id)
                    .is_some_and(|entry| entry.loading())
            {
                return;
            }
            self.lyrics.load(track, self.state.duration, force);
        }
    }

    pub fn lyrics_version(&self, track: &Track) -> Option<Arc<Version>> {
        let entry = self.lyrics.entry(&track.id)?;
        if let Some(id) = self
            .library
            .data
            .lyrics
            .track(&track.id)
            .and_then(|entry| entry.version.as_deref())
            && let Some(version) = entry.versions().find(|version| version.id == id)
        {
            return Some(version.clone());
        }
        entry
            .versions()
            .min_by_key(|version| (version.instrumental, !version.synced()))
            .cloned()
    }

    pub fn set_lyrics_offset(&mut self, id: &str, value: Option<i32>) {
        self.edit(|library| {
            library.lyrics.edit_track(id, |entry| {
                entry.offset_ms = value.map(|value| value.clamp(-300_000, 300_000))
            });
            Ok(())
        });
    }
}

fn native(catalog: &Catalog, track: &Track) -> Result<Vec<Version>> {
    profile_scope!("native");
    if track.id.len() != 11
        || !track
            .id
            .bytes()
            .all(|value| value.is_ascii_alphanumeric() || matches!(value, b'-' | b'_'))
    {
        return Ok(Vec::new());
    }
    let next = catalog.post_innertube(
        "next",
        json!({"videoId": track.id, "enablePersistentPlaylistPanel": true, "isAudioOnly": true}),
    )?;
    let id = next.pointer("/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs")
        .and_then(Value::as_array).into_iter().flatten()
        .filter_map(|tab| tab.pointer("/tabRenderer/endpoint/browseEndpoint/browseId")?.as_str())
        .find(|id| id.starts_with("MPLYt"));
    let Some(id) = id else {
        return Ok(Vec::new());
    };
    let data = catalog
        .post_innertube_mobile("browse", json!({"browseId": id}))
        .unwrap_or(Value::Null);
    let mut versions = Vec::new();
    if let Some(model) = data.pointer(
        "/contents/elementRenderer/newElement/type/componentType/model/timedLyricsModel/lyricsData",
    ) && let Some(raw) = model["timedLyricsData"].as_array()
    {
        let mut lines: Vec<_> = raw
            .iter()
            .take(2000)
            .filter_map(|row| {
                let time = &row["cueRange"]["startTimeMilliseconds"];
                let time = time
                    .as_f64()
                    .or_else(|| time.as_str()?.parse().ok())
                    .filter(|time| (0. ..=86_400_000.).contains(time))
                    .map(|time| time / 1000.);
                Some(Line {
                    time,
                    text: row["lyricLine"].as_str()?.trim().replace(['\r', '\n'], " "),
                })
            })
            .collect();
        if lines.iter().any(|line| !line.text.is_empty()) {
            if lines.iter().any(|line| line.time.is_none())
                || !lines.windows(2).all(|pair| pair[0].time <= pair[1].time)
            {
                lines.iter_mut().for_each(|line| line.time = None);
            }
            let credit = model["sourceMessage"].as_str().unwrap_or("YouTube Music");
            let lower = credit.to_ascii_lowercase();
            let name = if lower.contains("musixmatch") {
                "Musixmatch"
            } else if lower.contains("lyricfind") {
                "LyricFind"
            } else {
                "YouTube Music"
            };
            versions.push(Version {
                id: "youtube".into(),
                name: name.into(),
                lines,
                instrumental: false,
                sections: OnceLock::new(),
            });
        }
    }
    if versions.is_empty() {
        let data = catalog.post_innertube("browse", json!({"browseId": id}))?;
        if let Some(shelf) =
            data.pointer("/contents/sectionListRenderer/contents/0/musicDescriptionShelfRenderer")
        {
            let runs = |key: &str| {
                shelf[key]["runs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|run| run["text"].as_str())
                    .collect::<String>()
            };
            let lines = plain_lines(&runs("description"));
            if !lines.is_empty() {
                versions.push(Version {
                    id: "youtube".into(),
                    name: "YouTube Music".into(),
                    lines,
                    instrumental: false,
                    sections: OnceLock::new(),
                });
            }
        }
    }
    Ok(versions)
}

fn plain_lines(text: &str) -> Vec<Line> {
    text.lines()
        .take(2000)
        .filter(|line| !line.trim().is_empty())
        .map(|line| Line {
            time: None,
            text: line.trim().into(),
        })
        .collect()
}

fn parse_lrc(text: &str) -> Vec<Line> {
    let offset_ms: f64 = text
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("[offset:")?
                .strip_suffix(']')?
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(0.);
    let mut lines = Vec::new();
    for raw in text.lines().take(2000) {
        let mut remainder = raw.trim();
        let mut timestamps = Vec::new();
        while let Some((stamp, next)) = remainder
            .strip_prefix('[')
            .and_then(|tag| tag.split_once(']'))
        {
            let Some((minutes, seconds)) = stamp
                .split_once(':')
                .and_then(|(m, s)| Some((m.parse::<u32>().ok()?, s.parse::<f64>().ok()?)))
            else {
                break;
            };
            if !(0. ..60.).contains(&seconds) || minutes > 1440 {
                break;
            }
            timestamps.push((f64::from(minutes) * 60. + seconds + offset_ms / 1000.).max(0.));
            remainder = next;
        }
        lines.extend(timestamps.into_iter().map(|time| Line {
            time: Some(time),
            text: remainder.trim().into(),
        }));
    }
    lines.sort_by(|left, right| {
        left.time
            .partial_cmp(&right.time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    lines.dedup_by(|a, b| a.time == b.time && a.text == b.text);
    if !lines.iter().any(|line| !line.text.is_empty()) {
        lines.clear();
    }
    lines
}

fn plain_identity(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn lrclib(track: &Track) -> Result<Vec<Version>> {
    profile_scope!("lrclib");
    if track.artist.trim().is_empty() || track.title.trim().is_empty() {
        return Ok(Vec::new());
    }
    let net = crate::core::network::NetClient::shared()?;
    let artists = track.credits();
    let primary = artists
        .first()
        .map_or(track.artist.as_str(), |artist| artist.name.as_str());
    let mut endpoint = Url::parse("https://lrclib.net/api/search")?;
    endpoint
        .query_pairs_mut()
        .append_pair("track_name", &track.title)
        .append_pair("artist_name", primary);
    let raw = net.get_bytes(
        endpoint.as_str(),
        &[("user-agent", concat!("Sona/", env!("CARGO_PKG_VERSION")))],
        4 * 1024 * 1024,
        Duration::from_secs(8),
    )?;
    let records: Vec<Value> = serde_json::from_slice(&raw)?;
    let title = plain_identity(&track.title);
    let all_artists = plain_identity(&track.artist);
    let primary = plain_identity(primary);
    let album = plain_identity(&track.album);
    let mut matches = Vec::new();
    for record in records {
        let Some(id) = record["id"].as_u64() else {
            continue;
        };
        let name = record["trackName"].as_str().unwrap_or_default();
        let artist = plain_identity(record["artistName"].as_str().unwrap_or_default());
        if plain_identity(name) != title
            || !(artist == all_artists || artist == primary || artist.starts_with(&primary))
        {
            continue;
        }
        let duration = record["duration"].as_f64().unwrap_or_default();
        let drift = (duration - f64::from(track.duration)).abs();
        if track.duration > 0
            && duration > 0.
            && drift > (f64::from(track.duration) * 0.08).clamp(6., 18.)
        {
            continue;
        }
        let release = record["albumName"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or("Unknown release");
        let mut lines = parse_lrc(record["syncedLyrics"].as_str().unwrap_or_default());
        if lines.is_empty() {
            lines = plain_lines(record["plainLyrics"].as_str().unwrap_or_default());
        }
        let instrumental = lines.is_empty() && record["instrumental"].as_bool().unwrap_or_default();
        if lines.is_empty() && !instrumental {
            continue;
        }
        let version = Version {
            id: format!("lrclib:{id}"),
            name: release.into(),
            lines,
            instrumental,
            sections: OnceLock::new(),
        };
        let other_release = !album.is_empty() && plain_identity(release) != album;
        matches.push((
            (instrumental, !version.synced(), other_release, drift as u32),
            version,
        ));
    }
    matches.sort_by_key(|(score, _)| *score);
    if matches
        .iter()
        .any(|(_, version)| version.lines.len() >= 2000)
    {
        bail!("Invalid lyrics response");
    }
    Ok(matches
        .into_iter()
        .take(20)
        .map(|(_, version)| version)
        .collect())
}

pub use super::lyrics_data::*;
use crate::{
    core::app::{Desk, Page},
    library::catalog::Track,
};
use std::{collections::HashMap, sync::Arc, time::Instant};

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
    pub shaped_layout: Option<(gpui::Pixels, gpui::Pixels, LyricsFont)>,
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

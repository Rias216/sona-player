pub(super) use super::palette::mix_color;
use super::palette::{Palette as SharedPalette, SONA};
pub(super) use crate::library::{CustomTheme, Theme};
use std::cell::Cell;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette {
    pub background: u32,
    pub glow: u32,
    pub panel: u32,
    pub chrome: u32,
    pub surface: u32,
    pub surface_end: u32,
    pub elevated: u32,
    pub active: u32,
    pub border: u32,
    pub outline: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub text: u32,
    pub heading: u32,
    pub muted: u32,
    pub wave: u32,
}

impl Palette {
    const fn from_shared(colors: SharedPalette) -> Self {
        Self {
            background: colors.shell,
            glow: colors.home_glow,
            panel: colors.panel,
            chrome: colors.chrome,
            surface: colors.card[0],
            surface_end: colors.card[1],
            elevated: colors.elevated,
            active: colors.active,
            border: colors.border,
            outline: colors.outline,
            accent: colors.accent,
            on_accent: colors.on_accent,
            text: colors.text,
            heading: colors.heading,
            muted: colors.muted,
            wave: colors.home_line,
        }
    }

    pub(super) fn blend(from: Self, to: Self, amount: f32) -> Self {
        let mix = |from, to| mix_color(from, to, amount);
        Self {
            background: mix(from.background, to.background),
            glow: mix(from.glow, to.glow),
            panel: mix(from.panel, to.panel),
            chrome: mix(from.chrome, to.chrome),
            surface: mix(from.surface, to.surface),
            surface_end: mix(from.surface_end, to.surface_end),
            elevated: mix(from.elevated, to.elevated),
            active: mix(from.active, to.active),
            border: mix(from.border, to.border),
            outline: mix(from.outline, to.outline),
            accent: mix(from.accent, to.accent),
            on_accent: mix(from.on_accent, to.on_accent),
            text: mix(from.text, to.text),
            heading: mix(from.heading, to.heading),
            muted: mix(from.muted, to.muted),
            wave: mix(from.wave, to.wave),
        }
    }
}

impl Theme {
    pub(super) fn colors(self, custom: CustomTheme, dark_accent: Option<u32>) -> Palette {
        Palette::from_shared(self.palette(custom, dark_accent))
    }
}

thread_local! { static PALETTE: Cell<Palette> = const { Cell::new(Palette::from_shared(SONA)) }; }

pub(super) fn palette() -> Palette {
    PALETTE.get()
}

pub(super) fn set_palette(value: Palette) {
    PALETTE.set(value);
}

pub(super) fn alpha_rgba(rgb: u32, alpha: u8) -> gpui::Rgba {
    gpui::rgba(((rgb & 0x00ff_ffff) << 8) | u32::from(alpha))
}

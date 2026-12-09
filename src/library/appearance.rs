use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ThemeChoice {
    Sona,
    Dark,
    Preset(u64),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ThemePreset {
    pub name: String,
    pub colors: ThemeColors,
    #[serde(skip, default = "next_theme_preset_key")]
    pub(super) key: u64,
}

pub(super) fn next_theme_preset_key() -> u64 {
    static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
    NEXT_KEY.fetch_add(1, Ordering::Relaxed)
}

impl PartialEq for ThemePreset {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.colors == other.colors
    }
}

impl Eq for ThemePreset {}

impl ThemePreset {
    const CODE_PREFIX: &str = "sona-theme:v1:";

    pub fn new(name: &str, colors: ThemeColors) -> Result<Self> {
        let name = name.trim();
        ensure!(!name.is_empty(), "Enter a preset name");
        ensure!(
            !name.chars().any(char::is_control),
            "Use a single line for the preset name"
        );
        ensure!(colors.is_valid(), "Invalid theme colors");
        Ok(Self {
            name: name.into(),
            colors,
            key: next_theme_preset_key(),
        })
    }

    pub(crate) fn key(&self) -> u64 {
        self.key
    }

    pub fn share_code(&self) -> Result<String> {
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?);
        Ok(format!("{}{payload}", Self::CODE_PREFIX))
    }

    pub fn from_share_code(code: &str) -> Result<Self> {
        let payload = code
            .trim()
            .strip_prefix(Self::CODE_PREFIX)
            .context("Invalid theme code")?;
        let decoded = URL_SAFE_NO_PAD
            .decode(payload)
            .context("Invalid theme code")?;
        let preset: Self = serde_json::from_slice(&decoded).context("Invalid theme code")?;
        Self::new(&preset.name, preset.colors)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "theme", rename_all = "snake_case")]
pub enum ThemeColors {
    Sona,
    Dark { accent: Option<u32> },
    Custom { accent: u32, background: u32 },
}

impl ThemeColors {
    pub fn is_valid(self) -> bool {
        let (_, custom, dark_accent) = self.selection();
        custom.accent <= 0xffffff
            && custom.background <= 0xffffff
            && dark_accent.is_none_or(|accent| accent <= 0xffffff)
    }

    pub fn capture(theme: Theme, custom: CustomTheme, dark_accent: Option<u32>) -> Self {
        match theme {
            Theme::Sona => Self::Sona,
            Theme::Dark => Self::Dark {
                accent: dark_accent,
            },
            Theme::Custom => Self::Custom {
                accent: custom.accent,
                background: custom.background,
            },
        }
    }

    pub fn selection(self) -> (Theme, CustomTheme, Option<u32>) {
        match self {
            Self::Sona => (Theme::Sona, CustomTheme::default(), None),
            Self::Dark { accent } => (Theme::Dark, CustomTheme::default(), accent),
            Self::Custom { accent, background } => {
                (Theme::Custom, CustomTheme { accent, background }, None)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ThemeHsv {
    pub hue: f32,
    pub saturation: f32,
    pub value: f32,
}

impl ThemeHsv {
    pub fn from_rgb(color: u32, previous_hue: f32) -> Self {
        let [r, g, b] = [16, 8, 0].map(|shift| ((color >> shift) & 255) as f32 / 255.);
        let value = r.max(g).max(b);
        let delta = value - r.min(g).min(b);
        let hue = if delta == 0. {
            previous_hue
        } else {
            let sector = if value == r {
                (g - b) / delta
            } else if value == g {
                2. + (b - r) / delta
            } else {
                4. + (r - g) / delta
            };
            sector.rem_euclid(6.) / 6.
        };
        Self {
            hue,
            saturation: if value == 0. { 0. } else { delta / value },
            value,
        }
    }

    pub fn rgb(self) -> u32 {
        let sector = self.hue.rem_euclid(1.) * 6.;
        let chroma = self.value * self.saturation;
        let secondary = chroma * (1. - (sector % 2. - 1.).abs());
        let base = self.value - chroma;
        let [r, g, b] = match sector as usize {
            0 => [chroma, secondary, 0.],
            1 => [secondary, chroma, 0.],
            2 => [0., chroma, secondary],
            3 => [0., secondary, chroma],
            4 => [secondary, 0., chroma],
            _ => [chroma, 0., secondary],
        }
        .map(|v| ((v + base) * 255.).round() as u32);
        (r << 16) | (g << 8) | b
    }
}

pub(crate) fn hex_color(text: &str) -> Option<u32> {
    let text = text.trim();
    let text = text.strip_prefix('#').unwrap_or(text);
    if text.len() == 6 && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        u32::from_str_radix(text, 16).ok()
    } else {
        None
    }
}

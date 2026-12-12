#[cfg(not(any(target_os = "android", target_os = "ios")))]
use crate::playback::lyrics::LyricsFont;
use gpui::TextSystem;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use gpui::{Font, FontWeight};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiFont {
    #[default]
    Figtree,
    GeistOtf,
    InstrumentSans,
    InterOtf,
    InterTtf,
    PlusJakartaSans,
    Onest,
}

impl UiFont {
    pub const OPTIONS: [Self; 7] = [
        Self::Figtree,
        Self::GeistOtf,
        Self::InstrumentSans,
        Self::InterOtf,
        Self::InterTtf,
        Self::PlusJakartaSans,
        Self::Onest,
    ];

    pub fn family(self) -> &'static str {
        match self {
            Self::Figtree => "Figtree",
            Self::GeistOtf => "Geist",
            Self::InstrumentSans => "Instrument Sans",
            Self::InterOtf => "Inter",
            // DirectWrite needs distinct family names to select both Inter formats.
            Self::InterTtf => "Inter TT",
            Self::PlusJakartaSans => "Plus Jakarta Sans",
            Self::Onest => "Onest",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::GeistOtf => "Geist (OTF)",
            Self::InterOtf => "Inter (OTF)",
            Self::InterTtf => "Inter (TTF)",
            _ => self.family(),
        }
    }

    fn preview_face(self) -> Cow<'static, [u8]> {
        macro_rules! face {
            ($dir:literal, $name:literal, $ext:literal) => {
                Cow::Borrowed(
                    include_bytes!(concat!(
                        "../../assets/fonts/",
                        $dir,
                        "/",
                        $name,
                        "-Medium.",
                        $ext
                    ))
                    .as_slice(),
                )
            };
        }
        match self {
            Self::Figtree => face!("figtree_ttf", "Figtree", "ttf"),
            Self::GeistOtf => face!("geist_otf", "Geist", "otf"),
            Self::InstrumentSans => face!("instrument_ttf", "InstrumentSans", "ttf"),
            Self::InterOtf => face!("inter_otf", "Inter", "otf"),
            Self::InterTtf => face!("inter_ttf", "Inter", "ttf"),
            Self::PlusJakartaSans => face!("jakarta_ttf", "PlusJakartaSans", "ttf"),
            Self::Onest => face!("onest_ttf", "Onest", "ttf"),
        }
    }

    fn faces(self) -> [Cow<'static, [u8]>; 4] {
        macro_rules! faces {
            ($dir:literal, $name:literal, $ext:literal) => {
                faces!($dir, $name, $ext; "Regular", "Medium", "SemiBold", "Bold")
            };
            ($dir:literal, $name:literal, $ext:literal; $($weight:literal),+) => {
                [$(Cow::Borrowed(include_bytes!(concat!(
                    "../../assets/fonts/", $dir, "/", $name, "-", $weight, ".", $ext
                )).as_slice())),+]
            };
        }
        match self {
            Self::Figtree => faces!("figtree_ttf", "Figtree", "ttf"),
            Self::GeistOtf => faces!("geist_otf", "Geist", "otf"),
            Self::InstrumentSans => faces!("instrument_ttf", "InstrumentSans", "ttf"),
            Self::InterOtf => faces!("inter_otf", "Inter", "otf"),
            Self::InterTtf => faces!("inter_ttf", "Inter", "ttf"),
            Self::PlusJakartaSans => faces!("jakarta_ttf", "PlusJakartaSans", "ttf"),
            Self::Onest => faces!("onest_ttf", "Onest", "ttf"),
        }
    }
}

const ROBOTO_VARIABLE: &[u8] = include_bytes!("../../assets/fonts/Roboto-Variable.ttf");

// Core Text selects separate weights for Sona Roboto. The original font keeps its own names.
#[cfg(target_os = "macos")]
const ROBOTO_FACES: [&[u8]; 4] = [
    include_bytes!("../../assets/fonts/roboto_ttf/Roboto-Regular.ttf"),
    include_bytes!("../../assets/fonts/roboto_ttf/Roboto-Medium.ttf"),
    include_bytes!("../../assets/fonts/roboto_ttf/Roboto-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/roboto_ttf/Roboto-Bold.ttf"),
];

#[cfg(not(target_os = "macos"))]
const ROBOTO_FACES: [&[u8]; 1] = [ROBOTO_VARIABLE];

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) const THEATER_FONT_FAMILY: &str = if cfg!(target_os = "macos") {
    "Sona Roboto"
} else {
    "Roboto"
};

pub(crate) const EMBEDDED_FONT_COUNT: usize =
    ROBOTO_FACES.len() + cfg!(target_os = "macos") as usize + UiFont::OPTIONS.len() * 4;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(super) fn lyrics_font(choice: LyricsFont, weight: FontWeight) -> Font {
    match choice {
        LyricsFont::Roboto => Font {
            weight,
            ..gpui::font(THEATER_FONT_FAMILY)
        },
        LyricsFont::OriginalMac => Font {
            weight: if cfg!(target_os = "macos") {
                weight
            } else {
                FontWeight::NORMAL
            },
            ..gpui::font("Roboto")
        },
    }
}

fn roboto_faces() -> impl Iterator<Item = Cow<'static, [u8]>> {
    ROBOTO_FACES.into_iter().map(Cow::Borrowed)
}

pub(crate) fn load(text_system: &TextSystem, font: UiFont) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    if let Err(error) = text_system.add_fonts(vec![Cow::Borrowed(ROBOTO_VARIABLE)]) {
        eprintln!("Failed to load the original Mac lyrics font: {error}");
    }
    text_system.add_fonts(roboto_faces().chain(font.faces()).collect())
}

pub(crate) fn load_ui_fonts(
    text_system: &TextSystem,
    fonts: impl IntoIterator<Item = UiFont>,
) -> anyhow::Result<()> {
    text_system.add_fonts(fonts.into_iter().flat_map(UiFont::faces).collect())
}

pub(crate) fn load_ui_font_previews(
    text_system: &TextSystem,
    fonts: impl IntoIterator<Item = UiFont>,
) -> anyhow::Result<()> {
    text_system.add_fonts(fonts.into_iter().map(UiFont::preview_face).collect())
}

pub(crate) fn embedded() -> Vec<Cow<'static, [u8]>> {
    let mut fonts = Vec::with_capacity(EMBEDDED_FONT_COUNT);
    fonts.extend(roboto_faces());
    #[cfg(target_os = "macos")]
    fonts.push(Cow::Borrowed(ROBOTO_VARIABLE));
    fonts.extend(UiFont::OPTIONS.into_iter().flat_map(UiFont::faces));
    fonts
}

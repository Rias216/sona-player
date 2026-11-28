use gpui::TextSystem;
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
}

pub fn load(text_system: &TextSystem) -> anyhow::Result<()> {
    profile_scope!("load");
    text_system.add_fonts(embedded())
}

pub(crate) fn embedded() -> Vec<Cow<'static, [u8]>> {
    macro_rules! faces {
        ($dir:literal, $name:literal, $ext:literal) => {
            faces!($dir, $name, $ext; "Regular", "Medium", "SemiBold", "Bold")
        };
        ($dir:literal, $name:literal, $ext:literal; $($weight:literal),+) => {
            [$(Cow::Borrowed(include_bytes!(concat!(
                "../assets/fonts/", $dir, "/", $name, "-", $weight, ".", $ext
            )).as_slice())),+]
        };
    }

    let mut fonts = vec![Cow::Borrowed(
        include_bytes!("../assets/fonts/Roboto-Variable.ttf").as_slice(),
    )];
    fonts.extend(faces!("figtree_ttf", "Figtree", "ttf"));
    fonts.extend(faces!("geist_otf", "Geist", "otf"));
    fonts.extend(faces!("instrument_ttf", "InstrumentSans", "ttf"));
    fonts.extend(faces!("inter_otf", "Inter", "otf"));
    fonts.extend(faces!("inter_ttf", "Inter", "ttf"));
    fonts.extend(faces!("jakarta_ttf", "PlusJakartaSans", "ttf"));
    fonts.extend(faces!("onest_ttf", "Onest", "ttf"));
    fonts
}

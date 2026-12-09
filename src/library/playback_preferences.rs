use serde::{Deserialize, Serialize};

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

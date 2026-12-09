use crate::library::{CustomTheme, Theme};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Palette {
    pub shell: u32,
    pub panel: u32,
    pub sidebar: u32,
    pub chrome: u32,
    pub elevated: u32,
    pub hover: u32,
    pub active: u32,
    pub pill: u32,
    pub modal: u32,
    pub card: [u32; 2],
    pub border: u32,
    pub outline: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub on_accent: u32,
    pub text: u32,
    pub muted: u32,
    pub dim: u32,
    pub heading: u32,
    pub home_glow: u32,
    pub home_line: u32,
}

impl Palette {
    pub(crate) fn blend(self, to: Self, amount: f32) -> Self {
        let mix = |from, to| mix_color(from, to, amount);
        Self {
            shell: mix(self.shell, to.shell),
            panel: mix(self.panel, to.panel),
            sidebar: mix(self.sidebar, to.sidebar),
            chrome: mix(self.chrome, to.chrome),
            elevated: mix(self.elevated, to.elevated),
            hover: mix(self.hover, to.hover),
            active: mix(self.active, to.active),
            pill: mix(self.pill, to.pill),
            modal: mix(self.modal, to.modal),
            card: std::array::from_fn(|index| mix(self.card[index], to.card[index])),
            border: mix(self.border, to.border),
            outline: mix(self.outline, to.outline),
            accent: mix(self.accent, to.accent),
            accent_hover: mix(self.accent_hover, to.accent_hover),
            on_accent: mix(self.on_accent, to.on_accent),
            text: mix(self.text, to.text),
            muted: mix(self.muted, to.muted),
            dim: mix(self.dim, to.dim),
            heading: mix(self.heading, to.heading),
            home_glow: mix(self.home_glow, to.home_glow),
            home_line: mix(self.home_line, to.home_line),
        }
    }
}

pub(crate) const SONA: Palette = Palette {
    shell: 0x0e0e15,
    panel: 0x0d0e14,
    sidebar: 0x11111a,
    chrome: 0x13131e,
    elevated: 0x16161e,
    hover: 0x1c1c29,
    active: 0x252532,
    pill: 0x15151d,
    modal: 0x191922,
    card: [0x171720, 0x14141c],
    border: 0x252530,
    outline: 0x3c3848,
    accent: 0xd8d0ff,
    accent_hover: 0xe9e3ff,
    on_accent: 0x15111d,
    text: 0xf0eef7,
    muted: 0xaeacbd,
    dim: 0x878596,
    heading: 0xd8d6e8,
    home_glow: 0x262038,
    home_line: 0x9c7df2,
};

const DARK: Palette = Palette {
    shell: 0x121212,
    panel: 0x101010,
    sidebar: 0x171717,
    chrome: 0x1c1c1c,
    elevated: 0x202020,
    hover: 0x292929,
    active: 0x333333,
    pill: 0x1e1e1e,
    modal: 0x252525,
    card: [0x212121, 0x181818],
    border: 0x303030,
    outline: 0x454545,
    accent: 0xdadada,
    accent_hover: 0xf2f2f2,
    on_accent: 0x141414,
    text: 0xf1f1f1,
    muted: 0xbcbcbc,
    dim: 0xa3a3a3,
    heading: 0xe1e1e1,
    home_glow: 0x242424,
    home_line: 0xb3b3b3,
};

pub(crate) fn mix_color(from: u32, to: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let start = ((from >> shift) & 255) as f32;
        let end = ((to >> shift) & 255) as f32;
        ((start + (end - start) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn luminance(color: u32) -> f32 {
    let linear = |shift: u32| {
        let value = ((color >> shift) & 255) as f32 / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    linear(16) * 0.2126 + linear(8) * 0.7152 + linear(0) * 0.0722
}

fn readable_accent(color: u32, surface: u32) -> u32 {
    let minimum = 4.5 * (luminance(surface) + 0.05) - 0.05;
    if luminance(color) >= minimum {
        return color & 0xffffff;
    }
    let (mut low, mut high) = (0., 1.);
    for _ in 0..9 {
        let amount = (low + high) * 0.5;
        if luminance(mix_color(color, 0xffffff, amount)) >= minimum {
            high = amount;
        } else {
            low = amount;
        }
    }
    mix_color(color, 0xffffff, high)
}

impl Theme {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Sona => "Sona",
            Self::Dark => "Dark",
            Self::Custom => "Custom",
        }
    }

    pub(crate) fn palette(self, custom: CustomTheme, dark_accent: Option<u32>) -> Palette {
        match self {
            Self::Sona => SONA,
            Self::Dark => dark_accent.map_or(DARK, |color| {
                let accent = readable_accent(color, DARK.active);
                Palette {
                    accent,
                    accent_hover: mix_color(accent, 0xffffff, 0.34),
                    home_line: accent,
                    ..DARK
                }
            }),
            Self::Custom => {
                let peak = |color: u32| {
                    ((color >> 16) & 255)
                        .max((color >> 8) & 255)
                        .max(color & 255)
                };
                // Custom still uses dark surfaces; preserve the tint while keeping text readable.
                let panel = mix_color(
                    0,
                    custom.background,
                    26. / peak(custom.background).max(26) as f32,
                );
                let surface = |amount| mix_color(panel, 0xffffff, amount);
                let accent = readable_accent(custom.accent, surface(0.117));
                Palette {
                    shell: surface(0.012),
                    panel,
                    sidebar: surface(0.026),
                    chrome: surface(0.040),
                    elevated: surface(0.057),
                    hover: surface(0.085),
                    active: surface(0.117),
                    pill: surface(0.044),
                    modal: surface(0.067),
                    card: [surface(0.052), surface(0.032)],
                    border: surface(0.10),
                    outline: surface(0.19),
                    accent,
                    accent_hover: mix_color(accent, 0xffffff, 0.34),
                    on_accent: 0x111111,
                    home_glow: mix_color(panel, accent, 0.105),
                    home_line: accent,
                    ..DARK
                }
            }
        }
    }
}

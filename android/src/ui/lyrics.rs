use super::{
    Sona, caption, choice_chip,
    settings::{setting_row, stepper},
    title,
};
use crate::lyrics_data::{self, Background, Look as SharedLook, Scene};
use gpui::{prelude::*, *};
pub(super) use lyrics_data::Version;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub(super) fn transition_progress(elapsed: Duration, milliseconds: u16) -> f32 {
    if milliseconds == 0 {
        return 1.;
    }
    super::motion::ease_out_cubic(elapsed.as_secs_f32() * 1000. / f32::from(milliseconds))
}

/// Bake the desktop Aurora's three feathered artwork layers into one small GPU texture,
/// optionally pre-compositing a bottom-heavy background scrim matching `now_playing`'s backdrop.
pub(super) fn aurora(image: &image::DynamicImage) -> image::RgbaImage {
    aurora_impl(image, None)
}

pub(super) fn aurora_with_scrim(
    image: &image::DynamicImage,
    background: u32,
    top: u32,
) -> image::RgbaImage {
    aurora_impl(image, Some([background, top]))
}

fn aurora_impl(image: &image::DynamicImage, scrim: Option<[u32; 2]>) -> image::RgbaImage {
    let source = image
        .resize_exact(64, 64, image::imageops::FilterType::Triangle)
        .blur(4.5)
        .to_rgb8();
    let sample = |u: f32, v: f32| {
        source
            .get_pixel(
                (u.clamp(0., 1.) * 63.).round() as u32,
                (v.clamp(0., 1.) * 63.).round() as u32,
            )
            .0
    };
    let layers = [
        (-0.38, -0.31, 1.90, 0.96),
        (0.18, 0.08, 1.45, 0.91),
        (-0.31, 0.40, 1.83, 0.92),
    ];
    let scrim = scrim.map(|colors| {
        colors.map(|hex| {
            [
                ((hex >> 16) & 0xff) as f32,
                ((hex >> 8) & 0xff) as f32,
                (hex & 0xff) as f32,
            ]
        })
    });
    image::RgbaImage::from_fn(112, 192, |x, y| {
        let (x, y) = (x as f32 / 111., y as f32 / 191.);
        let mut color = sample(x, y).map(|value| f32::from(value) * 0.48);
        for (left, top, width, height) in layers {
            let (u, v) = ((x - left) / width, (y - top) / height);
            let radius = (2. * u - 1.).hypot(2. * v - 1.);
            let fade = ((0.94 - radius) / 0.68).clamp(0., 1.);
            let alpha = fade * fade * (3. - 2. * fade);
            let tile = sample(u, v);
            for (channel, source) in color.iter_mut().zip(tile) {
                let light = (f32::from(source) * 1.34 + 12.).min(255.);
                *channel += alpha * (light - *channel);
            }
        }
        if let Some([background, top]) = scrim {
            let t = (y / 0.94).clamp(0., 1.);
            let shade = 0.68 + 0.30 * t;
            let top_fade = 0.90 * (1. - (y / 0.28).min(1.));
            for ((channel, background), top) in color.iter_mut().zip(background).zip(top) {
                *channel += shade * (background - *channel);
                *channel += top_fade * (top - *channel);
            }
        }
        let [r, g, b] = color.map(|value| value.round() as u8);
        image::Rgba([r, g, b, 255])
    })
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Backdrop {
    #[default]
    Aurora,
    Minimal,
    Contrast,
}

#[allow(dead_code)]
impl Backdrop {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Aurora => "Aurora",
            Self::Minimal => "Minimal",
            Self::Contrast => "High contrast",
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Look {
    pub backdrop: Backdrop,
    pub size: u8,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            backdrop: Backdrop::Aurora,
            size: 30,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preference {
    pub version: Option<String>,
    pub offset_ms: i32,
}

impl Sona {
    pub(super) fn theater_look(&self) -> SharedLook {
        self.saved.theater_style.unwrap_or_else(|| {
            let legacy = self.saved.theater_look;
            let mut look = SharedLook::default();
            look.font_size = (f32::from(legacy.size) / 0.78).round() as u16;
            look.scene = match legacy.backdrop {
                Backdrop::Aurora => Scene::Designed,
                Backdrop::Minimal => Scene::Minimal,
                Backdrop::Contrast => Scene::Contrast,
            };
            if legacy.backdrop != Backdrop::Aurora {
                look.background = Background::Focus;
                look.artwork_opacity = 30;
            }
            look
        })
    }

    fn edit_theater(&mut self, edit: impl FnOnce(&mut SharedLook), cx: &mut Context<Self>) {
        let mut look = self.theater_look();
        edit(&mut look);
        self.saved.theater_style = Some(look);
        self.lyric_layout = None;
        self.save(cx);
        crate::media::haptic(0);
        cx.notify();
    }

    pub(super) fn theater_style_controls(&self, cx: &Context<Self>) -> Div {
        let look = self.theater_look();
        let appearance: [(_, _, _, fn(&mut SharedLook) -> &mut u16); 2] = [
            ("Backdrop shade", "theater-shade", look.shade, |look| {
                &mut look.shade
            }),
            (
                "Inactive lines",
                "theater-inactive",
                look.inactive_opacity,
                |look| &mut look.inactive_opacity,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(caption("Presets"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(SharedLook::presets().map(|(name, preset)| {
                        choice_chip(name, look == preset).on_click(cx.listener(
                            move |this, _, _, cx| this.edit_theater(|look| *look = preset, cx),
                        ))
                    })),
            )
            .child(
                choice_chip("Animate backdrop", look.animated)
                    .self_start()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.edit_theater(|look| look.animated = !look.animated, cx)
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(setting_row("Lyric size", "Text"))
                    .child(stepper(
                        "theater-size",
                        format!("{}", (f32::from(look.font_size) * 0.78).round() as u16),
                        cx.listener(|this, _, _, cx| {
                            this.edit_theater(
                                |look| look.font_size = look.font_size.saturating_sub(2).max(26),
                                cx,
                            )
                        }),
                        cx.listener(|this, _, _, cx| {
                            this.edit_theater(
                                |look| look.font_size = look.font_size.saturating_add(2).min(60),
                                cx,
                            )
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(setting_row("Artwork opacity", "Backdrop"))
                    .child(stepper(
                        "theater-art",
                        format!("{}%", look.artwork_opacity),
                        cx.listener(|this, _, _, cx| {
                            this.edit_theater(
                                |look| {
                                    look.artwork_opacity = look.artwork_opacity.saturating_sub(5)
                                },
                                cx,
                            )
                        }),
                        cx.listener(|this, _, _, cx| {
                            this.edit_theater(
                                |look| {
                                    look.artwork_opacity =
                                        look.artwork_opacity.saturating_add(5).min(100)
                                },
                                cx,
                            )
                        }),
                    )),
            )
            .children(appearance.map(|(label, id, value, field)| {
                let change = move |delta: i16| {
                    cx.listener(move |this, _, _, cx| {
                        this.edit_theater(
                            |look| {
                                let value = field(look);
                                *value = value.saturating_add_signed(delta).min(100);
                            },
                            cx,
                        );
                    })
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(title(label, 15.).flex_1())
                    .child(stepper(id, format!("{value}%"), change(-5), change(5)))
            }))
    }

    pub(super) fn theater_settings(&self, cx: &Context<Self>) -> Div {
        let offset = self.saved.lyrics_offset_ms;
        let timing = |delta| {
            cx.listener(move |this, _, _, cx| {
                this.saved.lyrics_offset_ms = this
                    .saved
                    .lyrics_offset_ms
                    .saturating_add(delta)
                    .clamp(-300_000, 300_000);
                this.save(cx);
                crate::media::haptic(0);
                cx.notify();
            })
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(title("Theater style", 22.))
            .child(self.theater_style_controls(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(setting_row(
                        "Global lyric timing",
                        "For songs without a timing adjustment",
                    ))
                    .child(stepper(
                        "global-timing",
                        format!("{:+.1} s", f64::from(offset) / 1000.),
                        timing(-100),
                        timing(100),
                    )),
            )
    }
}

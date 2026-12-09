use super::{
    Page, PlaybackTarget, Sona, caption, choice_chip, control, emblem, motion, palette, pill,
    surface, title,
};
use crate::{
    library::{
        EQ_FREQS, EQ_LABELS, EqPreset, EqualizerPreferences, MAX_SONG_BLEND_SECONDS,
        PlaybackPreferences, Repeat, ShuffleMode,
    },
    media,
};
use gpui::{prelude::*, *};

const MAX_BAND_GAIN: f32 = 12.;

#[derive(Clone, Copy)]
pub(super) struct EqDrag {
    band: usize,
    gain: f32,
    offset: Pixels,
}

fn set_band(eq: &mut EqualizerPreferences, index: usize, gain: f32) {
    eq.enabled = true;
    eq.preset = EqPreset::Custom;
    eq.bands[index] = gain;
}

pub(super) fn setting_row(label: &'static str, detail: impl Into<SharedString>) -> Div {
    div()
        .min_h(px(48.))
        .flex()
        .flex_1()
        .min_w_0()
        .flex_col()
        .justify_center()
        .child(title(label, 15.))
        .child(caption(detail))
}

pub(super) fn stepper(
    id: impl Into<ElementId>,
    value: String,
    decrease: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    increase: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .child(control("down", "icons/back.svg", palette().accent).on_click(decrease))
        .child(div().min_w(px(48.)).text_center().text_sm().child(value))
        .child(control("up", "icons/forward.svg", palette().accent).on_click(increase))
}

fn eq_curve(eq: EqualizerPreferences, markers: bool) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let colors = palette();
            let scale = window.scale_factor();
            let w_px = (f32::from(bounds.size.width) * scale).round() as u32;
            let h_px = (f32::from(bounds.size.height) * scale).round() as u32;
            if let Some(image) = super::raster::eq_curve_image(
                w_px,
                h_px,
                scale,
                colors.outline,
                if eq.enabled {
                    colors.accent
                } else {
                    colors.muted
                },
                eq,
                cx,
            ) {
                let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
            }
            if markers {
                for hz in EQ_FREQS {
                    let x = (hz / 20.).ln() / 1000_f32.ln();
                    let db = crate::dsp::eq_magnitude_db(&eq, hz, 48_000.);
                    let y = 0.5 - (db / 32.).clamp(-0.49, 0.49);
                    let position =
                        bounds.origin + point(bounds.size.width * x, bounds.size.height * y);
                    window.paint_quad(quad(
                        Bounds::centered_at(position, size(px(6.), px(6.))),
                        Corners::all(px(3.)),
                        rgb(if eq.enabled {
                            colors.accent
                        } else {
                            colors.muted
                        }),
                        Edges::all(px(1.)),
                        rgb(colors.background),
                        BorderStyle::Solid,
                    ));
                }
            }
        },
    )
    .w_full()
    .h(px(100.))
}

impl Sona {
    pub(super) fn settings(&self, cx: &Context<Self>) -> Div {
        let eq = self.saved.playback.equalizer;
        let settings_link = |page, name, detail: String, glyph, divider| {
            div()
                .id(name)
                .relative()
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .min_h(px(66.))
                .when(divider, |row| {
                    row.border_t_1().border_color(rgb(palette().border))
                })
                .child(super::emblem(glyph, 38., false))
                .child(setting_row(name, detail))
                .when(page == Page::Appearance, |row| {
                    row.child(super::appearance::swatch(self.saved.theme_colors()))
                })
                .child(super::icon("icons/forward.svg", palette().muted, 15.))
                .child(motion::tactile_layer(
                    motion::hash_tag_str("setting:", name),
                    px(9.),
                    palette().accent,
                    0.12,
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    media::haptic(0);
                    this.open(page);
                    cx.notify();
                }))
        };
        let mode = self.saved.theme_colors().selection().0;
        let appearance = if self.saved.follow_windows_theme {
            "Matching Windows PC".into()
        } else {
            format!("{} · {}", mode.label(), self.saved.font.label())
        };
        let theater = self.theater_look();
        let theater_style = crate::lyrics_data::Look::presets()
            .into_iter()
            .find_map(|(name, preset)| (theater == preset).then_some(name))
            .unwrap_or("Custom style");
        let sync_status = if self
            .saved
            .device
            .as_ref()
            .is_some_and(|device| device.settings.confirmed)
        {
            "Linked to Windows PC"
        } else {
            "Link a Windows PC"
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                super::surface()
                    .id("audio-settings")
                    .relative()
                    .overflow_hidden()
                    .child(super::wave_surface())
                    .child(
                        div()
                            .relative()
                            .p_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(super::emblem("icons/lyrics.svg", 40., false))
                                    .child(setting_row(
                                        "Audio & EQ",
                                        if eq.enabled {
                                            eq.preset.label()
                                        } else {
                                            "Equalizer, loudness, playback"
                                        },
                                    ))
                                    .child(super::icon("icons/forward.svg", palette().muted, 15.)),
                            )
                            .child(eq_curve(eq, false).mt_2().h(px(48.))),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        media::haptic(0);
                        this.open(Page::Audio);
                        cx.notify();
                    })),
            )
            .child(
                super::surface()
                    .child(settings_link(
                        Page::Appearance,
                        "Appearance",
                        appearance,
                        "icons/sidebar.svg",
                        false,
                    ))
                    .child(settings_link(
                        Page::TheaterSettings,
                        "Lyrics Theater",
                        theater_style.into(),
                        "icons/lyrics.svg",
                        true,
                    )),
            )
            .child(super::section_title("Integrations").mt_2())
            .child(
                super::surface()
                    .child(settings_link(
                        Page::DeviceSync,
                        "Sync devices",
                        sync_status.into(),
                        "icons/link.svg",
                        false,
                    ))
                    .child(settings_link(
                        Page::Friends,
                        "Friends",
                        "Friends and Listen Together".into(),
                        "icons/person.svg",
                        true,
                    )),
            )
    }

    pub(super) fn apply_playback_preferences(&self) {
        let settings = self.saved.playback;
        crate::autoplay::configure(settings.shuffle, self.room.active());
        crate::audio::configure(settings);
        let _ = media::command(
            "shuffle",
            "",
            u64::from(settings.shuffle == ShuffleMode::On),
        );
        let _ = media::command(
            "repeat",
            "",
            match settings.repeat {
                Repeat::Off => 0,
                Repeat::One => 1,
                Repeat::All => 2,
            },
        );
        let _ = media::command(
            "volume",
            "",
            (settings.volume.clamp(0., 1.) * 1000.).round() as u64,
        );
    }

    fn edit_audio(&mut self, edit: impl FnOnce(&mut PlaybackPreferences), cx: &mut Context<Self>) {
        edit(&mut self.saved.playback);
        self.apply_playback_preferences();
        self.save(cx);
        media::haptic(0);
        cx.notify();
    }

    pub(super) fn cycle_phone_mode(&mut self, command: &str, cx: &mut Context<Self>) -> bool {
        match command {
            "shuffle" => {
                let mode = self.saved.playback.shuffle.next();
                self.edit_audio(|settings| settings.shuffle = mode, cx);
                self.message = Some(
                    match mode {
                        ShuffleMode::Off => "Shuffle off",
                        ShuffleMode::On => "Shuffle on",
                        ShuffleMode::Endless => "Endless Shuffle on",
                    }
                    .into(),
                );
                cx.notify();
            }
            "repeat" => self.edit_audio(
                |settings| {
                    settings.repeat = match settings.repeat {
                        Repeat::Off => Repeat::All,
                        Repeat::All => Repeat::One,
                        Repeat::One => Repeat::Off,
                    }
                },
                cx,
            ),
            _ => return false,
        }
        true
    }

    fn eq_fader(
        &self,
        index: usize,
        gain: f32,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Canvas<Hitbox> {
        let view = cx.entity();
        let dragging = self.eq_drag.is_some_and(|drag| drag.band == index);
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                if !bounds.intersects(&window.content_mask().bounds) {
                    return;
                }
                let colors = palette();
                let x = bounds.center().x;
                let top = bounds.top() + px(10.);
                let bottom = bounds.bottom() - px(10.);
                let span = (bottom - top).max(px(1.));
                let zero = top + span / 2.;
                let y = top + span * (0.5 - (gain / (2. * MAX_BAND_GAIN)).clamp(-0.5, 0.5));
                let accent = rgb(if enabled { colors.accent } else { colors.muted });
                let track = |from: Pixels, to: Pixels, color: Rgba| {
                    quad(
                        Bounds::new(
                            point(x - px(1.5), from),
                            size(px(3.), (to - from).max(px(1.))),
                        ),
                        Corners::all(px(1.5)),
                        color,
                        Edges::default(),
                        rgb(colors.background),
                        BorderStyle::Solid,
                    )
                };
                window.paint_quad(track(top, bottom, rgb(colors.outline)));
                window.paint_quad(fill(
                    Bounds::centered_at(point(x, zero), size(px(13.), px(1.))),
                    rgb(colors.outline),
                ));
                if enabled && gain.abs() > 0.01 {
                    window.paint_quad(track(y.min(zero), y.max(zero), accent));
                }
                if dragging {
                    window.paint_quad(quad(
                        Bounds::centered_at(point(x, y), size(px(27.), px(27.))),
                        Corners::all(px(13.5)),
                        motion::rgba_f32(colors.accent, 0.20),
                        Edges::default(),
                        rgb(colors.background),
                        BorderStyle::Solid,
                    ));
                }
                window.paint_quad(quad(
                    Bounds::centered_at(point(x, y), size(px(13.), px(13.))),
                    Corners::all(px(6.5)),
                    accent,
                    Edges::all(px(1.5)),
                    rgb(colors.background),
                    BorderStyle::Solid,
                ));

                let gain_at = move |y: Pixels| {
                    let ratio = f32::from((y - top) / span).clamp(0., 1.);
                    ((0.5 - ratio) * 4. * MAX_BAND_GAIN).round() / 2.
                };
                let drag_view = view.clone();
                let drag_hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let _ = drag_view.update(cx, |this, cx| {
                        let active = this.eq_drag.filter(|drag| drag.band == index);
                        if event.phase == TouchPhase::Started
                            && this.eq_drag.is_none()
                            && drag_hitbox.is_hovered(window)
                            && bounds.contains(&event.start_position)
                            && (event.start_position.y - y).abs() <= px(22.)
                        {
                            let offset = event.start_position.y - y;
                            this.eq_drag = Some(EqDrag {
                                band: index,
                                gain: gain_at(event.position.y - offset),
                                offset,
                            });
                            media::haptic(0);
                        } else if let Some(drag) = active {
                            match event.phase {
                                TouchPhase::Moved => {
                                    let gain = gain_at(event.position.y - drag.offset);
                                    if gain == drag.gain {
                                        return;
                                    }
                                    this.eq_drag = Some(EqDrag { gain, ..drag });
                                }
                                TouchPhase::Ended => {
                                    let gain = gain_at(event.position.y - drag.offset);
                                    this.eq_drag = None;
                                    set_band(&mut this.saved.playback.equalizer, index, gain);
                                    this.save(cx);
                                }
                                TouchPhase::Cancelled => this.eq_drag = None,
                                TouchPhase::Started => return,
                            }
                        } else {
                            return;
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                        let mut audio = this.saved.playback;
                        if let Some(drag) = this.eq_drag {
                            set_band(&mut audio.equalizer, drag.band, drag.gain);
                        }
                        crate::audio::configure(audio);
                        cx.notify();
                    });
                });
                let view = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && hitbox.is_hovered(window)
                        && bounds.contains(&event.position)
                    {
                        let _ = view.update(cx, |this, cx| {
                            if this.eq_drag.is_none() {
                                this.edit_audio(
                                    |audio| {
                                        set_band(
                                            &mut audio.equalizer,
                                            index,
                                            gain_at(event.position.y),
                                        )
                                    },
                                    cx,
                                );
                            }
                        });
                    }
                });
            },
        )
        .w_full()
        .h(px(107.))
    }

    fn equalizer_settings(&self, cx: &Context<Self>) -> Div {
        let saved = self.saved.playback.equalizer;
        let mut eq = saved;
        if let Some(drag) = self.eq_drag {
            set_band(&mut eq, drag.band, drag.gain);
        }
        let colors = palette();
        let toggle = |label, selected, edit: fn(&mut EqualizerPreferences)| {
            choice_chip(label, selected).on_click(cx.listener(move |this, _, _, cx| {
                this.edit_audio(|audio| edit(&mut audio.equalizer), cx);
            }))
        };
        surface()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(emblem("icons/lyrics.svg", 40., false))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(title("Equalizer", 21.).line_height(px(26.)))
                            .child(caption(if eq.enabled {
                                eq.preset.label()
                            } else {
                                "6-band parametric EQ"
                            })),
                    )
                    .when(saved != EqualizerPreferences::default(), |row| {
                        row.child(
                            pill("eq-reset-all", "Reset", "icons/repeat.svg", false)
                                .text_size(px(12.))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.edit_audio(
                                        |audio| audio.equalizer = EqualizerPreferences::default(),
                                        cx,
                                    );
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle("Enable EQ", eq.enabled, |eq| {
                        eq.enabled = !eq.enabled
                    }))
                    .child(toggle("Auto headroom", eq.auto_headroom, |eq| {
                        eq.auto_headroom = !eq.auto_headroom
                    })),
            )
            .child(
                div()
                    .rounded(px(9.))
                    .bg(rgb(colors.background))
                    .border_1()
                    .border_color(rgb(colors.border))
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(eq_curve(eq, true))
                    .child(
                        div().flex().justify_between().children(
                            ["20 Hz", "200 Hz", "2 kHz", "20 kHz"]
                                .map(|label| caption(label).text_size(px(10.))),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .children(EQ_LABELS.into_iter().enumerate().map(|(index, hz)| {
                        let gain = eq.bands[index];
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(rgb(colors.border))
                            .bg(rgb(colors.background))
                            .pt_2()
                            .child(
                                title(format!("{gain:+.1}"), 12.)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(if eq.enabled {
                                        colors.accent
                                    } else {
                                        colors.muted
                                    })),
                            )
                            .child(self.eq_fader(index, gain, eq.enabled, cx))
                            .child(
                                div()
                                    .id(("eq-band-reset", index))
                                    .w_full()
                                    .h(px(44.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(10.))
                                    .text_color(rgb(colors.muted))
                                    .child(hz)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.edit_audio(
                                            |audio| set_band(&mut audio.equalizer, index, 0.),
                                            cx,
                                        );
                                    })),
                            )
                    })),
            )
            .child(
                caption("Drag a fader in dB. Tap its frequency to reset it.").text_size(px(11.5)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(rgb(colors.border))
                    .pt_1()
                    .child(setting_row("Preamp", "dB"))
                    .child(stepper(
                        "preamp",
                        format!("{:+.1}", eq.preamp_db),
                        cx.listener(|this, _, _, cx| {
                            this.edit_audio(
                                |p| p.equalizer.preamp_db = (p.equalizer.preamp_db - 0.5).max(-12.),
                                cx,
                            );
                        }),
                        cx.listener(|this, _, _, cx| {
                            this.edit_audio(
                                |p| p.equalizer.preamp_db = (p.equalizer.preamp_db + 0.5).min(6.),
                                cx,
                            );
                        }),
                    )),
            )
            .child(title("Presets", 15.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(EqPreset::ALL.map(|preset| {
                        choice_chip(preset.label(), eq.preset == preset).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.edit_audio(
                                    |audio| {
                                        audio.equalizer.preset = preset;
                                        audio.equalizer.bands = preset.bands();
                                        audio.equalizer.enabled = true;
                                    },
                                    cx,
                                );
                            },
                        ))
                    })),
            )
    }

    pub(super) fn audio_settings(&self, cx: &Context<Self>) -> Div {
        let audio = self.saved.playback;
        let section = |name| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .bg(rgb(palette().panel))
                .border_1()
                .border_color(motion::rgba_f32(palette().outline, 0.5))
                .rounded_xl()
                .p_3()
                .child(title(name, 19.))
        };
        let toggle = |label, selected, edit: fn(&mut PlaybackPreferences)| {
            choice_chip(label, selected).on_click(cx.listener(move |this, _, _, cx| {
                this.edit_audio(edit, cx);
            }))
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.equalizer_settings(cx))
            .child(
                section("Playback")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(setting_row("App volume", "Applies to this phone"))
                            .child(stepper(
                                "volume",
                                format!("{:.0}%", audio.volume * 100.),
                                cx.listener(|this, _, _, cx| {
                                    this.edit_audio(|p| p.volume = (p.volume - 0.05).max(0.), cx)
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.edit_audio(|p| p.volume = (p.volume + 0.05).min(1.), cx)
                                }),
                            )),
                    )
                    .child(div().flex().flex_wrap().gap_2().child(toggle(
                        "Remaining time",
                        audio.show_remaining,
                        |p| p.show_remaining = !p.show_remaining,
                    )))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(setting_row("Song Blend", "Overlap between songs"))
                            .child(stepper(
                                "song-blend",
                                if audio.song_blend_seconds == 0 {
                                    "Off".into()
                                } else {
                                    format!("{} s", audio.song_blend_seconds)
                                },
                                cx.listener(|this, _, _, cx| {
                                    this.edit_audio(
                                        |p| {
                                            p.song_blend_seconds =
                                                p.song_blend_seconds.saturating_sub(1)
                                        },
                                        cx,
                                    )
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.edit_audio(
                                        |p| {
                                            p.song_blend_seconds = (p.song_blend_seconds + 1)
                                                .min(MAX_SONG_BLEND_SECONDS)
                                        },
                                        cx,
                                    )
                                }),
                            )),
                    ),
            )
            .child(
                section("Loudness normalization")
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(toggle("Normalize", audio.loudness_normalization, |p| {
                                p.loudness_normalization = !p.loudness_normalization
                            }))
                            .child(toggle("Boost quiet songs", audio.loudness_boost, |p| {
                                p.loudness_boost = !p.loudness_boost
                            })),
                    )
                    .when(audio.loudness_normalization, |panel| {
                        panel.child(
                            div()
                                .flex()
                                .items_center()
                                .child(setting_row("Target loudness", "LUFS"))
                                .child(stepper(
                                    "loudness-target",
                                    format!("{:.0}", audio.loudness_target_lufs),
                                    cx.listener(|this, _, _, cx| {
                                        this.edit_audio(
                                            |p| {
                                                p.loudness_target_lufs =
                                                    (p.loudness_target_lufs - 1.).max(-20.)
                                            },
                                            cx,
                                        )
                                    }),
                                    cx.listener(|this, _, _, cx| {
                                        this.edit_audio(
                                            |p| {
                                                p.loudness_target_lufs =
                                                    (p.loudness_target_lufs + 1.).min(-8.)
                                            },
                                            cx,
                                        )
                                    }),
                                )),
                        )
                    }),
            )
    }

    pub(super) fn endless_active(&self, target: PlaybackTarget) -> bool {
        target == PlaybackTarget::Phone && self.saved.playback.shuffle == ShuffleMode::Endless
    }
}

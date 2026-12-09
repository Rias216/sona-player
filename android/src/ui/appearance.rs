use super::{
    Page, Saved, Sona, caption, choice_chip, control, fonts, icon, motion, palette, pill,
    section_title, surface, title,
};
use crate::{
    library::{CustomTheme, Theme, ThemeColors, ThemeHsv, ThemePreset, hex_color},
    media, social,
};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ColorRole {
    Accent,
    Background,
}

impl ColorRole {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Accent => "Accent color",
            Self::Background => "Background tint",
        }
    }

    fn color(self, colors: ThemeColors) -> u32 {
        let (mode, custom, dark) = colors.selection();
        match self {
            Self::Background => custom.background,
            Self::Accent if mode == Theme::Custom => custom.accent,
            Self::Accent if mode == Theme::Dark => {
                dark.unwrap_or_else(|| mode.colors(custom, None).accent)
            }
            Self::Accent => mode.colors(custom, dark).accent,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerTrack {
    Spectrum,
    Hue,
}

pub(super) struct ColorPicker {
    base: ThemeColors,
    role: ColorRole,
    hsv: ThemeHsv,
    drag: Option<PickerTrack>,
}

impl ColorPicker {
    fn colors(&self) -> ThemeColors {
        let color = self.hsv.rgb();
        let (mode, mut custom, _) = self.base.selection();
        if mode == Theme::Dark {
            return ThemeColors::Dark {
                accent: (color != ColorRole::Accent.color(ThemeColors::Dark { accent: None }))
                    .then_some(color),
            };
        }
        match self.role {
            ColorRole::Accent => custom.accent = color,
            ColorRole::Background => custom.background = color,
        }
        ThemeColors::capture(Theme::Custom, custom, None)
    }
}

impl Saved {
    fn windows_themes(&self) -> Option<&crate::device_sync::Themes> {
        self.device
            .as_ref()
            .filter(|device| device.settings.confirmed)?
            .themes
            .as_deref()
    }

    pub(super) fn theme_colors(&self) -> ThemeColors {
        if self.follow_windows_theme
            && let Some(themes) = self.windows_themes()
        {
            return themes.current;
        }
        ThemeColors::capture(self.theme, self.custom_theme, self.dark_accent)
    }
}

fn theme_preview(colors: ThemeColors) -> Div {
    let (theme, custom, dark) = colors.selection();
    let colors = theme.colors(custom, dark);
    div()
        .relative()
        .overflow_hidden()
        .flex()
        .items_end()
        .px_2()
        .pb_2()
        .rounded(px(9.))
        .border_1()
        .border_color(rgb(colors.outline))
        .bg(linear_gradient(
            150.,
            linear_color_stop(rgb(colors.glow), 0.),
            linear_color_stop(rgb(colors.background), 1.),
        ))
        .child(
            div()
                .flex()
                .w_full()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .w(px(23.))
                        .h(px(4.))
                        .rounded_full()
                        .bg(rgb(colors.accent)),
                )
                .child(
                    div()
                        .max_w(px(34.))
                        .flex_1()
                        .h(px(3.))
                        .rounded_full()
                        .bg(rgb(colors.outline)),
                ),
        )
}

pub(super) fn swatch(colors: ThemeColors) -> Div {
    theme_preview(colors).w(px(55.)).h(px(38.)).flex_none()
}

fn color_sample(color: u32) -> Div {
    div()
        .size(px(34.))
        .flex_none()
        .rounded(px(9.))
        .border_1()
        .border_color(rgb(palette().outline))
        .bg(rgb(color))
}

fn toggle(on: bool) -> Div {
    let (track, thumb) = if on {
        (palette().accent, palette().on_accent)
    } else {
        (palette().active, palette().muted)
    };
    div()
        .w(px(38.))
        .h(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_start()
        .when(on, |track| track.justify_end())
        .px(px(4.))
        .rounded_full()
        .bg(rgb(track))
        .child(div().size(px(14.)).rounded_full().bg(rgb(thumb)))
}

fn paint_picker(track: PickerTrack, hsv: ThemeHsv, bounds: Bounds<Pixels>, window: &mut Window) {
    let marker = match track {
        PickerTrack::Spectrum => {
            let hue = ThemeHsv {
                hue: hsv.hue,
                saturation: 1.,
                value: 1.,
            }
            .rgb();
            for (angle, from, to) in [(90., rgb(0xffffff), rgb(hue)), (180., rgba(0), rgb(0))] {
                window.paint_quad(
                    fill(
                        bounds,
                        linear_gradient(
                            angle,
                            linear_color_stop(from, 0.),
                            linear_color_stop(to, 1.),
                        ),
                    )
                    .corner_radii(px(11.)),
                );
            }
            bounds.origin
                + point(
                    bounds.size.width * hsv.saturation,
                    bounds.size.height * (1. - hsv.value),
                )
        }
        PickerTrack::Hue => {
            let stops = [
                0xff0000, 0xffff00, 0x00ff00, 0x00ffff, 0x0000ff, 0xff00ff, 0xff0000,
            ];
            let rail_height = px(13.);
            let width = bounds.size.width / 6.;
            for (index, pair) in stops.windows(2).enumerate() {
                let slice = Bounds::new(
                    point(
                        bounds.left() + width * index,
                        bounds.center().y - rail_height / 2.,
                    ),
                    size(width, rail_height),
                );
                let mut corners = Corners::default();
                if index == 0 {
                    corners.top_left = rail_height / 2.;
                    corners.bottom_left = rail_height / 2.;
                } else if index == 5 {
                    corners.top_right = rail_height / 2.;
                    corners.bottom_right = rail_height / 2.;
                }
                window.paint_quad(
                    fill(
                        slice,
                        linear_gradient(
                            90.,
                            linear_color_stop(rgb(pair[0]), 0.),
                            linear_color_stop(rgb(pair[1]), 1.),
                        ),
                    )
                    .corner_radii(corners),
                );
            }
            point(
                bounds.left() + bounds.size.width * hsv.hue,
                bounds.center().y,
            )
        }
    };
    let inset = px(10.);
    let position = point(
        marker
            .x
            .max(bounds.left() + inset)
            .min(bounds.right() - inset),
        marker
            .y
            .max(bounds.top() + inset)
            .min(bounds.bottom() - inset),
    );
    let color = if track == PickerTrack::Spectrum {
        hsv.rgb()
    } else {
        ThemeHsv {
            hue: hsv.hue,
            saturation: 1.,
            value: 1.,
        }
        .rgb()
    };
    for (diameter, border, fill_color) in [(20., 0x17141c, 0x17141c), (17., 0xffffff, color)] {
        let diameter = px(diameter);
        window.paint_quad(quad(
            Bounds::centered_at(position, size(diameter, diameter)),
            Corners::all(diameter / 2.),
            rgb(fill_color),
            Edges::all(px(1.5)),
            rgb(border),
            BorderStyle::Solid,
        ));
    }
}

impl Sona {
    fn apply_theme_colors(&mut self, colors: ThemeColors, cx: &mut Context<Self>) {
        let (theme, custom, dark) = colors.selection();
        self.saved.follow_windows_theme = false;
        self.saved.theme = theme;
        match theme {
            Theme::Custom => self.saved.custom_theme = custom,
            Theme::Dark => self.saved.dark_accent = dark,
            Theme::Sona => {}
        }
        self.save(cx);
        cx.notify();
    }

    pub(super) fn add_theme_preset(&mut self, preset: ThemePreset, cx: &mut Context<Self>) {
        let colors = preset.colors;
        if !self.saved.theme_presets.contains(&preset) {
            self.saved.theme_presets.push(preset);
        }
        self.apply_theme_colors(colors, cx);
    }

    fn open_color_picker(&mut self, role: ColorRole, cx: &mut Context<Self>) {
        let base = self.saved.theme_colors();
        let color = role.color(base);
        self.color_picker = Some(ColorPicker {
            base,
            role,
            hsv: ThemeHsv::from_rgb(color, 0.),
            drag: None,
        });
        self.theme_hex
            .update(cx, |input, cx| input.set_value(format!("#{color:06X}"), cx));
        self.open(Page::ThemeColor(role));
        cx.notify();
    }

    pub(super) fn update_theme_hex(&mut self, cx: &mut Context<Self>) {
        let color = hex_color(self.theme_hex.read(cx).value());
        if let Some(picker) = &mut self.color_picker
            && let Some(color) = color
        {
            picker.hsv = ThemeHsv::from_rgb(color, picker.hsv.hue);
        }
        cx.notify();
    }

    fn set_picker_selection(&mut self, selection: ThemeHsv, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.color_picker {
            picker.hsv = selection;
            self.theme_hex.update(cx, |input, cx| {
                input.set_value(format!("#{:06X}", selection.rgb()), cx);
            });
            cx.notify();
        }
    }

    pub(super) fn apply_color_picker(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = &self.color_picker else {
            return;
        };
        if hex_color(self.theme_hex.read(cx).value()).is_none() {
            self.message = Some("Enter a six-digit hex color".into());
            cx.notify();
            return;
        }
        let colors = picker.colors();
        gpui_mobile::hide_keyboard();
        media::haptic(0);
        self.back();
        self.apply_theme_colors(colors, cx);
    }

    fn picker_track(
        &self,
        track: PickerTrack,
        height: f32,
        hsv: ThemeHsv,
        cx: &Context<Self>,
    ) -> Canvas<Hitbox> {
        let view = cx.entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                if !bounds.intersects(&window.content_mask().bounds) {
                    return;
                }
                paint_picker(track, hsv, bounds, window);
                let selection_at = move |p: Point<Pixels>, mut hsv: ThemeHsv| {
                    let x = f32::from((p.x - bounds.left()) / bounds.size.width.max(px(1.)))
                        .clamp(0., 1.);
                    match track {
                        PickerTrack::Hue => hsv.hue = x,
                        PickerTrack::Spectrum => {
                            hsv.saturation = x;
                            hsv.value = 1.
                                - f32::from((p.y - bounds.top()) / bounds.size.height.max(px(1.)))
                                    .clamp(0., 1.);
                        }
                    }
                    hsv
                };
                let drag_view = view.clone();
                let drag_hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let _ = drag_view.update(cx, |this, cx| {
                        let Some(picker) = this.color_picker.as_mut() else {
                            return;
                        };
                        if event.phase == TouchPhase::Started
                            && picker.drag.is_none()
                            && drag_hitbox.is_hovered(window)
                            && bounds.contains(&event.start_position)
                        {
                            picker.drag = Some(track);
                            media::haptic(0);
                        } else if picker.drag == Some(track) {
                            if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                                picker.drag = None;
                            }
                        } else {
                            return;
                        }
                        let selection = selection_at(event.position, picker.hsv);
                        if event.phase != TouchPhase::Cancelled {
                            this.set_picker_selection(selection, cx);
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                    });
                });
                let view = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && hitbox.is_hovered(window)
                        && bounds.contains(&event.position)
                    {
                        let _ = view.update(cx, |this, cx| {
                            if let Some(picker) = &this.color_picker
                                && picker.drag.is_none()
                            {
                                media::haptic(0);
                                this.set_picker_selection(
                                    selection_at(event.position, picker.hsv),
                                    cx,
                                );
                                window.prevent_default();
                                cx.stop_propagation();
                            }
                        });
                    }
                });
            },
        )
        .w_full()
        .h(px(height))
        .flex_none()
    }

    pub(super) fn color_picker_view(&self, available: Size<Pixels>, cx: &Context<Self>) -> Div {
        let Some(picker) = &self.color_picker else {
            return div();
        };
        let keyboard = gpui_mobile::keyboard_height() > 0.;
        let wide = available.width >= px(570.) && available.width > available.height;
        let height = f32::from(available.height);
        let show_tracks = !keyboard || (!wide && height >= 402.);
        let show_preview = !keyboard || (!wide && height >= 492.);
        let spectrum_height = if wide {
            (height - 160.).clamp(78., 205.)
        } else if keyboard {
            (height * 0.28).clamp(96., 160.)
        } else {
            (height * 0.34).clamp(100., 246.)
        };
        let valid = hex_color(self.theme_hex.read(cx).value()).is_some();
        let (theme, custom, dark) = picker.colors().selection();
        let sample = theme.colors(custom, dark);
        let preview = || {
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .min_h(px(if keyboard || wide { 56. } else { 77. }))
                .rounded(px(12.))
                .border_1()
                .border_color(rgb(sample.outline))
                .bg(linear_gradient(
                    130.,
                    linear_color_stop(rgb(sample.glow), 0.),
                    linear_color_stop(rgb(sample.background), 1.),
                ))
                .child(color_sample(picker.hsv.rgb()).border_color(rgb(sample.outline)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(title("Theme preview", 15.).text_color(rgb(sample.text)))
                        .child(
                            div()
                                .w(px(44.))
                                .h(px(3.))
                                .rounded_full()
                                .bg(rgb(sample.accent)),
                        ),
                )
        };
        let hex_field = div()
            .flex()
            .items_center()
            .gap_3()
            .when(!show_preview, |row| {
                row.child(color_sample(picker.hsv.rgb()))
            })
            .child(caption("Hex").flex_none())
            .child(div().flex_1().min_w_0().child(self.theme_hex.clone()));
        let actions = div()
            .flex()
            .gap_2()
            .child(
                pill("reset-color", "Reset", "icons/repeat.svg", false)
                    .flex_1()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(picker) = &this.color_picker {
                            let (mode, _, _) = picker.base.selection();
                            let defaults = ThemeColors::capture(mode, CustomTheme::default(), None);
                            let hsv =
                                ThemeHsv::from_rgb(picker.role.color(defaults), picker.hsv.hue);
                            this.set_picker_selection(hsv, cx);
                        }
                    })),
            )
            .child(
                pill("apply-color", "Apply color", "icons/check.svg", valid)
                    .flex_1()
                    .on_click(cx.listener(|this, _, _, cx| this.apply_color_picker(cx))),
            );
        if wide && keyboard {
            return div()
                .flex()
                .items_center()
                .gap_3()
                .child(hex_field.flex_1().min_w_0())
                .child(actions.flex_none().w(px(254.)));
        }
        let inputs = div()
            .flex()
            .flex_col()
            .gap(if keyboard { px(8.) } else { px(12.) })
            .when(wide, |inputs| inputs.child(preview()))
            .child(hex_field)
            .child(actions);
        let controls = || {
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(self.picker_track(PickerTrack::Spectrum, spectrum_height, picker.hsv, cx))
                .child(caption("Hue").mt_2())
                .child(self.picker_track(PickerTrack::Hue, 42., picker.hsv, cx))
        };
        if wide {
            div()
                .flex()
                .items_start()
                .gap_4()
                .child(controls().flex_1())
                .child(
                    surface()
                        .flex()
                        .flex_col()
                        .w(px(256.))
                        .flex_none()
                        .p_3()
                        .child(inputs),
                )
        } else {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .when(show_tracks, |column| {
                    column.child(surface().flex().flex_col().p_3().child(controls()))
                })
                .when(show_preview, |column| column.child(preview()))
                .child(inputs)
        }
    }

    fn begin_save_theme(&mut self, colors: ThemeColors, name: String, cx: &mut Context<Self>) {
        self.theme_to_save = Some(colors);
        self.preset_name
            .update(cx, |input, cx| input.set_value(name, cx));
        self.open(Page::SaveTheme);
        cx.notify();
    }

    pub(super) fn save_theme_preset(&mut self, cx: &mut Context<Self>) {
        let Some(colors) = self.theme_to_save else {
            return;
        };
        let name: String = self
            .preset_name
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(64)
            .collect();
        match ThemePreset::new(&name, colors) {
            Ok(preset) => {
                if !self.saved.theme_presets.contains(&preset) {
                    self.saved.theme_presets.push(preset);
                    self.save(cx);
                }
                gpui_mobile::hide_keyboard();
                media::haptic(0);
                self.message = Some("Theme saved on this phone".into());
                self.back();
            }
            Err(error) => self.message = Some(error.to_string()),
        }
        cx.notify();
    }

    pub(super) fn save_theme_view(&self, cx: &Context<Self>) -> Div {
        let Some(colors) = self.theme_to_save else {
            return div();
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(theme_preview(colors).h(px(82.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(caption("Theme name"))
                    .child(self.preset_name.clone()),
            )
            .child(
                pill("save-theme-confirm", "Save theme", "icons/check.svg", true)
                    .self_end()
                    .on_click(cx.listener(|this, _, _, cx| this.save_theme_preset(cx))),
            )
    }

    fn theme_row(
        &self,
        id: (&'static str, usize),
        name: impl Into<SharedString>,
        colors: ThemeColors,
        trailing: Stateful<Div>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let selected = colors == self.saved.theme_colors();
        div()
            .id(id)
            .flex()
            .items_center()
            .min_h(px(60.))
            .pl_3()
            .pr_2()
            .gap_2()
            .child(
                div()
                    .id("apply-theme")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_h(px(56.))
                    .child(swatch(colors))
                    .child(title(name, 15.).flex_1().min_w_0().truncate())
                    .when(selected, |row| {
                        row.child(icon("icons/check.svg", palette().accent, 16.))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        media::haptic(0);
                        this.apply_theme_colors(colors, cx);
                    })),
            )
            .child(trailing)
    }

    pub(super) fn theme_options(&self, index: usize, cx: &Context<Self>) -> Div {
        let Some(preset) = self.saved.theme_presets.get(index) else {
            return div();
        };
        let for_share = preset.clone();
        let for_code = preset.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(swatch(preset.colors))
                    .child(title(preset.name.clone(), 20.).truncate()),
            )
            .child(
                pill(
                    "copy-theme-code",
                    "Copy theme code",
                    "icons/copy.svg",
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Ok(code) = for_code.share_code() {
                        cx.write_to_clipboard(ClipboardItem::new_string(code));
                        this.message = Some("Theme code copied".into());
                        this.back();
                        cx.notify();
                    }
                })),
            )
            .when(self.social_enabled(), |options| {
                options.child(
                    pill(
                        "share-theme",
                        "Send to a friend",
                        "icons/forward.svg",
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.theme_to_share = Some(for_share.clone());
                        this.open(Page::SendTheme);
                        cx.notify();
                    })),
                )
            })
            .child(
                pill(
                    "remove-theme",
                    "Remove saved theme",
                    "icons/trash.svg",
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if index < this.saved.theme_presets.len() {
                        this.saved.theme_presets.remove(index);
                        this.save(cx);
                    }
                    this.back();
                    cx.notify();
                })),
            )
    }

    fn windows_theme_section(&self, cx: &Context<Self>) -> Div {
        let mut group = surface().overflow_hidden();
        let Some(themes) = self.saved.windows_themes() else {
            let paired = self
                .saved
                .device
                .as_ref()
                .is_some_and(|device| device.settings.confirmed);
            return group.child(
                div()
                    .id("windows-theme-link")
                    .min_h(px(61.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(super::emblem("icons/link.svg", 37., true))
                    .child(super::settings::setting_row(
                        if paired {
                            "Waiting for Windows"
                        } else {
                            "Link a Windows PC"
                        },
                        if paired {
                            "Open Sona on your linked PC"
                        } else {
                            "Sync your saved themes"
                        },
                    ))
                    .child(icon("icons/forward.svg", palette().muted, 16.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open(Page::DeviceSync);
                        cx.notify();
                    })),
            );
        };
        group = group.child(
            div()
                .id("match-windows-theme")
                .flex()
                .items_center()
                .min_h(px(58.))
                .px_3()
                .gap_3()
                .child(super::settings::setting_row(
                    "Match Windows theme",
                    "Follow your PC’s active colors",
                ))
                .child(toggle(self.saved.follow_windows_theme))
                .on_click(cx.listener(|this, _, _, cx| {
                    media::haptic(0);
                    this.saved.follow_windows_theme = !this.saved.follow_windows_theme;
                    this.save(cx);
                    cx.notify();
                })),
        );
        group = group.child(
            div()
                .border_t_1()
                .border_color(rgb(palette().border))
                .child(self.theme_row(
                    ("windows-active", 0),
                    "Active on Windows",
                    themes.current,
                    control("save-windows-current", "icons/plus.svg", palette().accent).on_click(
                        cx.listener({
                            let colors = themes.current;
                            move |this, _, _, cx| this.begin_save_theme(colors, String::new(), cx)
                        }),
                    ),
                    cx,
                )),
        );
        group.children(themes.presets.iter().enumerate().map(|(index, preset)| {
            let colors = preset.colors;
            let name = preset.name.clone();
            div()
                .border_t_1()
                .border_color(rgb(palette().border))
                .child(self.theme_row(
                    ("windows-preset", index),
                    preset.name.clone(),
                    colors,
                    control("save-windows-copy", "icons/plus.svg", palette().accent).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.begin_save_theme(colors, name.clone(), cx)
                        }),
                    ),
                    cx,
                ))
        }))
    }

    pub(super) fn appearance(&self, cx: &Context<Self>) -> Div {
        let active = self.saved.theme_colors();
        let mode = active.selection().0;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("Theme"))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children([Theme::Sona, Theme::Dark, Theme::Custom].map(|theme| {
                        let colors = if mode == theme {
                            active
                        } else {
                            ThemeColors::capture(
                                theme,
                                self.saved.custom_theme,
                                self.saved.dark_accent,
                            )
                        };
                        let selected = mode == theme;
                        surface()
                            .id(theme.label())
                            .relative()
                            .overflow_hidden()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_2()
                            .when(selected, |tile| tile.border_color(rgb(palette().accent)))
                            .child(theme_preview(colors).h(px(46.)))
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .gap_1()
                                    .child(title(theme.label(), 14.).truncate())
                                    .when(selected, |row| {
                                        row.child(icon("icons/check.svg", palette().accent, 14.))
                                    }),
                            )
                            .child(motion::tactile_layer(
                                motion::hash_tag_str("theme:", theme.label()),
                                px(11.),
                                palette().accent,
                                0.12,
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                media::haptic(0);
                                this.apply_theme_colors(colors, cx);
                            }))
                    })),
            )
            .when(mode != Theme::Sona, |column| {
                column.child(
                    surface().overflow_hidden().children(
                        [ColorRole::Accent, ColorRole::Background]
                            .into_iter()
                            .take(if mode == Theme::Dark { 1 } else { 2 })
                            .map(|role| {
                                let color = role.color(active);
                                div()
                                    .id(role.label())
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .min_h(px(58.))
                                    .px_3()
                                    .when(role == ColorRole::Background, |row| {
                                        row.border_t_1().border_color(rgb(palette().border))
                                    })
                                    .child(color_sample(color))
                                    .child(super::settings::setting_row(
                                        role.label(),
                                        format!("#{color:06X}"),
                                    ))
                                    .child(icon("icons/forward.svg", palette().muted, 16.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        media::haptic(0);
                                        this.open_color_picker(role, cx);
                                    }))
                            }),
                    ),
                )
            })
            .child(
                div()
                    .mt_2()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(section_title("Saved themes"))
                    .child(
                        pill("save-preset", "Save theme", "icons/plus.svg", true).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.begin_save_theme(active, String::new(), cx)
                            }),
                        ),
                    ),
            )
            .when(!self.saved.theme_presets.is_empty(), |column| {
                column.child(
                    surface().overflow_hidden().children(
                        self.saved
                            .theme_presets
                            .iter()
                            .enumerate()
                            .map(|(index, preset)| {
                                self.theme_row(
                                    ("saved-theme", index),
                                    preset.name.clone(),
                                    preset.colors,
                                    control("theme-options", "icons/dots.svg", palette().muted)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open(Page::ThemeOptions(index));
                                            cx.notify();
                                        })),
                                    cx,
                                )
                                .when(index > 0, |row| {
                                    row.border_t_1().border_color(rgb(palette().border))
                                })
                            }),
                    ),
                )
            })
            .child(
                pill(
                    "paste-theme",
                    "Paste theme code",
                    "icons/clipboard.svg",
                    false,
                )
                .self_start()
                .on_click(cx.listener(|this, _, _, cx| {
                    let code = cx.read_from_clipboard().and_then(|clip| clip.text());
                    match code
                        .as_deref()
                        .filter(|code| code.len() <= 8192)
                        .map(ThemePreset::from_share_code)
                    {
                        Some(Ok(preset)) => this.add_theme_preset(preset, cx),
                        _ => {
                            this.message = Some("Copy a Sona theme code first".into());
                            cx.notify();
                        }
                    }
                })),
            )
            .child(section_title("Windows PC").mt_2())
            .child(self.windows_theme_section(cx))
            .child(section_title("Interface font").mt_2())
            .child(div().flex().flex_wrap().gap_2().children(
                fonts::UiFont::OPTIONS.into_iter().map(|font| {
                    choice_chip(font.label(), self.saved.font == font)
                        .font_family(font.family())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.loaded_fonts.contains(&font) {
                                if let Err(error) = fonts::load_ui_fonts(cx.text_system(), [font]) {
                                    this.message = Some(format!("Could not load font: {error}"));
                                    cx.notify();
                                    return;
                                }
                                this.loaded_fonts.push(font);
                            }
                            this.saved.font = font;
                            this.save(cx);
                            cx.notify();
                        }))
                }),
            ))
            .child(
                surface()
                    .id("reduce-motion")
                    .mt_2()
                    .px_3()
                    .min_h(px(58.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(super::settings::setting_row(
                        "Reduce motion",
                        "Simplify transitions",
                    ))
                    .child(toggle(self.saved.reduce_motion))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.saved.reduce_motion = !this.saved.reduce_motion;
                        cx.set_reduce_motion(this.saved.reduce_motion);
                        this.save(cx);
                        cx.notify();
                    })),
            )
    }

    pub(super) fn send_theme_view(&self, cx: &Context<Self>) -> Div {
        let Some(preset) = &self.theme_to_share else {
            return div();
        };
        let contacts: Vec<_> = self
            .saved
            .device
            .iter()
            .flat_map(|saved| &saved.contacts)
            .filter(|(_, contact)| contact.mutual())
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(swatch(preset.colors))
                    .child(title(preset.name.clone(), 21.).truncate()),
            )
            .child(caption("Choose a friend to send this theme"))
            .when(contacts.is_empty(), |row| {
                row.child(self.shortcut("Friends", "icons/person.svg", Page::Friends, cx))
            })
            .children(
                contacts
                    .into_iter()
                    .enumerate()
                    .map(|(index, (&peer, contact))| {
                        let preset = preset.clone();
                        div()
                            .id(("theme-recipient", index))
                            .min_h(px(48.))
                            .px_3()
                            .flex()
                            .items_center()
                            .justify_between()
                            .rounded_lg()
                            .bg(rgb(palette().surface))
                            .child(title(contact.name().to_owned(), 15.))
                            .child(super::icon("icons/forward.svg", palette().accent, 18.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(saved) = &mut this.saved.device else {
                                    return;
                                };
                                let before = saved.shares.clone();
                                match social::queue_theme(
                                    &mut saved.shares,
                                    &saved.contacts,
                                    peer,
                                    preset.clone(),
                                ) {
                                    Ok(()) if this.save_confirmed() => {
                                        this.publish_device();
                                        this.message = Some("Theme queued to send".into());
                                        this.back();
                                    }
                                    Ok(()) => this.saved.device.as_mut().unwrap().shares = before,
                                    Err(error) => this.message = Some(error.to_string()),
                                }
                                cx.notify();
                            }))
                    }),
            )
    }
}

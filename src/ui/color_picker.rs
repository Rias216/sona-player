use super::*;
use crate::library::{ThemeHsv as Hsv, hex_color};
use gpui::{Keystroke, Point, Task, size};
#[cfg(target_os = "windows")]
use std::ptr::NonNull;
use std::{cell::Cell, rc::Rc};
#[cfg(target_os = "windows")]
use windows::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
        SRCCOPY, SelectObject,
    },
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON},
        WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_SWAPBUTTON},
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ThemeColor {
    DarkAccent,
    Accent,
    Background,
}

impl ThemeColor {
    fn id(self) -> &'static str {
        match self {
            Self::DarkAccent => "dark-accent-color",
            Self::Accent => "custom-accent-color",
            Self::Background => "custom-background-color",
        }
    }

    fn set(self, color: u32, custom: &mut crate::library::CustomTheme, dark: &mut Option<u32>) {
        match self {
            Self::DarkAccent => *dark = Some(color),
            Self::Accent => custom.accent = color,
            Self::Background => custom.background = color,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerTrack {
    Spectrum,
    Hue,
}

pub(crate) struct ThemePicker {
    field: ThemeColor,
    initial_color: u32,
    hsv: Hsv,
    input: Input,
    hex_focused: bool,
    dragging: Option<PickerTrack>,
    eyedropper: Option<Task<()>>,
    sample: Option<u32>,
    sample_failed: bool,
}

#[derive(Default)]
pub(crate) struct ThemePickerMotion {
    reveal: MeasuredReveal,
    closing: Option<ThemePicker>,
}

impl ThemePicker {
    fn new(field: ThemeColor, color: u32) -> Self {
        let mut input = Input::default();
        input.set(format!("#{:06X}", color & 0xffffff), false);
        Self {
            field,
            initial_color: color & 0xffffff,
            input,
            hsv: Hsv::from_rgb(color, 0.),
            hex_focused: false,
            dragging: None,
            eyedropper: None,
            sample: None,
            sample_failed: false,
        }
    }

    pub(crate) fn key(&mut self, key: &Keystroke, cx: &App) {
        if self.eyedropper.is_none() {
            self.hex_focused = true;
            self.input.key(key, cx);
            if let Some(color) = hex_color(&self.input.value) {
                self.hsv = Hsv::from_rgb(color, self.hsv.hue);
            }
        }
    }

    pub(super) fn preview(&self, custom: &mut crate::library::CustomTheme, dark: &mut Option<u32>) {
        let color = self.sample.unwrap_or_else(|| self.hsv.rgb());
        if color != self.initial_color {
            self.field.set(color, custom, dark);
        }
    }

    fn set_rgb(&mut self, color: u32) {
        self.hsv = Hsv::from_rgb(color, self.hsv.hue);
        self.input.set(format!("#{color:06X}"), false);
        self.hex_focused = false;
    }

    fn move_on(&mut self, track: PickerTrack, position: Point<Pixels>, bounds: Bounds<Pixels>) {
        let x = ratio_for_x(bounds, position.x) as f32;
        match track {
            PickerTrack::Hue => self.hsv.hue = x,
            PickerTrack::Spectrum => {
                self.hsv.saturation = x;
                self.hsv.value = 1.
                    - (f32::from(position.y - bounds.top())
                        / f32::from(bounds.size.height).max(1.))
                    .clamp(0., 1.);
            }
        }
        self.input.set(format!("#{:06X}", self.hsv.rgb()), false);
        self.hex_focused = false;
        self.sample_failed = false;
    }
}

#[cfg(target_os = "windows")]
fn cursor_position() -> Option<POINT> {
    let mut position = POINT::default();
    unsafe { GetCursorPos(&mut position) }.ok()?;
    Some(position)
}

#[cfg(target_os = "windows")]
struct ScreenSampler {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixel: NonNull<u8>,
}

#[cfg(target_os = "windows")]
impl ScreenSampler {
    fn new() -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 1,
                biHeight: -1,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mut bits = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            let pixel = NonNull::new(bits.cast());
            let previous = SelectObject(dc, bitmap.into());
            if let Some(pixel) = pixel
                && !previous.is_invalid()
            {
                Some(Self {
                    dc,
                    bitmap,
                    previous,
                    pixel,
                })
            } else {
                if !previous.is_invalid() {
                    SelectObject(dc, previous);
                }
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                None
            }
        }
    }

    fn sample(&self, position: POINT) -> Option<u32> {
        // Copy one composited pixel at the physical cursor position. Negative desktop
        // coordinates are valid for monitors placed above or left of the primary one.
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let copied = BitBlt(
                self.dc,
                0,
                0,
                1,
                1,
                Some(screen),
                position.x,
                position.y,
                SRCCOPY | CAPTUREBLT,
            );
            let flushed = GdiFlush().as_bool();
            ReleaseDC(None, screen);
            copied.ok()?;
            if !flushed {
                return None;
            }
            let [b, g, r, _] = self.pixel.cast::<[u8; 4]>().as_ptr().read();
            Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ScreenSampler {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(target_os = "windows")]
fn key_down(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
}

fn cursor_marker(window: &mut Window, at: Point<Pixels>) {
    for (diameter, paint) in [(14., 0x111111), (10., 0xffffff)] {
        let width = px(diameter);
        window.paint_quad(gpui::quad(
            Bounds::new(at - point(width * 0.5, width * 0.5), size(width, width)),
            width * 0.5,
            gpui::transparent_black(),
            px(1.3),
            rgb(paint),
            gpui::BorderStyle::default(),
        ));
    }
}

fn picker_track(track: PickerTrack, hsv: Hsv, cx: &mut Context<Desk>) -> Stateful<Div> {
    let measured = Rc::new(Cell::new(None));
    let on_down = Rc::clone(&measured);
    let on_move = Rc::clone(&measured);
    let id = match track {
        PickerTrack::Spectrum => "theme-color-spectrum",
        PickerTrack::Hue => "theme-color-hue",
    };
    div()
        .id(id)
        .relative()
        .w_full()
        .h(px(if track == PickerTrack::Hue { 18. } else { 154. }))
        .cursor_crosshair()
        .child(
            canvas(
                move |bounds, _, _| measured.set(Some(bounds)),
                move |bounds, _, window, _| {
                    let radius = px(5.);
                    if track == PickerTrack::Spectrum {
                        let hue = Hsv {
                            hue: hsv.hue,
                            saturation: 1.,
                            value: 1.,
                        }
                        .rgb();
                        window.paint_quad(
                            gpui::fill(
                                bounds,
                                linear_gradient(
                                    90.,
                                    linear_color_stop(rgb(0xffffff), 0.),
                                    linear_color_stop(rgb(hue), 1.),
                                ),
                            )
                            .corner_radii(radius),
                        );
                        window.paint_quad(
                            gpui::fill(
                                bounds,
                                linear_gradient(
                                    180.,
                                    linear_color_stop(rgba(0x00000000), 0.),
                                    linear_color_stop(rgb(0), 1.),
                                ),
                            )
                            .corner_radii(radius),
                        );
                        cursor_marker(
                            window,
                            bounds.origin
                                + point(
                                    bounds.size.width * hsv.saturation,
                                    bounds.size.height * (1. - hsv.value),
                                ),
                        );
                    } else {
                        let stops = [
                            0xff0000, 0xffff00, 0x00ff00, 0x00ffff, 0x0000ff, 0xff00ff, 0xff0000,
                        ];
                        let width = bounds.size.width / 6.;
                        for (index, colors) in stops.windows(2).enumerate() {
                            let slice = Bounds::new(
                                bounds.origin + point(width * index, px(0.)),
                                size(width, bounds.size.height),
                            );
                            window.paint_quad(gpui::fill(
                                slice,
                                linear_gradient(
                                    90.,
                                    linear_color_stop(rgb(colors[0]), 0.),
                                    linear_color_stop(rgb(colors[1]), 1.),
                                ),
                            ));
                        }
                        cursor_marker(
                            window,
                            point(
                                bounds.left() + bounds.size.width * hsv.hue,
                                bounds.center().y,
                            ),
                        );
                    }
                },
            )
            .size_full(),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                if let (Some(picker), Some(bounds)) = (&mut s.theme_edit, on_down.get()) {
                    picker.dragging = Some(track);
                    picker.move_on(track, event.position, bounds);
                    cx.notify();
                }
            }),
        )
        .on_mouse_move(cx.listener(move |s, event: &gpui::MouseMoveEvent, _, cx| {
            if let (Some(picker), Some(bounds)) = (&mut s.theme_edit, on_move.get())
                && picker.dragging == Some(track)
            {
                if event.dragging() {
                    picker.move_on(track, event.position, bounds);
                    cx.notify();
                } else {
                    picker.dragging = None;
                }
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|s, _, _, _| {
                if let Some(picker) = &mut s.theme_edit {
                    picker.dragging = None;
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|s, _, _, _| {
                if let Some(picker) = &mut s.theme_edit {
                    picker.dragging = None;
                }
            }),
        )
}

impl Desk {
    pub(crate) fn close_theme_picker(&mut self) {
        if let Some(mut picker) = self.theme_edit.take() {
            picker.eyedropper = None;
            let state = &mut self.theme_picker_motion[picker.field as usize];
            state.closing = (!self.library.data.lyrics.reduce_motion).then_some(picker);
        }
    }

    pub(super) fn displayed_theme_colors(&self) -> (crate::library::CustomTheme, Option<u32>) {
        let mut custom = self.library.data.custom_theme;
        let mut dark = self.library.data.dark_accent;
        if let Some(picker) = &self.theme_edit {
            picker.preview(&mut custom, &mut dark);
        }
        (custom, dark)
    }
    #[cfg(target_os = "windows")]
    fn begin_eyedropper(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = cursor_position() else {
            return;
        };
        let Some(picker) = self.theme_edit.as_mut() else {
            return;
        };
        if picker.eyedropper.is_some() {
            return;
        }
        let Some(sampler) = ScreenSampler::new() else {
            picker.sample_failed = true;
            return;
        };
        picker.hex_focused = false;
        picker.sample_failed = false;
        picker.dragging = None;
        let (primary, secondary) = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } == 0 {
            (VK_LBUTTON, VK_RBUTTON)
        } else {
            (VK_RBUTTON, VK_LBUTTON)
        };
        picker.eyedropper = Some(cx.spawn(async move |weak, cx| {
            let mut last_position = origin;
            let mut picked = None;
            let mut moved = false;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let held = key_down(primary);
                let canceled = key_down(VK_ESCAPE) || key_down(secondary);
                let previous = picked;
                if !canceled && let Some(position) = cursor_position() {
                    moved |= (position.x - origin.x)
                        .abs()
                        .max((position.y - origin.y).abs())
                        > 3;
                    if moved && (position != last_position || picked.is_none()) {
                        last_position = position;
                        if let Some(pixel) = sampler.sample(position) {
                            picked = Some(pixel);
                        }
                    }
                }
                if !held || canceled || previous != picked {
                    if weak
                        .update(cx, |s, cx| {
                            if let Some(picker) = &mut s.theme_edit {
                                picker.sample = picked;
                                if !held || canceled {
                                    picker.eyedropper.take();
                                    picker.sample = None;
                                    if !canceled {
                                        if let Some(color) = picked {
                                            picker.set_rgb(color);
                                        } else {
                                            picker.sample_failed = true;
                                        }
                                    }
                                }
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                if !held || canceled {
                    break;
                }
            }
        }));
    }

    #[cfg(target_os = "macos")]
    fn begin_eyedropper(&mut self, cx: &mut Context<Self>) {
        use std::ffi::c_void;

        unsafe extern "C" {
            fn sona_sample_color(
                context: *mut c_void,
                complete: unsafe extern "C" fn(*mut c_void, bool, u32),
            );
        }

        unsafe extern "C" fn sampled(context: *mut c_void, selected: bool, color: u32) {
            let sender =
                unsafe { Box::from_raw(context.cast::<async_channel::Sender<Option<u32>>>()) };
            let _ = sender.try_send(selected.then_some(color));
        }

        let Some(picker) = self.theme_edit.as_mut() else {
            return;
        };
        if picker.eyedropper.is_some() {
            return;
        }
        picker.hex_focused = false;
        picker.dragging = None;
        let (sender, receiver) = async_channel::bounded::<Option<u32>>(1);
        picker.eyedropper = Some(cx.spawn(async move |weak, cx| {
            let color = receiver.recv().await.ok().flatten();
            let _ = weak.update(cx, |desk, cx| {
                if let Some(picker) = desk.theme_edit.as_mut() {
                    picker.eyedropper.take();
                    if let Some(color) = color {
                        picker.set_rgb(color);
                    }
                    cx.notify();
                }
            });
        }));
        unsafe { sona_sample_color(Box::into_raw(Box::new(sender)).cast(), sampled) };
    }

    pub(crate) fn save_theme_color(&mut self) {
        let Some(picker) = &self.theme_edit else {
            return;
        };
        if picker.eyedropper.is_some() {
            return;
        }
        let Some(color) = hex_color(&picker.input.value) else {
            return;
        };
        let field = picker.field;
        if self
            .edit(|lib| {
                lib.edit_theme_colors(|custom, dark_accent| field.set(color, custom, dark_accent));
                Ok(())
            })
            .is_some()
        {
            self.close_theme_picker();
        }
    }

    pub(super) fn theme_color_control(
        &self,
        field: ThemeColor,
        color: u32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let open = self
            .theme_edit
            .as_ref()
            .is_some_and(|picker| picker.field == field);
        div()
            .id(field.id())
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(34.))
            .rounded(px(7.))
            .bg(rgb(palette().panel))
            .border_1()
            .border_color(rgb(if open {
                palette().accent
            } else {
                palette().outline
            }))
            .hover(|style| style.bg(rgb(palette().hover)))
            .cursor_pointer()
            .text_sm()
            .child(
                div()
                    .size(px(18.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgba(0xffffff38))
                    .bg(rgb(color & 0xffffff)),
            )
            .child(format!("#{:06X}", color & 0xffffff))
            .child(draw_icon(Icon::Edit, 13., rgb(palette().muted).into()))
            .on_click(cx.listener(move |s, _, window, cx| {
                s.close_theme_picker();
                s.theme_edit = (!open).then(|| ThemePicker::new(field, color));
                window.focus(&s.focus);
                cx.notify();
            }))
    }

    pub(super) fn theme_color_picker(
        &mut self,
        field: ThemeColor,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active = self
            .theme_edit
            .as_ref()
            .filter(|picker| picker.field == field);
        let state = &mut self.theme_picker_motion[field as usize];
        let reduced = self.library.data.lyrics.reduce_motion;
        let Some(amount) = state.reveal.update(active.is_some(), reduced, window) else {
            state.closing = None;
            return None;
        };
        if active.is_some() {
            state.closing = None;
        }
        let picker = active.or(state.closing.as_ref())?;
        let sampling = picker.eyedropper.is_some();
        let preview = picker.sample.unwrap_or_else(|| picker.hsv.rgb());
        let valid = hex_color(&picker.input.value).is_some();
        let status = if sampling {
            if cfg!(target_os = "macos") {
                "Click a color to sample it. Esc cancels."
            } else {
                "Release to sample. Esc cancels."
            }
        } else if picker.sample_failed {
            "Drag from the eyedropper onto a visible color."
        } else if !valid {
            "Enter a six-digit hex color."
        } else if cfg!(target_os = "macos") {
            "Click the eyedropper to pick a screen color."
        } else {
            "Hold and drag the eyedropper to pick a screen color."
        };
        let card = div().p(px(14.)).flex().justify_center().child(
            div()
                .max_w(px(360.))
                .w_full()
                .p(px(14.))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(palette().outline))
                .bg(rgb(palette().modal))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(picker_track(PickerTrack::Spectrum, picker.hsv, cx))
                .child(picker_track(PickerTrack::Hue, picker.hsv, cx))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(34.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgba(0xffffff44))
                                .bg(rgb(preview)),
                        )
                        .child(
                            div()
                                .id("theme-picker-hex")
                                .w(px(92.))
                                .h(px(34.))
                                .px_2()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(if picker.hex_focused {
                                    palette().accent
                                } else {
                                    palette().outline
                                }))
                                .bg(rgb(palette().panel))
                                .cursor_text()
                                .flex()
                                .items_center()
                                .child(input_display(&picker.input, picker.hex_focused, "#RRGGBB"))
                                .on_click(cx.listener(|s, _, window, cx| {
                                    if let Some(picker) = &mut s.theme_edit {
                                        picker.hex_focused = true;
                                        picker.input.select_all();
                                    }
                                    window.focus(&s.focus);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("theme-eyedropper")
                                .h(px(34.))
                                .px_3()
                                .rounded(px(6.))
                                .bg(rgb(if sampling {
                                    palette().active
                                } else {
                                    palette().pill
                                }))
                                .border_1()
                                .border_color(rgb(palette().outline))
                                .cursor_crosshair()
                                .flex()
                                .items_center()
                                .hover(|style| style.bg(rgb(palette().hover)))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if sampling {
                                    "Sampling…"
                                } else {
                                    "Eyedropper"
                                })
                                .when(cfg!(target_os = "windows"), |el| {
                                    el.on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|s, _, _, cx| {
                                            s.begin_eyedropper(cx);
                                            cx.notify();
                                        }),
                                    )
                                })
                                .when(cfg!(target_os = "macos"), |el| {
                                    el.on_click(cx.listener(|s, _, _, cx| {
                                        s.begin_eyedropper(cx);
                                        cx.notify();
                                    }))
                                }),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(palette().muted))
                        .child(status),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(pill_btn(
                            "theme-picker-cancel",
                            "Cancel",
                            false,
                            cx.listener(|s, _, _, cx| {
                                s.close_theme_picker();
                                cx.notify();
                            }),
                        ))
                        .child(
                            pill_btn(
                                "theme-picker-apply",
                                "Apply",
                                valid && !sampling,
                                cx.listener(|s, _, _, cx| {
                                    s.save_theme_color();
                                    cx.notify();
                                }),
                            )
                            .when(!valid || sampling, |el| el.opacity(0.5)),
                        ),
                ),
        );
        Some(state.reveal.render(
            ("theme-picker-disclosure", field as usize),
            card,
            amount,
            active.is_some(),
            reduced,
        ))
    }
}

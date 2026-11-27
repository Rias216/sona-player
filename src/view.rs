use crate::{
    Desk, Dialog, Drag, Input, Page, UI_SCALE, art, catalog::Track, player::Message, timestamp,
};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, ElementId, FontWeight, Hsla, IntoElement,
    MouseButton, ObjectFit, PathBuilder, Pixels, Render, RenderImage, SharedString, Stateful,
    Window, WindowControlArea, canvas, deferred, div, img, linear_color_stop, linear_gradient,
    point, prelude::*, relative, rgb, rgba,
};
use std::{sync::Arc, time::Duration};

mod artist;
mod home;
use home::{labeled_tile, song_count};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{
        IsZoomed, PostMessageW, SW_MAXIMIZE, SW_RESTORE, ShowWindowAsync, WM_CLOSE,
    },
};

fn px(value: f32) -> Pixels {
    gpui::px(value * UI_SCALE)
}

fn text_px(value: f32) -> Pixels {
    px(value).round()
}

fn window_button_action(window: &Window, area: WindowControlArea) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut std::ffi::c_void);
    match area {
        WindowControlArea::Min => window.minimize_window(),
        WindowControlArea::Max => unsafe {
            let action = if IsZoomed(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_MAXIMIZE
            };
            let _ = ShowWindowAsync(hwnd, action);
        },
        WindowControlArea::Close => unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        WindowControlArea::Drag => {}
    }
}

const BG_SHELL: u32 = 0x0e0e15;
const BG_PANEL: u32 = 0x0d0e14;
const BG_ELEVATED: u32 = 0x16161e;
const BG_HOVER: u32 = 0x1c1c29;
const BG_ACTIVE: u32 = 0x252532;
const BG_PILL: u32 = 0x15151d;
const BG_MODAL: u32 = 0x191922;
const ACCENT: u32 = 0xd8d0ff;
const ACCENT_HOVER: u32 = 0xe9e3ff;
const TEXT: u32 = 0xf0eef7;
const TEXT_MUTED: u32 = 0xaeacbd;
const TEXT_DIM: u32 = 0x878596;
const TEXT_HEADING: u32 = 0xd8d6e8;
const BORDER_PANEL: u32 = 0x252530;
const BORDER_SUBTLE: u32 = 0xffffff17;
const SEARCH_ACCENT: u32 = ACCENT;

#[derive(Clone, Copy)]
enum Icon {
    Home(bool),
    Search,
    Library,
    Queue,
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    Heart(bool),
    Plus,
    Check,
    Dots,
    Forward,
    Speaker(bool),
    Clock,
    Note,
    Close,
    Trash,
    Edit,
    Grid,
    Radio,
    Person,
    Download,
    Bell,
    Settings,
    Minimize,
    Maximize(bool),
}

fn draw_icon(kind: Icon, sz: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            let scale = window.scale_factor();
            let snap = |value: Pixels| (value * scale).round() / scale;
            let w = snap(bounds.size.width);
            let h = snap(bounds.size.height);
            let x0 = snap(bounds.origin.x + (bounds.size.width - w) / 2.);
            let y0 = snap(bounds.origin.y + (bounds.size.height - h) / 2.);
            let p = |x: f32, y: f32| point(x0 + w * (x / 24.), y0 + h * (y / 24.));
            let stroke_w = px((sz / 13.).clamp(1.55, 2.2));
            let mut paths = Vec::new();

            match kind {
                Icon::Home(filled) => {
                    let mut b = if filled {
                        PathBuilder::fill()
                    } else {
                        PathBuilder::stroke(stroke_w)
                    };
                    b.move_to(p(12., 3.));
                    b.line_to(p(3.5, 10.));
                    b.line_to(p(3.5, 20.5));
                    b.line_to(p(9.5, 20.5));
                    b.line_to(p(9.5, 14.5));
                    b.line_to(p(14.5, 14.5));
                    b.line_to(p(14.5, 20.5));
                    b.line_to(p(20.5, 20.5));
                    b.line_to(p(20.5, 10.));
                    b.close();
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Search => {
                    let mut c = PathBuilder::stroke(stroke_w);
                    let r = point(w * (6.5 / 24.), h * (6.5 / 24.));
                    c.move_to(p(4.0, 10.5));
                    c.arc_to(r, px(0.), false, true, p(17.0, 10.5));
                    c.arc_to(r, px(0.), false, true, p(4.0, 10.5));
                    c.move_to(p(15.3, 15.3));
                    c.line_to(p(20.5, 20.5));
                    if let Ok(path) = c.build() {
                        paths.push(path);
                    }
                }
                Icon::Library => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(5., 3.));
                    b.line_to(p(20., 3.));
                    b.curve_to(p(22., 5.), p(22., 3.));
                    b.line_to(p(22., 19.));
                    b.curve_to(p(20., 21.), p(22., 21.));
                    b.line_to(p(5., 21.));
                    b.curve_to(p(3., 19.), p(3., 21.));
                    b.line_to(p(3., 5.));
                    b.curve_to(p(5., 3.), p(3., 3.));
                    b.close();
                    b.move_to(p(6.5, 8.));
                    b.line_to(p(18.5, 8.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Queue => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(8., 6.));
                    b.line_to(p(20., 6.));
                    b.move_to(p(4., 12.));
                    b.line_to(p(20., 12.));
                    b.move_to(p(4., 18.));
                    b.line_to(p(20., 18.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                    let mut dot = PathBuilder::stroke(stroke_w);
                    dot.move_to(p(4., 6.));
                    dot.line_to(p(5.5, 6.));
                    if let Ok(path) = dot.build() {
                        paths.push(path);
                    }
                }
                Icon::Play => {
                    let mut b = PathBuilder::fill();
                    b.move_to(p(6.5, 4.2));
                    b.line_to(p(19.8, 12.));
                    b.line_to(p(6.5, 19.8));
                    b.close();
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Pause => {
                    let mut b = PathBuilder::fill();
                    for (x0, x1) in [(6., 10.), (14., 18.)] {
                        b.move_to(p(x0, 4.5));
                        b.line_to(p(x1, 4.5));
                        b.line_to(p(x1, 19.5));
                        b.line_to(p(x0, 19.5));
                        b.close();
                    }
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Prev => {
                    let mut b = PathBuilder::fill();
                    b.move_to(p(5., 5.));
                    b.line_to(p(7.4, 5.));
                    b.line_to(p(7.4, 19.));
                    b.line_to(p(5., 19.));
                    b.close();
                    b.move_to(p(19., 5.));
                    b.line_to(p(8.2, 12.));
                    b.line_to(p(19., 19.));
                    b.close();
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Next => {
                    let mut b = PathBuilder::fill();
                    b.move_to(p(5., 5.));
                    b.line_to(p(15.8, 12.));
                    b.line_to(p(5., 19.));
                    b.close();
                    b.move_to(p(16.6, 5.));
                    b.line_to(p(19., 5.));
                    b.line_to(p(19., 19.));
                    b.line_to(p(16.6, 19.));
                    b.close();
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Shuffle => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(3., 7.));
                    b.line_to(p(8.5, 7.));
                    b.line_to(p(15.5, 17.));
                    b.line_to(p(20.5, 17.));
                    b.move_to(p(3., 17.));
                    b.line_to(p(8.5, 17.));
                    b.line_to(p(15.5, 7.));
                    b.line_to(p(20.5, 7.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                    let mut a = PathBuilder::fill();
                    for cy in [7., 17.] {
                        a.move_to(p(18., cy - 2.6));
                        a.line_to(p(21.6, cy));
                        a.line_to(p(18., cy + 2.6));
                        a.close();
                    }
                    if let Ok(path) = a.build() {
                        paths.push(path);
                    }
                }
                Icon::Repeat => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(4.5, 11.));
                    b.line_to(p(4.5, 7.5));
                    b.line_to(p(18.5, 7.5));
                    b.move_to(p(19.5, 13.));
                    b.line_to(p(19.5, 16.5));
                    b.line_to(p(5.5, 16.5));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                    let mut a = PathBuilder::fill();
                    a.move_to(p(16.5, 4.8));
                    a.line_to(p(20.5, 7.5));
                    a.line_to(p(16.5, 10.2));
                    a.close();
                    a.move_to(p(7.5, 13.8));
                    a.line_to(p(3.5, 16.5));
                    a.line_to(p(7.5, 19.2));
                    a.close();
                    if let Ok(path) = a.build() {
                        paths.push(path);
                    }
                }
                Icon::Heart(filled) => {
                    let mut b = if filled {
                        PathBuilder::fill()
                    } else {
                        PathBuilder::stroke(stroke_w)
                    };
                    b.move_to(p(12., 20.6));
                    b.cubic_bezier_to(p(2.5, 9.2), p(6.5, 16.5), p(2.5, 13.));
                    b.cubic_bezier_to(p(12., 6.8), p(2.5, 4.5), p(9.2, 3.2));
                    b.cubic_bezier_to(p(21.5, 9.2), p(14.8, 3.2), p(21.5, 4.5));
                    b.cubic_bezier_to(p(12., 20.6), p(21.5, 13.), p(17.5, 16.5));
                    b.close();
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Plus => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(12., 5.));
                    b.line_to(p(12., 19.));
                    b.move_to(p(5., 12.));
                    b.line_to(p(19., 12.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Check => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(5., 12.5));
                    b.line_to(p(10., 17.5));
                    b.line_to(p(19.5, 7.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Dots => {
                    let mut b = PathBuilder::fill();
                    let r = point(w * (1.7 / 24.), h * (1.7 / 24.));
                    for cx in [5.5, 12., 18.5] {
                        b.move_to(p(cx - 1.7, 12.));
                        b.arc_to(r, px(0.), false, true, p(cx + 1.7, 12.));
                        b.arc_to(r, px(0.), false, true, p(cx - 1.7, 12.));
                        b.close();
                    }
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Forward => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(8., 5.));
                    b.line_to(p(16., 12.));
                    b.line_to(p(8., 19.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Speaker(muted) => {
                    let mut body = PathBuilder::stroke(stroke_w);
                    body.move_to(p(3., 9.5));
                    body.line_to(p(7.5, 9.5));
                    body.line_to(p(13., 5.));
                    body.line_to(p(13., 19.));
                    body.line_to(p(7.5, 14.5));
                    body.line_to(p(3., 14.5));
                    body.close();
                    if let Ok(path) = body.build() {
                        paths.push(path);
                    }
                    let mut waves = PathBuilder::stroke(stroke_w);
                    if muted {
                        waves.move_to(p(16., 9.));
                        waves.line_to(p(21., 15.));
                        waves.move_to(p(21., 9.));
                        waves.line_to(p(16., 15.));
                    } else {
                        waves.move_to(p(16.2, 8.8));
                        waves.curve_to(p(16.2, 15.2), p(18.8, 12.));
                        waves.move_to(p(18.6, 6.2));
                        waves.curve_to(p(18.6, 17.8), p(22.4, 12.));
                    }
                    if let Ok(path) = waves.build() {
                        paths.push(path);
                    }
                }
                Icon::Clock => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(1.7, 12.));
                    b.cubic_bezier_to(p(12., 1.7), p(1.7, 6.3), p(6.3, 1.7));
                    b.cubic_bezier_to(p(22.3, 12.), p(17.7, 1.7), p(22.3, 6.3));
                    b.cubic_bezier_to(p(12., 22.3), p(22.3, 17.7), p(17.7, 22.3));
                    b.cubic_bezier_to(p(1.7, 12.), p(6.3, 22.3), p(1.7, 17.7));
                    b.close();
                    b.move_to(p(12., 5.5));
                    b.line_to(p(12., 12.));
                    b.line_to(p(15.5, 14.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Note => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(10., 16.5));
                    b.line_to(p(10., 5.5));
                    b.line_to(p(18.5, 4.));
                    b.line_to(p(18.5, 14.5));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                    let mut hds = PathBuilder::fill();
                    let r = point(w * (2.6 / 24.), h * (2.2 / 24.));
                    for (cx, cy) in [(7.8, 17.2), (16.3, 15.2)] {
                        hds.move_to(p(cx - 2.6, cy));
                        hds.arc_to(r, px(0.), false, true, p(cx + 2.6, cy));
                        hds.arc_to(r, px(0.), false, true, p(cx - 2.6, cy));
                        hds.close();
                    }
                    if let Ok(path) = hds.build() {
                        paths.push(path);
                    }
                }
                Icon::Close => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(6., 6.));
                    b.line_to(p(18., 18.));
                    b.move_to(p(18., 6.));
                    b.line_to(p(6., 18.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Trash => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(5., 7.));
                    b.line_to(p(19., 7.));
                    b.move_to(p(9.5, 7.));
                    b.line_to(p(9.5, 4.5));
                    b.line_to(p(14.5, 4.5));
                    b.line_to(p(14.5, 7.));
                    b.move_to(p(7., 7.));
                    b.line_to(p(8., 19.5));
                    b.line_to(p(16., 19.5));
                    b.line_to(p(17., 7.));
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Edit => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    b.move_to(p(14.5, 5.5));
                    b.line_to(p(18.5, 9.5));
                    b.line_to(p(8.5, 19.5));
                    b.line_to(p(4.5, 19.5));
                    b.line_to(p(4.5, 15.5));
                    b.close();
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
                Icon::Grid
                | Icon::Radio
                | Icon::Person
                | Icon::Download
                | Icon::Bell
                | Icon::Settings
                | Icon::Minimize
                | Icon::Maximize(_) => {
                    let mut b = PathBuilder::stroke(stroke_w);
                    let line = |b: &mut PathBuilder, points: &[(f32, f32)]| {
                        b.move_to(p(points[0].0, points[0].1));
                        for &(x, y) in &points[1..] {
                            b.line_to(p(x, y));
                        }
                    };
                    let arc = |b: &mut PathBuilder, radius: f32, x: f32, y: f32, sweep| {
                        b.arc_to(
                            point(w * radius / 24., h * radius / 24.),
                            px(0.),
                            false,
                            sweep,
                            p(x, y),
                        );
                    };
                    let circle = |b: &mut PathBuilder, x: f32, y: f32, r: f32| {
                        b.move_to(p(x - r, y));
                        arc(b, r, x + r, y, true);
                        arc(b, r, x - r, y, true);
                        b.close();
                    };
                    let rect = |b: &mut PathBuilder, x: f32, y: f32, size: f32| {
                        line(
                            b,
                            &[(x, y), (x + size, y), (x + size, y + size), (x, y + size)],
                        );
                        b.close();
                    };
                    match kind {
                        Icon::Grid => {
                            for (x, y) in [(3., 3.), (14., 3.), (3., 14.), (14., 14.)] {
                                rect(&mut b, x, y, 7.);
                            }
                        }
                        Icon::Radio => {
                            circle(&mut b, 12., 12., 2.);
                            for (x, y, r) in [(7.3, 7.3, 6.8), (4.5, 4.5, 10.6)] {
                                b.move_to(p(x, y));
                                arc(&mut b, r, x, 24. - y, false);
                                b.move_to(p(24. - x, y));
                                arc(&mut b, r, 24. - x, 24. - y, true);
                            }
                        }
                        Icon::Person => {
                            circle(&mut b, 12., 7., 4.4);
                            b.move_to(p(3., 22.));
                            b.cubic_bezier_to(p(21., 22.), p(3., 12.5), p(21., 12.5));
                        }
                        Icon::Download => {
                            line(&mut b, &[(12., 2.), (12., 16.)]);
                            line(&mut b, &[(6., 10.), (12., 16.), (18., 10.)]);
                            line(&mut b, &[(2., 16.), (2., 22.), (22., 22.), (22., 16.)]);
                        }
                        Icon::Bell => {
                            b.move_to(p(4., 17.));
                            b.line_to(p(6., 13.));
                            b.line_to(p(6., 8.));
                            b.cubic_bezier_to(p(18., 8.), p(6., 0.), p(18., 0.));
                            b.line_to(p(18., 13.));
                            b.line_to(p(20., 17.));
                            b.close();
                            b.move_to(p(9., 20.));
                            arc(&mut b, 3., 15., 20., false);
                        }
                        Icon::Settings => {
                            circle(&mut b, 12., 12., 3.3);
                            for step in 0..32 {
                                let angle = (step as f32 - 0.5) * std::f32::consts::TAU / 32.;
                                let radius = if step % 4 < 2 { 10.5 } else { 8. };
                                let pt = p(12. + radius * angle.cos(), 12. + radius * angle.sin());
                                if step == 0 {
                                    b.move_to(pt);
                                } else {
                                    b.line_to(pt);
                                }
                            }
                            b.close();
                        }
                        Icon::Minimize => line(&mut b, &[(4., 12.), (20., 12.)]),
                        Icon::Maximize(false) => rect(&mut b, 5., 5., 14.),
                        Icon::Maximize(true) => {
                            rect(&mut b, 4., 8., 12.);
                            line(
                                &mut b,
                                &[(8., 6.), (8., 4.), (20., 4.), (20., 16.), (18., 16.)],
                            );
                        }
                        _ => unreachable!(),
                    }
                    if let Ok(path) = b.build() {
                        paths.push(path);
                    }
                }
            }

            for path in paths {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(sz))
    .flex_shrink_0()
}

fn cover_tile(cover: Option<Arc<RenderImage>>, size_px: f32, radius_px: f32) -> Div {
    div()
        .size(px(size_px))
        .rounded(px(radius_px))
        .bg(rgb(BG_ACTIVE))
        .overflow_hidden()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .map(|el| match cover {
            Some(c) => el.child(
                img(c)
                    .size(px(size_px))
                    .object_fit(ObjectFit::Cover)
                    .rounded(px(radius_px)),
            ),
            None => el.child(draw_icon(
                Icon::Note,
                (size_px * 0.45).max(14.),
                rgb(TEXT_DIM).into(),
            )),
        })
}

fn liked_badge(size_px: f32, radius_px: f32) -> Div {
    div()
        .size(px(size_px))
        .rounded(px(radius_px))
        .flex_shrink_0()
        .bg(linear_gradient(
            135.,
            linear_color_stop(rgb(0x3a14a8), 0.),
            linear_color_stop(rgb(0x1f6e5c), 1.),
        ))
        .border_1()
        .border_color(rgba(0xffffff16))
        .flex()
        .items_center()
        .justify_center()
        .child(draw_icon(
            Icon::Heart(true),
            size_px * 0.42,
            rgb(TEXT).into(),
        ))
}

pub(super) fn playlist_mosaic(
    covers: Vec<Option<Arc<RenderImage>>>,
    size_px: f32,
    radius_px: f32,
) -> Div {
    if covers.len() >= 4 {
        let half = size_px * 0.5;
        let cell = |c: Option<Arc<RenderImage>>| {
            div()
                .size(px(half))
                .bg(rgb(BG_ACTIVE))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .map(|el| match c {
                    Some(img_rc) => {
                        el.child(img(img_rc).size(px(half)).object_fit(ObjectFit::Cover))
                    }
                    None => el.child(draw_icon(
                        Icon::Note,
                        (half * 0.42).max(10.),
                        rgb(TEXT_DIM).into(),
                    )),
                })
        };
        let mut iter = covers.into_iter();
        let c0 = iter.next().flatten();
        let c1 = iter.next().flatten();
        let c2 = iter.next().flatten();
        let c3 = iter.next().flatten();
        div()
            .size(px(size_px))
            .rounded(px(radius_px))
            .overflow_hidden()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(div().flex().child(cell(c0)).child(cell(c1)))
            .child(div().flex().child(cell(c2)).child(cell(c3)))
    } else {
        cover_tile(covers.into_iter().next().flatten(), size_px, radius_px)
    }
}

fn input_display(input: &Input, focused: bool, placeholder: &str) -> impl IntoElement {
    if input.value.is_empty() {
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .when(focused, |el| {
                el.child(div().w(px(1.5)).h(px(16.)).bg(rgb(TEXT)).mr(px(1.)))
            })
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(TEXT_MUTED))
                    .whitespace_nowrap()
                    .child(SharedString::from(placeholder.to_owned())),
            );
    }

    if input.selected {
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .child(
                div()
                    .px_1()
                    .rounded(px(3.))
                    .bg(rgb(0x285680))
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .whitespace_nowrap()
                    .child(input.value.clone()),
            );
    }

    let mut split = input.cursor.min(input.value.len());
    while split > 0 && !input.value.is_char_boundary(split) {
        split -= 1;
    }
    let (before, after) = input.value.split_at(split);
    div()
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .text_sm()
        .text_color(rgb(TEXT))
        .whitespace_nowrap()
        .when(!before.is_empty(), |el| el.child(before.to_owned()))
        .when(focused, |el| {
            el.child(div().w(px(1.5)).h(px(16.)).bg(rgb(TEXT)).flex_shrink_0())
        })
        .when(!after.is_empty(), |el| el.child(after.to_owned()))
}

fn icon_btn(
    id: impl Into<ElementId>,
    kind: Icon,
    sz: f32,
    color: u32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px((sz + 14.).max(28.)))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0xffffff10)))
        .child(draw_icon(kind, sz, rgb(color).into()))
        .on_click(on_click)
}

fn pill_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_3p5()
        .py_1p5()
        .rounded(px(4.))
        .border_1()
        .border_color(if primary {
            rgb(ACCENT).into()
        } else {
            rgba(0xffffff16)
        })
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(rgb(if primary { ACCENT } else { BG_PILL }))
        .text_color(rgb(if primary { 0x050506 } else { TEXT }))
        .hover(|s| s.bg(rgb(if primary { ACCENT_HOVER } else { BG_ACTIVE })))
        .child(label.into())
        .on_click(on_click)
}

fn ratio_for_x(bounds: Bounds<Pixels>, x: Pixels) -> f64 {
    let w = f32::from(bounds.size.width).max(1.);
    ((f32::from(x - bounds.origin.x) / w) as f64).clamp(0., 1.)
}

impl Desk {
    fn is_liked(&self, id: &str) -> bool {
        self.library.data.liked.iter().any(|t| t.id == id)
    }

    fn page_title(&self, page: Page) -> String {
        match page {
            Page::Home => "Home".into(),
            Page::Browse => "Browse".into(),
            Page::Radio => "Radio".into(),
            Page::Featured => "Night Drive".into(),
            Page::Search => "Search".into(),
            Page::Liked => "Liked Songs".into(),
            Page::Playlists => "Playlists".into(),
            Page::Albums => "Albums".into(),
            Page::Artists => "Artists".into(),
            Page::Artist(id) => self
                .artists
                .get(&id)
                .map(|a| a.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Artist".into()),
            Page::Album(id) => self
                .albums
                .get(&id)
                .map(|a| a.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Album".into()),
            Page::Recent => "Recently Played".into(),
            Page::Downloads => "Downloads".into(),
            Page::Mixes => "Your Mixes".into(),
            Page::Mix(index) => format!("Daily Mix {}", index + 1),
            Page::Station(index) => home::STATION_NAMES[index].into(),
            Page::Playlist(id) => self
                .library
                .data
                .playlists
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Playlist".into()),
            Page::Queue => "Queue".into(),
        }
    }

    fn nav_row(
        &self,
        id: &'static str,
        label: &'static str,
        icon: Icon,
        page: Page,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.page == page;
        div()
            .id(id)
            .h(px(46.))
            .pl(px(17.))
            .pr(px(13.))
            .rounded(px(9.))
            .flex()
            .items_center()
            .gap(px(17.))
            .flex_shrink_0()
            .cursor_pointer()
            .when(active, |el| el.bg(rgb(BG_ACTIVE)))
            .hover(|s| s.bg(rgb(if active { BG_ACTIVE } else { BG_HOVER })))
            .child(draw_icon(icon, 22., rgb(TEXT).into()))
            .child(div().flex_1().text_size(px(16.)).child(label))
            .when(page == Page::Queue, |el| {
                let count = self.size_of(Page::Queue);
                el.child(
                    div()
                        .min_w(px(30.))
                        .h(px(28.))
                        .px_1()
                        .rounded_full()
                        .bg(rgb(BG_ACTIVE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(14.))
                        .child(count.to_string()),
                )
            })
            .on_click(cx.listener(move |s, _, window, cx| {
                s.navigate(page);
                if page == Page::Search {
                    s.open_search(window);
                }
                cx.notify();
            }))
    }

    fn render_sidebar(
        &mut self,
        side_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = self.library.data.liked.len();
        let mut library = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(60.))
                    .pl(px(13.))
                    .pr(px(4.))
                    .pb(px(7.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(16.))
                    .child("Your Library")
                    .child(icon_btn(
                        "new-playlist",
                        Icon::Plus,
                        17.,
                        TEXT,
                        cx.listener(|s, _, _, cx| {
                            s.name_dialog(None, None);
                            cx.notify();
                        }),
                    )),
            )
            .child(div().pb(px(18.)).child(self.sidebar_playlist(
                "lib-liked",
                "Liked Songs".into(),
                format!("Playlist · {}", song_count(count)),
                liked_badge(44., 6.),
                Page::Liked,
                cx,
            )))
            .child(self.nav_row(
                "lib-playlists",
                "Playlists",
                Icon::Note,
                Page::Playlists,
                cx,
            ))
            .child(self.nav_row("lib-albums", "Albums", Icon::Library, Page::Albums, cx))
            .child(self.nav_row("lib-artists", "Artists", Icon::Person, Page::Artists, cx))
            .child(self.nav_row("lib-radio", "Radio", Icon::Radio, Page::Radio, cx));

        if self.library.data.night_drive_saved {
            library = library.child(
                self.sidebar_playlist(
                    "lib-night-drive",
                    "Night Drive".into(),
                    format!("Playlist · {}", song_count(self.featured.len())),
                    div().child(
                        img(art::NIGHT_DRIVE.clone())
                            .size(px(44.))
                            .rounded(px(6.))
                            .object_fit(ObjectFit::Cover),
                    ),
                    Page::Featured,
                    cx,
                ),
            );
        }

        for playlist in &self.library.data.playlists {
            let covers = playlist
                .tracks
                .iter()
                .take(4)
                .map(|t| self.covers.get(t, window, cx))
                .collect();
            library = library.child(self.sidebar_playlist(
                ("lib-playlist", playlist.id),
                playlist.name.clone(),
                format!(
                    "{} · {}",
                    if playlist.favorite {
                        "Pinned"
                    } else {
                        "Playlist"
                    },
                    song_count(playlist.tracks.len())
                ),
                playlist_mosaic(covers, 44., 6.),
                Page::Playlist(playlist.id),
                cx,
            ));
        }

        div()
            .id("sidebar")
            .w(px(side_width))
            .min_h_0()
            .flex_shrink_0()
            .overflow_y_scroll()
            .pl(px(if side_width < 210. { 12. } else { 24. }))
            .pr(px(if side_width < 210. { 10. } else { 19. }))
            .pt(px(26.))
            .pb_4()
            .bg(linear_gradient(
                168.,
                linear_color_stop(rgb(BG_SHELL), 0.),
                linear_color_stop(rgb(0x12121d), 1.),
            ))
            .border_r_1()
            .border_color(rgb(0x20202a))
            .flex()
            .flex_col()
            .child(self.nav_row("nav-home", "Home", Icon::Home(false), Page::Home, cx))
            .child(self.nav_row("nav-search", "Search", Icon::Search, Page::Search, cx))
            .child(self.nav_row("nav-queue", "Queue", Icon::Queue, Page::Queue, cx))
            .child(
                div()
                    .h(px(1.))
                    .mt(px(20.))
                    .mb(px(8.))
                    .mx(px(6.))
                    .bg(rgb(0x2b2b35))
                    .flex_shrink_0(),
            )
            .child(library)
            .into_any_element()
    }

    fn sidebar_playlist(
        &self,
        id: impl Into<ElementId>,
        title: String,
        label: String,
        cover: Div,
        page: Page,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(56.))
            .pl(px(13.))
            .pr(px(6.))
            .rounded(px(9.))
            .flex()
            .items_center()
            .gap(px(12.))
            .cursor_pointer()
            .when(page == self.page, |el| el.bg(rgb(BG_ACTIVE)))
            .hover(|s| s.bg(rgb(BG_HOVER)))
            .child(cover.flex_shrink_0())
            .child(labeled_tile(title, label))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.navigate(page);
                cx.notify();
            }))
    }

    fn render_topbar(
        &mut self,
        side_width: f32,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let nav = |id: &'static str, label: &'static str, icon: Icon, active: bool, page: Page| {
            div()
                .id(id)
                .h(px(43.))
                .px(px(if compact { 10. } else { 20. }))
                .rounded(px(13.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(10.))
                .text_size(px(15.))
                .when(active, |el| el.bg(rgb(BG_ACTIVE)))
                .hover(|s| s.bg(rgb(BG_HOVER)))
                .cursor_pointer()
                .child(draw_icon(icon, 20., rgb(TEXT).into()))
                .when(!compact, |el| el.child(label))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.navigate(page);
                    cx.notify();
                }))
        };
        let home = nav(
            "top-home",
            "Home",
            Icon::Home(false),
            self.page == Page::Home,
            Page::Home,
        );
        let gap = px(if compact { 0. } else { 5. });
        let browse = nav(
            "top-browse",
            "Browse",
            Icon::Grid,
            matches!(
                self.page,
                Page::Browse | Page::Featured | Page::Mixes | Page::Mix(_)
            ),
            Page::Browse,
        )
        .ml(gap);
        let radio = nav(
            "top-radio",
            "Radio",
            Icon::Radio,
            matches!(self.page, Page::Radio | Page::Station(_)),
            Page::Radio,
        )
        .ml(gap);

        let search_focused = self.editing_search;
        let search_pill = div()
            .id("search-pill")
            .w_full()
            .h(px(43.))
            .px(px(15.))
            .rounded(px(12.))
            .bg(rgb(BG_PILL))
            .border_1()
            .border_color(rgb(if search_focused { 0x71678a } else { 0x32323d }))
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(14.))
            .cursor_text()
            .hover(|s| s.bg(rgb(BG_HOVER)))
            .on_click(cx.listener(|s, _, window, cx| {
                s.open_search(window);
                cx.notify();
            }))
            .child(draw_icon(Icon::Search, 19., rgb(TEXT).into()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(input_display(
                        &self.search_input,
                        search_focused,
                        "Search music, artists, albums...",
                    )),
            )
            .when(self.search_input.value.is_empty() && !compact, |el| {
                el.child(
                    div()
                        .rounded(px(5.))
                        .px(px(6.))
                        .py(px(3.))
                        .bg(rgb(BG_ACTIVE))
                        .text_size(px(12.))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Ctrl  K"),
                )
            })
            .when(!self.search_input.value.is_empty(), |el| {
                el.child(icon_btn(
                    "clear-search",
                    Icon::Close,
                    13.,
                    TEXT_MUTED,
                    cx.listener(|s, _, window, cx| {
                        cx.stop_propagation();
                        s.open_search(window);
                        s.search_input.set(String::new(), false);
                        s.update_search(false, cx);
                        cx.notify();
                    }),
                ))
            });
        let search_entity = cx.entity();
        let mut search_control = div()
            .relative()
            .w(px(if compact { 290. } else { 386. }))
            .min_w(px(125.))
            .on_children_prepainted(move |bounds, _, cx| {
                search_entity.update(cx, |s, _| s.search_bounds.set(bounds.first().copied()));
            })
            .child(search_pill);
        if search_focused && self.dialog.is_none() {
            search_control =
                search_control.child(deferred(self.render_search_dropdown(window, cx)));
        }

        let window_button = |id, kind, area| {
            div()
                .id(id)
                .w(px(if compact { 32. } else { 51. }))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| {
                    s.bg(rgb(if area == WindowControlArea::Close {
                        0x962e44
                    } else {
                        BG_HOVER
                    }))
                })
                .child(draw_icon(kind, 18., rgb(TEXT).into()))
                .on_click(move |_, window, _| window_button_action(window, area))
        };

        div()
            .h(px(66.))
            .pr(px(if compact { 2. } else { 9. }))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(BORDER_PANEL))
            .bg(rgb(BG_SHELL))
            .flex()
            .items_center()
            .child(
                div()
                    .w(px(side_width + if compact { 12. } else { 24. }))
                    .h_full()
                    .window_control_area(WindowControlArea::Drag)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .pl(px(if compact { 20. } else { 34. }))
                    .child(draw_icon(Icon::Note, 33., rgb(TEXT).into()))
                    .child(div().text_size(px(16.)).child("Sona")),
            )
            .child(home)
            .child(browse)
            .child(radio)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(search_control)
            .child(
                div()
                    .pl(px(if compact { 5. } else { 28. }))
                    .pr(px(if compact { 4. } else { 29. }))
                    .flex()
                    .items_center()
                    .gap(px(if compact { 0. } else { 5. }))
                    .child(
                        icon_btn(
                            "notifications",
                            Icon::Bell,
                            22.,
                            TEXT,
                            cx.listener(|s, _, _, cx| {
                                s.close_search();
                                s.notifications_unread = false;
                                s.dialog = Some(Dialog::Notifications);
                                cx.notify();
                            }),
                        )
                        .relative()
                        .when(self.notifications_unread, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .top(px(5.))
                                    .right(px(5.))
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(rgb(ACCENT)),
                            )
                        }),
                    )
                    .child(icon_btn(
                        "settings",
                        Icon::Settings,
                        22.,
                        TEXT,
                        cx.listener(|s, _, _, cx| {
                            s.close_search();
                            s.dialog = Some(Dialog::Settings);
                            cx.notify();
                        }),
                    )),
            )
            .child(window_button(
                "window-minimize",
                Icon::Minimize,
                WindowControlArea::Min,
            ))
            .child(window_button(
                "window-maximize",
                Icon::Maximize(window.is_maximized()),
                WindowControlArea::Max,
            ))
            .child(window_button(
                "window-close",
                Icon::Close,
                WindowControlArea::Close,
            ))
            .into_any_element()
    }
    fn render_hero(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let art_sz = if compact { 128. } else { 172. };
        let tracks = self.list(self.page);
        let count = tracks.len();
        let total_secs: u64 = tracks.iter().map(|t| t.duration as u64).sum();
        let dur_label = if total_secs >= 60 {
            format!(" · {} min", total_secs / 60)
        } else {
            String::new()
        };

        let (kicker, title, subtitle, art_el, can_fav, is_fav, pl_id) = match self.page {
            Page::Featured => (
                "CURATED PLAYLIST",
                "Night Drive".to_owned(),
                format!("Synthwave · {count} songs{dur_label}"),
                img(art::NIGHT_DRIVE.clone())
                    .size(px(art_sz))
                    .rounded(px(4.))
                    .object_fit(ObjectFit::Cover)
                    .shadow_2xl()
                    .into_any_element(),
                true,
                self.library.data.night_drive_saved,
                None,
            ),
            Page::Liked => (
                "PLAYLIST",
                "Liked Songs".to_owned(),
                format!(
                    "{count} {}{dur_label}",
                    if count == 1 { "song" } else { "songs" }
                ),
                liked_badge(art_sz, 4.).shadow_2xl().into_any_element(),
                false,
                false,
                None,
            ),
            Page::Playlist(id) => {
                let p = self.library.data.playlists.iter().find(|p| p.id == id);
                let name = p
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "Playlist".into());
                let fav = p.is_some_and(|p| p.favorite);
                let covers: Vec<_> = p
                    .map(|p| {
                        p.tracks
                            .iter()
                            .take(4)
                            .map(|t| self.covers.get(t, window, cx))
                            .collect()
                    })
                    .unwrap_or_default();
                (
                    "PLAYLIST",
                    name,
                    format!(
                        "{count} {}{dur_label}",
                        if count == 1 { "song" } else { "songs" }
                    ),
                    playlist_mosaic(covers, art_sz, 4.)
                        .shadow_2xl()
                        .into_any_element(),
                    true,
                    fav,
                    Some(id),
                )
            }
            Page::Mix(index) => (
                "MADE FOR YOU",
                self.page_title(self.page),
                song_count(count),
                img(art::MIX_ART[index].clone())
                    .size(px(art_sz))
                    .rounded(px(10.))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                false,
                false,
                None,
            ),
            Page::Station(index) => (
                "RADIO STATION",
                self.page_title(self.page),
                song_count(count),
                self.station_cover(index, art_sz, 10., window, cx)
                    .into_any_element(),
                false,
                false,
                None,
            ),
            _ => return None,
        };

        let is_this_playing = self.state.playing && self.context == self.page;
        let is_this_loaded = self.state.track.is_some() && self.context == self.page;

        let hero = div()
            .px_6()
            .pt_2()
            .pb_5()
            .flex()
            .items_end()
            .gap_5()
            .child(art_el)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(TEXT))
                            .child(kicker),
                    )
                    .child(
                        div()
                            .text_size(px(if compact { 28. } else { 42. }))
                            .line_height(px(if compact { 34. } else { 48. }))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(TEXT))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_sm()
                            .text_color(rgb(TEXT_MUTED))
                            .truncate()
                            .child(subtitle),
                    ),
            );

        let play_circle = div()
            .id("hero-play")
            .size(px(52.))
            .rounded_full()
            .bg(rgb(if count > 0 { ACCENT } else { 0x2e2e2e }))
            .flex()
            .items_center()
            .justify_center()
            .when(count > 0, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(rgb(ACCENT_HOVER)))
                    .when(!is_this_loaded, |el| {
                        el.on_hover(cx.listener(|s, hovered: &bool, _, _| {
                            if *hovered {
                                s.warm_index(0);
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, _, _| {
                                s.warm_for_click(0);
                            }),
                        )
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if is_this_loaded {
                            s.toggle();
                        } else {
                            s.play_index(0);
                        }
                        cx.notify();
                    }))
            })
            .child(draw_icon(
                if is_this_playing {
                    Icon::Pause
                } else {
                    Icon::Play
                },
                22.,
                rgb(0x000000).into(),
            ));

        let mut actions = div()
            .px_6()
            .py_3()
            .flex()
            .items_center()
            .gap_4()
            .child(play_circle)
            .child(icon_btn(
                "hero-shuffle",
                Icon::Shuffle,
                21.,
                if self.shuffle { ACCENT } else { TEXT_MUTED },
                cx.listener(|s, _, _, cx| {
                    s.toggle_shuffle();
                    cx.notify();
                }),
            ));

        if can_fav {
            actions = actions.child(icon_btn(
                "hero-fav",
                Icon::Heart(is_fav),
                24.,
                if is_fav { ACCENT } else { TEXT_MUTED },
                cx.listener(|s, _, _, cx| {
                    s.favorite();
                    cx.notify();
                }),
            ));
        }

        if let Some(id) = pl_id {
            actions = actions
                .child(icon_btn(
                    "pl-rename",
                    Icon::Edit,
                    18.,
                    TEXT_MUTED,
                    cx.listener(move |s, _, _, cx| {
                        s.name_dialog(Some(id), None);
                        cx.notify();
                    }),
                ))
                .child(icon_btn(
                    "pl-delete",
                    Icon::Trash,
                    18.,
                    TEXT_MUTED,
                    cx.listener(move |s, _, _, cx| {
                        s.dialog = Some(Dialog::Delete(id));
                        cx.notify();
                    }),
                ));
        }

        Some(
            div()
                .mx_6()
                .mb_4()
                .pt_4()
                .rounded(px(13.))
                .border_1()
                .border_color(rgb(BORDER_PANEL))
                .bg(linear_gradient(
                    125.,
                    linear_color_stop(rgb(0x242034), 0.),
                    linear_color_stop(rgb(BG_ELEVATED), 1.),
                ))
                .flex()
                .flex_col()
                .child(hero)
                .child(actions)
                .into_any_element(),
        )
    }

    fn render_track_row(
        &mut self,
        i: usize,
        track: Track,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cover = self.covers.get(&track, window, cx);
        let is_current = self.state.track.as_ref().is_some_and(|t| t.id == track.id);
        let is_playing = is_current && self.state.playing;
        let liked = self.is_liked(&track.id);
        let dur = if track.duration > 0 {
            timestamp(track.duration as f64)
        } else {
            "—".into()
        };

        let t_like = track.clone();
        let t_add = track.clone();
        let t_more = track.clone();
        let t_rclick = track.clone();
        let t_hover = track.clone();
        let group_name: SharedString = format!("row-{i}").into();
        let search_row = self.page == Page::Search;
        let search_id = search_row.then(|| track.id.clone());
        let row_id = search_id.as_ref().map_or_else(
            || ElementId::from(("track-row", i)),
            |id| ElementId::Name(format!("search-track-{id}").into()),
        );

        let main_click = div()
            .id(("row-main", i))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_3()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, _, _| {
                    s.warm_for_click(i);
                }),
            )
            .on_hover(cx.listener(move |s, hovered: &bool, _, cx| {
                if *hovered {
                    let track = t_hover.clone();
                    let id = track.id.clone();
                    if s.last_warm.as_deref() == Some(id.as_str())
                        || s.state.track.as_ref().is_some_and(|cur| cur.id == id)
                    {
                        return;
                    }
                    s.hover_warm = Some((
                        id.clone(),
                        cx.spawn(async move |weak, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(45))
                                .await;
                            let _ = weak.update(cx, |s, _| {
                                if s.hover_warm.as_ref().is_some_and(|(h, _)| h == &id) {
                                    s.warm_track(track);
                                }
                            });
                        }),
                    ));
                } else if s.hover_warm.as_ref().is_some_and(|(h, _)| h == &t_hover.id) {
                    s.hover_warm = None;
                }
            }))
            .on_click(cx.listener(move |s, _, _, cx| {
                if let Some(id) = &search_id {
                    s.play_search_track(id);
                } else {
                    s.play_index(i);
                }
                cx.notify();
            }))
            .when(!search_row, |el| {
                el.child(
                    div()
                        .w(px(28.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if is_playing {
                            draw_icon(Icon::Pause, 13., rgb(ACCENT).into()).into_any_element()
                        } else {
                            div()
                                .text_sm()
                                .text_color(rgb(if is_current { ACCENT } else { TEXT_MUTED }))
                                .child(format!("{}", i + 1))
                                .into_any_element()
                        }),
                )
            })
            .child(cover_tile(cover, if search_row { 46. } else { 40. }, 4.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .pr_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .w_full()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if is_current { ACCENT } else { TEXT }))
                            .truncate()
                            .child(track.title.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .truncate()
                            .child(if track.artist.is_empty() {
                                "YouTube Music".to_owned()
                            } else {
                                track.artist.clone()
                            }),
                    ),
            )
            .when(!compact && !search_row, |el| {
                let plays = if let Page::Artist(id) = self.page {
                    self.artists
                        .get(&id)
                        .and_then(|a| a.plays.get(i))
                        .filter(|p| !p.is_empty())
                        .cloned()
                } else {
                    None
                };
                el.when_some(plays, |el, plays| {
                    el.child(
                        div()
                            .w(px(90.))
                            .flex_shrink_0()
                            .text_right()
                            .pr_3()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .truncate()
                            .child(plays),
                    )
                })
                .child(
                    div()
                        .w(px(180.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(TEXT_MUTED))
                        .truncate()
                        .child(track.album.clone()),
                )
            });

        div()
            .id(row_id)
            .group(group_name.clone())
            .h(px(if search_row { 60. } else { 52. }))
            .mx_4()
            .px_2()
            .rounded(px(4.))
            .flex()
            .items_center()
            .gap_2()
            .hover(|s| s.bg(rgb(BG_HOVER)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, _, _, cx| {
                    s.dialog = Some(Dialog::Track(t_rclick.clone(), i));
                    cx.notify();
                }),
            )
            .child(main_click)
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(icon_btn(
                        ("row-like", i),
                        Icon::Heart(liked),
                        16.,
                        if liked { ACCENT } else { TEXT_MUTED },
                        cx.listener(move |s, _, _, cx| {
                            s.like(t_like.clone());
                            cx.notify();
                        }),
                    ))
                    .child(icon_btn(
                        ("row-add", i),
                        Icon::Plus,
                        15.,
                        TEXT_MUTED,
                        cx.listener(move |s, _, _, cx| {
                            s.dialog = Some(Dialog::AddTo(t_add.clone()));
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .w(px(44.))
                            .text_right()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child(dur),
                    )
                    .child(icon_btn(
                        ("row-more", i),
                        Icon::Dots,
                        15.,
                        TEXT_MUTED,
                        cx.listener(move |s, _, _, cx| {
                            s.dialog = Some(Dialog::Track(t_more.clone(), i));
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_table_header(&self, compact: bool) -> AnyElement {
        div()
            .mx_4()
            .px_2()
            .py_2()
            .mb_1()
            .border_b_1()
            .border_color(rgba(BORDER_SUBTLE))
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(rgb(TEXT_MUTED))
            .child(div().w(px(28.)).text_center().child("#"))
            .child(div().flex_1().min_w_0().child("Title"))
            .when(!compact, |el| {
                el.child(div().w(px(180.)).flex_shrink_0().child("Album"))
            })
            .child(
                div()
                    .w(px(144.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr(px(33.))
                    .child(draw_icon(Icon::Clock, 14., rgb(TEXT_MUTED).into())),
            )
            .into_any_element()
    }

    fn play_search_track(&mut self, id: &str) {
        if (self.editing_search || self.page == Page::Search)
            && let Some(index) = self.found.iter().position(|track| track.id == id)
        {
            self.play_from(Page::Search, index);
        }
    }

    fn render_search_dropdown(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut popup = div()
            .id("search-dropdown")
            .absolute()
            .top(px(48.))
            .left_0()
            .right_0()
            .occlude()
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(0x33333f))
            .bg(rgb(BG_ELEVATED))
            .shadow_2xl()
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                if !s
                    .search_bounds
                    .get()
                    .is_some_and(|bounds| bounds.contains(&e.position))
                {
                    s.close_search();
                    cx.notify();
                }
            }));
        if self.found.is_empty() {
            return popup.child(self.render_search_empty(true, cx));
        }

        let max_height = (window.viewport_size().height - px(110.)).clamp(px(100.), px(320.));
        let mut results = div()
            .id("search-dropdown-results")
            .track_scroll(&self.search_scroll)
            .max_h(max_height)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px_1()
            .py_1();
        for (index, track) in self.found.clone().into_iter().enumerate() {
            let cover = self.covers.get(&track, window, cx);
            let id = track.id.clone();
            let title = track.title.clone();
            let artist = if track.artist.is_empty() {
                "YouTube Music".into()
            } else {
                track.artist.clone()
            };
            let selected = self.search_selection == Some(index);

            results = results.child(
                div()
                    .id(SharedString::from(format!("search-option-{id}")))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .h(px(51.))
                    .flex_shrink_0()
                    .rounded(px(5.))
                    .when(selected, |el| el.bg(rgb(BG_ACTIVE)))
                    .hover(|s| s.bg(rgb(BG_ACTIVE)))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, _| {
                            let _ = s.player.send(Message::PrimeOutput);
                            s.warm_track(track.clone());
                        }),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.play_search_track(&id);
                        cx.notify();
                    }))
                    .child(cover_tile(cover, 37., 4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(TEXT_MUTED))
                                    .truncate()
                                    .child(artist),
                            ),
                    )
                    .child(draw_icon(
                        Icon::Play,
                        12.,
                        rgb(if selected { SEARCH_ACCENT } else { TEXT_MUTED }).into(),
                    )),
            );
        }
        popup =
            popup.child(
                div()
                    .px_3()
                    .py_1p5()
                    .border_b_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(
                        if self.search_pending {
                            "Searching…"
                        } else {
                            "Songs"
                        },
                    ))
                    .child(
                        div()
                            .id("all-search-results")
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .text_xs()
                            .text_color(rgb(SEARCH_ACCENT))
                            .hover(|s| s.bg(rgb(BG_ACTIVE)))
                            .cursor_pointer()
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.submit(cx);
                                cx.notify();
                            }))
                            .child("See all"),
                    ),
            );
        popup.child(results)
    }

    fn render_search_results(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tracks = self.found.clone();
        let Some(first) = tracks.first() else {
            return self.render_search_empty(false, cx);
        };
        let lead_cover = self.covers.get(first, window, cx);
        let first_id = first.id.clone();
        let play_id = first_id.clone();
        let is_playing = self.state.playing
            && self
                .state
                .track
                .as_ref()
                .is_some_and(|track| track.id == first.id);
        let menu_track = first.clone();

        let first_card = div()
            .id(SharedString::from(format!("search-best-{}", first.id)))
            .mx_6()
            .p_3()
            .rounded(px(9.))
            .border_1()
            .border_color(rgba(0xb7c3ff25))
            .bg(linear_gradient(
                112.,
                linear_color_stop(rgb(0x242039), 0.),
                linear_color_stop(rgb(BG_ELEVATED), 1.),
            ))
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("search-best-song")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_4()
                    .cursor_pointer()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.play_search_track(&first_id);
                        cx.notify();
                    }))
                    .child(cover_tile(lead_cover, if compact { 74. } else { 100. }, 6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(if compact { 17. } else { 23. }))
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(first.title.clone()),
                            )
                            .when(!first.artist.is_empty(), |el| {
                                let artist_name = first.artist.clone();
                                let artist_id =
                                    (!first.artist_id.is_empty()).then(|| first.artist_id.clone());
                                el.child(
                                    div()
                                        .id("search-best-artist")
                                        .text_sm()
                                        .text_color(rgb(TEXT_MUTED))
                                        .truncate()
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(rgb(ACCENT)))
                                        .child(first.artist.clone())
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            cx.stop_propagation();
                                            s.open_artist(
                                                artist_name.clone(),
                                                artist_id.clone(),
                                                None,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .when(!first.album.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(TEXT_MUTED))
                                        .truncate()
                                        .child(first.album.clone()),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .id("search-best-play")
                    .size(px(if compact { 35. } else { 42. }))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(SEARCH_ACCENT))
                    .hover(|s| s.bg(rgb(0xd8ddff)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.page == Page::Search
                            && s.found.first().is_some_and(|track| track.id == play_id)
                        {
                            if s.state
                                .track
                                .as_ref()
                                .is_some_and(|track| track.id == play_id)
                            {
                                s.toggle();
                            } else {
                                s.play_search_track(&play_id);
                            }
                        }
                        cx.notify();
                    }))
                    .child(draw_icon(
                        if is_playing { Icon::Pause } else { Icon::Play },
                        17.,
                        rgb(0x191d30).into(),
                    )),
            )
            .child(icon_btn(
                "search-best-more",
                Icon::Dots,
                16.,
                TEXT_MUTED,
                cx.listener(move |s, _, _, cx| {
                    if s.page == Page::Search
                        && s.found
                            .first()
                            .is_some_and(|track| track.id == menu_track.id)
                    {
                        s.dialog = Some(Dialog::Track(menu_track.clone(), 0));
                        cx.notify();
                    }
                }),
            ));

        let mut results = div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_4()
            .child(
                div()
                    .px_6()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(
                        if self.search_pending {
                            "Results"
                        } else {
                            "Best match"
                        },
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child(self.notice.clone()),
                    ),
            )
            .child(first_card);

        if tracks.len() > 1 {
            let mut songs = div().flex().flex_col().child(
                div()
                    .px_6()
                    .pt_3()
                    .pb_1()
                    .text_base()
                    .font_weight(FontWeight::BOLD)
                    .child("More songs"),
            );
            for (i, track) in tracks.into_iter().enumerate().skip(1) {
                songs = songs.child(self.render_track_row(i, track, compact, window, cx));
            }
            results = results.child(songs);
        }
        results.into_any_element()
    }

    fn render_search_empty(&mut self, dropdown: bool, cx: &mut Context<Self>) -> AnyElement {
        if !self.search_query.is_empty() {
            return div()
                .px(if dropdown { px(12.) } else { px(24.) })
                .py(if dropdown { px(12.) } else { px(24.) })
                .text_sm()
                .text_color(rgb(TEXT_MUTED))
                .child(if self.search_pending || self.search_failed {
                    self.notice.clone()
                } else {
                    "No songs found".into()
                })
                .into_any_element();
        }
        let presets = [
            "Daft Punk Get Lucky",
            "Kavinsky Nightcall",
            "Tame Impala Currents",
            "M83 Midnight City",
            "The Midnight Sunset",
            "Nujabes Feather",
        ];
        let mut chips = div().flex().flex_wrap().gap_2();
        for (i, q) in presets.iter().enumerate() {
            let query = (*q).to_owned();
            chips = chips.child(pill_btn(
                ("preset", i),
                *q,
                false,
                cx.listener(move |s, _, window, cx| {
                    s.search_input.set(query.clone(), false);
                    if dropdown {
                        s.open_search(window);
                        s.update_search(true, cx);
                    } else {
                        s.submit(cx);
                    }
                    cx.notify();
                }),
            ));
        }

        div()
            .px(if dropdown { px(12.) } else { px(24.) })
            .py(if dropdown { px(12.) } else { px(24.) })
            .flex()
            .flex_col()
            .gap(if dropdown { px(8.) } else { px(16.) })
            .child(
                div()
                    .text_size(px(if dropdown { 13. } else { 20. }))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(TEXT))
                    .child("Find a song, artist, or album"),
            )
            .child(chips)
            .into_any_element()
    }

    fn render_queue_body(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut body = div().flex().flex_col().pb_6();

        body = body.child(
            div()
                .px_6()
                .pt_2()
                .pb_4()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(32.))
                        .line_height(px(40.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_HEADING))
                        .child("Queue"),
                )
                .when(self.size_of(Page::Queue) > 0, |el| {
                    el.child(pill_btn(
                        "clear-queue",
                        "Clear queue",
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.queue.clear();
                            s.upcoming.clear();
                            if matches!(s.context, Page::Station(_)) {
                                s.context = Page::Radio;
                            }
                            s.sync_preload();
                            cx.notify();
                        }),
                    ))
                }),
        );

        if let Some(current) = self.state.track.clone() {
            let cover = self.covers.get(&current, window, cx);
            body = body
                .child(
                    div()
                        .px_6()
                        .pb_2()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(TEXT_MUTED))
                        .child("Now playing"),
                )
                .child(
                    div()
                        .mx_4()
                        .mb_4()
                        .p_2()
                        .rounded_md()
                        .bg(rgb(BG_ELEVATED))
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(cover_tile(cover, 44., 4.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(ACCENT))
                                        .truncate()
                                        .child(current.title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(TEXT_MUTED))
                                        .truncate()
                                        .child(current.artist),
                                ),
                        ),
                );
        }

        let q_len = self.queue.len();
        if q_len > 0 {
            body = body.child(
                div()
                    .px_6()
                    .pb_2()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(TEXT_MUTED))
                    .child("Next in queue"),
            );
            let queued = self.queue.clone();
            for (i, t) in queued.into_iter().enumerate() {
                body = body.child(self.render_track_row(i, t, compact, window, cx));
            }
        }

        if !self.upcoming.is_empty() {
            let from_title = self.page_title(self.context);
            body = body.child(
                div()
                    .px_6()
                    .pt_3()
                    .pb_2()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(TEXT_MUTED))
                    .child(format!("Next from: {from_title}")),
            );
            let up = self.upcoming.clone();
            for (i, t) in up.into_iter().enumerate() {
                body = body.child(self.render_track_row(q_len + i, t, compact, window, cx));
            }
        }

        if self.state.track.is_none() && self.queue.is_empty() && self.upcoming.is_empty() {
            body = body.child(
                div()
                    .px_6()
                    .py_8()
                    .text_sm()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Nothing queued yet. Play a playlist or add songs from Search."),
            );
        }

        body.into_any_element()
    }

    fn render_main(
        &mut self,
        compact: bool,
        side_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut content = div().flex().flex_col().pb_6().pt(px(30.));
        let content = match self.page {
            Page::Home => self.render_home(compact, side_width, window, cx),
            Page::Browse
            | Page::Radio
            | Page::Playlists
            | Page::Albums
            | Page::Artists
            | Page::Mixes => content
                .child(self.render_library_index(compact, window, cx))
                .into_any_element(),
            Page::Queue => content
                .child(self.render_queue_body(compact, window, cx))
                .into_any_element(),
            Page::Search => content
                .child(self.page_heading("Search"))
                .child(self.render_search_results(compact, window, cx))
                .into_any_element(),
            Page::Artist(id) => content
                .child(self.render_artist(id, compact, side_width, window, cx))
                .into_any_element(),
            Page::Album(id) => content
                .child(self.render_album(id, compact, window, cx))
                .into_any_element(),
            page => {
                if let Some(hero) = self.render_hero(compact, window, cx) {
                    content = content.child(hero);
                } else {
                    content = content.child(self.page_heading(self.page_title(page)));
                }
                if page == Page::Downloads {
                    content = content.child(self.render_download_status());
                }
                let tracks = self.list(page).to_vec();
                if tracks.is_empty() {
                    let empty_msg = match page {
                        Page::Liked => "Songs you like will appear here.",
                        Page::Playlist(_) => "Search for songs and add them to this playlist.",
                        Page::Recent => {
                            "Your listening history will appear here after you play a song."
                        }
                        Page::Downloads => {
                            "Open the ⋯ menu beside a song and choose Download to listen offline."
                        }
                        _ => "No songs here yet.",
                    };
                    content = content.child(
                        div()
                            .mx_6()
                            .p_6()
                            .rounded(px(11.))
                            .border_1()
                            .border_color(rgb(BORDER_PANEL))
                            .bg(rgb(BG_ELEVATED))
                            .text_color(rgb(TEXT_MUTED))
                            .child(empty_msg),
                    );
                } else {
                    content = content.child(self.render_table_header(compact));
                    for (index, track) in tracks.into_iter().enumerate() {
                        content =
                            content.child(self.render_track_row(index, track, compact, window, cx));
                    }
                }
                content.into_any_element()
            }
        };

        div()
            .id("main-scroll")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(BG_PANEL))
            .overflow_y_scroll()
            .child(content)
            .into_any_element()
    }

    fn page_heading(&self, title: impl Into<SharedString>) -> Div {
        div()
            .mx_6()
            .mb_4()
            .text_size(px(32.))
            .line_height(px(40.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(TEXT_HEADING))
            .child(title.into())
    }
    fn render_player_bar(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let track = self
            .state
            .track
            .clone()
            .or_else(|| self.library.data.recent.first().cloned());
        let cover = track.as_ref().and_then(|t| self.covers.get(t, window, cx));
        let liked = track.as_ref().is_some_and(|t| self.is_liked(&t.id));
        let show_status =
            self.state.track.is_some() && !self.state.playing && self.state.status != "Paused";
        let subtitle = track
            .as_ref()
            .filter(|track| !show_status && !track.artist.is_empty())
            .map_or_else(|| self.state.status.clone(), |track| track.artist.clone());
        let title = track
            .as_ref()
            .map_or_else(|| "Nothing playing".into(), |track| track.title.clone());

        let clickable_artist = track
            .as_ref()
            .filter(|track| !show_status && !track.artist.is_empty())
            .map(|track| (track.artist.clone(), track.artist_id.clone()));

        let left = div()
            .flex_1()
            .w_0()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(cover_tile(cover, 48., 6.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .w_0()
                    .max_w(px(245.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .text_size(text_px(16.))
                            .line_height(text_px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title),
                    )
                    .child(match clickable_artist {
                        Some((artist_name, artist_id)) => {
                            let hover_name = artist_name.clone();
                            let hover_id = artist_id.clone();
                            div()
                                .id("bar-artist")
                                .w_full()
                                .text_size(text_px(14.))
                                .line_height(text_px(19.))
                                .text_color(rgb(TEXT_MUTED))
                                .truncate()
                                .cursor_pointer()
                                .hover(|s| s.text_color(rgb(ACCENT)))
                                .child(subtitle)
                                .on_hover(cx.listener(move |s, hovered: &bool, _, _| {
                                    if *hovered {
                                        let bid = (!hover_id.is_empty()).then(|| hover_id.clone());
                                        s.preload_artist(hover_name.clone(), bid, None);
                                    }
                                }))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    let bid = (!artist_id.is_empty()).then(|| artist_id.clone());
                                    s.open_artist(artist_name.clone(), bid, None, cx);
                                }))
                                .into_any_element()
                        }
                        None => div()
                            .w_full()
                            .text_size(text_px(14.))
                            .line_height(text_px(19.))
                            .text_color(rgb(TEXT_MUTED))
                            .truncate()
                            .child(subtitle)
                            .into_any_element(),
                    }),
            )
            .when_some(track.clone().filter(|_| !compact), |el, t| {
                let t_add = t.clone();
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .flex_shrink_0()
                        .child(icon_btn(
                            "bar-like",
                            Icon::Heart(liked),
                            20.,
                            if liked { ACCENT } else { TEXT },
                            cx.listener(move |s, _, _, cx| {
                                s.like(t.clone());
                                cx.notify();
                            }),
                        ))
                        .child(icon_btn(
                            "bar-add",
                            Icon::Plus,
                            20.,
                            TEXT,
                            cx.listener(move |s, _, _, cx| {
                                s.dialog = Some(Dialog::AddTo(t_add.clone()));
                                cx.notify();
                            }),
                        )),
                )
            });

        let duration = if self.state.track.is_some() {
            self.state.duration.max(0.)
        } else {
            track.as_ref().map_or(0., |track| f64::from(track.duration))
        };
        let shown_pos = self.drag_seek.unwrap_or_else(|| {
            if self.state.track.is_some() {
                self.elapsed()
            } else {
                track
                    .as_ref()
                    .map_or(0., |track| self.saved_position(&track.id).min(duration))
            }
        });
        let progress = if duration > 0. {
            (shown_pos / duration).clamp(0., 1.) as f32
        } else {
            0.
        };

        let controls = div()
            .flex()
            .items_center()
            .gap(px(if compact { 6. } else { 15. }))
            .child(icon_btn(
                "ctl-shuffle",
                Icon::Shuffle,
                20.,
                if self.shuffle { ACCENT } else { TEXT },
                cx.listener(|s, _, _, cx| {
                    s.toggle_shuffle();
                    cx.notify();
                }),
            ))
            .child(icon_btn(
                "ctl-prev",
                Icon::Prev,
                20.,
                TEXT,
                cx.listener(|s, _, _, cx| {
                    s.previous();
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .id("ctl-play")
                    .size(px(36.))
                    .rounded_full()
                    .bg(linear_gradient(
                        125.,
                        linear_color_stop(rgb(0xe4dfff), 0.),
                        linear_color_stop(rgb(0xc8c0f3), 1.),
                    ))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(ACCENT_HOVER)))
                    .child(draw_icon(
                        if self.state.playing {
                            Icon::Pause
                        } else {
                            Icon::Play
                        },
                        20.,
                        rgb(0x111018).into(),
                    ))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.toggle();
                        cx.notify();
                    })),
            )
            .child(icon_btn(
                "ctl-next",
                Icon::Next,
                20.,
                TEXT,
                cx.listener(|s, _, _, cx| {
                    s.next(false);
                    cx.notify();
                }),
            ))
            .child(icon_btn(
                "ctl-repeat",
                Icon::Repeat,
                20.,
                if self.repeat_one { ACCENT } else { TEXT },
                cx.listener(|s, _, _, cx| {
                    s.repeat_one = !s.repeat_one;
                    s.sync_preload();
                    cx.notify();
                }),
            ));

        let seek_entity = cx.entity();
        let seek_bar = div()
            .flex_1()
            .on_children_prepainted(move |bounds, _, cx| {
                if let Some(b) = bounds.first().copied() {
                    seek_entity.update(cx, |s, _| {
                        s.seek_bar.set(Some(b));
                    });
                }
            })
            .child(
                div()
                    .id("seek-hit")
                    .group("seek")
                    .w_full()
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                            if s.state.track.is_some()
                                && s.state.duration > 0.
                                && let Some(b) = s.seek_bar.get()
                            {
                                let target = ratio_for_x(b, e.position.x) * s.state.duration;
                                s.drag = Some(Drag::Seek);
                                s.drag_seek = Some(target);
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(5.))
                            .rounded_full()
                            .bg(rgb(0x464458))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(progress))
                                    .rounded_full()
                                    .bg(rgb(ACCENT))
                                    .group_hover("seek", |s| s.bg(rgb(ACCENT_HOVER))),
                            ),
                    ),
            );

        let time_label = || {
            div()
                .w(px(44.))
                .flex_shrink_0()
                .text_size(text_px(13.))
                .line_height(text_px(18.))
                .text_color(rgb(TEXT_MUTED))
        };
        let center = div()
            .w(relative(if compact { 0.43 } else { 0.40 }))
            .max_w(px(650.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.))
            .child(controls)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(time_label().text_right().child(timestamp(shown_pos)))
                    .child(seek_bar)
                    .child(time_label().child(timestamp(duration))),
            );

        let vol_entity = cx.entity();
        let vol_ratio = self.volume.clamp(0., 1.) as f32;
        let vol_bar = div()
            .w(px(if compact { 62. } else { 120. }))
            .min_w(px(44.))
            .on_children_prepainted(move |bounds, _, cx| {
                if let Some(b) = bounds.first().copied() {
                    vol_entity.update(cx, |s, _| {
                        s.vol_bar.set(Some(b));
                    });
                }
            })
            .child(
                div()
                    .id("vol-hit")
                    .group("vol")
                    .w_full()
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                            if let Some(b) = s.vol_bar.get() {
                                s.drag = Some(Drag::Volume);
                                s.change_volume(ratio_for_x(b, e.position.x));
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(5.))
                            .rounded_full()
                            .bg(rgb(0x464458))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(vol_ratio))
                                    .rounded_full()
                                    .bg(rgb(ACCENT))
                                    .group_hover("vol", |s| s.bg(rgb(ACCENT_HOVER))),
                            ),
                    ),
            );

        let right = div()
            .flex_1()
            .w_0()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(5.))
            .child(icon_btn(
                "bar-queue",
                Icon::Queue,
                20.,
                if self.page == Page::Queue {
                    ACCENT
                } else {
                    TEXT
                },
                cx.listener(|s, _, _, cx| {
                    let target = if s.page == Page::Queue {
                        Page::Home
                    } else {
                        Page::Queue
                    };
                    s.navigate(target);
                    cx.notify();
                }),
            ))
            .child(icon_btn(
                "bar-mute",
                Icon::Speaker(self.volume <= 0.),
                20.,
                TEXT,
                cx.listener(|s, _, _, cx| {
                    let target = if s.volume > 0. { 0. } else { s.audible_volume };
                    s.change_volume(target);
                    cx.notify();
                }),
            ))
            .child(vol_bar)
            .child(
                time_label()
                    .text_right()
                    .child(format!("{:.0}%", self.volume * 100.)),
            );

        div()
            .h(px(76.))
            .flex_shrink_0()
            .px(px(if compact { 14. } else { 26. }))
            .bg(rgb(BG_SHELL))
            .border_t_1()
            .border_color(rgb(BORDER_PANEL))
            .flex()
            .items_center()
            .gap(px(if compact { 12. } else { 20. }))
            .child(left)
            .child(center)
            .child(right)
            .into_any_element()
    }

    fn render_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.dialog.clone()?;
        let dialog_cover = match &dialog {
            Dialog::Track(t, _) => self.covers.get(t, window, cx),
            _ => None,
        };
        let menu_item =
            |id: &'static str,
             label: String,
             kind: Icon,
             accent: u32,
             on_click: Box<dyn Fn(&mut Self, &mut Context<Self>)>| {
                div()
                    .id(id)
                    .px_3()
                    .py_2p5()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0xffffff14)))
                    .child(draw_icon(kind, 16., rgb(accent).into()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(accent))
                            .truncate()
                            .child(label),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        on_click(s, cx);
                        cx.notify();
                    }))
            };

        let card: AnyElement = match dialog {
            Dialog::Track(t, i) => {
                let cover = dialog_cover;
                let liked = self.is_liked(&t.id);
                let removable = matches!(self.page, Page::Playlist(_) | Page::Queue);
                let downloaded = self.downloads.path(&t.id).is_some();
                let downloading = self.pending_downloads.iter().any(|track| track.id == t.id);
                let download_track = t.clone();
                let (t1, t2, t3, t4, t5) = (t.clone(), t.clone(), t.clone(), t.clone(), t.clone());
                let mut list = div()
                    .w(px(340.))
                    .bg(rgb(BG_MODAL))
                    .rounded(px(6.))
                    .p_2p5()
                    .shadow_2xl()
                    .border_1()
                    .border_color(rgba(0xffffff1a))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .p_2()
                            .mb_1()
                            .border_b_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(cover_tile(cover, 44., 4.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .truncate()
                                            .child(t.title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(TEXT_MUTED))
                                            .truncate()
                                            .child(t.artist.clone()),
                                    ),
                            ),
                    )
                    .child(menu_item(
                        "dlg-play",
                        "Play now".into(),
                        Icon::Play,
                        TEXT,
                        Box::new(move |s, _| {
                            s.play(t1.clone());
                            s.dialog = None;
                        }),
                    ))
                    .child(menu_item(
                        "dlg-next",
                        "Play next".into(),
                        Icon::Queue,
                        TEXT,
                        Box::new(move |s, _| {
                            s.queue.insert(0, t2.clone());
                            s.sync_preload();
                            s.dialog = None;
                        }),
                    ))
                    .child(menu_item(
                        "dlg-queue",
                        "Add to queue".into(),
                        Icon::Plus,
                        TEXT,
                        Box::new(move |s, _| {
                            s.queue.push(t3.clone());
                            s.sync_preload();
                            s.dialog = None;
                        }),
                    ))
                    .child(menu_item(
                        "dlg-like",
                        if liked {
                            "Remove from Liked Songs".into()
                        } else {
                            "Save to your Liked Songs".into()
                        },
                        Icon::Heart(liked),
                        if liked { ACCENT } else { TEXT },
                        Box::new(move |s, _| {
                            s.like(t4.clone());
                            s.dialog = None;
                        }),
                    ))
                    .child(menu_item(
                        "dlg-addto",
                        "Add to playlist".into(),
                        Icon::Library,
                        TEXT,
                        Box::new(move |s, _| {
                            s.dialog = Some(Dialog::AddTo(t5.clone()));
                        }),
                    ))
                    .when(!t.artist.is_empty(), |list| {
                        let artist_name = t.artist.clone();
                        let artist_id = (!t.artist_id.is_empty()).then(|| t.artist_id.clone());
                        list.child(menu_item(
                            "dlg-artist",
                            format!("Go to artist · {}", t.artist),
                            Icon::Person,
                            TEXT,
                            Box::new(move |s, cx| {
                                s.dialog = None;
                                s.open_artist(artist_name.clone(), artist_id.clone(), None, cx);
                            }),
                        ))
                    })
                    .when(!downloading, |list| {
                        list.child(menu_item(
                            "dlg-download",
                            if downloaded {
                                "Remove download".into()
                            } else {
                                "Download".into()
                            },
                            Icon::Download,
                            TEXT,
                            Box::new(move |s, _| {
                                if downloaded {
                                    s.remove_download(&download_track);
                                } else {
                                    s.download(download_track.clone());
                                }
                            }),
                        ))
                    })
                    .when(downloading, |list| {
                        list.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(rgb(TEXT_MUTED))
                                .child("Download in progress"),
                        )
                    });
                if removable {
                    let label = if matches!(self.page, Page::Queue) {
                        "Remove from queue"
                    } else {
                        "Remove from this playlist"
                    };
                    list = list.child(menu_item(
                        "dlg-remove",
                        label.into(),
                        Icon::Trash,
                        0xff7a7a,
                        Box::new(move |s, _| s.remove_row(i)),
                    ));
                }
                list.into_any_element()
            }
            Dialog::AddTo(t) => {
                let t_new = t.clone();
                let mut modal = div()
                    .w(px(340.))
                    .max_h(px(440.))
                    .bg(rgb(BG_MODAL))
                    .rounded(px(6.))
                    .p_4()
                    .shadow_2xl()
                    .border_1()
                    .border_color(rgba(0xffffff1a))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Add to playlist"),
                            )
                            .child(icon_btn(
                                "addto-x",
                                Icon::Close,
                                15.,
                                TEXT_MUTED,
                                cx.listener(|s, _, _, cx| {
                                    s.dialog = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(menu_item(
                        "addto-new",
                        "New playlist".into(),
                        Icon::Plus,
                        ACCENT,
                        Box::new(move |s, _| s.name_dialog(None, Some(t_new.clone()))),
                    ));
                let playlists: Vec<_> = self
                    .library
                    .data
                    .playlists
                    .iter()
                    .map(|p| (p.id, p.name.clone(), p.tracks.iter().any(|x| x.id == t.id)))
                    .collect();
                let mut rows = div()
                    .id("addto-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1();
                for (id, name, present) in playlists {
                    let t_add = t.clone();
                    rows = rows.child(
                        div()
                            .id(("addto-pl", id))
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(0xffffff14)))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.add_to(id, t_add.clone());
                                cx.notify();
                            }))
                            .child(div().text_sm().truncate().child(name))
                            .when(present, |el| {
                                el.child(draw_icon(Icon::Check, 15., rgb(ACCENT).into()))
                            }),
                    );
                }
                modal = modal.child(rows);
                modal.into_any_element()
            }
            Dialog::Name { rename, .. } => {
                div()
                    .w(px(360.))
                    .bg(rgb(BG_MODAL))
                    .rounded(px(6.))
                    .p_5()
                    .shadow_2xl()
                    .border_1()
                    .border_color(rgba(0xffffff1a))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(div().text_lg().font_weight(FontWeight::BOLD).child(
                        if rename.is_some() {
                            "Rename playlist"
                        } else {
                            "Create playlist"
                        },
                    ))
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(px(4.))
                            .bg(rgb(0x1b1b21))
                            .border_1()
                            .border_color(rgba(0xffffff26))
                            .child(input_display(&self.name_input, true, "My Playlist")),
                    )
                    .when(!self.feedback.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xff7a7a))
                                .child(self.feedback.clone()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(pill_btn(
                                "name-cancel",
                                "Cancel",
                                false,
                                cx.listener(|s, _, _, cx| {
                                    s.dialog = None;
                                    s.feedback.clear();
                                    cx.notify();
                                }),
                            ))
                            .child(pill_btn(
                                "name-save",
                                if rename.is_some() { "Save" } else { "Create" },
                                true,
                                cx.listener(|s, _, _, cx| {
                                    s.commit_name();
                                    cx.notify();
                                }),
                            )),
                    )
                    .into_any_element()
            }
            Dialog::Delete(id) => {
                let name = self.page_title(Page::Playlist(id));
                div()
                    .w(px(360.))
                    .bg(rgb(BG_MODAL))
                    .rounded(px(6.))
                    .p_5()
                    .shadow_2xl()
                    .border_1()
                    .border_color(rgba(0xffffff1a))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child("Delete from Your Library?"),
                    )
                    .child(div().text_sm().text_color(rgb(TEXT_MUTED)).child(format!(
                        "This will delete {name} from Your Library on this PC."
                    )))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(pill_btn(
                                "del-cancel",
                                "Cancel",
                                false,
                                cx.listener(|s, _, _, cx| {
                                    s.dialog = None;
                                    cx.notify();
                                }),
                            ))
                            .child(pill_btn(
                                "del-confirm",
                                "Delete",
                                true,
                                cx.listener(move |s, _, _, cx| {
                                    if s.edit(|lib| {
                                        lib.playlists.retain(|p| p.id != id);
                                        Ok(())
                                    })
                                    .is_some()
                                    {
                                        if s.page == Page::Playlist(id) {
                                            s.navigate(Page::Playlists);
                                        } else {
                                            s.dialog = None;
                                        }
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
                    .into_any_element()
            }
            Dialog::Notifications | Dialog::Settings => {
                let settings = matches!(dialog, Dialog::Settings);
                div()
                    .id("desk-menu")
                    .w(px(355.))
                    .p_4()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(BORDER_PANEL))
                    .bg(rgb(BG_MODAL))
                    .shadow_2xl()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(
                                if settings {
                                    "Settings"
                                } else {
                                    "Notifications"
                                },
                            ))
                            .child(icon_btn(
                                "close-desk-menu",
                                Icon::Close,
                                17.,
                                TEXT,
                                cx.listener(|s, _, _, cx| {
                                    s.dialog = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .when(settings, |el| {
                        el.child(menu_item(
                            "setting-shuffle",
                            format!("Shuffle {}", if self.shuffle { "on" } else { "off" }),
                            Icon::Shuffle,
                            TEXT,
                            Box::new(|s, _| s.toggle_shuffle()),
                        ))
                        .child(menu_item(
                            "setting-repeat",
                            format!("Repeat song {}", if self.repeat_one { "on" } else { "off" }),
                            Icon::Repeat,
                            TEXT,
                            Box::new(|s, _| {
                                s.repeat_one = !s.repeat_one;
                                s.sync_preload();
                            }),
                        ))
                    })
                    .when(!settings, |el| {
                        if self.notifications.is_empty() {
                            return el.child(
                                div()
                                    .pb_2()
                                    .text_sm()
                                    .text_color(rgb(TEXT_MUTED))
                                    .child("No new notifications"),
                            );
                        }
                        el.child(
                            div()
                                .id("notification-list")
                                .max_h(px(300.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .children(self.notifications.iter().map(|message| {
                                    div()
                                        .px_3()
                                        .py_2()
                                        .rounded_md()
                                        .bg(rgb(BG_ELEVATED))
                                        .text_sm()
                                        .child(message.clone())
                                })),
                        )
                    })
                    .into_any_element()
            }
        };

        Some(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .bg(rgba(0x000000b8))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, _, cx| {
                        s.dialog = None;
                        s.feedback.clear();
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

impl Render for Desk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.state.playing && window.is_window_active();
        if active && self.tick.is_none() {
            self.tick = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = weak.update(cx, |s, cx| {
                    s.tick.take();
                    cx.notify();
                });
            }));
        } else if !active {
            self.tick.take();
        }

        let width = window.viewport_size().width;
        let compact = width < px(1040.);
        let side_width = if width < px(820.) {
            165.
        } else if compact {
            194.
        } else if width < px(1260.) {
            218.
        } else {
            244.
        };
        let topbar = self.render_topbar(side_width, compact, window, cx);
        let sidebar = self.render_sidebar(side_width, window, cx);
        let main = self.render_main(compact, side_width, window, cx);
        let player_bar = self.render_player_bar(compact, window, cx);
        let dialog = self.render_dialog(window, cx);

        div()
            .id("desk-root")
            .relative()
            .size_full()
            .bg(rgb(BG_SHELL))
            .text_color(rgb(TEXT))
            .font_family("Segoe UI")
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(
                cx.listener(|s, e: &gpui::MouseMoveEvent, _, cx| match s.drag {
                    Some(Drag::Seek) => {
                        if let Some(b) = s.seek_bar.get()
                            && s.state.duration > 0.
                        {
                            s.drag_seek = Some(ratio_for_x(b, e.position.x) * s.state.duration);
                            cx.notify();
                        }
                    }
                    Some(Drag::Volume) => {
                        if let Some(b) = s.vol_bar.get() {
                            s.change_volume(ratio_for_x(b, e.position.x));
                            cx.notify();
                        }
                    }
                    None => {}
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, e: &gpui::MouseUpEvent, _, cx| match s.drag.take() {
                    Some(Drag::Seek) => {
                        let target = s
                            .seek_bar
                            .get()
                            .map(|b| ratio_for_x(b, e.position.x) * s.state.duration)
                            .or(s.drag_seek.take());
                        s.drag_seek = None;
                        if let Some(target) = target.filter(|_| s.state.track.is_some()) {
                            s.state.position = target;
                            s.updated = std::time::Instant::now();
                            let _ = s.player.send(Message::SeekTo(target));
                        }
                        cx.notify();
                    }
                    Some(Drag::Volume) => {
                        if let Some(b) = s.vol_bar.get() {
                            s.change_volume(ratio_for_x(b, e.position.x));
                        }
                        cx.notify();
                    }
                    None => {}
                }),
            )
            .child(topbar)
            .child(div().flex_1().min_h_0().flex().child(sidebar).child(main))
            .child(player_bar)
            .when_some(dialog, |el, d| el.child(d))
    }
}

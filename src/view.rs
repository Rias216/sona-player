use crate::{
    Desk, Dialog, Drag, Input, Page, UI_SCALE, art,
    catalog::{ArtistCredit, RelatedArtist, Track},
    library::ShuffleMode,
    player::Message,
    timestamp,
};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, ElementId, FontWeight, Hsla, IntoElement,
    MouseButton, ObjectFit, Pixels, Render, RenderImage, SharedString, Stateful, Window,
    WindowControlArea, anchored, canvas, deferred, div, img, linear_color_stop, linear_gradient,
    point, prelude::*, relative, rgb, rgba, svg,
};
use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

mod artist;
mod home;
mod lyrics;
mod settings;
pub(crate) use home::HomeMotion;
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
    Back,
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
    Lyrics,
    Sidebar,
    Minimize,
    Maximize(bool),
}

#[derive(Clone)]
struct QueueDrag {
    index: usize,
    id: String,
    title: String,
}

impl Render for QueueDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .px_3()
            .py_2()
            .text_sm()
            .bg(rgb(BG_MODAL))
            .shadow_md()
            .child(self.title.clone())
    }
}

fn draw_icon(kind: Icon, sz: f32, color: Hsla) -> impl IntoElement {
    let path = match kind {
        Icon::Home(false) => "icons/home-outline.svg",
        Icon::Home(true) => "icons/home-filled.svg",
        Icon::Search => "icons/search.svg",
        Icon::Library => "icons/library.svg",
        Icon::Queue => "icons/queue.svg",
        Icon::Play => "icons/play.svg",
        Icon::Pause => "icons/pause.svg",
        Icon::Prev => "icons/prev.svg",
        Icon::Next => "icons/next.svg",
        Icon::Shuffle => "icons/shuffle.svg",
        Icon::Repeat => "icons/repeat.svg",
        Icon::Heart(false) => "icons/heart-outline.svg",
        Icon::Heart(true) => "icons/heart-filled.svg",
        Icon::Plus => "icons/plus.svg",
        Icon::Check => "icons/check.svg",
        Icon::Dots => "icons/dots.svg",
        Icon::Back => "icons/back.svg",
        Icon::Forward => "icons/forward.svg",
        Icon::Speaker(false) => "icons/speaker-on.svg",
        Icon::Speaker(true) => "icons/speaker-muted.svg",
        Icon::Clock => "icons/clock.svg",
        Icon::Note => "icons/note.svg",
        Icon::Close => "icons/close.svg",
        Icon::Trash => "icons/trash.svg",
        Icon::Edit => "icons/edit.svg",
        Icon::Grid => "icons/grid.svg",
        Icon::Radio => "icons/radio.svg",
        Icon::Person => "icons/person.svg",
        Icon::Download => "icons/download.svg",
        Icon::Bell => "icons/bell.svg",
        Icon::Settings => "icons/settings.svg",
        Icon::Lyrics => "icons/lyrics.svg",
        Icon::Sidebar => "icons/sidebar.svg",
        Icon::Minimize => "icons/minimize.svg",
        Icon::Maximize(false) => "icons/maximize.svg",
        Icon::Maximize(true) => "icons/restore.svg",
    };
    svg()
        .path(path)
        .size(px(sz))
        .text_color(color)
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
    let loaded: Vec<Arc<RenderImage>> = covers.into_iter().flatten().collect();
    if loaded.len() >= 4 {
        let gap = if size_px >= 90. { 2. } else { 1. };
        let half = ((size_px - gap) * 0.5).max(1.);
        let cell_radius = (radius_px * 0.35).clamp(1., 3.);
        let cell = |img_rc: Arc<RenderImage>| {
            div()
                .size(px(half))
                .rounded(px(cell_radius))
                .bg(rgb(BG_ACTIVE))
                .overflow_hidden()
                .child(img(img_rc).size(px(half)).object_fit(ObjectFit::Cover))
        };
        let mut iter = loaded.into_iter();
        let c0 = iter.next().unwrap();
        let c1 = iter.next().unwrap();
        let c2 = iter.next().unwrap();
        let c3 = iter.next().unwrap();
        div()
            .relative()
            .size(px(size_px))
            .rounded(px(radius_px))
            .bg(rgb(0x0b0b11))
            .overflow_hidden()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(gap))
            .child(div().flex().gap(px(gap)).child(cell(c0)).child(cell(c1)))
            .child(div().flex().gap(px(gap)).child(cell(c2)).child(cell(c3)))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(radius_px))
                    .border_1()
                    .border_color(rgba(0xffffff18)),
            )
    } else {
        cover_tile(loaded.into_iter().next(), size_px, radius_px)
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

fn bar_icon_btn(
    id: impl Into<ElementId>,
    kind: Icon,
    sz: f32,
    box_sz: f32,
    color: u32,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .size(px(box_sz))
        .rounded_full()
        .when(active, |el| el.bg(rgba(0xd8d0ff1a)))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgba(if active { 0xd8d0ff28 } else { 0xffffff14 }))
        })
        .child(draw_icon(kind, sz, rgb(color).into()))
        .on_click(on_click)
}

fn shuffle_tooltip_text(mode: ShuffleMode) -> &'static str {
    match mode {
        ShuffleMode::Off => "Shuffle: Off",
        ShuffleMode::On => "Shuffle: On (click for Endless)",
        ShuffleMode::Endless => "Shuffle: Endless (adapts to your session)",
    }
}

pub(super) fn apply_shuffle_badge(btn: Stateful<Div>, mode: ShuffleMode) -> Stateful<Div> {
    btn.relative()
        .when(mode == ShuffleMode::Endless, |el| {
            el.child(
                div()
                    .absolute()
                    .right(px(2.))
                    .bottom(px(2.))
                    .size(px(12.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(rgb(ACCENT))
                    .text_size(px(9.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(BG_SHELL))
                    .child("∞"),
            )
        })
        .tooltip(move |_, cx| {
            cx.new(|_| settings::SidebarTooltip(shuffle_tooltip_text(mode).into()))
                .into()
        })
}

pub(super) fn switch_pill(
    id: impl Into<ElementId>,
    on: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(40.))
        .h(px(22.))
        .p(px(2.))
        .rounded_full()
        .border_1()
        .border_color(if on {
            rgba(0xd8d0ffaa)
        } else {
            rgba(0xffffff22)
        })
        .bg(rgb(if on { ACCENT } else { 0x262434 }))
        .flex()
        .items_center()
        .when(on, |el| el.justify_end())
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgb(if on { ACCENT_HOVER } else { 0x312e42 }))
                .border_color(if on {
                    rgba(0xe9e3ffff)
                } else {
                    rgba(0xffffff38)
                })
        })
        .child(
            div()
                .size(px(16.))
                .rounded_full()
                .bg(rgb(if on { 0x151320 } else { TEXT_MUTED }))
                .shadow_xs(),
        )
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

const TRACK_ROW_HEIGHT: f32 = 52.;

fn visible_track_rows(count: usize, list_top: Pixels, scroll: &gpui::ScrollHandle) -> Range<usize> {
    let row_height = px(TRACK_ROW_HEIGHT);
    let top = -scroll.offset().y - list_top;
    let bottom = top + scroll.bounds().size.height.max(px(200.));
    let first = ((top / row_height).floor() as usize)
        .saturating_sub(5)
        .min(count);
    let last = ((bottom / row_height).ceil() as usize)
        .saturating_add(5)
        .min(count);
    first..last.max(first)
}

impl Desk {
    fn artist_links(
        id: impl Into<ElementId>,
        artists: Vec<ArtistCredit>,
        cx: &Context<Self>,
    ) -> AnyElement {
        if artists.is_empty() {
            return div().truncate().child("YouTube Music").into_any_element();
        }
        let multiple = artists.len() > 1;
        div()
            .id(id)
            .min_w_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .children(artists.into_iter().enumerate().map(|(index, artist)| {
                let hover = artist.clone();
                let label = artist.name.clone();
                div()
                    .flex()
                    .when(!multiple, |el| el.min_w_0())
                    .when(multiple, |el| el.flex_shrink_0())
                    .items_center()
                    .when(index > 0, |el| {
                        el.child(div().pr(px(4.)).flex_shrink_0().child(","))
                    })
                    .child(
                        div()
                            .id(("artist-credit", index))
                            .when(!multiple, |el| el.min_w_0())
                            .when(multiple, |el| el.max_w(px(170.)))
                            .truncate()
                            .rounded(px(3.))
                            .cursor_pointer()
                            .hover(|el| {
                                el.text_color(rgb(ACCENT))
                                    .bg(rgba(0xd8d0ff1a))
                                    .underline()
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_hover(cx.listener(move |s, entered, _, _| {
                                if *entered {
                                    let id = (!hover.browse_id.is_empty())
                                        .then(|| hover.browse_id.clone());
                                    s.preload_artist(hover.name.clone(), id, None);
                                }
                            }))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                cx.stop_propagation();
                                let id = (!artist.browse_id.is_empty())
                                    .then(|| artist.browse_id.clone());
                                s.open_artist(artist.name.clone(), id, None, cx);
                            }))
                            .child(label),
                    )
            }))
            .into_any_element()
    }

    fn search_artist_row(
        &mut self,
        artist: RelatedArtist,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let cover = self.covers.get_url(&artist.thumbnail, window, cx);
        let name = artist.name.clone();
        let hover = artist.clone();
        div()
            .id(SharedString::from(format!(
                "search-artist-{}",
                artist.browse_id
            )))
            .h(px(51.))
            .flex_shrink_0()
            .px_2()
            .rounded(px(5.))
            .flex()
            .gap_3()
            .items_center()
            .cursor_pointer()
            .when(selected, |el| el.bg(rgb(BG_ACTIVE)).text_color(rgb(ACCENT)))
            .hover(|s| s.bg(rgb(BG_ACTIVE)).text_color(rgb(ACCENT)))
            .on_hover(cx.listener(move |s, entered, _, _| {
                if *entered {
                    s.preload_artist(
                        hover.name.clone(),
                        Some(hover.browse_id.clone()),
                        Some(hover.thumbnail.clone()),
                    );
                }
            }))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.open_artist(
                    artist.name.clone(),
                    Some(artist.browse_id.clone()),
                    Some(artist.thumbnail.clone()),
                    cx,
                );
            }))
            .child(cover_tile(cover, 37., 19.))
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
                            .child(name),
                    )
                    .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child("Artist")),
            )
            .child(draw_icon(Icon::Forward, 12., rgb(TEXT_MUTED).into()))
    }

    fn is_liked(&self, id: &str) -> bool {
        self.library.data.liked.iter().any(|t| t.id == id)
    }

    pub(crate) fn page_title(&self, page: Page) -> String {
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
            Page::Settings => "Settings".into(),
            Page::Lyrics => "Lyrics".into(),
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
        open_t: f32,
        dimmed: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.page == page;
        let text_t = ((open_t - 0.16) / 0.64).clamp(0., 1.);
        let label_alpha = text_t * text_t * (3. - 2. * text_t);
        let pad_l = 14. + (12. - 14.) * open_t;
        let pad_r = 14. + (8. - 14.) * open_t;
        let height = 41. + (44. - 41.) * open_t;
        let gap = 17. * text_t;
        let icon_color = if active {
            ACCENT
        } else if dimmed {
            TEXT_DIM
        } else {
            TEXT
        };
        div()
            .id(id)
            .h(px(height))
            .pl(px(pad_l))
            .pr(px(pad_r))
            .rounded(px(9.))
            .flex()
            .items_center()
            .gap(px(gap))
            .flex_shrink_0()
            .cursor_pointer()
            .when(active, |el| el.bg(rgb(BG_ACTIVE)))
            .hover(|s| s.bg(rgb(if active { BG_ACTIVE } else { BG_HOVER })))
            .child(draw_icon(icon, 21., rgb(icon_color).into()))
            .when(text_t > 0.01, |el| {
                el.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .opacity(if dimmed { label_alpha * 0.55 } else { label_alpha })
                        .pl(px((1. - label_alpha) * -5.))
                        .text_size(px(15.))
                        .truncate()
                        .child(label),
                )
            })
            .when(page == Page::Queue && text_t > 0.01, |el| {
                let count = self.size_of(Page::Queue);
                el.child(
                    div()
                        .w(px(30. * text_t))
                        .min_w(px(30. * text_t))
                        .h(px(28.))
                        .px(px(4. * text_t))
                        .rounded_full()
                        .bg(rgb(BG_ACTIVE))
                        .overflow_hidden()
                        .opacity(label_alpha)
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

    fn sidebar_playlist(
        &self,
        id: impl Into<ElementId>,
        title: String,
        label: String,
        cover: Div,
        page: Page,
        open_t: f32,
        dimmed: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let text_t = ((open_t - 0.16) / 0.64).clamp(0., 1.);
        let label_alpha = text_t * text_t * (3. - 2. * text_t);
        let height = 44. + (52. - 44.) * open_t;
        let pad_l = 6.5 + (8. - 6.5) * open_t;
        let pad_r = 6.5 + (6. - 6.5) * open_t;
        let gap = 12. * text_t;
        div()
            .id(id)
            .h(px(height))
            .pl(px(pad_l))
            .pr(px(pad_r))
            .rounded(px(9.))
            .flex()
            .items_center()
            .gap(px(gap))
            .cursor_pointer()
            .when(page == self.page, |el| el.bg(rgb(BG_ACTIVE)))
            .hover(|s| s.bg(rgb(BG_HOVER)))
            .child(
                cover
                    .flex_shrink_0()
                    .when(dimmed, |el| el.opacity(0.45)),
            )
            .when(text_t > 0.01, |el| {
                el.child(
                    labeled_tile(title, label)
                        .opacity(if dimmed { label_alpha * 0.55 } else { label_alpha }),
                )
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                s.navigate(page);
                cx.notify();
            }))
    }

    fn render_topbar(
        &mut self,
        _side_width: f32,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let can_back = !self.history.is_empty();
        let can_forward = !self.forward.is_empty();
        let history_btn = |id: &'static str, icon: Icon, enabled: bool, back: bool| {
            div()
                .id(id)
                .size(px(30.))
                .rounded(px(8.))
                .bg(rgb(0x14141e))
                .border_1()
                .border_color(rgb(if enabled { 0x252436 } else { 0x1b1b26 }))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(rgb(BG_HOVER)).border_color(rgb(0x36344d)))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.travel(back);
                            cx.notify();
                        }))
                })
                .child(draw_icon(
                    icon,
                    14.,
                    rgb(if enabled { TEXT } else { 0x4b495c }).into(),
                ))
        };

        let brand = div()
            .id("top-brand")
            .h(px(38.))
            .pl(px(4.))
            .pr(px(if compact { 8. } else { 11. }))
            .rounded(px(11.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(if compact { 8. } else { 10. }))
            .cursor_pointer()
            .occlude()
            .hover(|s| s.bg(rgb(0x181724)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|s, _, _, cx| {
                s.navigate(Page::Home);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(if compact { 42. } else { 46. }))
                    .h(px(if compact { 30. } else { 32. }))
                    .rounded(px(9.))
                    .bg(rgb(0x191629))
                    .border_1()
                    .border_color(rgb(0x322d4c))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path("logo.svg")
                            .w(px(if compact { 30. } else { 33. }))
                            .h(px(if compact { 19. } else { 21. }))
                            .text_color(rgb(ACCENT))
                            .flex_shrink_0(),
                    ),
            )
            .child(
                div()
                    .text_size(px(15.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(TEXT))
                    .child("Sona"),
            );

        let left_cluster = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .items_center()
            .gap(px(if compact { 8. } else { 12. }))
            .child(brand)
            .child(self.sidebar_toggle(cx).occlude())
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(history_btn("nav-back", Icon::Back, can_back, true))
                    .child(history_btn(
                        "nav-forward",
                        Icon::Forward,
                        can_forward,
                        false,
                    )),
            )
            .child(div().flex_1().min_w(px(8.)).h_full());

        let search_focused = self.editing_search;
        let search_pill = div()
            .id("search-pill")
            .w_full()
            .h(px(38.))
            .px(px(14.))
            .rounded_full()
            .bg(rgb(if search_focused { 0x191826 } else { 0x14141f }))
            .border_1()
            .border_color(rgb(if search_focused { 0x8e80bd } else { 0x282738 }))
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_text()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .hover(|s| {
                s.bg(rgb(0x191926)).border_color(rgb(if search_focused {
                    0x8e80bd
                } else {
                    0x37354b
                }))
            })
            .on_click(cx.listener(|s, _, window, cx| {
                s.open_search(window);
                cx.notify();
            }))
            .child(draw_icon(
                Icon::Search,
                16.,
                rgb(if search_focused { ACCENT } else { TEXT_MUTED }).into(),
            ))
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
                        .rounded(px(6.))
                        .px(px(7.))
                        .py(px(2.))
                        .bg(rgb(0x1f1e2e))
                        .border_1()
                        .border_color(rgb(0x312f44))
                        .text_size(px(11.))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Ctrl K"),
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
            .flex_shrink_0()
            .w(px(if compact { 260. } else { 420. }))
            .min_w(px(140.))
            .on_children_prepainted(move |bounds, _, cx| {
                search_entity.update(cx, |s, _| s.search_bounds.set(bounds.first().copied()));
            })
            .child(search_pill);
        if search_focused && self.dialog.is_none() {
            search_control =
                search_control.child(deferred(self.render_search_dropdown(window, cx)));
        }

        let notifications_btn = || {
            div()
                .id("notifications")
                .size(px(34.))
                .rounded(px(9.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .occlude()
                .hover(|s| s.bg(rgb(BG_HOVER)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(draw_icon(Icon::Bell, 18., rgb(TEXT_MUTED).into()))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.close_search();
                    s.notifications_unread = false;
                    s.dialog = Some(Dialog::Notifications);
                    cx.notify();
                }))
        };

        let window_button = |id, kind, area| {
            div()
                .id(id)
                .w(px(if compact { 34. } else { 44. }))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .hover(|s| {
                    s.bg(rgb(if area == WindowControlArea::Close {
                        0x9e2a3f
                    } else {
                        BG_HOVER
                    }))
                })
                .child(draw_icon(kind, 15., rgb(TEXT_MUTED).into()))
                .on_click(move |_, window, _| window_button_action(window, area))
        };

        div()
            .id("topbar")
            .h(px(60.))
            .pl(px(if compact { 12. } else { 18. }))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(0x21202e))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(0x13131e), 0.),
                linear_color_stop(rgb(BG_SHELL), 1.),
            ))
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .items_center()
            .child(left_cluster)
            .child(search_control)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(div().flex_1().min_w(px(8.)).h_full())
                    .child(
                        notifications_btn()
                            .relative()
                            .when(self.notifications_unread, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top(px(7.))
                                        .right(px(7.))
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(rgb(ACCENT)),
                                )
                            }),
                    )
                    .child(
                        icon_btn(
                            "settings",
                            Icon::Settings,
                            18.,
                            if self.page == Page::Settings {
                                ACCENT
                            } else {
                                TEXT_MUTED
                            },
                            cx.listener(|s, _, _, cx| {
                                s.settings_lyrics = false;
                                s.navigate(Page::Settings);
                                cx.notify();
                            }),
                        )
                        .occlude(),
                    )
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(18.))
                            .mx(px(if compact { 4. } else { 8. }))
                            .bg(rgb(0x262535)),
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
                    )),
            )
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
                format!("{} · {}", self.mix_description(index), song_count(count)),
                self.mix_cover(index, art_sz, 10., window, cx)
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
            .child(apply_shuffle_badge(
                icon_btn(
                    "hero-shuffle",
                    Icon::Shuffle,
                    21.,
                    if self.shuffle.is_active() {
                        ACCENT
                    } else {
                        TEXT_MUTED
                    },
                    cx.listener(|s, _, _, cx| {
                        s.toggle_shuffle();
                        cx.notify();
                    }),
                ),
                self.shuffle,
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
        let album_release = self.album_for_track(&track);
        let album_artist = track.artist.clone();
        let drag = QueueDrag {
            index: i,
            id: track.id.clone(),
            title: track.title.clone(),
        };
        let target_id = track.id.clone();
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
                            .child(Self::artist_links("row-artists", track.credits(), cx)),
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
                        .id("row-album")
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(TEXT_MUTED))
                        .truncate()
                        .child(track.album.clone())
                        .when_some(album_release, |el, release| {
                            el.cursor_pointer()
                                .hover(|style| style.text_color(rgb(ACCENT)).underline())
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    cx.stop_propagation();
                                    s.open_album(release.clone(), album_artist.clone(), cx);
                                }))
                        }),
                )
            });

        div()
            .id(row_id)
            .group(group_name.clone())
            .h(px(if search_row { 60. } else { TRACK_ROW_HEIGHT }))
            .mx_4()
            .px_2()
            .rounded(px(4.))
            .flex()
            .items_center()
            .gap_2()
            .hover(|s| s.bg(rgb(BG_HOVER)))
            .when(self.page == Page::Queue, |el| {
                el.drag_over(|style, _: &QueueDrag, _, _| style.bg(rgb(BG_ACTIVE)))
                    .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .on_drop(cx.listener(move |s, drag: &QueueDrag, _, cx| {
                        s.move_queue_track(drag.index, &drag.id, i, &target_id);
                        cx.notify();
                    }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    s.close_search();
                    s.dialog = Some(Dialog::Track(t_rclick.clone(), i, event.position));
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
                        cx.listener(move |s, _, window, cx| {
                            s.dialog =
                                Some(Dialog::Track(t_more.clone(), i, window.mouse_position()));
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
            .top(px(44.))
            .left_0()
            .right_0()
            .occlude()
            .rounded(px(12.))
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
        if self.found.is_empty() && self.found_artists.is_empty() {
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
        let artist_count = self.found_artists.len().min(3);
        for (index, artist) in self
            .found_artists
            .clone()
            .into_iter()
            .take(artist_count)
            .enumerate()
        {
            results = results.child(self.search_artist_row(
                artist,
                self.search_selection == Some(index),
                window,
                cx,
            ));
        }
        for (index, track) in self.found.clone().into_iter().enumerate() {
            let cover = self.covers.get(&track, window, cx);
            let id = track.id.clone();
            let title = track.title.clone();
            let credits = track.credits();
            let menu_track = track.clone();
            let selected = self.search_selection == Some(index + artist_count);

            results =
                results.child(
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
                            MouseButton::Right,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                s.close_search();
                                s.dialog = Some(Dialog::Track(
                                    menu_track.clone(),
                                    usize::MAX,
                                    event.position,
                                ));
                                cx.notify();
                            }),
                        )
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
                                .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(
                                    Self::artist_links("search-option-artists", credits, cx),
                                )),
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
                            "Top results"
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
        let artists = self.found_artists.clone();
        let artist_cards: Vec<_> = artists
            .iter()
            .cloned()
            .take(8)
            .map(|artist| {
                self.search_artist_row(artist, false, window, cx)
                    .bg(rgb(BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(BORDER_PANEL))
                    .into_any_element()
            })
            .collect();
        let artist_section = div()
            .id("search-artist-list")
            .px_6()
            .pt_3()
            .flex()
            .flex_col()
            .child(
                div()
                    .pb_1()
                    .text_base()
                    .font_weight(FontWeight::BOLD)
                    .child("Artists"),
            )
            .child(home::shelf(artist_cards, if compact { 2 } else { 3 }, 6.));
        let Some(first) = tracks.first() else {
            if !artists.is_empty() {
                return artist_section.into_any_element();
            }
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
        let right_click_track = first.clone();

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
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    s.dialog = Some(Dialog::Track(right_click_track.clone(), 0, event.position));
                    cx.notify();
                }),
            )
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
                            .child(div().text_sm().text_color(rgb(TEXT_MUTED)).child(
                                Self::artist_links("search-best-artists", first.credits(), cx),
                            ))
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
                cx.listener(move |s, _, window, cx| {
                    if s.page == Page::Search
                        && s.found
                            .first()
                            .is_some_and(|track| track.id == menu_track.id)
                    {
                        s.dialog = Some(Dialog::Track(
                            menu_track.clone(),
                            0,
                            window.mouse_position(),
                        ));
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
            .child(first_card)
            .when(!artists.is_empty(), |el| el.child(artist_section));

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
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(self.size_of(Page::Queue) > 1, |el| {
                                el.child(pill_btn(
                                    "shuffle-queue",
                                    "Shuffle",
                                    false,
                                    cx.listener(|s, _, _, cx| {
                                        fastrand::shuffle(&mut s.queue);
                                        fastrand::shuffle(&mut s.upcoming);
                                        s.sync_preload();
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(pill_btn(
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
                            )),
                    )
                }),
        );

        if let Some(current) = self.state.track.clone() {
            let credits = current.credits();
            let menu_track = current.clone();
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
                        .id("queue-current")
                        .mx_4()
                        .mb_4()
                        .p_2()
                        .rounded_md()
                        .bg(rgb(BG_ELEVATED))
                        .flex()
                        .items_center()
                        .gap_3()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                s.dialog = Some(Dialog::Track(
                                    menu_track.clone(),
                                    usize::MAX,
                                    event.position,
                                ));
                                cx.notify();
                            }),
                        )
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
                                .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(
                                    Self::artist_links("queue-current-artists", credits, cx),
                                )),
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
            let upcoming_label = if self.shuffle == ShuffleMode::Endless {
                "Endless Shuffle · Adapting to your session".to_owned()
            } else {
                format!("Next from: {from_title}")
            };
            body = body.child(
                div()
                    .px_6()
                    .pt_3()
                    .pb_2()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(if self.shuffle == ShuffleMode::Endless {
                        ACCENT
                    } else {
                        TEXT_MUTED
                    }))
                    .child(upcoming_label),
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
        if self.page == Page::Lyrics {
            return self.render_theater(window, cx);
        }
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
            Page::Settings => content
                .child(self.render_settings(window, cx))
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
                let count = self.list(page).len();
                if count == 0 {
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
                    content = content.child(self.render_table_header(compact))
                        .child(self.render_collection_rows(page, count, compact, window, cx));
                }
                content.into_any_element()
            }
        };

        let mut wrapper = div().relative();
        if let Some((started, direction)) = self.page_transition {
            let elapsed = started.elapsed().as_secs_f32();
            const PAGE_TRANSITION_SECS: f32 = 0.20;
            if elapsed < PAGE_TRANSITION_SECS && !self.library.data.lyrics.reduce_motion {
                window.request_animation_frame();
                let t = (elapsed / PAGE_TRANSITION_SECS).clamp(0., 1.);
                let ease = 1. - (1. - t).powi(3);
                wrapper = wrapper.opacity(0.22 + 0.78 * ease);
                if direction == 0 {
                    wrapper = wrapper.top(px((1. - ease) * 8.));
                } else {
                    wrapper = wrapper.left(px((1. - ease) * (direction as f32) * 14.));
                }
            } else {
                self.page_transition = None;
            }
        }

        div()
            .id("main-scroll")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(BG_PANEL))
            .overflow_y_scroll()
            .child(wrapper.child(content))
            .into_any_element()
    }

    fn render_collection_rows(
        &mut self,
        page: Page,
        count: usize,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut rows = div().flex().flex_col();
        let range = if count <= 32 {
            0..count
        } else {
            let scroll = self.scroll.clone();
            let range = visible_track_rows(count, self.track_rows_top.unwrap_or_default(), &scroll);
            let rendered = range.clone();
            let desk = cx.entity();
            rows = rows
                .on_children_prepainted(move |bounds, window, cx| {
                    if let Some(spacer) = bounds.first() {
                        let top = spacer.top() - scroll.bounds().top() - scroll.offset().y;
                        desk.update(cx, |desk, _| desk.track_rows_top = Some(top));
                        if visible_track_rows(count, top, &scroll) != rendered {
                            window.request_animation_frame();
                        }
                    }
                })
                .child(div().h(px(TRACK_ROW_HEIGHT) * range.start).flex_shrink_0());
            range
        };
        let remaining = count - range.end;
        for index in range {
            let track = self.list(page)[index].clone();
            rows = rows.child(self.render_track_row(index, track, compact, window, cx));
        }
        if remaining > 0 {
            rows = rows.child(div().h(px(TRACK_ROW_HEIGHT) * remaining).flex_shrink_0());
        }
        rows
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
        let title = track
            .as_ref()
            .map_or_else(|| "Nothing playing".into(), |track| track.title.clone());

        let bar_cover = cover_tile(cover, 48., 8.)
            .id("bar-cover")
            .border_1()
            .border_color(rgba(0xffffff18))
            .shadow_md()
            .when(self.state.track.is_some(), |el| {
                el.cursor_pointer()
                    .hover(|s| s.opacity(0.88).border_color(rgba(0xd8d0ff55)))
                    .tooltip(|_, cx| {
                        cx.new(|_| settings::SidebarTooltip("Lyrics theater".into()))
                            .into()
                    })
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.toggle_lyrics();
                        cx.notify();
                    }))
            });
        let left = div()
            .flex_1()
            .w_0()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.))
            .when_some(track.clone(), |el, menu_track| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                        s.close_search();
                        s.dialog = Some(Dialog::Track(
                            menu_track.clone(),
                            usize::MAX,
                            event.position,
                        ));
                        cx.notify();
                    }),
                )
            })
            .child(bar_cover)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .w_0()
                    .max_w(px(230.))
                    .pr_1()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .w_full()
                            .text_size(text_px(14.5))
                            .line_height(text_px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(text_px(12.5))
                            .line_height(text_px(17.))
                            .text_color(rgb(TEXT_MUTED))
                            .child(
                                match track
                                    .as_ref()
                                    .filter(|track| !show_status && !track.artist.is_empty())
                                {
                                    Some(track) => {
                                        Self::artist_links("bar-artists", track.credits(), cx)
                                    }
                                    None => div()
                                        .truncate()
                                        .child(self.state.status.clone())
                                        .into_any_element(),
                                },
                            ),
                    ),
            )
            .when_some(track.clone().filter(|_| !compact), |el, t| {
                let t_add = t.clone();
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .flex_shrink_0()
                        .child(
                            bar_icon_btn(
                                "bar-like",
                                Icon::Heart(liked),
                                17.,
                                30.,
                                if liked { ACCENT } else { TEXT_MUTED },
                                liked,
                                cx.listener(move |s, _, _, cx| {
                                    s.like(t.clone());
                                    cx.notify();
                                }),
                            )
                            .tooltip(move |_, cx| {
                                cx.new(|_| {
                                    settings::SidebarTooltip(
                                        if liked {
                                            "Remove from Liked Songs"
                                        } else {
                                            "Save to Liked Songs"
                                        }
                                        .into(),
                                    )
                                })
                                .into()
                            }),
                        )
                        .child(
                            bar_icon_btn(
                                "bar-add",
                                Icon::Plus,
                                17.,
                                30.,
                                TEXT_MUTED,
                                false,
                                cx.listener(move |s, _, _, cx| {
                                    s.dialog = Some(Dialog::AddTo(t_add.clone()));
                                    cx.notify();
                                }),
                            )
                            .tooltip(|_, cx| {
                                cx.new(|_| settings::SidebarTooltip("Add to playlist".into()))
                                    .into()
                            }),
                        ),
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
            .gap(px(if compact { 6. } else { 10. }))
            .child(apply_shuffle_badge(
                bar_icon_btn(
                    "ctl-shuffle",
                    Icon::Shuffle,
                    17.,
                    32.,
                    if self.shuffle.is_active() {
                        ACCENT
                    } else {
                        TEXT_MUTED
                    },
                    self.shuffle.is_active(),
                    cx.listener(|s, _, _, cx| {
                        s.toggle_shuffle();
                        cx.notify();
                    }),
                ),
                self.shuffle,
            ))
            .child(
                bar_icon_btn(
                    "ctl-prev",
                    Icon::Prev,
                    18.,
                    32.,
                    TEXT,
                    false,
                    cx.listener(|s, _, _, cx| {
                        s.previous();
                        cx.notify();
                    }),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Previous".into()))
                        .into()
                }),
            )
            .child(
                div()
                    .id("ctl-play")
                    .size(px(36.))
                    .mx(px(2.))
                    .rounded_full()
                    .bg(linear_gradient(
                        135.,
                        linear_color_stop(rgb(0xe8e1ff), 0.),
                        linear_color_stop(rgb(0xcac0f7), 1.),
                    ))
                    .shadow_md()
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
                        18.,
                        rgb(0x111018).into(),
                    ))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.toggle();
                        cx.notify();
                    })),
            )
            .child(
                bar_icon_btn(
                    "ctl-next",
                    Icon::Next,
                    18.,
                    32.,
                    TEXT,
                    false,
                    cx.listener(|s, _, _, cx| {
                        s.next(false);
                        cx.notify();
                    }),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Next".into()))
                        .into()
                }),
            )
            .child(
                bar_icon_btn(
                    "ctl-repeat",
                    Icon::Repeat,
                    17.,
                    32.,
                    if self.repeat != crate::library::Repeat::Off {
                        ACCENT
                    } else {
                        TEXT_MUTED
                    },
                    self.repeat != crate::library::Repeat::Off,
                    cx.listener(|s, _, _, cx| {
                        s.cycle_repeat();
                        cx.notify();
                    }),
                )
                .when(self.repeat == crate::library::Repeat::One, |el| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(2.))
                            .bottom(px(2.))
                            .size(px(12.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(rgb(ACCENT))
                            .text_size(px(8.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(BG_SHELL))
                            .child("1"),
                    )
                })
                .tooltip({
                    let repeat = self.repeat;
                    move |_, cx| {
                        let label = match repeat {
                            crate::library::Repeat::Off => "Repeat: Off",
                            crate::library::Repeat::All => "Repeat: Collection",
                            crate::library::Repeat::One => "Repeat: Song",
                        };
                        cx.new(|_| settings::SidebarTooltip(label.into())).into()
                    }
                }),
            );

        let seeking = matches!(self.drag, Some(Drag::Seek));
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
                    .h(px(16.))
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
                            .h(px(if seeking { 5. } else { 4. }))
                            .group_hover("seek", |s| s.h(px(5.)))
                            .rounded_full()
                            .bg(rgba(0xffffff22))
                            .child(
                                div()
                                    .relative()
                                    .h_full()
                                    .w(relative(progress))
                                    .rounded_full()
                                    .bg(rgb(ACCENT))
                                    .group_hover("seek", |s| s.bg(rgb(ACCENT_HOVER)))
                                    .child(
                                        div()
                                            .absolute()
                                            .right(px(-5.5))
                                            .top(px(-3.))
                                            .size(px(11.))
                                            .rounded_full()
                                            .bg(rgb(TEXT))
                                            .border_1()
                                            .border_color(rgba(0x00000030))
                                            .shadow_sm()
                                            .when(!seeking, |el| {
                                                el.opacity(0.).group_hover("seek", |s| s.opacity(1.))
                                            }),
                                    ),
                            ),
                    ),
            );

        let time_label = || {
            div()
                .w(px(42.))
                .flex_shrink_0()
                .text_size(text_px(11.5))
                .line_height(text_px(16.))
                .text_color(rgb(TEXT_DIM))
        };
        let end_time = if self.show_remaining && duration > 0. {
            format!("-{}", timestamp((duration - shown_pos).max(0.)))
        } else {
            timestamp(duration)
        };
        let center = div()
            .w(relative(if compact { 0.44 } else { 0.42 }))
            .max_w(px(640.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .child(controls)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(time_label().text_right().child(timestamp(shown_pos)))
                    .child(seek_bar)
                    .child(
                        time_label()
                            .id("bar-duration-toggle")
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(TEXT)))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.show_remaining = !s.show_remaining;
                                cx.notify();
                            }))
                            .child(end_time),
                    ),
            );

        let dragging_vol = matches!(self.drag, Some(Drag::Volume));
        let vol_entity = cx.entity();
        let vol_ratio = self.volume.clamp(0., 1.) as f32;
        let vol_bar = div()
            .w(px(if compact { 60. } else { 104. }))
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
                    .h(px(16.))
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
                            .h(px(if dragging_vol { 5. } else { 4. }))
                            .group_hover("vol", |s| s.h(px(5.)))
                            .rounded_full()
                            .bg(rgba(0xffffff22))
                            .child(
                                div()
                                    .relative()
                                    .h_full()
                                    .w(relative(vol_ratio))
                                    .rounded_full()
                                    .bg(rgb(ACCENT))
                                    .group_hover("vol", |s| s.bg(rgb(ACCENT_HOVER)))
                                    .child(
                                        div()
                                            .absolute()
                                            .right(px(-5.))
                                            .top(px(-2.5))
                                            .size(px(10.))
                                            .rounded_full()
                                            .bg(rgb(TEXT))
                                            .border_1()
                                            .border_color(rgba(0x00000030))
                                            .shadow_sm()
                                            .when(!dragging_vol, |el| {
                                                el.opacity(0.).group_hover("vol", |s| s.opacity(1.))
                                            }),
                                    ),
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
            .gap(px(4.))
            .child(
                bar_icon_btn(
                    "bar-lyrics",
                    Icon::Lyrics,
                    17.,
                    32.,
                    if self.page == Page::Lyrics {
                        ACCENT
                    } else {
                        TEXT_MUTED
                    },
                    self.page == Page::Lyrics,
                    cx.listener(|s, _, _, cx| {
                        s.toggle_lyrics();
                        cx.notify();
                    }),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Lyrics theater".into()))
                        .into()
                }),
            )
            .child(
                bar_icon_btn(
                    "bar-queue",
                    Icon::Queue,
                    17.,
                    32.,
                    if self.page == Page::Queue {
                        ACCENT
                    } else {
                        TEXT_MUTED
                    },
                    self.page == Page::Queue,
                    cx.listener(|s, _, _, cx| {
                        let target = if s.page == Page::Queue {
                            Page::Home
                        } else {
                            Page::Queue
                        };
                        s.navigate(target);
                        cx.notify();
                    }),
                )
                .tooltip(|_, cx| cx.new(|_| settings::SidebarTooltip("Queue".into())).into()),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(px(16.))
                    .mx(px(4.))
                    .bg(rgba(0xffffff14)),
            )
            .child(
                bar_icon_btn(
                    "bar-mute",
                    Icon::Speaker(self.volume <= 0.),
                    17.,
                    32.,
                    if self.volume <= 0. {
                        TEXT_DIM
                    } else {
                        TEXT_MUTED
                    },
                    false,
                    cx.listener(|s, _, _, cx| {
                        let target = if s.volume > 0. { 0. } else { s.audible_volume };
                        s.change_volume(target);
                        s.save_playback_preferences();
                        cx.notify();
                    }),
                )
                .tooltip({
                    let muted = self.volume <= 0.;
                    move |_, cx| {
                        cx.new(|_| {
                            settings::SidebarTooltip(
                                if muted { "Unmute" } else { "Mute" }.into(),
                            )
                        })
                        .into()
                    }
                }),
            )
            .child(vol_bar)
            .when(!compact, |el| {
                el.child(
                    div()
                        .w(px(34.))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(text_px(11.5))
                        .text_color(rgb(if dragging_vol { TEXT } else { TEXT_DIM }))
                        .child(format!("{:.0}%", self.volume * 100.)),
                )
            });

        div()
            .h(px(78.))
            .flex_shrink_0()
            .px(px(if compact { 14. } else { 24. }))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(0x13131d), 0.),
                linear_color_stop(rgb(BG_SHELL), 1.),
            ))
            .border_t_1()
            .border_color(rgba(0xffffff14))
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
            Dialog::Track(t, _, _) => self.covers.get(t, window, cx),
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

        let menu_position = match &dialog {
            Dialog::Track(_, _, position) | Dialog::Sidebar(_, position) => Some(*position),
            _ => None,
        };
        let card: AnyElement = match dialog {
            Dialog::Track(t, i, _) => {
                let cover = dialog_cover;
                let liked = self.is_liked(&t.id);
                let removable = matches!(self.page, Page::Playlist(_) | Page::Queue)
                    && self
                        .track_at(self.page, i)
                        .is_some_and(|track| track.id == t.id);
                let credits = t.credits();
                let release = self.album_for_track(&t);
                let album_artist = t.artist.clone();
                let song_link = format!("https://music.youtube.com/watch?v={}", t.id);
                let downloaded = self.downloads.path(&t.id).is_some();
                let downloading = self.pending_downloads.iter().any(|track| track.id == t.id);
                let download_track = t.clone();
                let (t1, t2, t3, t4, t5) = (t.clone(), t.clone(), t.clone(), t.clone(), t.clone());
                let mut list = div()
                    .id("track-menu")
                    .occlude()
                    .w(px(290.))
                    .max_h(window.viewport_size().height - px(12.))
                    .overflow_y_scroll()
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
                                    .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(
                                        Self::artist_links("track-menu-artists", credits, cx),
                                    )),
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
                    .when_some(release, |list, release| {
                        list.child(menu_item(
                            "dlg-album",
                            "Go to album".into(),
                            Icon::Library,
                            TEXT,
                            Box::new(move |s, cx| {
                                s.open_album(release.clone(), album_artist.clone(), cx);
                            }),
                        ))
                    })
                    .child(menu_item(
                        "dlg-copy-link",
                        "Copy song link".into(),
                        Icon::Forward,
                        TEXT,
                        Box::new(move |s, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                song_link.clone(),
                            ));
                            s.add_notification("Song link copied".into());
                            s.dialog = None;
                        }),
                    ))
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
                    let track_id = t.id.clone();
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
                        Box::new(move |s, _| {
                            if s.track_at(s.page, i)
                                .is_some_and(|track| track.id == track_id)
                            {
                                s.remove_row(i);
                            }
                            s.dialog = None;
                        }),
                    ));
                }
                list.into_any_element()
            }
            Dialog::Sidebar(item, _) => {
                let page = item.page();
                let title = self.page_title(page);
                let hidden = self.library.data.sidebar.hidden_items.contains(&item);
                let playable = matches!(
                    item,
                    crate::library::SidebarItem::Playlist(_)
                        | crate::library::SidebarItem::Liked
                        | crate::library::SidebarItem::NightDrive
                );
                let mut list = div()
                    .id("sidebar-menu")
                    .occlude()
                    .w(px(230.))
                    .max_h((window.viewport_size().height - px(16.)).max(px(140.)))
                    .overflow_y_scroll()
                    .bg(rgb(BG_MODAL))
                    .rounded(px(6.))
                    .p_2()
                    .shadow_2xl()
                    .border_1()
                    .border_color(rgba(0xffffff1a))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px_3()
                            .py_1p5()
                            .mb_1()
                            .border_b_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT_MUTED))
                            .truncate()
                            .child(title),
                    )
                    .child(menu_item(
                        "sb-open",
                        "Open".into(),
                        Icon::Forward,
                        TEXT,
                        Box::new(move |s, _| {
                            s.navigate(page);
                        }),
                    ));
                if playable {
                    list = list
                        .child(menu_item(
                            "sb-play",
                            "Play".into(),
                            Icon::Play,
                            TEXT,
                            Box::new(move |s, _| {
                                s.play_from(page, 0);
                                s.dialog = None;
                            }),
                        ))
                        .child(menu_item(
                            "sb-shuffle",
                            "Shuffle".into(),
                            Icon::Shuffle,
                            TEXT,
                            Box::new(move |s, _| {
                                s.shuffle_play(page);
                                s.dialog = None;
                            }),
                        ));
                }
                if let crate::library::SidebarItem::Playlist(id) = item {
                    let fav = self
                        .library
                        .data
                        .playlists
                        .iter()
                        .find(|p| p.id == id)
                        .is_some_and(|p| p.favorite);
                    list = list
                        .child(menu_item(
                            "sb-rename",
                            "Rename".into(),
                            Icon::Edit,
                            TEXT,
                            Box::new(move |s, _| {
                                s.name_dialog(Some(id), None);
                            }),
                        ))
                        .child(menu_item(
                            "sb-fav",
                            if fav {
                                "Remove from Quick Access".into()
                            } else {
                                "Pin to Quick Access".into()
                            },
                            Icon::Heart(fav),
                            if fav { ACCENT } else { TEXT },
                            Box::new(move |s, _| {
                                s.edit(|lib| {
                                    let p = lib.playlist_mut(id)?;
                                    p.favorite = !p.favorite;
                                    Ok(())
                                });
                                s.dialog = None;
                            }),
                        ))
                        .child(menu_item(
                            "sb-delete",
                            "Delete playlist".into(),
                            Icon::Trash,
                            0xff7a7a,
                            Box::new(move |s, _| {
                                s.dialog = Some(Dialog::Delete(id));
                            }),
                        ));
                }
                list.child(menu_item(
                    "sb-hide",
                    if hidden {
                        "Show in sidebar".into()
                    } else {
                        "Hide from sidebar".into()
                    },
                    if hidden { Icon::Check } else { Icon::Close },
                    if hidden { ACCENT } else { TEXT_MUTED },
                    Box::new(move |s, _| {
                        s.edit(|lib| {
                            if lib.sidebar.hidden_items.contains(&item) {
                                lib.sidebar.hidden_items.retain(|hidden| *hidden != item);
                            } else {
                                lib.sidebar.hidden_items.push(item);
                            }
                            Ok(())
                        });
                        s.dialog = None;
                    }),
                ))
                .into_any_element()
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
            Dialog::Notifications => div()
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
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Notifications"),
                        )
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
                .when(self.notifications.is_empty(), |el| {
                    el.child(
                        div()
                            .pb_2()
                            .text_sm()
                            .text_color(rgb(TEXT_MUTED))
                            .child("No new notifications"),
                    )
                })
                .when(!self.notifications.is_empty(), |el| {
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
                .into_any_element(),
        };

        if let Some(position) = menu_position {
            return Some(
                deferred(
                    div()
                        .id("track-menu-overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, _, cx| {
                                s.dialog = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|s, _, _, cx| {
                                s.dialog = None;
                                cx.notify();
                            }),
                        )
                        .child(anchored().position(position).child(card)),
                )
                .into_any_element(),
            );
        }

        Some(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .occlude()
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
        self.update_sidebar_motion(window);
        let show_lyrics = self.page == Page::Lyrics || self.library.data.lyrics.mini;
        if show_lyrics {
            self.ensure_lyrics(false);
        }
        let focused = window.is_window_active();
        if self.state.playing {
            let smooth_progress = focused && (!self.benchmark || self.benchmark_foreground);
            let delay = if focused && show_lyrics && !smooth_progress {
                Duration::from_millis(120)
            } else {
                let bar_width = smooth_progress.then(|| {
                    self.seek_bar.get().map_or(640., |bounds| f32::from(bounds.size.width))
                        * window.scale_factor()
                });
                self.playback_redraw_delay(show_lyrics, bar_width)
            };
            let deadline = Instant::now() + delay;
            // A seek or lyrics update can bring the next timestamp forward.
            if self.tick.as_ref().is_none_or(|(pending, _)| {
                deadline + Duration::from_millis(10) < *pending
            }) {
                let tick = cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(deadline.saturating_duration_since(Instant::now()))
                        .await;
                    let _ = weak.update(cx, |s, cx| {
                        s.tick.take();
                        cx.notify();
                    });
                });
                self.tick = Some((deadline, tick));
            }
        } else {
            self.tick.take();
        }

        let width = window.viewport_size().width;
        let compact = width < px(1040.);
        let fullscreen_theater = window.is_fullscreen() && self.page == Page::Lyrics;
        let side_width = self.sidebar_width(window);
        let topbar = (!fullscreen_theater).then(|| self.render_topbar(side_width, compact, window, cx));
        let sidebar = (!fullscreen_theater).then(|| self.render_sidebar(side_width, window, cx));
        let main = self.render_main(
            compact,
            if fullscreen_theater { 0. } else { side_width },
            window,
            cx,
        );
        let player_bar = self.render_player_bar(compact, window, cx);
        let mini_lyrics = (self.page != Page::Lyrics && self.library.data.lyrics.mini)
            .then(|| self.render_mini_lyrics(window, cx))
            .flatten();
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
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(
                cx.listener(|s, e: &gpui::MouseMoveEvent, window, cx| match s.drag {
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
                    Some(Drag::Sidebar { start, width }) => {
                        if e.dragging() {
                            s.update_sidebar_drag(start, width, e.position.x, window);
                        } else {
                            s.drag = None;
                            s.finish_sidebar_drag();
                        }
                        cx.notify();
                    }
                    None => {
                        let lyrics = &s.library.data.lyrics;
                        if s.page == Page::Lyrics
                            && s.state.playing
                            && lyrics.look.interactive
                            && !lyrics.reduce_motion
                            && window.is_window_active()
                        {
                            cx.notify();
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(
                    |s, e: &gpui::MouseUpEvent, window, cx| match s.drag.take() {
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
                            s.save_playback_preferences();
                            cx.notify();
                        }
                        Some(Drag::Sidebar { start, width }) => {
                            s.update_sidebar_drag(start, width, e.position.x, window);
                            s.finish_sidebar_drag();
                            cx.notify();
                        }
                        None => {}
                    },
                ),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, e: &gpui::MouseUpEvent, window, cx| {
                    if let Some(Drag::Sidebar { start, width }) = s.drag {
                        s.drag = None;
                        s.update_sidebar_drag(start, width, e.position.x, window);
                        s.finish_sidebar_drag();
                        cx.notify();
                    }
                }),
            )
            .when_some(topbar, |el, bar| el.child(bar))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .track_focus(&self.focus)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .when_some(sidebar, |el, sb| el.child(sb))
                            .child(main),
                    )
                    .when_some(mini_lyrics, |el, lyrics| el.child(lyrics))
                    .child(player_bar),
            )
            .when_some(dialog, |el, d| el.child(d))
    }
}

use crate::{
    Desk, Dialog, Drag, Input, Notification, NotificationKind, Page, PlaylistEditor, PlaylistImport,
    SEARCH_HISTORY_LIMIT, SettingsSection, UI_SCALE, art,
    catalog::{ArtistCredit, RelatedArtist, Track},
    library::{SearchHistoryEntry, ShuffleMode},
    player::Message,
    social::ReceivedShare,
    timestamp,
};
use gpui::{
    AnyElement, AnyView, App, Bounds, ClickEvent, Context, Div, ElementId, Empty, Entity,
    FocusHandle, FontWeight, Hsla, IntoElement, Keystroke, MouseButton, ObjectFit, Pixels, Point,
    Render, RenderImage, ScrollHandle, SharedString, Stateful, Task, WeakEntity, Window,
    WindowControlArea, anchored, canvas, deferred, div, img, linear_color_stop, linear_gradient,
    point, prelude::*, relative, rgb, rgba, svg,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

mod artist;
mod color_picker;
mod friends;
pub(crate) use friends::{ListeningInviteMotion, SessionPanelMotion};
mod home;
mod listener;
mod lyrics;
mod motion;
mod settings;
mod share;
mod theme;
pub(crate) use share::{ShareDraft, ShareMedia};
pub(crate) use color_picker::{ThemePicker, ThemePickerMotion};
pub(crate) use home::{HomeMotion, LibraryIndex};
pub(crate) use listener::{BannerCrop, ListenerView, shared_listener_profile};
pub(crate) use motion::{
    MeasuredReveal, NavigationMotion, PopupHeight, ReorderList, Reveal, Tween, WheelMotion,
};
pub(crate) use theme::ThemeMotion;
use home::{labeled_tile, song_count};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use theme::{accent_rgba, mix_color, palette};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{
        IsZoomed, PostMessageW, SW_MAXIMIZE, SW_RESTORE, ShowWindowAsync, WM_CLOSE,
    },
};

const PROGRESS_PIXEL_STEP: f32 = 0.5;
const NOTIFICATION_ROW_HEIGHT: f32 = 76.;
const NOTIFICATION_ROW_GAP: f32 = 7.;

#[derive(Clone)]
enum NotificationRow {
    Activity(Notification),
    Song(Arc<ReceivedShare>),
    Empty,
}

impl NotificationRow {
    fn time(&self) -> u64 {
        match self {
            Self::Activity(notice) => notice.at,
            Self::Song(share) => share.at,
            Self::Empty => 0,
        }
    }

    fn key(&self) -> u64 {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let hash = BuildHasherDefault::<DefaultHasher>::default();
        match self {
            Self::Activity(notice) => hash.hash_one((0, notice.id)),
            Self::Song(share) => hash.hash_one((1, share.peer, share.id)),
            Self::Empty => hash.hash_one(2),
        }
    }
}

#[derive(Default)]
pub(crate) struct NotificationMotion {
    rows: motion::RowReflow<NotificationRow>,
}

#[derive(Default)]
pub(crate) struct QueueMotion {
    rows: [motion::RowReflow<Track>; 2],
    drag: Option<QueueDrag>,
    cancelled_press: bool,
    headings: [MeasuredReveal; 2],
    tools: Reveal,
    tool_count: usize,
    now_playing: MeasuredReveal,
    current: Option<Track>,
    upcoming_label: String,
    endless_label: bool,
}

#[derive(Default)]
pub(crate) struct DownloadMotion {
    statuses: Option<Vec<DownloadStatusRow>>,
    arrivals: HashMap<String, Option<Instant>>,
    empty_changed: Option<Instant>,
}

struct DownloadStatusRow {
    track: Track,
    visibility: Tween,
}

impl DownloadMotion {
    pub(crate) fn library_changed(&mut self, previous: &[Track], current: &[Track]) {
        if previous.is_empty() != current.is_empty() {
            self.empty_changed = Some(Instant::now());
        }
        let previous: HashSet<&str> = previous.iter().map(|track| track.id.as_str()).collect();
        for track in current
            .iter()
            .filter(|track| !previous.contains(track.id.as_str()))
        {
            self.arrivals.insert(track.id.clone(), None);
        }
    }
}

pub(crate) struct ProgressDisplay {
    track: String,
    fraction: f32,
    target: f32,
    updated: Instant,
}

pub(crate) struct DialogMotion {
    dialog: Dialog,
    page: Page,
    reveal: Reveal,
    amount: Option<f32>,
}

pub(crate) struct DialogKeys {
    scope: FocusHandle,
    origin: Option<(Page, Option<FocusHandle>)>,
    items: Vec<DialogKey>,
    scroll: ScrollHandle,
}

struct DialogKey {
    id: ElementId,
    focus: FocusHandle,
    scroll: Option<DialogScroll>,
}

enum DialogScroll {
    Item(ScrollHandle, usize),
    Row(ScrollHandle, Pixels, Pixels),
}

impl DialogKeys {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            scope: cx.focus_handle(),
            origin: None,
            items: Vec::new(),
            scroll: ScrollHandle::new(),
        }
    }

    pub(crate) fn handle(&self, key: &Keystroke, window: &mut Window) -> bool {
        if self.items.is_empty()
            || key.modifiers.control
            || key.modifiers.alt
            || key.modifiers.platform
        {
            return false;
        }
        let current = self
            .items
            .iter()
            .position(|item| item.focus.is_focused(window));
        let last = self.items.len() - 1;
        let next = match (key.key.as_str(), key.modifiers.shift) {
            ("up", false) | ("tab", true) => current
                .filter(|&index| index > 0)
                .map_or(last, |index| index - 1),
            ("down" | "tab", false) => current
                .filter(|&index| index < last)
                .map_or(0, |index| index + 1),
            ("home", false) => 0,
            ("end", false) => last,
            _ => return false,
        };
        let item = &self.items[next];
        match &item.scroll {
            Some(DialogScroll::Item(scroll, index)) => scroll.scroll_to_item(*index),
            Some(DialogScroll::Row(scroll, top, height)) => {
                let viewport = scroll.bounds().size.height;
                let mut offset = scroll.offset();
                offset.y = offset
                    .y
                    .clamp((viewport - *top - *height).min(-*top), -*top);
                scroll.set_offset(offset);
            }
            None => (),
        }
        item.focus.focus(window);
        window.prevent_default();
        true
    }

    fn focus_after_dismiss(&self, id: &ElementId, window: &mut Window) {
        if let Some(index) = self
            .items
            .iter()
            .position(|item| &item.id == id && item.focus.is_focused(window))
            && let Some(next) = self.items.get(index + 1).or_else(|| self.items.first())
        {
            next.focus.focus(window);
        }
    }
}

fn register_dialog_key(
    items: &RefCell<Vec<DialogKey>>,
    previous: &HashMap<ElementId, FocusHandle>,
    id: ElementId,
    button: Stateful<Div>,
    scroll: Option<DialogScroll>,
    cx: &Context<Desk>,
) -> Stateful<Div> {
    let focus = previous
        .get(&id)
        .cloned()
        .unwrap_or_else(|| cx.focus_handle());
    items.borrow_mut().push(DialogKey {
        id,
        focus: focus.clone(),
        scroll,
    });
    button
        .track_focus(&focus)
        .border_1()
        .border_color(rgba(0x00000000))
        .focus_visible(|style| {
            style
                .border_color(rgb(mix_color(palette().outline, palette().text, 0.45)))
                .bg(rgb(palette().hover))
        })
}

fn dialog_anchor(dialog: &Dialog) -> Option<gpui::Point<Pixels>> {
    match dialog {
        Dialog::Track(_, _, point)
        | Dialog::Sidebar(_, point)
        | Dialog::Friend(_, point)
        | Dialog::AddTo(_, point)
        | Dialog::ProfileAvatar(point)
        | Dialog::ProfileBanner(point)
        | Dialog::OverviewCardSize(_, point)
        | Dialog::PlaylistEditor(_, point) => Some(*point),
        _ => None,
    }
}

fn context_menu_surface() -> Div {
    div()
        .rounded(px(14.))
        .bg(linear_gradient(
            155.,
            linear_color_stop(rgb(mix_color(palette().card[0], palette().modal, 0.25)), 0.),
            linear_color_stop(rgb(palette().card[1]), 1.),
        ))
        .border_1()
        .border_color(rgb(mix_color(
            mix_color(palette().border, palette().outline, 0.25),
            palette().accent,
            0.065,
        )))
        .map(|mut menu| {
            menu.style().box_shadow = Some(vec![
                gpui::BoxShadow {
                    color: rgba(0x00000058).into(),
                    offset: point(px(0.), px(3.)),
                    blur_radius: px(10.),
                    spread_radius: px(-1.),
                },
                gpui::BoxShadow {
                    color: rgba(0x00000048).into(),
                    offset: point(px(0.), px(12.)),
                    blur_radius: px(32.),
                    spread_radius: px(1.),
                },
            ]);
            menu
        })
}

fn notification_card() -> Div {
    div()
        .h(px(NOTIFICATION_ROW_HEIGHT))
        .rounded(px(9.))
        .border_1()
        .border_color(rgb(palette().border))
        .bg(rgb(mix_color(palette().elevated, palette().modal, 0.30)))
        .flex()
        .items_center()
        .gap(px(8.))
        .pr(px(6.))
}

fn notification_icon(icon: Icon, size: f32, accent: bool) -> Div {
    let color = if accent {
        palette().accent
    } else {
        palette().muted
    };
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded(px(10.))
        .bg(if accent {
            rgba(accent_rgba(0x24))
        } else {
            rgb(palette().pill)
        })
        .flex()
        .items_center()
        .justify_center()
        .child(draw_icon(icon, size * 0.48, rgb(color).into()))
}

fn notification_time(at: u64) -> Div {
    let label = i64::try_from(at)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|date| {
            let local = date.with_timezone(&chrono::Local);
            if local.date_naive() == chrono::Local::now().date_naive() {
                local.format("%H:%M").to_string()
            } else {
                local.format("%b %-d").to_string()
            }
        });
    div()
        .flex_shrink_0()
        .text_size(text_px(11.))
        .text_color(rgb(palette().muted))
        .children(label)
}

fn context_menu_header() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .min_w_0()
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .py(px(9.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(palette().border))
        .bg(linear_gradient(
            132.,
            linear_color_stop(
                rgb(mix_color(palette().card[0], palette().active, 0.28)),
                0.,
            ),
            linear_color_stop(rgb(palette().card[0]), 1.),
        ))
}

pub(crate) struct DeskPanes {
    main: Entity<DeskPane>,
    titlebar: Entity<DeskPane>,
    sidebar: Entity<DeskPane>,
    transport: Entity<DeskPane>,
    lyrics: Entity<DeskPane>,
    lyrics_backdrop: Entity<DeskPane>,
}

#[derive(Clone, Copy)]
enum Pane {
    Main,
    Titlebar,
    Sidebar,
    Transport,
    Lyrics,
    LyricsBackdrop,
}

struct DeskPane {
    owner: WeakEntity<Desk>,
    pane: Pane,
}

impl DeskPanes {
    pub(crate) fn new(cx: &mut Context<Desk>) -> Self {
        let owner = cx.weak_entity();
        let mut create = |pane| cx.new(|_| DeskPane { owner: owner.clone(), pane });
        let panes = Self {
            main: create(Pane::Main),
            titlebar: create(Pane::Titlebar),
            sidebar: create(Pane::Sidebar),
            transport: create(Pane::Transport),
            lyrics: create(Pane::Lyrics),
            lyrics_backdrop: create(Pane::LyricsBackdrop),
        };
        cx.observe_self(|desk, cx| {
            let panes = &desk.panes;
            for pane in [
                &panes.main, &panes.titlebar, &panes.sidebar, &panes.transport,
                &panes.lyrics, &panes.lyrics_backdrop,
            ] {
                App::notify(cx, pane.entity_id());
            }
        })
        .detach();
        panes
    }

    fn cached(pane: &Entity<DeskPane>, mut slot: Div) -> AnyElement {
        AnyView::from(pane.clone())
            .cached(slot.style().clone())
            .into_any_element()
    }
}

impl Render for DeskPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner
            .update(cx, |desk, cx| {
                let compact = window.viewport_size().width < px(1040.);
                match self.pane {
                    Pane::Main => desk.render_main(compact, desk.sidebar_width(window), window, cx),
                    Pane::Titlebar => desk.render_topbar(compact, window, cx),
                    Pane::Sidebar => desk.render_sidebar(desk.sidebar_width(window), window, cx),
                    Pane::Transport => desk.render_player_bar(compact, window, cx),
                    Pane::Lyrics => desk.render_theater(window, cx),
                    Pane::LyricsBackdrop => desk.render_theater_backdrop(window, cx),
                }
            })
            .unwrap_or_else(|_| Empty.into_any_element())
    }
}

fn px(value: f32) -> Pixels {
    gpui::px(value * UI_SCALE)
}

pub(super) fn even_px(value: f32) -> Pixels {
    gpui::px(((value * UI_SCALE) / 2.).round() * 2.)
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

const BORDER_SUBTLE: u32 = 0xffffff17;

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
    Help,
    Dots,
    Copy,
    Clipboard,
    Link,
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

struct QueueDrag {
    source: (usize, usize),
    target: (usize, usize),
    id: String,
    pointer: motion::DragPointer,
    grab_offset: Pixels,
    section_tops: [Pixels; 2],
    counts: [usize; 2],
    top: Pixels,
}

impl QueueDrag {
    fn source_index(&self) -> usize {
        self.source.0 * self.counts[0] + self.source.1
    }

    fn locate(&mut self, scroll: &gpui::ScrollHandle) {
        let height = px(TRACK_ROW_HEIGHT);
        let viewport_top = -scroll.offset().y;
        let viewport_end = viewport_top + (scroll.bounds().size.height - height).max(px(0.));
        let y = self.pointer.position.y - scroll.bounds().top() + viewport_top;
        let first = usize::from(self.counts[0] == 0);
        let last = usize::from(self.counts[1] > 0);
        let end = (self.section_tops[last] + height * (self.counts[last] - 1))
            .max(self.section_tops[first]);
        self.top = (y - self.grab_offset)
            .clamp(self.section_tops[first], end)
            .clamp(viewport_top, viewport_end);
        let center = self.top + height * 0.5;
        // Use the original section boundaries as the lists resize around the dragged row.
        let boundary =
            (self.section_tops[0] + height * self.counts[0] + self.section_tops[1]) * 0.5;
        let section = if first == last {
            first
        } else {
            usize::from(center >= boundary)
        };
        let origin = self.destination_top(section);
        let index = ((center - origin) / height).floor().max(0.) as usize;
        self.target = (section, index.min(self.counts[section] - 1));
    }

    fn destination_top(&self, section: usize) -> Pixels {
        self.section_tops[section]
            - px(TRACK_ROW_HEIGHT) * usize::from(self.source.0 == 0 && section == 1)
    }

    fn position(&self, section: usize, index: usize, section_top: Pixels) -> (Pixels, bool) {
        if self.source == (section, index) {
            return (self.top - section_top, true);
        }
        let index = index - usize::from(self.source.0 == section && index > self.source.1);
        let index = index + usize::from(self.target.0 == section && index >= self.target.1);
        (px(TRACK_ROW_HEIGHT) * index, false)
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
        Icon::Help => "icons/help.svg",
        Icon::Dots => "icons/dots.svg",
        Icon::Copy => "icons/copy.svg",
        Icon::Clipboard => "icons/clipboard.svg",
        Icon::Link => "icons/link.svg",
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
        .size(even_px(sz))
        .text_color(color)
        .flex_shrink_0()
}

fn playback_glyph(playing: bool, size: f32, color: Hsla) -> impl IntoElement {
    motion::animate_value("playback-glyph", f32::from(playing), false, move |amount| {
        if amount == 0. || amount == 1. {
            let icon = if amount == 1. { Icon::Pause } else { Icon::Play };
            return draw_icon(icon, size, color).into_any_element();
        }

        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                // Split the triangle at its midpoint, then straighten each half into a bar.
                let play = [
                    [(7.6, 4.1), (13.5, 7.74), (13.5, 16.26), (7.6, 19.9)],
                    [(13.5, 7.74), (20.4, 12.), (20.4, 12.), (13.5, 16.26)],
                ];
                let pause = [
                    [(6.5, 4.5), (10.3, 4.5), (10.3, 19.5), (6.5, 19.5)],
                    [(13.7, 4.5), (17.5, 4.5), (17.5, 19.5), (13.7, 19.5)],
                ];
                let scale = bounds.size.width / 24.;
                let mut path = gpui::PathBuilder::fill();
                for (half, (start, end)) in play.into_iter().zip(pause).enumerate() {
                    let corners: [_; 4] = std::array::from_fn(|i| {
                        let (x, y) = start[i];
                        let (end_x, end_y) = end[i];
                        bounds.origin
                            + point(
                                scale * (x + (end_x - x) * amount),
                                scale * (y + (end_y - y) * amount),
                            )
                    });
                    for (i, corner) in corners.iter().copied().enumerate() {
                        let split_corner = (i == 0 || i == 3) == (half == 1);
                        let radius = if split_corner {
                            1.4 * amount
                        } else {
                            0.9 + 0.5 * amount
                        };
                        let inset = |neighbor| {
                            let edge: gpui::Point<Pixels> = neighbor - corner;
                            let length = f32::from(edge.x).hypot(f32::from(edge.y));
                            corner + edge * (f32::from(scale * radius) / length).min(0.5)
                        };
                        let before = inset(corners[(i + 3) % 4]);
                        if i == 0 {
                            path.move_to(before);
                        } else {
                            path.line_to(before);
                        }
                        path.curve_to(inset(corners[(i + 1) % 4]), corner);
                    }
                    path.close();
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .size(even_px(size))
        .flex_shrink_0()
        .into_any_element()
    })
}

fn search_spinner(sz: f32, angle: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let center = bounds.center();
            let radius = bounds.size.width.min(bounds.size.height) * 0.5 - gpui::px(2.);
            if radius <= gpui::px(1.) {
                return;
            }
            let stroke_w = gpui::px(1.8);
            let mut track = gpui::PathBuilder::stroke(stroke_w);
            const TRACK_STEPS: usize = 24;
            for i in 0..=TRACK_STEPS {
                let theta = (i as f32 / TRACK_STEPS as f32) * std::f32::consts::TAU;
                let pt = point(
                    center.x + radius * theta.cos(),
                    center.y + radius * theta.sin(),
                );
                if i == 0 {
                    track.move_to(pt);
                } else {
                    track.line_to(pt);
                }
            }
            if let Ok(path) = track.build() {
                window.paint_path(path, rgba(accent_rgba(0x24)));
            }

            let mut arc = gpui::PathBuilder::stroke(stroke_w);
            const ARC_STEPS: usize = 18;
            const ARC_SPAN: f32 = std::f32::consts::TAU * 0.68;
            for i in 0..=ARC_STEPS {
                let theta = angle + (i as f32 / ARC_STEPS as f32) * ARC_SPAN;
                let pt = point(
                    center.x + radius * theta.cos(),
                    center.y + radius * theta.sin(),
                );
                if i == 0 {
                    arc.move_to(pt);
                } else {
                    arc.line_to(pt);
                }
            }
            if let Ok(path) = arc.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(even_px(sz))
    .flex_shrink_0()
}

fn cover_tile(cover: Option<art::CoverArt>, size_px: f32, radius_px: f32) -> Div {
    cover_layers(
        div()
            .size(px(size_px))
            .rounded(px(radius_px))
            .bg(rgb(palette().active))
            .overflow_hidden()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center(),
        cover,
        radius_px,
        || {
            draw_icon(
                Icon::Note,
                (size_px * 0.45).max(14.),
                rgb(palette().dim).into(),
            )
        },
    )
}

fn cover_layers<T: IntoElement>(
    frame: Div,
    cover: Option<art::CoverArt>,
    radius_px: f32,
    placeholder: impl FnOnce() -> T,
) -> Div {
    let visibility = cover.as_ref().map_or(0., |cover| cover.visibility);
    frame
        .relative()
        .when(visibility < 1., |el| {
            el.child(div().opacity(1. - visibility).child(placeholder()))
        })
        .when_some(cover, |el, cover| {
            el.child(
                cover
                    .into_img()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(px(radius_px))
                    .object_fit(ObjectFit::Cover),
            )
        })
}

fn liked_badge(size_px: f32, radius_px: f32) -> Div {
    div()
        .size(px(size_px))
        .rounded(px(radius_px))
        .flex_shrink_0()
        .bg(linear_gradient(
            135.,
            linear_color_stop(rgb(palette().home_line), 0.),
            linear_color_stop(rgb(palette().home_glow), 1.),
        ))
        .border_1()
        .border_color(rgba(0xffffff16))
        .flex()
        .items_center()
        .justify_center()
        .child(draw_icon(
            Icon::Heart(true),
            size_px * 0.42,
            rgb(palette().text).into(),
        ))
}

pub(super) fn playlist_mosaic(
    covers: Vec<Option<art::CoverArt>>,
    size_px: f32,
    radius_px: f32,
) -> Div {
    let mut loaded = covers.into_iter().flatten();
    let first = loaded.next();
    if let (Some(c1), Some(c2), Some(c3)) = (loaded.next(), loaded.next(), loaded.next()) {
        let images = [first.expect("four covers are ready"), c1, c2, c3];
        let visibility = images
            .iter()
            .map(|cover| cover.visibility)
            .fold(1., f32::min);
        let underlay = if visibility < 1. {
            Some(cover_tile(Some(images[0].clone()), size_px, radius_px))
        } else {
            None
        };
        let gap = if size_px >= 90. { 2. } else { 1. };
        let half = ((size_px - gap) * 0.5).max(1.);
        let cell_radius = (radius_px * 0.35).clamp(1., 3.);
        let cell = |img_rc: Arc<RenderImage>| {
            div()
                .size(px(half))
                .rounded(px(cell_radius))
                .bg(rgb(palette().active))
                .overflow_hidden()
                .child(img(img_rc).size(px(half)).object_fit(ObjectFit::Cover))
        };
        let [c0, c1, c2, c3] = images.map(|cover| cover.image);
        div()
            .relative()
            .size(px(size_px))
            .rounded(px(radius_px))
            .bg(rgb(palette().panel))
            .overflow_hidden()
            .flex_shrink_0()
            .children(underlay)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .gap(px(gap))
                    .bg(rgb(palette().panel))
                    .opacity(visibility)
                    .child(div().flex().gap(px(gap)).child(cell(c0)).child(cell(c1)))
                    .child(div().flex().gap(px(gap)).child(cell(c2)).child(cell(c3))),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(radius_px))
                    .border_1()
                    .border_color(rgba(0xffffff18)),
            )
    } else {
        cover_tile(first, size_px, radius_px)
    }
}

fn playlist_artwork(
    playlist: &crate::library::Playlist,
    size: f32,
    radius: f32,
    covers: &mut art::Covers,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    if let Some(image) = playlist.cover.image() {
        div()
            .size(px(size))
            .flex_shrink_0()
            .rounded(px(radius))
            .overflow_hidden()
            .bg(rgb(palette().active))
            .child(img(image.clone()).size_full().object_fit(ObjectFit::Cover))
    } else {
        playlist_mosaic(
            playlist.tracks.iter().take(4).map(|track| covers.get(track, window, cx)).collect(),
            size,
            radius,
        )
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
                el.child(
                    div()
                        .w(gpui::px(1.))
                        .h(gpui::px(13.))
                        .bg(rgb(palette().text))
                        .mr(gpui::px(1.)),
                )
            })
            .child(
                div()
                    .text_size(text_px(16.))
                    .line_height(even_px(20.))
                    .text_color(rgb(palette().muted))
                    .whitespace_nowrap()
                    .child(SharedString::from(placeholder.to_owned())),
            );
    }

    let text = div()
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .text_size(text_px(16.))
        .line_height(even_px(20.))
        .text_color(rgb(palette().text))
        .whitespace_nowrap();
    if !focused {
        return text.child(div().min_w_0().truncate().child(input.value.clone()));
    }

    let selection = input.selection();
    let range = selection.clone().unwrap_or(input.cursor..input.cursor);
    let chunk = |value: &str, align_end: bool| {
        div()
            .min_w_0()
            .flex()
            .overflow_hidden()
            .when(align_end, |el| el.justify_end())
            .child(div().flex_shrink_0().child(value.to_owned()))
    };
    text.when(range.start > 0, |el| {
        el.child(chunk(&input.value[..range.start], true))
    })
    .when(selection.is_none(), |el| {
        el.child(
            div()
                .w(gpui::px(1.))
                .h(gpui::px(13.))
                .bg(rgb(palette().text))
                .flex_shrink_0(),
        )
    })
    .when_some(selection, |el, selected| {
        let at_end = input.cursor == selected.end;
        el.child(
            chunk(&input.value[selected], at_end)
                .rounded(px(3.))
                .bg(rgba(accent_rgba(0x55))),
        )
    })
    .when(range.end < input.value.len(), |el| {
        el.child(chunk(&input.value[range.end..], false))
    })
}

fn keyboard_control(button: Stateful<Div>) -> Stateful<Div> {
    focus_ring(button.tab_index(0))
}

fn focus_ring(mut control: Stateful<Div>) -> Stateful<Div> {
    control.style().border_color.get_or_insert(rgba(0x00000000).into());
    control
        .border_1()
        .focus_visible(|style| style.border_color(rgb(palette().accent)))
}

fn control_tooltip(label: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| cx.new(|_| settings::SidebarTooltip(label.into())).into()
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
        .size(even_px((sz + 14.).max(28.)))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0xffffff10)))
        .active(|s| s.bg(rgb(palette().active)))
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
    keyboard_control(div().id(id))
        .relative()
        .size(even_px(box_sz))
        .rounded_full()
        .when(active, |el| el.bg(rgba(accent_rgba(0x1a))))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgba(if active {
                accent_rgba(0x28)
            } else {
                0xffffff14
            }))
        })
        .active(|s| s.bg(rgba(accent_rgba(0x38))))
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
                    .bg(rgb(palette().accent))
                    .text_size(px(9.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(palette().shell))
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
        .w(even_px(40.))
        .h(even_px(22.))
        .p(gpui::px(1.))
        .flex_shrink_0()
        .rounded_full()
        .border_1()
        .border_color(if on {
            rgba(accent_rgba(0xaa))
        } else {
            rgba(0xffffff22)
        })
        .bg(rgb(if on { palette().accent } else { palette().active }))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgb(if on { palette().accent_hover } else { palette().outline }))
                .border_color(if on {
                    rgb(palette().accent_hover).into()
                } else {
                    rgba(0xffffff38)
                })
        })
        .child(motion::animate_value(
            "switch-thumb",
            f32::from(on),
            false,
            |amount| {
                div()
                    .relative()
                    .left((even_px(40.) - even_px(16.) - gpui::px(4.)) * amount)
                    .size(even_px(16.))
                    .rounded_full()
                    .bg(rgb(mix_color(palette().muted, palette().on_accent, amount)))
                    .shadow_xs()
                    .into_any_element()
            },
        ))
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
            rgb(palette().accent).into()
        } else {
            rgba(0xffffff16)
        })
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(rgb(if primary {
            palette().accent
        } else {
            palette().pill
        }))
        .text_color(rgb(if primary { palette().on_accent } else { palette().text }))
        .hover(|s| {
            s.bg(rgb(if primary {
                palette().accent_hover
            } else {
                palette().active
            }))
        })
        .child(label.into())
        .on_click(on_click)
}

fn ratio_for_x(bounds: Bounds<Pixels>, x: Pixels) -> f64 {
    let w = f32::from(bounds.size.width).max(1.);
    ((f32::from(x - bounds.origin.x) / w) as f64).clamp(0., 1.)
}

fn slider_key(key: &Keystroke, current: f64, maximum: f64, step: f64) -> Option<f64> {
    if key.modifiers.modified() || !maximum.is_finite() || maximum < 0. {
        return None;
    }
    let value = match key.key.as_str() {
        "left" | "down" => current - step,
        "right" | "up" => current + step,
        "home" => 0.,
        "end" => maximum,
        _ => return None,
    };
    Some(value.clamp(0., maximum))
}

const TRACK_ROW_HEIGHT: f32 = 52.;

fn visible_track_rows(
    count: usize,
    list_top: Pixels,
    row_height: Pixels,
    scroll: &gpui::ScrollHandle,
) -> Range<usize> {
    let top = -scroll.offset().y - list_top;
    let bottom = top + scroll.bounds().size.height.max(px(200.));
    let first = ((top / row_height).floor() - 5.).max(0.) as usize;
    let last = ((bottom / row_height).ceil() + 5.).max(0.) as usize;
    let first = first.min(count);
    let last = last.min(count);
    first..last.max(first)
}

impl Desk {
    fn finish_drag(&mut self, position: Point<Pixels>, window: &Window) -> bool {
        if self.update_highlight_drag(position.x, true)
            || self.finish_suggestion_drag(position, window)
            || self.finish_queue_drag(position)
            || self.finish_reorder_drag(position, window)
        {
            return true;
        }
        match self.drag.take() {
            Some(Drag::Seek) => {
                let bounds = self.seek_bar.get();
                let ratio = bounds.map(|bounds| ratio_for_x(bounds, position.x));
                let target = ratio
                    .map(|ratio| ratio * self.state.duration)
                    .or(self.drag_seek.take());
                self.seek_preview =
                    ratio.filter(|_| bounds.is_some_and(|bounds| bounds.contains(&position)));
                if let Some(target) = target {
                    self.seek_to(target);
                }
            }
            Some(Drag::Volume { .. }) => {
                if let Some(bounds) = self.vol_bar.get() {
                    self.change_volume(ratio_for_x(bounds, position.x));
                }
                self.save_playback_preferences();
            }
            Some(Drag::Sidebar { start, width }) => {
                self.update_sidebar_drag(start, width, position.x, window);
                self.finish_sidebar_drag();
            }
            None => return false,
        }
        true
    }

    fn finish_reorder_drag(&mut self, position: Point<Pixels>, window: &Window) -> bool {
        let (dragged, change) = self
            .listener_view
            .overview_reorder
            .finish(position, &self.scroll, window);
        if dragged {
            if self.page == Page::Profile && let Some((from, to)) = change {
                self.reorder_overview(from, to);
            }
            return true;
        }
        let (dragged, change) = self
            .sidebar_reorder
            .finish(position, &self.sidebar_scroll, window);
        if dragged {
            if let Some((from, to)) = change {
                self.reorder_sidebar(from, to);
            }
            return true;
        }
        let (dragged, change) = self
            .sidebar_settings_reorder
            .finish(position, &self.scroll, window);
        if self.page == Page::Settings && self.settings_section == SettingsSection::Appearance
            && let Some((from, to)) = change
        {
            self.reorder_sidebar(from, to);
        }
        dragged
    }

    fn move_reorder_pointer(&mut self, event: &gpui::MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        if let Some(redraw) = self.sidebar_reorder.move_pointer(event) {
            if redraw {
                App::notify(cx, self.panes.sidebar.entity_id());
            }
            return true;
        }
        let overview = self.listener_view.overview_reorder.move_pointer(event);
        if overview == Some(true) {
            self.listener_view.reset_hover();
        }
        if let Some(redraw) = overview.or_else(|| self.sidebar_settings_reorder.move_pointer(event)) {
            if redraw {
                App::notify(cx, self.panes.main.entity_id());
            }
            return true;
        }
        false
    }

    fn artist_links(
        id: impl Into<ElementId>,
        artists: &[ArtistCredit],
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
            .children(artists.iter().enumerate().map(|(index, artist)| {
                let hover_name = artist.name.clone();
                let hover_id = (!artist.browse_id.is_empty()).then(|| artist.browse_id.clone());
                let click_name = hover_name.clone();
                let click_id = hover_id.clone();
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
                                el.text_color(rgb(palette().accent))
                                    .bg(rgba(accent_rgba(0x1a)))
                                    .underline()
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_hover(cx.listener(move |s, entered, _, _| {
                                if *entered {
                                    s.preload_artist(hover_name.clone(), hover_id.clone(), None);
                                }
                            }))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                cx.stop_propagation();
                                if s.editing_search || s.page == Page::Search {
                                    let query = s.search_query.clone();
                                    s.record_search_entry(SearchHistoryEntry {
                                        query,
                                        track: None,
                                        artist: Some(RelatedArtist {
                                            browse_id: click_id.clone().unwrap_or_default(),
                                            name: click_name.clone(),
                                            subtitle: String::new(),
                                            thumbnail: String::new(),
                                        }),
                                    });
                                }
                                s.open_artist(click_name.clone(), click_id.clone(), None, cx);
                            }))
                            .child(label),
                    )
            }))
            .into_any_element()
    }

    fn search_artist_row(
        &mut self,
        artist: &RelatedArtist,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let cover = self.covers.get_url(&artist.thumbnail, window, cx);
        let name = artist.name.clone();
        let hover_name = artist.name.clone();
        let hover_id = artist.browse_id.clone();
        let hover_thumb = artist.thumbnail.clone();
        let click_name = hover_name.clone();
        let click_id = hover_id.clone();
        let click_thumb = hover_thumb.clone();
        div()
            .id(SharedString::from(format!(
                "search-artist-{}",
                artist.browse_id
            )))
            .h(px(52.))
            .flex_shrink_0()
            .px(px(10.))
            .rounded(px(9.))
            .border_1()
            .border_color(rgba(if selected {
                accent_rgba(0x38)
            } else {
                0x00000000
            }))
            .flex()
            .gap_3()
            .items_center()
            .cursor_pointer()
            .when(selected, |el| el.bg(rgb(palette().active)))
            .hover(|s| s.bg(rgb(palette().hover)))
            .on_hover(cx.listener(move |s, entered, _, _| {
                if *entered {
                    s.preload_artist(
                        hover_name.clone(),
                        Some(hover_id.clone()),
                        Some(hover_thumb.clone()),
                    );
                }
            }))
            .on_click(cx.listener(move |s, _, _, cx| {
                if s.editing_search || s.page == Page::Search {
                    let query = s.search_query.clone();
                    s.record_search_entry(SearchHistoryEntry {
                        query,
                        track: None,
                        artist: Some(RelatedArtist {
                            browse_id: click_id.clone(),
                            name: click_name.clone(),
                            subtitle: String::new(),
                            thumbnail: click_thumb.clone(),
                        }),
                    });
                }
                s.open_artist(
                    click_name.clone(),
                    Some(click_id.clone()),
                    Some(click_thumb.clone()),
                    cx,
                );
            }))
            .child(cover_tile(cover, 36., 18.))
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
                            .text_color(rgb(if selected { palette().accent } else { palette().text }))
                            .truncate()
                            .child(name),
                    )
                    .child(div().text_xs().text_color(rgb(palette().muted)).child("Artist")),
            )
            .child(draw_icon(
                Icon::Forward,
                13.,
                rgb(if selected { palette().accent } else { palette().dim }).into(),
            ))
    }

    fn is_liked(&self, id: &str) -> bool {
        self.liked_ids.contains(id)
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
            Page::Profile => "Profile".into(),
            Page::Friend(peer) => self.library.data.social.contacts.get(&peer)
                .filter(|contact| self.library.data.social.enabled && contact.mutual())
                .map_or_else(|| "Friend profile".into(), |contact| contact.name().to_owned()),
            Page::Downloads => "Downloads".into(),
            Page::Settings => "Settings".into(),
            Page::Lyrics => "Lyrics".into(),
            Page::Mixes => "Your Mixes".into(),
            Page::Mix(index) => format!("Daily Mix {}", index + 1),
            Page::TransitionMix => "Shuffle Transitions".into(),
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
        let height = settings::sidebar_row_height(open_t, false);
        let gap = 17. * text_t;
        let icon_color = if active {
            palette().accent
        } else if dimmed {
            palette().dim
        } else {
            palette().text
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
            .when(active, |el| el.bg(rgb(palette().active)))
            .hover(|s| {
                s.bg(rgb(if active {
                    palette().active
                } else {
                    palette().hover
                }))
            })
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
            .when(
                page == Page::Queue && text_t > 0.01 && self.size_of(Page::Queue) > 0,
                |el| {
                    let count = self.size_of(page);
                    el.child(
                        div()
                            .w(px(30. * text_t))
                            .min_w(px(30. * text_t))
                            .h(px(28.))
                            .px(px(4. * text_t))
                            .rounded_full()
                            .bg(rgb(palette().active))
                            .overflow_hidden()
                            .opacity(label_alpha)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(14.))
                            .child(count.to_string()),
                    )
                },
            )
            .on_click(cx.listener(move |s, event: &ClickEvent, window, cx| {
                if matches!(event, ClickEvent::Mouse(_)) && s.sidebar_reorder.suppress_click() {
                    return;
                }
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
        let height = settings::sidebar_row_height(open_t, true);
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
            .when(page == self.page, |el| el.bg(rgb(palette().active)))
            .hover(|s| s.bg(rgb(palette().hover)))
            .child(cover.flex_shrink_0().when(dimmed, |el| el.opacity(0.45)))
            .when(text_t > 0.01, |el| {
                el.child(
                    labeled_tile(title, label)
                        .opacity(if dimmed { label_alpha * 0.55 } else { label_alpha }),
                )
            })
            .on_click(cx.listener(move |s, event: &ClickEvent, _, cx| {
                if matches!(event, ClickEvent::Mouse(_)) && s.sidebar_reorder.suppress_click() {
                    return;
                }
                s.navigate(page);
                cx.notify();
            }))
    }

    fn render_topbar(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        profile_scope!("render_topbar");
        let can_back = !self.history.is_empty();
        let can_forward = !self.forward.is_empty();
        let history_btn = |id: &'static str, icon: Icon, enabled: bool, back: bool| {
            div()
                .id(id)
                .size(px(30.))
                .rounded(px(8.))
                .bg(rgb(palette().elevated))
                .border_1()
                .border_color(rgb(if enabled { palette().outline } else { palette().border }))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(enabled, |el| {
                    keyboard_control(el)
                        .border_color(rgb(palette().outline))
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(rgb(palette().hover))
                                .border_color(rgb(palette().outline))
                        })
                        .tooltip(control_tooltip(if back {
                            "Back (Alt+←)"
                        } else {
                            "Forward (Alt+→)"
                        }))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.travel(back);
                            cx.notify();
                        }))
                })
                .child(draw_icon(
                    icon,
                    14.,
                    rgb(if enabled { palette().text } else { palette().dim }).into(),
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
            .hover(|s| s.bg(rgb(palette().hover)))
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
                    .bg(rgb(palette().active))
                    .border_1()
                    .border_color(rgba(accent_rgba(0x22)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path("logo.svg")
                            .w(px(if compact { 30. } else { 33. }))
                            .h(px(if compact { 19. } else { 21. }))
                            .text_color(rgb(palette().accent))
                            .flex_shrink_0(),
                    ),
            )
            .child(
                div()
                    .text_size(px(15.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().text))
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

        let spinner_angle = self.search_spinner_angle(window);
        let search_focused = self.editing_search;
        let search_pill = div()
            .id("search-pill")
            .track_focus(&self.search_focus)
            .tab_index(0)
            .w_full()
            .h(px(38.))
            .px(px(14.))
            .rounded_full()
            .bg(rgb(if search_focused { palette().hover } else { palette().elevated }))
            .border_1()
            .border_color(rgb(if search_focused {
                palette().home_line
            } else {
                palette().border
            }))
            .focus_visible(|style| style.border_color(rgb(palette().accent)))
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_text()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .hover(|s| {
                s.bg(rgb(palette().hover)).border_color(rgb(if search_focused {
                    palette().home_line
                } else {
                    palette().outline
                }))
            })
            .on_key_down(cx.listener(|s, event: &gpui::KeyDownEvent, window, cx| {
                if !s.editing_search
                    && !event.keystroke.modifiers.modified()
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                {
                    s.open_search(window);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|s, event: &ClickEvent, window, cx| {
                if !event.is_keyboard() {
                    s.open_search(window);
                    cx.notify();
                }
            }))
            .child(draw_icon(
                Icon::Search,
                16.,
                rgb(if search_focused {
                    palette().accent
                } else {
                    palette().muted
                })
                .into(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(input_display(
                        &self.search_input,
                        search_focused,
                        "Search songs and artists",
                    )),
            )
            .when_some(spinner_angle, |el, angle| {
                el.child(search_spinner(15., angle, rgb(palette().accent).into()))
            })
            .when(self.search_input.value.is_empty() && !compact, |el| {
                el.child(
                    div()
                        .rounded(px(6.))
                        .px(px(7.))
                        .py(px(2.))
                        .bg(rgb(palette().hover))
                        .border_1()
                        .border_color(rgb(palette().outline))
                        .text_size(px(11.))
                        .text_color(rgb(palette().muted))
                        .child("Ctrl K"),
                )
            })
            .when(!self.search_input.value.is_empty(), |el| {
                el.child(
                    icon_btn(
                        "clear-search",
                        Icon::Close,
                        13.,
                        palette().muted,
                        cx.listener(|s, _, window, cx| {
                            cx.stop_propagation();
                            s.open_search(window);
                            s.search_input.set(String::new(), false);
                            s.update_search(false, cx);
                            cx.notify();
                        }),
                    )
                    .tooltip(control_tooltip("Clear search")),
                )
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
        if self.dialog.is_some() {
            if !search_focused {
                self.search_motion = Default::default();
            }
        } else if let Some(size) = self.search_motion.update(
            self.editing_search,
            self.library.data.lyrics.reduce_motion,
            window,
        ) {
            search_control = search_control.child(deferred(motion::pointer_events(
                self.render_search_dropdown(compact, size, window, cx),
                self.editing_search,
            )));
        }

        let notifications_open = matches!(self.dialog, Some(Dialog::Notifications));
        let notifications_amount = self.dialog_motion.as_ref().and_then(|motion| {
            matches!(motion.dialog, Dialog::Notifications)
                .then_some(motion.amount)
                .flatten()
        });
        if notifications_amount.is_none() {
            self.notification_motion = Default::default();
        }
        let unread = self.notifications_unread
            || self.library.data.social.shares.inbox.iter().any(|share| share.unread);
        let notifications_button = keyboard_control(div().id("notifications"))
            .relative()
            .size(px(34.))
            .rounded(px(9.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .occlude()
            .when(notifications_open, |el| el.bg(rgba(accent_rgba(0x20))))
            .hover(|s| s.bg(rgb(palette().hover)))
            .tooltip(control_tooltip("Notifications"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(draw_icon(
                Icon::Bell,
                18.,
                rgb(if notifications_open || unread { palette().accent } else { palette().muted }).into(),
            ))
            .child(motion::animate_value(
                "unread-notifications",
                f32::from(unread),
                self.library.data.lyrics.reduce_motion,
                |amount| {
                    div()
                        .absolute()
                        .top(px(5.))
                        .right(px(5.))
                        .size(px(7. + amount))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(palette().shell))
                        .bg(rgb(palette().accent))
                        .opacity(amount)
                        .into_any_element()
                },
            ))
            .on_click(cx.listener(|s, _, _, cx| {
                if matches!(s.dialog, Some(Dialog::Notifications)) {
                    s.dialog = None;
                } else {
                    s.close_search();
                    s.notifications_unread = false;
                    s.read_song_notifications();
                    s.dialog = Some(Dialog::Notifications);
                }
                cx.notify();
            }));
        let notifications_control = div()
            .relative()
            .flex_shrink_0()
            .child(notifications_button)
            .when_some(notifications_amount, |el, amount| {
                let bell_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
                let measured_bounds = bell_bounds.clone();
                el.on_children_prepainted(move |bounds, _, _| {
                    measured_bounds.set(bounds.first().copied());
                })
                .child(deferred(motion::pointer_events(
                    motion::panel_fade(
                        self.render_notifications_dropdown(notifications_open, amount, window, cx)
                        .on_mouse_down_out(cx.listener(
                            move |s, e: &gpui::MouseDownEvent, _, cx| {
                                if matches!(s.dialog, Some(Dialog::Notifications))
                                    && !bell_bounds
                                        .get()
                                        .is_some_and(|bounds| bounds.contains(&e.position))
                                {
                                    s.dialog = None;
                                    cx.notify();
                                }
                            },
                        )),
                        amount,
                    ),
                    notifications_open,
                )))
            });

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
                        palette().hover
                    }))
                })
                .child(draw_icon(kind, 15., rgb(palette().muted).into()))
                .on_click(move |_, window, _| window_button_action(window, area))
        };

        let profile = self.profile_button(cx);
        div()
            .id("topbar")
            .w_full()
            .h(px(60.))
            .pl(px(if compact { 12. } else { 18. }))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(palette().border))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(palette().chrome), 0.),
                linear_color_stop(rgb(palette().shell), 1.),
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
                    .child(notifications_control)
                    .child(
                        keyboard_control(icon_btn(
                            "settings",
                            Icon::Settings,
                            18.,
                            if self.page == Page::Settings {
                                palette().accent
                            } else {
                                palette().muted
                            },
                            cx.listener(|s, _, _, cx| {
                                s.navigate(Page::Settings);
                                cx.notify();
                            }),
                        ))
                        .tooltip(control_tooltip("Settings (Ctrl+,)"))
                        .occlude(),
                    )
                    .child(div().ml(px(4.)).flex_shrink_0().child(profile))
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(18.))
                            .mx(px(if compact { 4. } else { 8. }))
                            .bg(rgb(palette().active)),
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
                let artwork = p.map_or_else(
                    || cover_tile(None, art_sz, 4.),
                    |p| playlist_artwork(p, art_sz, 4., &mut self.covers, window, cx),
                );
                (
                    "PLAYLIST",
                    name,
                    format!(
                        "{count} {}{dur_label}",
                        if count == 1 { "song" } else { "songs" }
                    ),
                    div()
                        .id("playlist-cover")
                        .tab_index(0)
                        .group("playlist-cover")
                        .relative()
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .overflow_hidden()
                        .shadow_2xl()
                        .cursor_pointer()
                        .child(artwork)
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.)
                                .group_hover("playlist-cover", |style| style.opacity(1.))
                                .bg(rgba(0x00000088))
                                .child(draw_icon(Icon::Edit, 26., rgb(0xffffff).into())),
                        )
                        .tooltip(|_, cx| {
                            cx.new(|_| settings::SidebarTooltip("Change playlist cover".into()))
                                .into()
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.choose_playlist_cover(id, cx);
                            cx.notify();
                        }))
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
            Page::TransitionMix => (
                "MADE FOR YOU",
                self.page_title(self.page),
                format!("Familiar songs you rarely hear together · {}", song_count(count)),
                self.transition_cover(art_sz, 10., window, cx).into_any_element(),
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

        let is_this_playing = self.state.can_pause() && self.context == self.page;
        let is_this_loaded = self.state.track.is_some() && self.context == self.page;

        let title = div()
            .id("hero-title")
            .text_size(px(if compact { 28. } else { 42. }))
            .line_height(px(if compact { 34. } else { 48. }))
            .font_weight(FontWeight::BOLD)
            .text_color(rgb(palette().text))
            .truncate()
            .child(title)
            .when_some(pl_id, |el, id| {
                el.tab_index(0)
                    .cursor_pointer()
                    .hover(|el| el.text_color(rgb(palette().accent)))
                    .focus_visible(|el| el.text_color(rgb(palette().accent)))
                    .tooltip(|_, cx| {
                        cx.new(|_| settings::SidebarTooltip("Rename playlist".into()))
                            .into()
                    })
                    .on_click(cx.listener(move |s, event: &ClickEvent, window, cx| {
                        s.focus.focus(window);
                        s.open_playlist_editor(PlaylistEditor::Rename(id), event.position());
                        cx.notify();
                    }))
            });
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
                            .text_color(rgb(palette().text))
                            .child(kicker),
                    )
                    .child(title)
                    .child(
                        div()
                            .w_full()
                            .text_sm()
                            .text_color(rgb(palette().muted))
                            .truncate()
                            .child(subtitle),
                    ),
            );

        let play_circle = div()
            .id("hero-play")
            .size(even_px(52.))
            .rounded_full()
            .bg(rgb(if count > 0 {
                palette().accent
            } else {
                0x2e2e2e
            }))
            .flex()
            .items_center()
            .justify_center()
            .when(count > 0, |el| {
                keyboard_control(el)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().accent_hover)))
                    .focus_visible(|s| s.border_color(rgb(palette().on_accent)))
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
            .child(playback_glyph(
                is_this_playing,
                22.,
                rgb(palette().on_accent).into(),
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
                        palette().accent
                    } else {
                        palette().muted
                    },
                    cx.listener(|s, _, _, cx| {
                        s.toggle_shuffle();
                        cx.notify();
                    }),
                ),
                self.shuffle,
            ));

        if can_fav {
            actions = actions.child(
                keyboard_control(icon_btn(
                    "hero-fav",
                    Icon::Heart(is_fav),
                    24.,
                    if is_fav {
                        palette().accent
                    } else {
                        palette().muted
                    },
                    cx.listener(|s, _, _, cx| {
                        s.favorite();
                        cx.notify();
                    }),
                ))
                .tooltip(control_tooltip(if is_fav {
                    "Remove from Quick Access"
                } else {
                    "Pin to Quick Access"
                })),
            );
        }

        if let Some(id) = pl_id {
            actions = actions.child(
                keyboard_control(icon_btn(
                    "pl-delete",
                    Icon::Trash,
                    18.,
                    palette().muted,
                    cx.listener(move |s, _, _, cx| {
                        s.dialog = Some(Dialog::Delete(id));
                        cx.notify();
                    }),
                ))
                .tooltip(control_tooltip("Delete playlist")),
            );
        }

        Some(
            div()
                .mx_6()
                .mb_4()
                .pt_4()
                .rounded(px(13.))
                .border_1()
                .border_color(rgb(palette().border))
                .bg(linear_gradient(
                    125.,
                    linear_color_stop(rgb(palette().home_glow), 0.),
                    linear_color_stop(rgb(palette().elevated), 1.),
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
        let page = self.page;
        let lifted = page == Page::Queue
            && self.queue_motion.drag.as_ref().is_some_and(|drag| {
                drag.pointer.active && drag.id == track.id && drag.source_index() == i
            });
        // A second copy of the current song in the queue is a different entry.
        let is_current = page != Page::Queue && self.is_current_track(&track.id);
        let is_playing = is_current && self.state.can_pause();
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
        let search_row = self.page == Page::Search;
        let album_release = if !compact && !search_row {
            self.album_for_track(&track)
        } else {
            None
        };
        let album_artist = track.artist.clone();
        let t_hover = track.clone();
        let group_name: SharedString = format!("row-{i}").into();
        let track_key = crate::key_hash(&track.id);
        let row_track_id = track.id.clone();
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
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, _| {
                    if page == Page::Queue && s.page == Page::Queue {
                        s.start_queue_drag(i, event.position);
                    }
                    s.warm_for_click(i);
                }),
            )
            .on_hover(cx.listener(move |s, hovered: &bool, _, cx| {
                if *hovered {
                    let id = t_hover.id.clone();
                    if s.last_warm.as_deref() == Some(id.as_str())
                        || s.state.track.as_ref().is_some_and(|cur| cur.id == id)
                    {
                        return;
                    }
                    let track = t_hover.clone();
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
                if page == Page::Queue && (s.queue_motion.cancelled_press
                    || s.queue_motion.drag.as_ref().is_some_and(|drag| drag.pointer.active))
                {
                    return;
                }
                if let Some(id) = &search_id {
                    s.play_search_track(id);
                } else {
                    s.play_track_row(page, i, &row_track_id);
                }
                cx.notify();
            }))
            .when(!search_row, |el| {
                let color = rgb(if is_current {
                    palette().accent
                } else {
                    palette().muted
                });
                let accent = rgb(palette().accent).into();
                let hover_group = group_name.clone();
                el.child(motion::animate_value(
                    ("track-row-playing", track_key),
                    f32::from(is_playing),
                    false,
                    move |amount| {
                        let layer = || {
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                        };
                        div()
                            .relative()
                            .w(px(28.))
                            .h(px(20.))
                            .flex_shrink_0()
                            .when(amount < 1., |el| {
                                el.child(
                                    layer()
                                        .opacity(1. - amount)
                                        .child(
                                            layer()
                                                .group_hover(hover_group.clone(), |style| {
                                                    style.opacity(0.)
                                                })
                                                .text_sm()
                                                .text_color(color)
                                                .child(format!("{}", i + 1)),
                                        )
                                        .child(
                                            layer()
                                                .opacity(0.)
                                                .group_hover(hover_group, |style| style.opacity(1.))
                                                .child(draw_icon(
                                                    Icon::Play,
                                                    13.,
                                                    rgb(palette().text).into(),
                                                )),
                                        ),
                                )
                            })
                            .when(amount > 0., |el| {
                                el.child(
                                    layer()
                                        .opacity(amount)
                                        .child(draw_icon(Icon::Pause, 13., accent)),
                                )
                            })
                            .into_any_element()
                    },
                ))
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
                            .text_color(rgb(if is_current { palette().accent } else { palette().text }))
                            .truncate()
                            .child(track.title.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .child(Self::artist_links("row-artists", &track.credits_cow(), cx)),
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
                            .text_color(rgb(palette().muted))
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
                        .text_color(rgb(palette().muted))
                        .truncate()
                        .child(track.album.clone())
                        .when_some(album_release, |el, release| {
                            el.cursor_pointer()
                                .hover(|style| style.text_color(rgb(palette().accent)).underline())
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
            .when(is_current, |el| el.bg(rgba(accent_rgba(0x0d))))
            .hover(|s| s.bg(rgb(palette().hover)))
            .when(lifted, |el| {
                el.bg(rgb(palette().elevated))
                    .font_family(self.library.data.ui_font.family())
                    .shadow_md()
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    s.close_search();
                    s.dialog = Some(Dialog::Track(
                        t_rclick.clone(),
                        Some((page, i)),
                        event.position,
                    ));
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
                    .child(
                        icon_btn(
                            ("row-like", i),
                            Icon::Heart(liked),
                            16.,
                            if liked { palette().accent } else { palette().muted },
                            cx.listener(move |s, _, _, cx| {
                                s.like(t_like.clone());
                                cx.notify();
                            }),
                        )
                        .tooltip(move |_, cx| {
                            let label = if liked {
                                "Remove from Liked Songs"
                            } else {
                                "Save to Liked Songs"
                            };
                            cx.new(|_| settings::SidebarTooltip(label.into())).into()
                        }),
                    )
                    .child(
                        icon_btn(
                            ("row-add", i),
                            Icon::Plus,
                            15.,
                            palette().muted,
                            cx.listener(move |s, event: &ClickEvent, _, cx| {
                                s.dialog = Some(Dialog::AddTo(t_add.clone(), event.position()));
                                cx.notify();
                            }),
                        )
                        .tooltip(|_, cx| {
                            cx.new(|_| settings::SidebarTooltip("Add to playlist".into()))
                                .into()
                        }),
                    )
                    .child(
                        div()
                            .w(px(44.))
                            .text_right()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .child(dur),
                    )
                    .child(
                        icon_btn(
                            ("row-more", i),
                            Icon::Dots,
                            15.,
                            palette().muted,
                            cx.listener(move |s, event: &ClickEvent, _, cx| {
                                s.dialog = Some(Dialog::Track(
                                    t_more.clone(),
                                    Some((page, i)),
                                    event.position(),
                                ));
                                cx.notify();
                            }),
                        )
                        .tooltip(|_, cx| {
                            cx.new(|_| settings::SidebarTooltip("More options".into()))
                                .into()
                        }),
                    ),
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
            .text_color(rgb(palette().muted))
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
                    .child(draw_icon(Icon::Clock, 14., rgb(palette().muted).into())),
            )
            .into_any_element()
    }

    fn search_spinner_angle(&mut self, window: &Window) -> Option<f32> {
        if !self.search_pending {
            return None;
        }
        let started = self
            .search_pending_since
            .get_or_insert_with(Instant::now);
        if self.library.data.lyrics.reduce_motion {
            Some(0.35)
        } else {
            window.request_animation_frame();
            Some(started.elapsed().as_secs_f32() * std::f32::consts::TAU * 1.45)
        }
    }

    fn render_search_dropdown(
        &mut self,
        compact: bool,
        size: motion::PopupSize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let interactive = self.editing_search;
        let drop_w = if compact { 320. } else { 496. };
        let side_outset = if compact { -30. } else { -38. };
        let popup = div()
            .id("search-dropdown")
            .absolute()
            .top(px(45.))
            .left(px(side_outset))
            .w(px(drop_w))
            .max_w(window.viewport_size().width - px(24.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(palette().outline))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(palette().elevated), 0.),
                linear_color_stop(rgb(palette().chrome), 1.),
            ))
            .shadow_2xl()
            .overflow_hidden()
            .when(interactive, |el| {
                el.occlude()
                    .on_mouse_down_out(cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                        if !s
                            .search_bounds
                            .get()
                            .is_some_and(|bounds| bounds.contains(&e.position))
                        {
                            s.close_search();
                            cx.notify();
                        }
                    }))
            });
        let body = div().flex().flex_col();
        if self.found.is_empty() && self.found_artists.is_empty() {
            let state = if self.search_query.is_empty() {
                0usize
            } else if self.search_pending {
                1
            } else if self.search_failed {
                2
            } else {
                3
            };
            let body = body.child(motion::reveal(
                ("search-dropdown-state", state),
                self.render_search_empty(true, window, cx),
                self.library.data.lyrics.reduce_motion,
            ));
            return self.search_motion.frame(popup, body, size);
        }

        let results_reveal = motion::active_reveal(
            &mut self.search_results_at,
            motion::SECTION_DURATION,
            self.library.data.lyrics.reduce_motion,
        );

        let section_label = |title: &'static str| {
            div()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(3.))
                .text_size(text_px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().dim))
                .child(title)
        };

        let max_height = (window.viewport_size().height - px(140.)).clamp(px(120.), px(360.));
        let mut results = div()
            .id("search-dropdown-results")
            .track_scroll(&self.search_scroll)
            .relative()
            .flex_shrink_0()
            .max_h(max_height)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(6.))
            .py(px(6.));
        let artist_count = self.found_artists.len().min(3);
        let found_len = self.found.len();
        if artist_count > 0 {
            results = results.child(section_label("ARTISTS"));
            for index in 0..artist_count {
                let artist = self.found_artists[index].clone();
                results = results.child(self.search_artist_row(
                    &artist,
                    self.search_selection == Some(index),
                    window,
                    cx,
                ));
            }
        }
        if found_len > 0 {
            if artist_count > 0 {
                results = results.child(section_label("SONGS"));
            }
            let current_id = self.state.track.as_ref().map(|t| t.id.clone());
            for index in 0..found_len {
                let track = self.found[index].clone();
                let cover = self.covers.get(&track, window, cx);
                let id = track.id.clone();
                let title = track.title.clone();
                let artist_links =
                    Self::artist_links("search-option-artists", &track.credits_cow(), cx);
                let menu_track = track.clone();
                let selected = self.search_selection == Some(index + artist_count);
                let is_current = current_id.as_deref() == Some(id.as_str());
                let is_playing = is_current && self.state.can_pause();
                let dur = (track.duration > 0).then(|| timestamp(track.duration as f64));
                let suggestion = crate::social::SharedTrack::new(&track);
                let row_group: SharedString = format!("dd-song-{index}").into();

                results = results.child(
                    div()
                        .id(SharedString::from(format!("search-option-{id}")))
                        .group(row_group.clone())
                        .flex()
                        .items_center()
                        .gap_3()
                        .px(px(10.))
                        .h(px(54.))
                        .flex_shrink_0()
                        .rounded(px(9.))
                        .border_1()
                        .border_color(rgba(if selected {
                            accent_rgba(0x38)
                        } else if is_current {
                            accent_rgba(0x18)
                        } else {
                            0x00000000
                        }))
                        .when(selected, |el| el.bg(rgb(palette().active)))
                        .when(!selected && is_current, |el| el.bg(rgba(accent_rgba(0x0c))))
                        .hover(|s| s.bg(rgb(palette().hover)))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                s.close_search();
                                s.dialog = Some(Dialog::Track(
                                    menu_track.clone(),
                                    Some((Page::Search, index)),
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
                        .child(cover_tile(cover, 38., 6.))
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
                                        .text_color(rgb(if is_current || selected {
                                            palette().accent
                                        } else {
                                            palette().text
                                        }))
                                        .truncate()
                                        .child(title),
                                )
                                .child(div().text_xs().text_color(rgb(palette().muted)).child(
                                    artist_links,
                                )),
                        )
                        .when(self.room_accepts_suggestions() && suggestion.video.is_some(), |el| {
                            el.child(pill_btn(("suggest-result", index), "Suggest", false,
                                cx.listener(move |s, _, _, cx| {
                                    cx.stop_propagation();
                                    s.suggest_to_room(suggestion.clone(), cx);
                                })))
                        })
                        .when_some(dur, |el, dur| {
                            el.child(
                                div()
                                    .text_size(text_px(11.5))
                                    .text_color(rgb(palette().dim))
                                    .flex_shrink_0()
                                    .child(dur),
                            )
                        })
                        .child(
                            div()
                                .id("search-result-play-badge")
                                .size(even_px(26.))
                                .rounded_full()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(rgba(if selected || is_playing {
                                    accent_rgba(0x24)
                                } else {
                                    0xffffff12
                                }))
                                .when(!selected && !is_playing, |el| {
                                    el.opacity(0.).group_hover(row_group, |s| s.opacity(1.))
                                })
                                .child(playback_glyph(
                                    is_playing,
                                    11.,
                                    rgb(if selected || is_current {
                                        palette().accent
                                    } else {
                                        palette().text
                                    })
                                    .into(),
                                )),
                        ),
                );
            }
        }
        let header_status = if self.search_pending {
            "Searching…".to_owned()
        } else if !self.notice.is_empty() {
            self.notice.clone()
        } else {
            "Top results".to_owned()
        };
        let spinner_angle = self.search_spinner_angle(window);
        let body = body
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(9.))
                    .border_b_1()
                    .border_color(rgba(0xffffff10))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(match spinner_angle {
                                Some(angle) => {
                                    search_spinner(13., angle, rgb(palette().accent).into())
                                        .into_any_element()
                                }
                                None => div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(rgb(palette().outline))
                                    .into_any_element(),
                            })
                            .child(
                                div()
                                    .text_size(text_px(12.))
                                    .text_color(rgb(if self.search_pending {
                                        palette().accent
                                    } else {
                                        palette().muted
                                    }))
                                    .child(header_status),
                            ),
                    )
                    .child(
                        div()
                            .id("all-search-results")
                            .px(px(10.))
                            .py(px(4.))
                            .rounded_full()
                            .bg(rgba(accent_rgba(0x16)))
                            .border_1()
                            .border_color(rgba(accent_rgba(0x2b)))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_size(text_px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette().accent))
                            .hover(|s| {
                                s.bg(rgba(accent_rgba(0x28)))
                                    .border_color(rgba(accent_rgba(0x44)))
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.submit(cx);
                                cx.notify();
                            }))
                            .child("See all")
                            .child(draw_icon(Icon::Forward, 11., rgb(palette().accent).into())),
                    ),
            )
            .child(motion::reveal_at(results_reveal, results))
            .when(!compact, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .mt(gpui::auto())
                        .px(px(14.))
                        .py(px(7.))
                        .border_t_1()
                        .border_color(rgba(0xffffff0c))
                        .bg(rgba((palette().panel << 8) | 0x55))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(text_px(11.))
                        .text_color(rgb(palette().dim))
                        .child("↑↓ Navigate  ·  ↵ Open selected result")
                        .child("Esc Close"),
                )
            });
        self.search_motion.frame(popup, body, size)
    }

    fn render_search_results(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let artist_count = self.found_artists.len().min(8);
        let mut artist_cards = Vec::with_capacity(artist_count);
        for index in 0..artist_count {
            let artist = self.found_artists[index].clone();
            artist_cards.push(
                self.search_artist_row(&artist, false, window, cx)
                    .bg(rgb(palette().elevated))
                    .border_1()
                    .border_color(rgb(palette().border))
                    .into_any_element(),
            );
        }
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
        let Some(first) = self.found.first().cloned() else {
            if artist_count > 0 {
                return artist_section.into_any_element();
            }
            return self.render_search_empty(false, window, cx);
        };
        let lead_cover = self.covers.get(&first, window, cx);
        let first_id = first.id.clone();
        let play_id = first_id.clone();
        let is_playing = self.state.can_pause()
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
            .border_color(rgba(accent_rgba(0x25)))
            .bg(linear_gradient(
                112.,
                linear_color_stop(rgb(palette().home_glow), 0.),
                linear_color_stop(rgb(palette().elevated), 1.),
            ))
            .flex()
            .items_center()
            .gap_2()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    s.dialog = Some(Dialog::Track(
                        right_click_track.clone(),
                        Some((Page::Search, 0)),
                        event.position,
                    ));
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
                            .child(div().text_sm().text_color(rgb(palette().muted)).child(
                                Self::artist_links("search-best-artists", &first.credits_cow(), cx),
                            ))
                            .when(!first.album.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().muted))
                                        .truncate()
                                        .child(first.album.clone()),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .id("search-best-play")
                    .size(even_px(if compact { 35. } else { 42. }))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(palette().accent))
                    .hover(|s| s.bg(rgb(palette().accent_hover)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.play_search_track(&play_id);
                        cx.notify();
                    }))
                    .child(playback_glyph(
                        is_playing,
                        17.,
                        rgb(palette().panel).into(),
                    )),
            )
            .child(
                keyboard_control(icon_btn(
                    "search-best-more",
                    Icon::Dots,
                    16.,
                    palette().muted,
                    cx.listener(move |s, event: &ClickEvent, _, cx| {
                        if s.page == Page::Search
                            && s.found
                                .first()
                                .is_some_and(|track| track.id == menu_track.id)
                        {
                            s.dialog = Some(Dialog::Track(
                                menu_track.clone(),
                                Some((Page::Search, 0)),
                                event.position(),
                            ));
                            cx.notify();
                        }
                    }),
                ))
                .tooltip(control_tooltip("More options")),
            );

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
                            .text_color(rgb(palette().muted))
                            .child(self.notice.clone()),
                    ),
            )
            .child(first_card)
            .when(artist_count > 0, |el| el.child(artist_section));

        let found_len = self.found.len();
        if found_len > 1 {
            let mut songs = div().flex().flex_col().child(
                div()
                    .px_6()
                    .pt_3()
                    .pb_1()
                    .text_base()
                    .font_weight(FontWeight::BOLD)
                    .child("More songs"),
            );
            songs = songs.child(self.render_collection_rows(1..found_len, compact, None, window, cx));
            results = results.child(songs);
        }
        results.into_any_element()
    }

    fn render_search_empty(
        &mut self,
        dropdown: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.search_query.is_empty() {
            let spinner_angle = self.search_spinner_angle(window);
            return div()
                .px(if dropdown { px(16.) } else { px(24.) })
                .py(if dropdown { px(16.) } else { px(24.) })
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .size(even_px(30.))
                        .rounded(px(8.))
                        .bg(rgb(palette().hover))
                        .border_1()
                        .border_color(rgba(accent_rgba(0x22)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(match spinner_angle {
                            Some(angle) => search_spinner(15., angle, rgb(palette().accent).into())
                                .into_any_element(),
                            None => draw_icon(Icon::Search, 14., rgb(palette().muted).into())
                                .into_any_element(),
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(rgb(if self.search_pending {
                            palette().accent
                        } else {
                            palette().muted
                        }))
                        .child(if self.search_pending || self.search_failed {
                            self.notice.clone()
                        } else {
                            "No results. Try a different song or artist.".into()
                        }),
                )
                .when(self.search_failed, |el| {
                    el.child(
                        pill_btn(
                            "retry-search",
                            "Retry",
                            false,
                            cx.listener(|s, _, _, cx| {
                                s.update_search(true, cx);
                                cx.notify();
                            }),
                        )
                        .flex_shrink_0(),
                    )
                })
                .into_any_element();
        }
        let has_history = !self.library.data.search_history.is_empty();
        let mut list = div()
            .id(if dropdown {
                "search-suggestions"
            } else {
                "search-history"
            })
            .flex()
            .flex_col()
            .gap(px(if dropdown { 2. } else { 4. }))
            .when(dropdown, |el| {
                el.track_scroll(&self.search_scroll)
                    .max_h((window.viewport_size().height - px(180.)).clamp(px(120.), px(360.)))
                    .overflow_y_scroll()
            });
        let limit = if dropdown { SEARCH_HISTORY_LIMIT } else { 12 };
        let entries: Vec<_> = (0..limit)
            .map_while(|index| self.search_suggestion(index))
            .collect();
        for (i, entry) in entries.into_iter().enumerate() {
            let row_group: SharedString =
                format!("{}-hist-{i}", if dropdown { "dd" } else { "pg" }).into();
            let (leading, primary, secondary, dur_label) = if let Some(track) = &entry.track {
                let cover = self.covers.get(track, window, cx);
                let dur = (track.duration > 0).then(|| timestamp(track.duration as f64));
                let sub = if track.artist.is_empty() {
                    "Song".to_owned()
                } else {
                    format!("Song · {}", track.artist)
                };
                (
                    cover_tile(cover, if dropdown { 34. } else { 38. }, 6.).into_any_element(),
                    track.title.clone(),
                    Some(sub),
                    dur,
                )
            } else if let Some(artist) = &entry.artist {
                let cover = self.covers.get_url(&artist.thumbnail, window, cx);
                (
                    cover_tile(cover, if dropdown { 34. } else { 38. }, 19.).into_any_element(),
                    artist.name.clone(),
                    Some("Artist".to_owned()),
                    None,
                )
            } else {
                (
                    div()
                        .size(even_px(if dropdown { 30. } else { 34. }))
                        .rounded(px(8.))
                        .bg(rgb(if has_history { palette().active } else { palette().hover }))
                        .border_1()
                        .border_color(rgba(0xffffff0e))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(draw_icon(
                            if has_history { Icon::Clock } else { Icon::Note },
                            13.,
                            rgb(palette().muted).into(),
                        ))
                        .into_any_element(),
                    entry.query.clone(),
                    has_history.then(|| "Search".to_owned()),
                    None,
                )
            };
            let is_rich = entry.track.is_some() || entry.artist.is_some();
            let room_menu_track = if dropdown && self.room_accepts_suggestions() {
                entry.track.clone()
            } else {
                None
            };
            let selected = dropdown && self.search_selection == Some(i);
            let row_h = if is_rich {
                if dropdown { 50. } else { 54. }
            } else if dropdown {
                40.
            } else {
                46.
            };
            list = list.child(
                div()
                    .id((
                        if dropdown {
                            "dd-search-history"
                        } else {
                            "pg-search-history"
                        },
                        i,
                    ))
                    .when(!dropdown, keyboard_control)
                    .group(row_group.clone())
                    .h(px(row_h))
                    .flex_shrink_0()
                    .px(px(10.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(rgba(0x00000000))
                    .when(selected, |el| {
                        el.bg(rgb(palette().active))
                            .border_color(rgba(accent_rgba(0x38)))
                    })
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(rgb(palette().hover))
                            .border_color(rgba(accent_rgba(0x18)))
                    })
                    .when_some(room_menu_track, |el, track| {
                        el.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                s.close_search();
                                s.dialog = Some(Dialog::Track(track.clone(), None, event.position));
                                cx.notify();
                            }),
                        )
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.open_search_suggestion(i, dropdown, cx);
                        cx.notify();
                    }))
                    .child(leading)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(if is_rich {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(rgb(palette().text))
                                    .truncate()
                                    .child(primary),
                            )
                            .when_some(secondary, |el, sub| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().dim))
                                        .truncate()
                                        .child(sub),
                                )
                            }),
                    )
                    .when_some(dur_label, |el, dur| {
                        el.child(
                            div()
                                .text_size(text_px(11.5))
                                .text_color(rgb(palette().dim))
                                .flex_shrink_0()
                                .child(dur),
                        )
                    })
                    .when(has_history, |el| {
                        el.child(
                            div()
                                .id((
                                    if dropdown {
                                        "dd-remove-history"
                                    } else {
                                        "pg-remove-history"
                                    },
                                    i,
                                ))
                                .size(even_px(24.))
                                .rounded_full()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.)
                                .group_hover(row_group, |s| s.opacity(1.))
                                .hover(|s| s.bg(rgba(0xffffff14)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    cx.stop_propagation();
                                    s.remove_search_history(i);
                                    cx.notify();
                                }))
                                .child(draw_icon(Icon::Close, 11., rgb(palette().muted).into())),
                        )
                    })
                    .child(draw_icon(Icon::Forward, 12., rgb(palette().dim).into())),
            );
        }

        let header = div()
            .px(px(if dropdown { 10. } else { 4. }))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(text_px(if dropdown { 11. } else { 12. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().dim))
                    .child(if has_history {
                        "RECENT SEARCHES"
                    } else {
                        "TRY SEARCHING"
                    }),
            )
            .when(has_history, |el| {
                el.child(
                    div()
                        .id(if dropdown {
                            "dd-clear-history"
                        } else {
                            "pg-clear-history"
                        })
                        .px(px(8.))
                        .py(px(3.))
                        .rounded_full()
                        .text_size(text_px(11.5))
                        .text_color(rgb(palette().dim))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(0xffffff0e)).text_color(rgb(palette().accent)))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.clear_search_history();
                            cx.notify();
                        }))
                        .child("Clear"),
                )
            });

        if dropdown {
            return div()
                .px(px(6.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(header)
                .child(list)
                .into_any_element();
        }

        div()
            .px(px(24.))
            .py(px(20.))
            .max_w(px(620.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(palette().text))
                            .child("Find a song or artist"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .child(if has_history {
                                "Pick up where you left off or type in the search bar above."
                            } else {
                                "Your recent searches will appear here."
                            }),
                    ),
            )
            .child(header)
            .child(list)
            .into_any_element()
    }

    fn start_queue_drag(&mut self, index: usize, position: Point<Pixels>) {
        self.queue_motion.cancelled_press = false;
        let counts = [self.queue.len(), self.upcoming.len()];
        let section = usize::from(index >= counts[0]);
        let row = index - section * counts[0];
        let Some(track) = self.track_at(Page::Queue, index) else {
            return;
        };
        let Some(top) = self.track_rows_top[section] else {
            return;
        };
        let row_top = self.queue_motion.rows[section]
            .row_top(row)
            .unwrap_or_else(|| px(TRACK_ROW_HEIGHT) * row);
        let top = top + row_top;
        self.queue_motion.drag = Some(QueueDrag {
            source: (section, row),
            target: (section, row),
            id: track.id.clone(),
            pointer: motion::DragPointer::new(position),
            grab_offset: position.y - self.scroll.bounds().top() - self.scroll.offset().y - top,
            section_tops: self.track_rows_top.map(|top| top.unwrap_or_default()),
            counts,
            top,
        });
    }

    pub(crate) fn cancel_queue_drag(&mut self) -> bool {
        if self.queue_motion.drag.take().is_some() {
            self.queue_motion.cancelled_press = true;
            true
        } else {
            false
        }
    }

    fn finish_queue_drag(&mut self, position: Point<Pixels>) -> bool {
        self.queue_motion.cancelled_press = false;
        let Some(mut drag) = self.queue_motion.drag.take() else {
            return false;
        };
        if !drag.pointer.active {
            return false;
        }
        if self.scroll.bounds().contains(&position) && self.queue_drag_is_valid(&drag) {
            drag.pointer.position = position;
            drag.locate(&self.scroll);
            let to = drag.target.0 * drag.counts[0] + drag.target.1;
            if let Some(target) = self.track_at(Page::Queue, to) {
                let target_id = target.id.clone();
                self.move_queue_track(drag.source_index(), &drag.id, to, &target_id);
                if drag.source.0 != drag.target.0 {
                    self.queue_motion.rows = Default::default();
                    let (section, index) = drag.target;
                    let top = drag.top - drag.destination_top(section);
                    self.queue_motion.rows[section].arrive_at(index, top);
                }
            }
        }
        true
    }

    fn queue_drag_is_valid(&self, drag: &QueueDrag) -> bool {
        drag.counts == [self.queue.len(), self.upcoming.len()]
            && self
                .track_at(Page::Queue, drag.source_index())
                .is_some_and(|track| track.id == drag.id)
    }

    fn update_queue_drag(&mut self, window: &Window) {
        if self
            .queue_motion
            .drag
            .as_ref()
            .is_some_and(|drag| !self.queue_drag_is_valid(drag))
        {
            self.cancel_queue_drag();
        }
        let Some(drag) = self.queue_motion.drag.as_mut().filter(|drag| drag.pointer.active) else {
            return;
        };
        drag.pointer.scroll_at_edge(&self.scroll, window);
        drag.locate(&self.scroll);
    }

    fn render_queue_body(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        profile_scope!("render_queue_body");
        self.update_queue_drag(window);
        let reduced = self.library.data.lyrics.reduce_motion;
        let queued = self.size_of(Page::Queue);
        if queued > 0 {
            self.queue_motion.tool_count = queued;
        }
        let tools = self.queue_motion.tools.update(queued > 0, reduced, window);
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
                        .text_color(rgb(palette().heading))
                        .child("Queue"),
                )
                .when_some(tools, |el, amount| {
                    el.child(motion::pointer_events(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .opacity(amount)
                            .when(self.queue_motion.tool_count > 1, |el| {
                                el.child(pill_btn(
                                    "shuffle-queue",
                                    "Shuffle",
                                    false,
                                    cx.listener(|s, _, _, cx| {
                                        fastrand::shuffle(&mut s.queue);
                                        fastrand::shuffle(&mut s.upcoming);
                                        s.sync_preload();
                                        s.show_action_notice("Queue shuffled", cx);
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
                                    s.show_action_notice("Queue cleared", cx);
                                    cx.notify();
                                }),
                            )),
                        queued > 0 && amount > 0.,
                    ))
                }),
        );

        let playing = self.state.track.is_some();
        if let Some(track) = self.state.track.clone() {
            self.queue_motion.current = Some(track);
        }
        let playing_amount = self.queue_motion.now_playing.update(playing, reduced, window);
        if let Some((current, amount)) = self.queue_motion.current.clone().zip(playing_amount) {
            let menu_track = current.clone();
            let click_menu_track = current.clone();
            let cover = self.covers.get(&current, window, cx);
            let current_artists =
                Self::artist_links("queue-current-artists", &current.credits_cow(), cx);
            let key = crate::key_hash(&current.id);
            let now_playing = div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_6()
                        .pb_2()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(palette().muted))
                        .child("Now playing"),
                )
                .child(motion::reveal(
                    ("queue-current-track", key),
                    div()
                        .id("queue-current")
                        .mx_4()
                        .mb_4()
                        .p_2()
                        .rounded_md()
                        .bg(rgb(palette().elevated))
                        .flex()
                        .items_center()
                        .gap_3()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                s.dialog =
                                    Some(Dialog::Track(menu_track.clone(), None, event.position));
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
                                        .text_color(rgb(palette().accent))
                                        .truncate()
                                        .child(current.title.clone()),
                                )
                                .child(div().text_xs().text_color(rgb(palette().muted)).child(
                                    current_artists,
                                )),
                        )
                        .child(
                            icon_btn(
                                "queue-current-more",
                                Icon::Dots,
                                15.,
                                palette().muted,
                                cx.listener(move |s, event: &ClickEvent, _, cx| {
                                    s.dialog = Some(Dialog::Track(
                                        click_menu_track.clone(),
                                        None,
                                        event.position(),
                                    ));
                                    cx.notify();
                                }),
                            )
                            .tooltip(|_, cx| {
                                cx.new(|_| settings::SidebarTooltip("More options".into()))
                                    .into()
                            }),
                        ),
                    reduced,
                ));
            body = body.child(self.queue_motion.now_playing.render(
                "queue-now-playing",
                now_playing,
                amount,
                playing,
                reduced,
            ));
        } else {
            self.queue_motion.current = None;
        }

        if !self.upcoming.is_empty() {
            let from_title = self.page_title(self.context);
            self.queue_motion.endless_label = self.shuffle == ShuffleMode::Endless;
            self.queue_motion.upcoming_label = if self.queue_motion.endless_label {
                "Endless Shuffle · Adapting to your session".to_owned()
            } else {
                format!("Next from: {from_title}")
            };
        }
        let manual = self.render_queue_section(0, compact, reduced, window, cx);
        let upcoming = self.render_queue_section(1, compact, reduced, window, cx);
        let empty = manual.is_none() && upcoming.is_none();
        body = body.children(manual).children(upcoming);

        if empty {
            body = body.child(motion::reveal(
                "queue-empty-message",
                div()
                    .px_6()
                    .py_8()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(div().text_sm().text_color(rgb(palette().muted)).child(
                        if playing_amount.is_some() {
                            "Nothing up next. Add songs from any song’s menu."
                        } else {
                            "Nothing queued yet. Play a playlist or add songs from Search."
                        },
                    ))
                    .child(self.find_music_button(cx)),
                reduced,
            ));
        }

        body.into_any_element()
    }

    fn render_queue_section(
        &mut self,
        section: usize,
        compact: bool,
        reduced: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let upcoming = section == 1;
        let source = if upcoming { &self.upcoming } else { &self.queue };
        let open = !source.is_empty();
        let offset = if upcoming { self.queue.len() } else { 0 };
        let height = px(TRACK_ROW_HEIGHT);
        let scroll = self.scroll.clone();
        let range = visible_track_rows(
            usize::MAX,
            self.track_rows_top[section].unwrap_or_default(),
            height,
            &scroll,
        );
        let mut occurrences = HashMap::new();
        let items = source.iter().map(|track| {
            let occurrence = occurrences.entry(track.id.as_str()).or_insert(0_usize);
            let key = std::hash::BuildHasher::hash_one(
                &std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(),
                (track.id.as_str(), *occurrence),
            );
            *occurrence += 1;
            (key, track.clone())
        });
        let drag = self.queue_motion.drag.as_ref().filter(|drag| drag.pointer.active);
        let section_top = self.track_rows_top[section].unwrap_or_default();
        let position = |index| drag.map_or((height * index, false), |drag| {
            drag.position(section, index, section_top)
        });
        let arrangement = drag.map(|drag| motion::RowArrangement {
            count: source.len() - usize::from(drag.source.0 == section)
                + usize::from(drag.target.0 == section),
            position: &position,
        });
        let layout = self.queue_motion.rows[section].arrange(
            items,
            &motion::RowGeometry {
                height,
                gap: px(0.),
                duration: motion::REORDER_DURATION,
            },
            Some(height * range.start..height * range.end),
            reduced,
            window,
            arrangement,
        );
        let heading = &mut self.queue_motion.headings[section];
        let amount = heading.update(open, reduced, window);
        if amount.is_none() && layout.extent() <= px(0.) {
            return None;
        }
        let heading_label = if upcoming {
            self.queue_motion.upcoming_label.clone()
        } else {
            "Next in queue".into()
        };
        let heading = amount.map(|amount| {
            heading.render(
                if upcoming { "queue-upcoming-heading" } else { "queue-manual-heading" },
                div()
                    .px_6()
                    .when(upcoming, |el| el.pt_3())
                    .pb_2()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(if upcoming && self.queue_motion.endless_label {
                        palette().accent
                    } else {
                        palette().muted
                    }))
                    .child(heading_label),
                amount,
                false,
                reduced,
            )
        });
        let rows = layout
            .render(|_, index, track| {
                self.render_track_row(offset + index, track, compact, window, cx)
            })
            .id(if upcoming { "queue-upcoming-rows" } else { "queue-manual-rows" });
        let desk = cx.entity();
        let list = div()
            .on_children_prepainted(move |bounds, window, cx| {
                if let Some(bounds) = bounds.first() {
                    let top = bounds.top() - scroll.bounds().top() - scroll.offset().y;
                    desk.update(cx, |desk, _| desk.track_rows_top[section] = Some(top));
                    if visible_track_rows(usize::MAX, top, height, &scroll) != range {
                        window.request_animation_frame();
                    }
                }
            })
            .child(rows);
        Some(div().flex().flex_col().children(heading).child(list))
    }

    fn scroll_main(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let coarse = matches!(event.delta, gpui::ScrollDelta::Lines(lines)
            if lines.x == 0. && lines.y != 0. && lines.y.fract() == 0.);
        let limit = self.scroll.max_offset().height;
        if !coarse
            || self.library.data.lyrics.reduce_motion
            || self.queue_motion.drag.is_some()
            || self.listener_view.overview_reorder.has_press()
            || self.sidebar_settings_reorder.has_press()
            || limit <= px(0.)
        {
            self.main_wheel = None;
            return;
        }

        cx.stop_propagation();
        let delta = event.delta.pixel_delta(window.line_height()).y;
        self.main_wheel =
            WheelMotion::retarget(self.main_wheel.take(), self.scroll.offset().y, limit, delta, 0.105);
        if self.main_wheel.is_some() {
            App::notify(cx, self.panes.main.entity_id());
        }
    }

    fn render_main(
        &mut self,
        compact: bool,
        side_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        profile_scope!("render_main");
        let compact = compact || window.viewport_size().width - px(side_width) < px(800.);
        if let Some(motion) = &mut self.main_wheel {
            if !self.library.data.lyrics.reduce_motion && motion.advance(&self.scroll) {
                window.request_animation_frame();
            } else {
                self.main_wheel = None;
            }
        }
        let mut content = div().flex().flex_col().pb_6().pt(px(30.));
        let content = match self.page {
            Page::Home => self.render_home(compact, side_width, window, cx),
            Page::Profile => self.render_listener(compact, side_width, window, cx).into_any_element(),
            Page::Friend(peer) => self.render_friend_profile(peer, side_width, window, cx).into_any_element(),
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
                let mut download_empty_reveal = None;
                if let Some(hero) = self.render_hero(compact, window, cx) {
                    content = content.child(hero);
                } else {
                    content = content.child(self.page_heading(self.page_title(page)));
                }
                if page == Page::Downloads {
                    let reduced = self.library.data.lyrics.reduce_motion;
                    content = content.child(self.render_download_status(window));
                    self.download_motion.arrivals.retain(|_, start| {
                        !reduced
                            && start.get_or_insert_with(Instant::now).elapsed()
                                < motion::SECTION_DURATION
                    });
                    download_empty_reveal = motion::active_reveal(
                        &mut self.download_motion.empty_changed,
                        motion::SECTION_DURATION,
                        reduced,
                    );
                }
                let count = self.list(page).len();
                if count == 0 && (page != Page::Downloads || self.pending_downloads.is_empty()) {
                    let empty_msg = match page {
                        Page::Liked => "Songs you like will appear here.",
                        Page::Playlist(_) => "Search for songs and add them to this playlist.",
                        Page::Recent => {
                            "Your listening history will appear here after you play a song."
                        }
                        Page::TransitionMix => "Like or play at least two different songs to build this mix.",
                        Page::Downloads => {
                            "Open the ⋯ menu beside a song and choose Download to listen offline."
                        }
                        _ => "No songs here yet.",
                    };
                    content = content.child(motion::reveal_at(
                        download_empty_reveal,
                        div()
                            .mx_6()
                            .p_6()
                            .rounded(px(11.))
                            .border_1()
                            .border_color(rgb(palette().border))
                            .bg(rgb(palette().elevated))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(div().text_color(rgb(palette().muted)).child(empty_msg))
                            .when(matches!(page, Page::Liked | Page::Playlist(_)), |el| {
                                el.child(self.find_music_button(cx))
                            }),
                    ));
                } else if count > 0 {
                    let table = div()
                        .child(motion::reveal_at(
                            download_empty_reveal,
                            self.render_table_header(compact),
                        ))
                        .child(self.render_collection_rows(0..count, compact, None, window, cx));
                    content = content.child(table);
                }
                content.into_any_element()
            }
        };

        let scroll = div()
            .id("main-scroll")
            .track_scroll(&self.scroll)
            .size_full()
            .min_w_0()
            .min_h_0()
            .when(self.page != Page::Home, |el| el.bg(rgb(palette().panel)))
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    // This listener bubbles before the enclosing native scroll container.
                    .on_scroll_wheel(cx.listener(Self::scroll_main))
                    .capture_any_mouse_down(cx.listener(|s, _, _, _| {
                        s.main_wheel = None;
                    }))
                    .child(self.navigation_motion.render(
                        content,
                        self.library.data.lyrics.reduce_motion,
                    )),
            );
        if self.page == Page::Profile {
            let preview = self.render_genre_preview(window, cx);
            div()
                .relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .flex()
                .child(scroll)
                .when_some(preview, |el, preview| el.child(preview))
                .into_any_element()
        } else {
            scroll.into_any_element()
        }
    }

    fn render_collection_rows(
        &mut self,
        indices: Range<usize>,
        compact: bool,
        reveal: Option<Instant>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        profile_scope!("render_collection_rows");
        let page = self.page;
        let count = indices.len();
        let height = px(if page == Page::Search { 60. } else { TRACK_ROW_HEIGHT });
        let (mut rows, range) = if count > 32 {
            self.windowed_rows(count, height, px(0.), 0, cx)
        } else {
            (div().flex().flex_col(), 0..count)
        };
        let remaining = count - range.end;
        let mut sequence = motion::SectionSequence::new(reveal);
        let animate_downloads = page == Page::Downloads && !self.library.data.lyrics.reduce_motion;
        for offset in range {
            let index = indices.start + offset;
            let track = self
                .track_at(page, index)
                .expect("index inside track section")
                .clone();
            let position_key =
                animate_downloads.then(|| ("download-row-order", crate::key_hash(&track.id)));
            let arrival = if animate_downloads {
                self.download_motion
                    .arrivals
                    .get(&track.id)
                    .copied()
                    .flatten()
            } else {
                None
            };
            let row = self.render_track_row(index, track, compact, window, cx);
            let row = if let Some(arrival) = arrival {
                window.request_animation_frame();
                let t = (arrival.elapsed().as_secs_f32() / motion::SECTION_DURATION.as_secs_f32())
                    .min(1.);
                motion::panel_fade(row, motion::ease_out(t))
            } else {
                row
            };
            if let Some(position_key) = position_key {
                let position = offset as f32;
                rows = rows.child(motion::animate_value(
                    position_key,
                    position,
                    false,
                    move |shown| {
                        div()
                            .relative()
                            .top(height * (shown - position))
                            .child(row)
                            .into_any_element()
                    },
                ));
            } else {
                rows = rows.child(sequence.next(row));
            }
        }
        if remaining > 0 {
            rows = rows.child(div().h(height * remaining).flex_shrink_0());
        }
        rows
    }

    fn windowed_rows(
        &self,
        count: usize,
        stride: Pixels,
        gap: Pixels,
        section: usize,
        cx: &Context<Self>,
    ) -> (Div, Range<usize>) {
        let scroll = self.scroll.clone();
        let top = self.track_rows_top[section].unwrap_or_default();
        let range = visible_track_rows(count, top, stride, &scroll);
        let rendered = range.clone();
        let desk = cx.entity();
        let leading = (stride * range.start).min(stride * count - gap);
        let rows = div()
            .flex()
            .flex_col()
            .on_children_prepainted(move |bounds, window, cx| {
                let top = bounds[0].top() - scroll.bounds().top() - scroll.offset().y;
                desk.update(cx, |desk, _| desk.track_rows_top[section] = Some(top));
                if visible_track_rows(count, top, stride, &scroll) != rendered {
                    window.request_animation_frame();
                }
            })
            .child(div().h(leading).flex_shrink_0());
        (rows, range)
    }

    fn page_heading(&self, title: impl Into<SharedString>) -> Div {
        div()
            .mx_6()
            .mb_4()
            .text_size(px(32.))
            .line_height(px(40.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(palette().heading))
            .child(title.into())
    }

    fn find_music_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        keyboard_control(pill_btn(
            "find-music",
            "Find music",
            false,
            cx.listener(|s, _, window, cx| {
                s.open_search(window);
                s.search_input.select_all();
                cx.notify();
            }),
        ))
        .flex_shrink_0()
    }

    fn device_seek_width(&self, window: &Window) -> f32 {
        self.seek_bar.get().map_or(640., |bounds| f32::from(bounds.size.width))
            * window.scale_factor()
    }

    fn transport_redraw_delay(&self, smooth_width: Option<f32>) -> Duration {
        let elapsed = self.elapsed();
        let duration = self.state.duration;
        let mut delay = if elapsed.is_finite() { 1. - elapsed.rem_euclid(1.) } else { 1. };
        if self.library.data.playback.show_remaining && duration > elapsed {
            delay = delay.min((duration - elapsed).rem_euclid(1.));
        }
        if let Some(width) = smooth_width {
            if self.drag_seek.is_none() && elapsed < duration {
                delay = delay.min(duration * f64::from(PROGRESS_PIXEL_STEP) / f64::from(width));
            }
            Duration::from_secs_f64(delay.clamp(0.016, 1.))
        } else {
            Duration::from_secs_f64(delay.clamp(0.12, 1.))
        }
    }

    fn schedule_playback_tick(
        pending: &mut Option<(Instant, Task<()>)>,
        delay: Duration,
        target: fn(&mut Self) -> (&mut Option<(Instant, Task<()>)>, gpui::EntityId),
        cx: &mut Context<Self>,
    ) {
        let deadline = Instant::now() + delay;
        if pending.as_ref().is_some_and(|(at, _)| *at <= deadline + Duration::from_millis(10)) {
            return;
        }
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            let _ = weak.update(cx, |desk, cx| {
                let (pending, entity) = target(desk);
                pending.take();
                App::notify(cx, entity);
            });
        });
        *pending = Some((deadline, task));
    }

    fn render_player_bar(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        profile_scope!("render_player_bar");
        let track = self
            .state
            .track
            .clone()
            .or_else(|| self.library.data.recent.first().cloned());
        let cover = track.as_ref().and_then(|t| self.covers.get(t, window, cx));
        let track_motion_key = track.as_ref().map_or(0, |track| crate::key_hash(&track.id));
        let reduced = self.library.data.lyrics.reduce_motion;
        let liked = track.as_ref().is_some_and(|t| self.is_liked(&t.id));
        let show_status =
            self.state.track.is_some() && !self.state.playing && self.state.status != "Paused";
        let title = track
            .as_ref()
            .map_or_else(|| "Nothing playing".into(), |track| track.title.clone());
        let subtitle = match track
            .as_ref()
            .filter(|track| !show_status && !track.artist.is_empty())
        {
            Some(track) => motion::reveal(
                ("transport-artist", track_motion_key),
                Self::artist_links("bar-artists", &track.credits_cow(), cx),
                reduced,
            ),
            None => motion::reveal(
                ("transport-status", crate::key_hash(&self.state.status)),
                div().truncate().child(self.state.status.clone()),
                reduced,
            ),
        };

        let bar_cover = cover_tile(cover, 48., 8.)
            .id("bar-cover")
            .border_1()
            .border_color(rgba(0xffffff18))
            .shadow_md()
            .when(self.state.track.is_some(), |el| {
                keyboard_control(el)
                    .border_color(rgba(0xffffff18))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.88).border_color(rgba(accent_rgba(0x55))))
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
                        s.dialog = Some(Dialog::Track(menu_track.clone(), None, event.position));
                        cx.notify();
                    }),
                )
            })
            .child(motion::reveal(
                ("transport-artwork", track_motion_key),
                bar_cover,
                reduced,
            ))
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
                    .child(motion::reveal(
                        ("transport-track-title", track_motion_key),
                        div()
                            .w_full()
                            .text_size(text_px(14.5))
                            .line_height(text_px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette().text))
                            .truncate()
                            .child(title),
                        reduced,
                    ))
                    .child(
                        div()
                            .w_full()
                            .text_size(text_px(12.5))
                            .line_height(text_px(17.))
                            .text_color(rgb(palette().muted))
                            .child(subtitle),
                    ),
            )
            .when_some(track.clone().filter(|_| compact), |el, track| {
                el.child(
                    bar_icon_btn(
                        "bar-track-more",
                        Icon::Dots,
                        16.,
                        30.,
                        palette().muted,
                        false,
                        cx.listener(move |s, event: &ClickEvent, _, cx| {
                            s.close_search();
                            s.dialog = Some(Dialog::Track(track.clone(), None, event.position()));
                            cx.notify();
                        }),
                    )
                    .flex_shrink_0()
                    .tooltip(control_tooltip("More options")),
                )
            })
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
                                if liked { palette().accent } else { palette().muted },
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
                                palette().muted,
                                false,
                                cx.listener(move |s, event: &ClickEvent, _, cx| {
                                    s.dialog = Some(Dialog::AddTo(t_add.clone(), event.position()));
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
        let target_progress = if duration > 0. {
            (shown_pos / duration).clamp(0., 1.) as f32
        } else {
            0.
        };
        let now = Instant::now();
        let track_key = track.as_ref().map_or("", |t| t.id.as_str());
        let device_width = self.device_seek_width(window).max(1.);
        let motion = self.drag_seek.is_none() && !self.library.data.lyrics.reduce_motion;
        if self.progress_display.as_ref().is_none_or(|previous| previous.track != track_key) {
            self.progress_display = Some(ProgressDisplay {
                track: track_key.to_owned(),
                fraction: target_progress,
                target: target_progress,
                updated: now,
            });
        }
        let previous = self.progress_display.as_mut().unwrap();
        let dt = now.duration_since(previous.updated);
        let tolerance = PROGRESS_PIXEL_STEP / device_width;
        let advance = target_progress - previous.target;
        let clock_advance = if self.state.playing && duration > 0. {
            (dt.as_secs_f64() / duration) as f32
        } else {
            0.
        };
        // Continue easing large clock corrections even if playback pauses during a seek.
        let correcting = motion
            && ((previous.fraction - previous.target).abs() > tolerance
                || (advance.abs() > tolerance && (advance - clock_advance).abs() > tolerance));
        let delta = target_progress - previous.fraction;
        let progress = if correcting && delta.abs() > tolerance {
            let blend = 1. - (-dt.as_secs_f32().min(0.1) * 18.).exp();
            previous.fraction + delta * blend
        } else {
            target_progress
        };
        previous.fraction = progress;
        previous.target = target_progress;
        previous.updated = now;
        if correcting && progress != target_progress {
            self.transport_tick.take();
            window.request_animation_frame();
        } else if self.state.playing && !window.is_minimized() {
            let smooth = (!self.benchmark || self.benchmark_foreground) && window.is_window_active();
            let delay = self.transport_redraw_delay(smooth.then_some(device_width));
            Self::schedule_playback_tick(&mut self.transport_tick, delay, |desk| {
                (&mut desk.transport_tick, desk.panes.transport.entity_id())
            }, cx);
        } else {
            self.transport_tick.take();
        }

        let session_locked = self.social.playback_locked();
        let play_label = if self.state.can_pause() {
            "Pause (Space)"
        } else if self.state.track.is_none() && self.size_of(Page::Queue) > 0 {
            "Play queue (Space)"
        } else {
            "Play (Space)"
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
                        palette().accent
                    } else {
                        palette().muted
                    },
                    self.shuffle.is_active(),
                    cx.listener(|s, _, _, cx| {
                        s.toggle_shuffle();
                        cx.notify();
                    }),
                ),
                self.shuffle,
            ))
            .when(!session_locked, |el| {
                el.child(
                    bar_icon_btn(
                        "ctl-prev",
                        Icon::Prev,
                        18.,
                        32.,
                        palette().text,
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.previous();
                            cx.notify();
                        }),
                    )
                    .tooltip(|_, cx| {
                        cx.new(|_| settings::SidebarTooltip("Previous (Ctrl+←)".into()))
                            .into()
                    }),
                )
            })
            .when(!session_locked, |el| {
                el.child(
                    keyboard_control(div().id("ctl-play"))
                        .size(even_px(36.))
                        .mx(px(2.))
                        .rounded_full()
                        .bg(linear_gradient(
                            135.,
                            linear_color_stop(rgb(palette().accent_hover), 0.),
                            linear_color_stop(rgb(palette().accent), 1.),
                        ))
                        .shadow_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(palette().accent_hover)))
                        .active(|s| s.bg(rgb(palette().accent)).shadow_sm())
                        .focus_visible(|s| s.border_color(rgb(palette().on_accent)))
                        .tooltip(move |_, cx| {
                            cx.new(|_| settings::SidebarTooltip(play_label.into()))
                                .into()
                        })
                        .child(playback_glyph(
                            self.state.can_pause(),
                            18.,
                            rgb(palette().on_accent).into(),
                        ))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.toggle();
                            cx.notify();
                        })),
                )
            })
            .when(!session_locked, |el| {
                el.child(
                    bar_icon_btn(
                        "ctl-next",
                        Icon::Next,
                        18.,
                        32.,
                        palette().text,
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.next(false);
                            cx.notify();
                        }),
                    )
                    .tooltip(|_, cx| {
                        cx.new(|_| settings::SidebarTooltip("Next (Ctrl+→)".into()))
                            .into()
                    }),
                )
            })
            .when(session_locked, |el| {
                el.child(
                    keyboard_control(div().id("ctl-session"))
                        .h(px(36.))
                        .px(px(10.))
                        .rounded(px(7.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .whitespace_nowrap()
                        .text_size(text_px(12.))
                        .text_color(rgb(palette().accent))
                        .hover(|el| el.bg(rgb(palette().hover)))
                        .cursor_pointer()
                        .child(draw_icon(Icon::Radio, 14., rgb(palette().accent).into()))
                        .child("Session playback")
                        .tooltip(control_tooltip(
                            "The DJ controls playback. Open the session.",
                        ))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.open_listening_room();
                            cx.notify();
                        })),
                )
            })
            .child(
                bar_icon_btn(
                    "ctl-repeat",
                    Icon::Repeat,
                    17.,
                    32.,
                    if self.repeat != crate::library::Repeat::Off {
                        palette().accent
                    } else {
                        palette().muted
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
                            .bg(rgb(palette().accent))
                            .text_size(px(8.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(palette().shell))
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
        let seek_hover = self.seek_hover_motion.clone();
        let seek_enabled = self.state.track.is_some()
            && duration > 0.
            && !session_locked
            && !self.social.waiting_for_song();
        let seek_focused = seek_enabled
            && window.keyboard_focus_visible()
            && self.seek_focus.is_focused(window);
        let preview_ratio = seek_enabled
            .then(|| {
                self.drag_seek
                    .map(|target| target / duration)
                    .or(self.seek_preview)
            })
            .flatten()
            .filter(|_| self.dialog.is_none());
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
                    .relative()
                    .w_full()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .when(seek_enabled, |el| {
                        el.track_focus(&self.seek_focus)
                            .cursor_pointer()
                            .on_key_down(cx.listener(
                                |s, event: &gpui::KeyDownEvent, window, cx| {
                                    if let Some(target) = slider_key(
                                        &event.keystroke,
                                        s.elapsed(),
                                        s.state.duration,
                                        5.,
                                    ) {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                        s.seek_to(target);
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_mouse_move(cx.listener(|s, e: &gpui::MouseMoveEvent, _, cx| {
                                if s.drag.is_none()
                                    && let Some(bounds) = s.seek_bar.get()
                                {
                                    let ratio = ratio_for_x(bounds, e.position.x);
                                    if s.seek_preview.is_none_or(|previous| {
                                        ((ratio - previous).abs()
                                            * f64::from(f32::from(bounds.size.width)))
                                            >= 1.
                                    }) {
                                        s.seek_preview = Some(ratio);
                                        App::notify(cx, s.panes.transport.entity_id());
                                    }
                                }
                            }))
                            .on_hover(cx.listener(|s, hovered: &bool, _, cx| {
                                if !hovered && s.seek_preview.take().is_some() {
                                    App::notify(cx, s.panes.transport.entity_id());
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                                    if s.state.track.is_some()
                                        && s.state.duration > 0.
                                        && let Some(b) = s.seek_bar.get()
                                    {
                                        let target =
                                            ratio_for_x(b, e.position.x) * s.state.duration;
                                        s.drag = Some(Drag::Seek);
                                        s.drag_seek = Some(target);
                                        cx.notify();
                                    }
                                }),
                            )
                    })
                    .child(
                        gpui::canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                let hovered = seek_enabled
                                    && (seeking || bounds.contains(&window.mouse_position()));
                                let target = f32::from(hovered || seek_focused);
                                let hover = seek_hover.borrow_mut().update(
                                    target,
                                    0.12,
                                    !window.interactive_style_animations_enabled(),
                                );
                                if hover != target {
                                    window.request_animation_frame();
                                }
                                let bar_h = px(4. + hover);
                                let track_y = bounds.center().y - bar_h * 0.5;
                                let track_bounds = Bounds::new(
                                    point(bounds.origin.x, track_y),
                                    gpui::size(bounds.size.width, bar_h),
                                );
                                let track_r = bar_h * 0.5;
                                window.paint_quad(gpui::quad(
                                    track_bounds,
                                    gpui::Corners::all(track_r),
                                    rgba(0xffffff22),
                                    gpui::Edges::all(gpui::px(0.)),
                                    gpui::transparent_black(),
                                    gpui::BorderStyle::default(),
                                ));
                                let fill_w = (bounds.size.width * progress).max(gpui::px(0.));
                                if fill_w > gpui::px(0.25) {
                                    let fill_bounds = Bounds::new(
                                        track_bounds.origin,
                                        gpui::size(fill_w, bar_h),
                                    );
                                    window.paint_quad(gpui::quad(
                                        fill_bounds,
                                        gpui::Corners::all(track_r),
                                        rgb(mix_color(
                                            palette().accent,
                                            palette().accent_hover,
                                            hover,
                                        )),
                                        gpui::Edges::all(gpui::px(0.)),
                                        gpui::transparent_black(),
                                        gpui::BorderStyle::default(),
                                    ));
                                }
                                if let Some(ratio) = preview_ratio.filter(|_| !seeking) {
                                    let offset = bounds.size.width * ratio as f32;
                                    if (offset - fill_w).abs() > px(5.) {
                                        window.paint_quad(gpui::quad(
                                            Bounds::new(
                                                point(
                                                    bounds.origin.x + offset - gpui::px(0.5),
                                                    track_y - px(2.),
                                                ),
                                                gpui::size(gpui::px(1.), bar_h + px(4.)),
                                            ),
                                            gpui::Corners::all(gpui::px(0.5)),
                                            Hsla::from(rgb(palette().text)).opacity(0.66),
                                            gpui::Edges::all(gpui::px(0.)),
                                            gpui::transparent_black(),
                                            gpui::BorderStyle::default(),
                                        ));
                                    }
                                }
                                if hover > 0. {
                                    let thumb_sz = px(8. + 3. * hover);
                                    let thumb_x = bounds.origin.x + fill_w - thumb_sz * 0.5;
                                    let thumb_y = bounds.center().y - thumb_sz * 0.5;
                                    window.paint_quad(gpui::quad(
                                        Bounds::new(
                                            point(thumb_x, thumb_y),
                                            gpui::size(thumb_sz, thumb_sz),
                                        ),
                                        gpui::Corners::all(thumb_sz * 0.5),
                                        Hsla::from(rgb(palette().text)).opacity(hover),
                                        gpui::Edges::all(gpui::px(1.)),
                                        Hsla::from(rgba(0x00000038)).opacity(hover),
                                        gpui::BorderStyle::default(),
                                    ));
                                }
                            },
                        )
                        .w_full()
                        .h(px(16.)),
                    )
                    .when_some(preview_ratio, |el, ratio| {
                        let width = self.seek_bar.get().map_or(px(0.), |b| b.size.width);
                        let half = px(29.);
                        let center = (width * ratio as f32).clamp(half, (width - half).max(half));
                        el.child(
                            div()
                                .absolute()
                                .top(px(-66.))
                                .left(center - half)
                                .w(half * 2.)
                                .h(px(22.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(palette().outline))
                                .bg(rgb(palette().modal))
                                .shadow_sm()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(text_px(11.5))
                                .text_color(rgb(palette().text))
                                .child(timestamp(duration * ratio)),
                        )
                    }),
            );

        let time_label = || {
            div()
                .w(px(42.))
                .flex_shrink_0()
                .text_size(text_px(11.5))
                .line_height(text_px(16.))
                .text_color(rgb(palette().dim))
        };
        let show_remaining = self.library.data.playback.show_remaining;
        let end_time = if show_remaining && duration > 0. {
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
                            .when(duration > 0., |el| {
                                keyboard_control(el)
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(rgb(palette().text)))
                                    .tooltip(control_tooltip(if show_remaining {
                                        "Show total time"
                                    } else {
                                        "Show remaining time"
                                    }))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.edit(|library| {
                                            library.playback.show_remaining =
                                                !library.playback.show_remaining;
                                            Ok(())
                                        });
                                        cx.notify();
                                    }))
                            })
                            .child(motion::reveal(
                                ("duration-mode", usize::from(show_remaining)),
                                div().child(end_time),
                                self.library.data.lyrics.reduce_motion,
                            )),
                    ),
            );

        let dragging_vol = matches!(self.drag, Some(Drag::Volume { .. }));
        let volume_focused =
            window.keyboard_focus_visible() && self.volume_focus.is_focused(window);
        let vol_entity = cx.entity();
        let volume = self.volume.clamp(0., 1.) as f32;
        let vol_ratio = self
            .volume_motion
            .get_or_insert_with(|| Tween::new(volume))
            .update(
                volume,
                0.16,
                dragging_vol || self.library.data.lyrics.reduce_motion,
            );
        if vol_ratio != volume {
            window.request_animation_frame();
        }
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
                    .track_focus(&self.volume_focus)
                    .group("vol")
                    .w_full()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(compact, |el| {
                        el.tooltip(move |_, cx| {
                            cx.new(|_| {
                                settings::SidebarTooltip(format!("Volume · {:.0}%", volume * 100.))
                            })
                            .into()
                        })
                    })
                    .on_key_down(cx.listener(|s, event: &gpui::KeyDownEvent, window, cx| {
                        if let Some(volume) = slider_key(&event.keystroke, s.volume, 1., 0.05) {
                            window.prevent_default();
                            cx.stop_propagation();
                            if volume != s.volume {
                                s.change_volume(volume);
                                s.save_playback_preferences();
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                            if let Some(b) = s.vol_bar.get() {
                                s.drag = Some(Drag::Volume {
                                    initial: s.volume,
                                    audible: s.audible_volume,
                                });
                                s.change_volume(ratio_for_x(b, e.position.x));
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .id("volume-track")
                            .w_full()
                            .h(px(if dragging_vol { 5. } else { 4. }))
                            .rounded_full()
                            .bg(rgba(0xffffff22))
                            .child(
                                div()
                                    .id("volume-fill")
                                    .relative()
                                    .h_full()
                                    .w(relative(vol_ratio))
                                    .rounded_full()
                                    .bg(rgb(palette().accent))
                                    .group_hover("vol", |s| s.bg(rgb(palette().accent_hover)))
                                    .child(
                                        div()
                                            .id("volume-thumb")
                                            .absolute()
                                            .right(px(-5.))
                                            .top(px(-2.5))
                                            .size(px(10.))
                                            .rounded_full()
                                            .bg(rgb(palette().text))
                                            .border_1()
                                            .border_color(rgba(0x00000030))
                                            .shadow_sm()
                                            .opacity(f32::from(dragging_vol || volume_focused))
                                            .group_hover("vol", |s| s.opacity(1.)),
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
                        palette().accent
                    } else {
                        palette().muted
                    },
                    self.page == Page::Lyrics,
                    cx.listener(|s, _, _, cx| {
                        s.toggle_lyrics();
                        cx.notify();
                    }),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Lyrics theater (Ctrl+Shift+L)".into()))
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
                        palette().accent
                    } else {
                        palette().muted
                    },
                    self.page == Page::Queue,
                    cx.listener(|s, _, _, cx| {
                        s.toggle_panel(Page::Queue);
                        cx.notify();
                    }),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Queue (Ctrl+Shift+Q)".into()))
                        .into()
                }),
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
                        palette().dim
                    } else {
                        palette().muted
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
                                if muted {
                                    "Unmute (Ctrl+M)"
                                } else {
                                    "Mute (Ctrl+M)"
                                }
                                .into(),
                            )
                        })
                        .into()
                    }
                }),
            )
            .when(self.social.room.is_some(), |el| {
                el.child(
                    bar_icon_btn(
                        "bar-listen-together",
                        Icon::Person,
                        17.,
                        32.,
                        palette().accent,
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.open_listening_room();
                            cx.notify();
                        }),
                    )
                    .tooltip(control_tooltip("Listen Together session")),
                )
            })
            .child(vol_bar)
            .when(!compact, |el| {
                el.child(
                    div()
                        .w(px(34.))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(text_px(11.5))
                        .text_color(rgb(if dragging_vol { palette().text } else { palette().dim }))
                        .child(format!("{:.0}%", self.volume * 100.)),
                )
            });

        div()
            .w_full()
            .h(px(78.))
            .flex_shrink_0()
            .px(px(if compact { 14. } else { 24. }))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(palette().chrome), 0.),
                linear_color_stop(rgb(palette().shell), 1.),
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

    fn render_notifications_dropdown(
        &mut self,
        interactive: bool,
        amount: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let reduced = self.library.data.lyrics.reduce_motion;
        let mut rows: Vec<_> = self
            .notifications
            .iter()
            .cloned()
            .map(NotificationRow::Activity)
            .chain(
                self.library
                    .data
                    .social
                    .shares
                    .inbox
                    .iter()
                    .filter(|share| share.song.track.playable().is_some())
                    .cloned()
                    .map(NotificationRow::Song),
            )
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.time()));
        if rows.is_empty() {
            rows.push(NotificationRow::Empty);
        }
        let active: HashSet<_> = rows.iter().map(NotificationRow::key).collect();
        let geometry = motion::RowGeometry {
            height: px(NOTIFICATION_ROW_HEIGHT),
            gap: px(NOTIFICATION_ROW_GAP),
            duration: motion::REORDER_DURATION,
        };
        let reflow = self.notification_motion.rows.update(
            rows.into_iter().map(|row| (row.key(), row)),
            &geometry,
            None,
            reduced,
            window,
        );

        let items = RefCell::new(Vec::new());
        let previous = if interactive {
            std::mem::take(&mut self.dialog_keys.items)
                .into_iter()
                .map(|item| (item.id, item.focus))
                .collect()
        } else {
            HashMap::new()
        };
        let scroll = self.dialog_keys.scroll.clone();
        let close = icon_btn(
            "close-notifications",
            Icon::Close,
            16.,
            palette().muted,
            cx.listener(|s, _, _, cx| {
                s.dialog = None;
                cx.notify();
            }),
        )
        .rounded(px(7.))
        .tooltip(control_tooltip("Close notifications"));
        let close = if interactive {
            register_dialog_key(
                &items,
                &previous,
                "close-notifications".into(),
                close,
                None,
                cx,
            )
        } else {
            close
        };
        let list = reflow.render(|key, index, row| {
            let register = |id, button, cx: &Context<Self>| {
                if interactive && active.contains(&key) {
                    let top = (geometry.height + geometry.gap) * index;
                    register_dialog_key(
                        &items,
                        &previous,
                        id,
                        button,
                        Some(DialogScroll::Row(scroll.clone(), top, geometry.height)),
                        cx,
                    )
                } else {
                    button
                }
            };
            match row {
                NotificationRow::Empty => div()
                    .h(geometry.height)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(10.))
                    .child(notification_icon(Icon::Check, 36., true))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette().muted))
                            .child("You’re all caught up"),
                    )
                    .into_any_element(),
                NotificationRow::Activity(notice) => {
                    let (label, icon) = match notice.kind {
                        NotificationKind::Activity => ("Sona", Icon::Bell),
                        NotificationKind::Download => ("Downloads", Icon::Download),
                        NotificationKind::Playback => ("Playback", Icon::Note),
                        NotificationKind::Friends => ("Friends", Icon::Person),
                        NotificationKind::ListenTogether => ("Listen Together", Icon::Radio),
                    };
                    let dismiss_id = ElementId::from(("dismiss-notification", notice.id));
                    let focus_id = dismiss_id.clone();
                    let dismiss = icon_btn(
                        dismiss_id.clone(),
                        Icon::Close,
                        13.,
                        palette().muted,
                        cx.listener(move |s, _, window, cx| {
                            s.dialog_keys.focus_after_dismiss(&focus_id, window);
                            s.notifications.retain(|entry| entry.id != notice.id);
                            cx.notify();
                        }),
                    )
                    .rounded(px(7.))
                    .flex_shrink_0()
                    .tooltip(control_tooltip("Dismiss notification"));
                    let message = notice.message;
                    let tooltip_text = message.clone();
                    notification_card()
                        .pl(px(10.))
                        .child(notification_icon(icon, 36., false))
                        .child(
                            div()
                                .id(("notification-body", notice.id))
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| settings::SidebarTooltip(tooltip_text.clone()))
                                        .into()
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(text_px(11.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(palette().muted))
                                                .truncate()
                                                .child(label),
                                        )
                                        .child(notification_time(notice.at)),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .line_height(px(17.))
                                        .line_clamp(2)
                                        .text_color(rgb(palette().text))
                                        .child(message),
                                ),
                        )
                        .child(register(dismiss_id, dismiss, cx))
                        .into_any_element()
                }
                NotificationRow::Song(share) => {
                    self.song_notification_row(share, window, cx, &register)
                }
            }
        });
        if interactive {
            self.dialog_keys.items = items.into_inner();
        }

        context_menu_surface()
            .id("notifications-dropdown")
            .absolute()
            .top(px(42.) - px(5.) * (1. - amount))
            .right_0()
            .w(px(380.))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .occlude()
            .when(interactive, |el| el.track_focus(&self.dialog_keys.scope))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(notification_icon(Icon::Bell, 32., true))
                    .child(
                        div()
                            .flex_1()
                            .text_size(text_px(17.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(palette().heading))
                            .child("Notifications"),
                    )
                    .child(close),
            )
            .child(
                div()
                    .id("notification-list")
                    .track_scroll(&scroll)
                    .max_h(
                        px(325.)
                            .min(window.viewport_size().height - px(136.))
                            .max(geometry.height),
                    )
                    .overflow_y_scroll()
                    .child(list),
            )
    }

    fn render_playlist_editor(
        &self,
        editor: &PlaylistEditor,
        position: gpui::Point<Pixels>,
        amount: f32,
        interactive: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let row = || div().flex().items_center().gap_2();
        let input = |placeholder| {
            home::inset_surface()
                .flex_1()
                .min_w_0()
                .px_3()
                .py_2()
                .cursor_text()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, window, _| {
                        s.dialog_keys.scope.focus(window);
                    }),
                )
                .child(input_display(&self.playlist_input, true, placeholder))
        };
        let heading = |title: &'static str| {
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().heading))
                .child(title)
        };
        let summary = |name: String, detail: String| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette().text))
                        .truncate()
                        .child(name),
                )
                .child(div().text_xs().child(detail))
        };
        let (title, body) = match editor {
            PlaylistEditor::New(track) => {
                let form = row().child(input("Playlist name")).child(pill_btn(
                    "playlist-create",
                    "Create",
                    true,
                    cx.listener(|s, _, _, cx| {
                        s.commit_playlist_name();
                        cx.notify();
                    }),
                ));
                (
                    "New playlist",
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .when_some(track.as_ref(), |el, track| {
                            el.child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .child(format!("Includes {}", track.title)),
                            )
                        })
                        .child(form),
                )
            }
            PlaylistEditor::Rename(_) => (
                "Rename playlist",
                row().child(input("Playlist name")).child(pill_btn(
                    "playlist-save-name",
                    "Save",
                    true,
                    cx.listener(|s, _, _, cx| {
                        s.commit_playlist_name();
                        cx.notify();
                    }),
                )),
            ),
            PlaylistEditor::Import(PlaylistImport::Link) => (
                "Import playlist",
                row()
                    .child(input("Spotify or YouTube Music playlist link"))
                    .child(pill_btn(
                        "playlist-paste",
                        "Paste",
                        false,
                        cx.listener(|s, _, window, cx| {
                            s.focus.focus(window);
                            s.paste_playlist_link(cx);
                            cx.notify();
                        }),
                    ))
                    .child(pill_btn(
                        "playlist-start-import",
                        "Import",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.start_playlist_import(cx);
                            cx.notify();
                        }),
                    )),
            ),
            PlaylistEditor::Import(PlaylistImport::Loading {
                source,
                progress,
                started,
                ..
            }) => {
                use crate::playlist_import::Progress;
                let (status, count, fraction) = match *progress {
                    Progress::Fetching(entries) => (
                        format!("Loading from {source}…"),
                        (entries > 0).then(|| format!("{entries} entries loaded")),
                        None,
                    ),
                    Progress::Matching {
                        checked,
                        matched,
                        total,
                    } => (
                        "Matching tracks in Sona…".into(),
                        Some(format!("{checked}/{total} checked · {matched} matched")),
                        Some(checked as f32 / total.max(1) as f32),
                    ),
                };
                let (left, width) = if let Some(fraction) = fraction {
                    (0., fraction.clamp(0., 1.))
                } else if self.library.data.lyrics.reduce_motion {
                    (0.38, 0.24)
                } else {
                    window.request_animation_frame();
                    let phase = started.elapsed().as_secs_f32() * std::f32::consts::TAU / 1.6;
                    (0.38 * (1. - phase.cos()), 0.24)
                };
                (
                    "Import playlist",
                    row()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    row()
                                        .justify_between()
                                        .child(div().truncate().child(status))
                                        .children(count.map(|count| {
                                            div().text_xs().whitespace_nowrap().child(count)
                                        })),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .h(px(5.))
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(rgb(palette().active))
                                        .child(motion::animate_values(
                                            "playlist-import-progress",
                                            [left, width],
                                            motion::VALUE_DURATION,
                                            fraction.is_none(),
                                            |[left, width]| {
                                                div()
                                                    .id("playlist-import-fill")
                                                    .absolute()
                                                    .left(relative(left))
                                                    .top_0()
                                                    .h_full()
                                                    .w(relative(width))
                                                    .rounded_full()
                                                    .bg(rgb(palette().accent))
                                                    .into_any_element()
                                            },
                                        )),
                                ),
                        )
                        .child(pill_btn(
                            "playlist-cancel-import",
                            "Cancel",
                            false,
                            cx.listener(|s, _, _, cx| {
                                s.close_playlist_editor();
                                cx.notify();
                            }),
                        )),
                )
            }
            PlaylistEditor::Import(PlaylistImport::Review(playlist)) => {
                let mut detail = format!("{} ready to import", song_count(playlist.tracks.len()));
                if playlist.skipped > 0 {
                    detail.push_str(&format!(" · {} skipped", playlist.skipped));
                }
                (
                    "Review import",
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            row()
                                .child(summary(playlist.name.clone(), detail))
                                .child(pill_btn(
                                    "playlist-save-import",
                                    "Save playlist",
                                    true,
                                    cx.listener(|s, _, _, cx| {
                                        s.commit_playlist_import();
                                        cx.notify();
                                    }),
                                )),
                        )
                        .when(playlist.spotify_preview_limit_reached, |el| {
                            el.child(
                                div().text_xs().child(
                                    "Spotify’s public preview covers the first 100 entries.",
                                ),
                            )
                        }),
                )
            }
            PlaylistEditor::Saved(id) => {
                let id = *id;
                let playlist = self.library.data.playlists.iter().find(|p| p.id == id)?;
                (
                    "Saved to Playlists",
                    row()
                        .child(
                            div()
                                .size(px(28.))
                                .flex_shrink_0()
                                .rounded(px(7.))
                                .bg(rgba(accent_rgba(0x20)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(draw_icon(Icon::Check, 15., rgb(palette().accent).into())),
                        )
                        .child(summary(
                            playlist.name.clone(),
                            song_count(playlist.tracks.len()),
                        ))
                        .child(pill_btn(
                            "playlist-open-saved",
                            "Open playlist",
                            false,
                            cx.listener(move |s, _, _, cx| {
                                s.navigate(Page::Playlist(id));
                                cx.notify();
                            }),
                        )),
                )
            }
        };
        let modes = if matches!(
            editor,
            PlaylistEditor::New(None) | PlaylistEditor::Import(PlaylistImport::Link)
        ) {
            let tabs = home::inset_surface()
                .flex()
                .gap(px(3.))
                .p(px(3.))
                .child(home::section_tab(
                    "playlist-mode-new",
                    "New playlist",
                    matches!(editor, PlaylistEditor::New(_)),
                    cx.listener(move |s, _, _, cx| {
                        if !matches!(
                            s.dialog,
                            Some(Dialog::PlaylistEditor(PlaylistEditor::New(_), _))
                        ) {
                            s.open_playlist_editor(PlaylistEditor::New(None), position);
                            cx.notify();
                        }
                    }),
                ))
                .child(home::section_tab(
                    "playlist-mode-import",
                    "Import",
                    matches!(editor, PlaylistEditor::Import(_)),
                    cx.listener(move |s, _, _, cx| {
                        if !matches!(
                            s.dialog,
                            Some(Dialog::PlaylistEditor(PlaylistEditor::Import(_), _))
                        ) {
                            s.open_playlist_editor(
                                PlaylistEditor::Import(PlaylistImport::Link),
                                position,
                            );
                            cx.notify();
                        }
                    }),
                ));
            motion::tab_rail(
                tabs,
                "playlist-mode-marker",
                usize::from(matches!(editor, PlaylistEditor::Import(_))),
                rgb(palette().accent).into(),
            )
        } else {
            heading(title)
        };
        let close_on_outside = !matches!(
            editor,
            PlaylistEditor::Import(PlaylistImport::Loading { .. } | PlaylistImport::Review(_))
        );
        let card = home::surface()
            .when(interactive, |el| el.track_focus(&self.dialog_keys.scope))
            .id("playlist-popover")
            .w(px(490.))
            .max_w(window.viewport_size().width - px(24.))
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .shadow_2xl()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(close_on_outside, |el| {
                el.on_mouse_down_out(cx.listener(|s, _, _, cx| {
                    s.close_playlist_editor();
                    cx.notify();
                }))
            })
            .child(row().justify_between().child(modes).child(icon_btn(
                "close-playlist-editor",
                Icon::Close,
                15.,
                palette().muted,
                cx.listener(|s, _, _, cx| {
                    s.close_playlist_editor();
                    cx.notify();
                }),
            )))
            .child(motion::reveal(
                (
                    "playlist-editor-step",
                    match editor {
                        PlaylistEditor::New(_) => 0u64,
                        PlaylistEditor::Rename(_) => 1,
                        PlaylistEditor::Import(PlaylistImport::Link) => 2,
                        PlaylistEditor::Import(PlaylistImport::Loading { .. }) => 3,
                        PlaylistEditor::Import(PlaylistImport::Review(_)) => 4,
                        PlaylistEditor::Saved(_) => 5,
                    },
                ),
                body.text_sm().text_color(rgb(palette().muted)),
                self.library.data.lyrics.reduce_motion,
            ))
            .when(!self.feedback.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xff7a7a))
                        .child(self.feedback.clone()),
                )
            });
        let below = position.y + px(190.) < window.viewport_size().height;
        let direction = if below { 1. } else { -1. };
        Some(
            deferred(
                anchored()
                    .anchor(if below {
                        gpui::Corner::TopLeft
                    } else {
                        gpui::Corner::BottomLeft
                    })
                    .position(position + point(px(8.), px(12. * direction)))
                    .snap_to_window_with_margin(gpui::Edges::all(px(10.)))
                    .child(motion::pointer_events(
                        motion::panel_fade(card, amount),
                        interactive,
                    )),
            )
            .into_any_element(),
        )
    }

    fn sync_dialog_focus(&mut self, window: &mut Window, cx: &App) {
        let keys = &mut self.dialog_keys;
        if self.dialog.as_ref().is_some_and(|dialog| {
            !matches!(dialog, Dialog::ProfileBannerCrop(_))
        }) {
            if keys.origin.is_none() {
                keys.origin = Some((self.page, window.focused(cx)));
                keys.scope.focus(window);
            }
        } else if let Some((page, origin)) = keys.origin.take() {
            keys.items.clear();
            keys.scroll = ScrollHandle::new();
            if !self.editing_search && keys.scope.contains_focused(window, cx) {
                origin
                    .filter(|_| self.page == page && self.dialog.is_none())
                    .unwrap_or_else(|| self.focus.clone())
                    .focus(window);
            }
        }
    }

    fn update_dialog_motion(&mut self, window: &mut Window) {
        let reduced = self.library.data.lyrics.reduce_motion;
        if let Some(dialog) = self.dialog.as_ref() {
            let mut presentation = dialog.clone();
            if let Dialog::PlaylistEditor(
                PlaylistEditor::Import(PlaylistImport::Loading { request, .. }),
                _,
            ) = &mut presentation
            {
                // A closing popover can keep painting without keeping the import alive.
                *request = None;
            }
            let motion = self.dialog_motion.get_or_insert_with(|| DialogMotion {
                dialog: presentation.clone(),
                page: self.page,
                reveal: Reveal::default(),
                amount: None,
            });
            if motion.page != self.page
                || std::mem::discriminant(&motion.dialog) != std::mem::discriminant(dialog)
                || dialog_anchor(&motion.dialog) != dialog_anchor(dialog)
            {
                motion.reveal = Reveal::default();
                if self
                    .dialog_keys
                    .items
                    .iter()
                    .any(|item| item.focus.is_focused(window))
                {
                    self.dialog_keys.scope.focus(window);
                }
                self.dialog_keys.items.clear();
                self.dialog_keys.scroll = ScrollHandle::new();
            }
            motion.dialog = presentation;
            motion.page = self.page;
        }
        if let Some(motion) = self.dialog_motion.as_mut() {
            if motion.page != self.page {
                self.dialog_motion = None;
                return;
            }
            let open = self.dialog.is_some();
            let previous = motion.amount;
            motion.amount = motion.reveal.update(open, reduced, window);
            if matches!(motion.dialog, Dialog::Notifications)
                && (motion.amount != previous || motion.amount.is_some_and(|amount| amount < 1.))
            {
                let titlebar = self.panes.titlebar.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(titlebar));
            }
            if motion.amount.is_none() {
                self.dialog_motion = None;
            }
        }
    }

    fn render_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        profile_scope!("render_dialog");
        let presentation = self.dialog_motion.as_ref()?;
        let amount = presentation.amount?;
        let dialog = presentation.dialog.clone();
        if matches!(dialog, Dialog::Notifications) {
            return None;
        }
        let interactive = self.dialog.is_some();
        let received_track = match &dialog {
            Dialog::ReceivedSong(share) => share.song.track.playable(),
            _ => None,
        };
        let dialog_cover = match &dialog {
            Dialog::Track(t, _, _) | Dialog::SendSong(t, _) => self.covers.get(t, window, cx),
            _ => received_track.as_ref().and_then(|track| self.covers.get(track, window, cx)),
        };
        let session_dialog = matches!(dialog, Dialog::ListeningSession);
        let listening_room = session_dialog
            .then(|| self.listening_room_content(window, cx))
            .flatten();
        let items = RefCell::new(Vec::new());
        let previous_focus: HashMap<_, _> = std::mem::take(&mut self.dialog_keys.items)
            .into_iter()
            .map(|item| (item.id, item.focus))
            .collect();
        let scope = self.dialog_keys.scope.clone();
        let scroll = self.dialog_keys.scroll.clone();
        let track_scroll = matches!(dialog, Dialog::Track(..) | Dialog::Sidebar(..));
        let next_scroll_row = Cell::new(1);
        let scroll_row = || {
            track_scroll.then(|| {
                let index = next_scroll_row.get();
                next_scroll_row.set(index + 1);
                index
            })
        };
        let menu_divider = || {
            scroll_row();
            div()
                .flex_shrink_0()
                .mx(px(9.))
                .my(px(4.))
                .h(px(1.))
                .bg(rgb(palette().border))
        };
        let register_control = |id: ElementId, button: Stateful<Div>, scroll: Option<(ScrollHandle, usize)>| {
            if !interactive {
                return button;
            }
            register_dialog_key(
                &items,
                &previous_focus,
                id,
                button,
                scroll.map(|(handle, index)| DialogScroll::Item(handle, index)),
                cx,
            )
        };
        let register = |id, button, index: Option<usize>| {
            register_control(id, button, index.map(|index| (scroll.clone(), index)))
        };
        let suggestion_scroll = self.session_panel_motion.suggestion_scroll.clone();
        let register_suggestion = |id, button, index| {
            register_control(id, button, Some((suggestion_scroll.clone(), index)))
        };
        let menu_item =
            |id: &'static str,
             label: String,
             kind: Icon,
             accent: u32,
             on_click: Box<dyn Fn(&mut Self, &mut Context<Self>)>| {
                let scroll_index = scroll_row();
                let label_color = if accent == palette().accent {
                    palette().text
                } else if accent == 0xff7a7a {
                    mix_color(palette().text, accent, 0.65)
                } else {
                    accent
                };
                let icon_color = if accent == palette().text {
                    palette().muted
                } else {
                    mix_color(palette().muted, accent, 0.42)
                };
                register(
                    id.into(),
                    div()
                        .id(id)
                        .px(px(7.))
                        .h(px(38.))
                        .flex_shrink_0()
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .cursor_pointer()
                        .hover(|style| {
                            style.bg(rgb(mix_color(palette().hover, palette().accent, 0.035)))
                                .border_color(rgb(palette().border))
                        })
                        .child(
                            div()
                                .size(px(26.))
                                .rounded(px(6.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(rgb(mix_color(palette().card[0], palette().outline, 0.15)))
                                .child(draw_icon(kind, 15., rgb(icon_color).into())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(text_px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(label_color))
                                .truncate()
                                .child(label),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            on_click(s, cx);
                            cx.notify();
                        })),
                    scroll_index,
                )
            };

        let banner_menu = matches!(&dialog, Dialog::ProfileBanner(_));
        let menu_position = match &dialog {
            Dialog::Track(_, _, position)
            | Dialog::Sidebar(_, position)
            | Dialog::Friend(_, position)
            | Dialog::AddTo(_, position)
            | Dialog::ProfileAvatar(position)
            | Dialog::OverviewCardSize(_, position)
            | Dialog::ProfileBanner(position) => Some(*position),
            _ => None,
        };
        let context_menu = |id, width| {
            context_menu_surface()
                .id(id)
                .occlude()
                .w(px(width))
                .p(px(7.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        };
        let menu_header = || context_menu_header().mb(px(5.));
        let menu_heading = |title: String| {
            menu_header().child(
                div()
                    .min_w_0()
                    .text_size(text_px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().heading))
                    .truncate()
                    .child(title),
            )
        };
        let primary_menu_action = |row: Stateful<Div>| {
            row.bg(rgb(mix_color(palette().card[0], palette().active, 0.35)))
                .border_color(rgb(palette().border))
        };
        let card: AnyElement = match dialog {
            Dialog::Friend(peer, _) => {
                let contact = self
                    .library
                    .data
                    .social
                    .contacts
                    .get(&peer)
                    .filter(|contact| self.library.data.social.enabled && contact.mutual());
                let invite = self.friend_invite_action(peer);
                let invite_label = contact.and_then(|_| invite.label());
                context_menu("friend-context-menu", 240.)
                    .child(menu_heading(
                        contact
                            .map_or("Friend", crate::social::Contact::name)
                            .to_owned(),
                    ))
                    .when(
                        contact.is_some() && self.page != Page::Friend(peer),
                        |menu| {
                            menu.child(primary_menu_action(menu_item(
                                "friend-menu-view",
                                "Open profile".into(),
                                Icon::Person,
                                palette().accent,
                                Box::new(move |s, _| s.open_friend_profile(peer)),
                            )))
                        },
                    )
                    .when_some(invite_label, |menu, label| {
                        menu.child(menu_item(
                            "friend-menu-invite",
                            label.into(),
                            Icon::Radio,
                            palette().text,
                            Box::new(move |s, cx| {
                                s.dialog = None;
                                s.apply_friend_invite(peer, invite, cx);
                            }),
                        ))
                    })
                    .when(contact.is_some(), |menu| {
                        menu.child(menu_divider()).child(menu_item(
                            "friend-menu-remove",
                            "Remove friend".into(),
                            Icon::Trash,
                            0xff7a7a,
                            Box::new(move |s, cx| {
                                s.dialog = None;
                                s.remove_friend(peer, cx);
                            }),
                        ))
                    })
                    .into_any_element()
            }
            Dialog::OverviewCardSize(panel, _) => {
                use crate::library::OverviewWidth;
                let current = self.library.data.listener.overview_width(panel);
                let custom = match current {
                    OverviewWidth::Custom(percent) => Some(percent),
                    _ => None,
                };
                let choices = [
                    ("overview-size-auto", "Automatic width", Icon::Grid, OverviewWidth::Automatic),
                    ("overview-size-full", "Full width", Icon::Maximize(false), OverviewWidth::Full),
                    (
                        "overview-size-custom",
                        "Custom width",
                        Icon::Settings,
                        OverviewWidth::Custom(custom.unwrap_or(OverviewWidth::DEFAULT_CUSTOM)),
                    ),
                ];
                context_menu("overview-card-size", 218.)
                    .child(menu_heading(panel.title().into()))
                    .children(choices.map(|(id, label, icon, width)| {
                        let selected = current == width;
                        let color = if selected { palette().accent } else { palette().text };
                        menu_item(
                            id, label.into(), icon, color,
                            Box::new(move |s, _| {
                                if !matches!(width, OverviewWidth::Custom(_)) {
                                    s.dialog = None;
                                }
                                if !selected {
                                    s.set_overview_width(panel, width);
                                }
                            }),
                        )
                        .when(selected, |row| {
                            primary_menu_action(row)
                                .child(draw_icon(Icon::Check, 14., rgb(palette().muted).into()))
                        })
                    }))
                    .when_some(custom, |menu, percent| {
                        let step = |id: &'static str, label: &'static str, value: u8| {
                            let enabled = value != percent;
                            let button = div()
                                .id(id)
                                .size(px(30.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .bg(rgb(palette().pill))
                                .text_size(text_px(17.))
                                .text_color(rgb(if enabled { palette().text } else { palette().dim }))
                                .child(label);
                            if enabled {
                                register(
                                    id.into(),
                                    button
                                        .cursor_pointer()
                                        .hover(|style| style.bg(rgb(palette().hover)))
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            s.set_overview_width(panel, OverviewWidth::Custom(value));
                                            cx.notify();
                                        })),
                                    None,
                                )
                            } else {
                                button
                            }
                        };
                        menu.child(
                            div()
                                .rounded(px(8.))
                                .bg(rgb(palette().panel))
                                .border_1()
                                .border_color(rgb(palette().border))
                                .mx(px(3.))
                                .mt(px(3.))
                                .p(px(5.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(step(
                                    "overview-width-decrease", "−",
                                    percent.saturating_sub(OverviewWidth::STEP).max(OverviewWidth::MIN),
                                ))
                                .child(
                                    div()
                                        .text_size(text_px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette().text))
                                        .child(format!("{percent}%")),
                                )
                                .child(step(
                                    "overview-width-increase", "+",
                                    (percent + OverviewWidth::STEP).min(OverviewWidth::MAX),
                                )),
                        )
                    })
                    .into_any_element()
            }
            Dialog::ProfileAvatar(_) => context_menu("profile-avatar-menu", 228.)
                .child(menu_heading("Profile picture".into()))
                .child(menu_item(
                    "profile-photo-remove",
                    "Remove picture".into(),
                    Icon::Trash,
                    0xff7a7a,
                    Box::new(|s, _| {
                        s.remove_listener_avatar();
                        s.dialog = None;
                    }),
                ))
                .into_any_element(),
            Dialog::ProfileBanner(_) => {
                use crate::library::ListenerBanner;
                let listener = &self.library.data.listener;
                let selected = listener.active_banner();
                let has_collage = !listener.banner_collage.is_empty();
                let style_item = |id, label: &'static str, icon, style| {
                    let active = selected == style;
                    menu_item(
                        id,
                        label.into(),
                        if active { Icon::Check } else { icon },
                        if active { palette().accent } else { palette().text },
                        Box::new(move |s, cx| {
                            s.dialog = None;
                            if active {
                                return;
                            }
                            if style == ListenerBanner::Collage && !has_collage {
                                s.create_listener_collage(cx);
                            } else {
                                s.select_listener_banner(style);
                            }
                        }),
                    )
                };
                context_menu("profile-banner-menu", 270.)
                    .child(menu_heading("Profile banner".into()))
                    .child(style_item(
                        "profile-use-collage",
                        "Listening amalgamation",
                        Icon::Grid,
                        ListenerBanner::Collage,
                    ))
                    .child(style_item(
                        "profile-default-banner",
                        "Default background",
                        Icon::Back,
                        ListenerBanner::Default,
                    ))
                    .when(!listener.banner.is_empty(), |el| {
                        el.child(style_item(
                            "profile-use-upload",
                            "Uploaded image",
                            Icon::Note,
                            ListenerBanner::Uploaded,
                        ))
                    })
                    .child(menu_divider())
                    .child(menu_item(
                        "profile-change-banner",
                        "Upload image or GIF…".into(),
                        Icon::Edit,
                        palette().text,
                        Box::new(|s, cx| {
                            s.dialog = None;
                            s.choose_listener_image(listener::ProfileImage::Banner, cx);
                        }),
                    ))
                    .when(selected == ListenerBanner::Uploaded, |el| {
                        el.child(menu_item(
                            "profile-reposition-banner",
                            "Reposition image…".into(),
                            Icon::Grid,
                            palette().text,
                            Box::new(|s, _| s.reposition_listener_banner()),
                        ))
                    })
                    .when(has_collage, |el| {
                        el.child(menu_item(
                            "profile-create-collage",
                            "Refresh amalgamation".into(),
                            Icon::Repeat,
                            palette().text,
                            Box::new(|s, cx| {
                                s.dialog = None;
                                s.create_listener_collage(cx);
                            }),
                        ))
                    })
                    .when(!has_collage, |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_xs()
                                .text_color(rgb(palette().muted))
                                .child("The amalgamation uses at least two different covers from your listening history."),
                        )
                    })
                    .into_any_element()
            }
            Dialog::ProfileBannerCrop(crop) => self.render_banner_crop(crop, window, cx),
            Dialog::SendSong(track, draft) => {
                self.render_song_composer(
                    &track, dialog_cover, &draft.borrow(),
                    |id| previous_focus.get(&ElementId::from(id)).is_some_and(|focus| focus.is_focused(window)),
                    window, cx, &register_control,
                ).into_any_element()
            }
            Dialog::ReceivedSong(share) => {
                self.render_received_song(&share, received_track?, dialog_cover, window, cx, &register).into_any_element()
            }
            Dialog::Track(t, source, position) => {
                let cover = dialog_cover;
                let liked = self.is_liked(&t.id);
                let source = source.filter(|&(page, index)| {
                    self.track_at(page, index)
                        .is_some_and(|track| track.id == t.id)
                });
                let queued = source.is_some_and(|(page, _)| page == Page::Queue);
                let current = !queued && self.is_current_track(&t.id);
                let playing = current && self.state.can_pause();
                let release = self.album_for_track(&t);
                let album_artist = t.artist.clone();
                let song_link = format!("https://music.youtube.com/watch?v={}", t.id);
                let downloaded = self.downloads.path(&t.id).is_some();
                let downloading = self.pending_downloads.iter().any(|track| track.id == t.id);
                let suggestion = crate::social::SharedTrack::new(&t);
                let share_track = t.clone();
                let download_track = t.clone();
                let header_artists =
                    Self::artist_links("track-menu-artists", &t.credits_cow(), cx);
                let (t1, t2, t3, t4, t5) = (t.clone(), t.clone(), t.clone(), t.clone(), t.clone());
                let mut list = div()
                    .id("track-menu-items")
                    .max_h((window.viewport_size().height - px(42.)).max(px(80.)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .track_scroll(&scroll)
                    .overflow_y_scroll()
                    .child(
                        menu_header()
                            .child(cover_tile(cover, 46., 6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(text_px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(palette().heading))
                                            .truncate()
                                            .child(t.title.clone()),
                                    )
                                    .child(div().text_xs().text_color(rgb(palette().muted)).child(
                                        header_artists,
                                    )),
                            ),
                    )
                    .when(self.room_accepts_suggestions() && suggestion.video.is_some(), |el| {
                        el.child(menu_item(
                            "dlg-suggest",
                            "Add to Suggestions".into(),
                            Icon::Plus,
                            palette().accent,
                            Box::new(move |s, cx| s.suggest_to_room(suggestion.clone(), cx)),
                        ))
                    })
                    .child(menu_item(
                        "dlg-play",
                        match (current, playing) {
                            (true, true) => "Pause",
                            (true, false) => "Resume",
                            _ => "Play now",
                        }
                        .into(),
                        if playing { Icon::Pause } else { Icon::Play },
                        palette().text,
                        Box::new(move |s, _| {
                            match source {
                                Some((Page::Search, _)) if s.page == Page::Search => {
                                    s.play_search_track(&t1.id);
                                }
                                Some((page, index)) => s.play_track_row(page, index, &t1.id),
                                None if s.is_current_track(&t1.id) => s.toggle(),
                                None => s.play(t1.clone()),
                            }
                            s.dialog = None;
                        }),
                    ))
                    .child(menu_item(
                        "dlg-next",
                        "Play next".into(),
                        Icon::Queue,
                        palette().text,
                        Box::new(move |s, cx| {
                            if let Some((Page::Queue, i)) = source {
                                let queue_len = s.queue.len();
                                if !s
                                    .track_at(Page::Queue, i)
                                    .is_some_and(|track| track.id == t2.id)
                                {
                                    s.dialog = None;
                                    return;
                                }
                                if i < queue_len {
                                    s.queue.remove(i);
                                } else {
                                    s.upcoming.remove(i - queue_len);
                                }
                            }
                            s.enqueue(t2.clone(), true, cx);
                            s.dialog = None;
                        }),
                    ))
                    .when(!queued, |el| {
                        el.child(menu_item(
                            "dlg-queue",
                            "Add to queue".into(),
                            Icon::Plus,
                            palette().text,
                            Box::new(move |s, cx| {
                                s.enqueue(t3.clone(), false, cx);
                                s.dialog = None;
                            }),
                        ))
                    })
                    .child(menu_divider())
                    .child(menu_item(
                        "dlg-like",
                        if liked {
                            "Remove from Liked Songs".into()
                        } else {
                            "Save to Liked Songs".into()
                        },
                        Icon::Heart(liked),
                        if liked { palette().accent } else { palette().text },
                        Box::new(move |s, cx| {
                            if s.like(t4.clone()) {
                                s.show_action_notice(
                                    if s.is_liked(&t4.id) {
                                        "Saved to Liked Songs"
                                    } else {
                                        "Removed from Liked Songs"
                                    },
                                    cx,
                                );
                            }
                            s.dialog = None;
                        }),
                    ))
                    .child(menu_item(
                        "dlg-addto",
                        "Add to playlist".into(),
                        Icon::Library,
                        palette().text,
                        Box::new(move |s, _| {
                            s.dialog = Some(Dialog::AddTo(t5.clone(), position));
                        }),
                    ))
                    .when_some(release, |list, release| {
                        list.child(menu_item(
                            "dlg-album",
                            "Go to album".into(),
                            Icon::Library,
                            palette().text,
                            Box::new(move |s, cx| {
                                s.open_album(release.clone(), album_artist.clone(), cx);
                            }),
                        ))
                    })
                    .child(menu_divider())
                    .child(menu_item(
                        "dlg-send-song",
                        "Send to a friend…".into(),
                        Icon::Person,
                        palette().accent,
                        Box::new(move |s, _| {
                            s.dialog = Some(Dialog::SendSong(share_track.clone(), Rc::default()));
                        }),
                    ))
                    .child(menu_item(
                        "dlg-copy-link",
                        "Copy song link".into(),
                        Icon::Forward,
                        palette().text,
                        Box::new(move |s, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                song_link.clone(),
                            ));
                            s.show_action_notice("Song link copied", cx);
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
                            palette().text,
                            Box::new(move |s, cx| {
                                if downloaded {
                                    s.remove_download(&download_track, cx);
                                } else {
                                    s.download(download_track.clone(), cx);
                                }
                            }),
                        ))
                    });
                if let Some((page @ (Page::Playlist(_) | Page::Queue), index)) = source {
                    let track_id = t.id.clone();
                    let label = if queued {
                        "Remove from queue"
                    } else {
                        "Remove from this playlist"
                    };
                    list = list.child(menu_divider()).child(menu_item(
                        "dlg-remove",
                        label.into(),
                        Icon::Trash,
                        0xff7a7a,
                        Box::new(move |s, cx| {
                            if s.page == page
                                && s.track_at(page, index)
                                    .is_some_and(|track| track.id == track_id)
                                && s.remove_row(index)
                            {
                                s.show_action_notice(
                                    if queued {
                                        "Removed from queue"
                                    } else {
                                        "Removed from playlist"
                                    },
                                    cx,
                                );
                            }
                            s.dialog = None;
                        }),
                    ));
                }
                context_menu("track-menu", 290.)
                    .child(list.when(downloading, |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(rgb(palette().muted))
                                .child("Download in progress"),
                        )
                    }))
                    .into_any_element()
            }
            Dialog::Sidebar(item, _) => {
                let page = item.page();
                let title = self.page_title(page);
                let hidden = self.library.data.sidebar.hidden_items.contains(&item);
                let playable = self.size_of(page) > 0
                    && matches!(
                        item,
                        crate::library::SidebarItem::Playlist(_)
                            | crate::library::SidebarItem::Liked
                            | crate::library::SidebarItem::NightDrive
                    );
                let mut list = div()
                    .id("sidebar-menu-items")
                    .max_h((window.viewport_size().height - px(42.)).max(px(80.)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .track_scroll(&scroll)
                    .overflow_y_scroll()
                    .child(menu_heading(title))
                    .child(primary_menu_action(menu_item(
                        "sb-open",
                        "Open".into(),
                        Icon::Forward,
                        palette().accent,
                        Box::new(move |s, _| {
                            s.navigate(page);
                        }),
                    )));
                if playable {
                    list = list
                        .child(menu_item(
                            "sb-play",
                            "Play".into(),
                            Icon::Play,
                            palette().text,
                            Box::new(move |s, _| {
                                s.play_from(page, 0);
                                s.dialog = None;
                            }),
                        ))
                        .child(menu_item(
                            "sb-shuffle",
                            "Shuffle".into(),
                            Icon::Shuffle,
                            palette().text,
                            Box::new(move |s, _| {
                                s.shuffle_play(page);
                                s.dialog = None;
                            }),
                        ));
                }
                list = list.child(menu_divider());
                let playlist_id = if let crate::library::SidebarItem::Playlist(id) = item {
                    let fav = self
                        .library
                        .data
                        .playlists
                        .iter()
                        .find(|p| p.id == id)
                        .is_some_and(|p| p.favorite);
                    list = list.child(menu_item(
                            "sb-fav",
                            if fav {
                                "Remove from Quick Access".into()
                            } else {
                                "Pin to Quick Access".into()
                            },
                            Icon::Heart(fav),
                            if fav { palette().accent } else { palette().text },
                            Box::new(move |s, _| {
                                s.edit(|lib| {
                                    let p = lib.playlist_mut(id)?;
                                    p.favorite = !p.favorite;
                                    Ok(())
                                });
                                s.dialog = None;
                            }),
                        ));
                    Some(id)
                } else {
                    None
                };
                list = list.child(menu_item(
                    "sb-hide",
                    if hidden {
                        "Show in sidebar".into()
                    } else {
                        "Hide from sidebar".into()
                    },
                    if hidden { Icon::Check } else { Icon::Close },
                    if hidden { palette().accent } else { palette().muted },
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
                ));
                if let Some(id) = playlist_id {
                    list = list.child(menu_divider()).child(menu_item(
                        "sb-delete",
                        "Delete playlist".into(),
                        Icon::Trash,
                        0xff7a7a,
                        Box::new(move |s, _| {
                            s.dialog = Some(Dialog::Delete(id));
                        }),
                    ));
                }
                context_menu("sidebar-menu", 230.).child(list).into_any_element()
            }
            Dialog::AddTo(t, position) => {
                let t_new = t.clone();
                let mut menu = context_menu("add-to-menu", 300.)
                    .max_h((window.viewport_size().height - px(36.)).min(px(380.)))
                    .gap_2()
                    .child(
                        menu_header()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(text_px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette().heading))
                                    .child("Add to playlist"),
                            )
                            .child(icon_btn(
                                "addto-x",
                                Icon::Close,
                                15.,
                                palette().muted,
                                cx.listener(|s, _, _, cx| {
                                    s.dialog = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(primary_menu_action(menu_item(
                        "addto-new",
                        "New playlist".into(),
                        Icon::Plus,
                        palette().accent,
                        Box::new(move |s, _| {
                            s.open_playlist_editor(PlaylistEditor::New(Some(t_new.clone())), position);
                        }),
                    )));
                let playlists: Vec<_> = self
                    .library
                    .data
                    .playlists
                    .iter()
                    .map(|p| (p.id, p.name.clone(), p.tracks.iter().any(|x| x.id == t.id)))
                    .collect();
                let mut rows = div()
                    .id("addto-rows")
                    .track_scroll(&scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1();
                for (index, (id, name, present)) in playlists.into_iter().enumerate() {
                    let t_add = t.clone();
                    rows = rows.child(register(
                        ("addto-pl", id).into(),
                        div()
                            .id(("addto-pl", id))
                            .px_3()
                            .py_2()
                            .flex_shrink_0()
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(palette().hover)))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.add_to(id, t_add.clone(), cx);
                                cx.notify();
                            }))
                            .child(div().text_sm().truncate().child(name))
                            .when(present, |el| {
                                el.child(draw_icon(Icon::Check, 15., rgb(palette().accent).into()))
                            }),
                        Some(index),
                    ));
                }
                menu = menu.child(rows);
                menu.into_any_element()
            }
            Dialog::Delete(id) => {
                let name = self.page_title(Page::Playlist(id));
                let action = |button: Stateful<Div>| {
                    button
                        .h(px(38.))
                        .min_w(px(76.))
                        .py_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(text_px(13.))
                        .line_height(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                };
                let confirm = action(
                    div()
                        .id("del-confirm")
                        .px_3p5()
                        .rounded(px(4.))
                        .border_1()
                        .bg(rgb(0x9b353b))
                        .border_color(rgb(0xbe595e))
                        .text_color(rgb(0xfff6f6))
                        .cursor_pointer()
                        .hover(|el| el.bg(rgb(0xaf3e45)))
                        .child("Delete")
                        .on_click(cx.listener(move |s, _, _, cx| {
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
                        })),
                );
                div()
                    .w(px(360.))
                    .bg(rgb(palette().modal))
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
                            .text_size(text_px(20.))
                            .line_height(px(26.))
                            .font_weight(FontWeight::BOLD)
                            .child("Delete playlist?"),
                    )
                    .child(
                        div()
                            .text_size(text_px(16.))
                            .line_height(px(24.))
                            .text_color(rgb(palette().muted))
                            .child(format!("This will delete {name} from Your Library on this PC.")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(register(
                                "del-cancel".into(),
                                action(pill_btn(
                                    "del-cancel",
                                    "Cancel",
                                    false,
                                    cx.listener(|s, _, _, cx| {
                                        s.dialog = None;
                                        cx.notify();
                                    }),
                                )),
                                None,
                            ))
                            .child(
                                register("del-confirm".into(), confirm, None)
                                    .border_color(rgb(0xbe595e)),
                            ),
                    )
                    .into_any_element()
            }
            Dialog::PlaylistEditor(editor, position) => {
                return self.render_playlist_editor(
                    &editor,
                    position,
                    amount,
                    interactive,
                    window,
                    cx,
                );
            }
            Dialog::ListeningSession => self
                .render_listening_room(listening_room?, window, cx, &register, &register_suggestion)?
                .into_any_element(),
            Dialog::Notifications => return None,
        };

        self.dialog_keys.items = items.into_inner();
        if previous_focus.values().any(|focus| focus.is_focused(window))
            && !self
                .dialog_keys
                .items
                .iter()
                .any(|item| item.focus.is_focused(window))
        {
            scope.focus(window);
        }
        let card = motion::panel_fade(card, amount);
        if let Some(position) = menu_position {
            return Some(
                deferred(motion::pointer_events(
                    div()
                        .id("track-menu-overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .when(interactive, |el| el.track_focus(&scope))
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
                        .child(
                            anchored()
                                .anchor(if banner_menu {
                                    gpui::Corner::TopRight
                                } else {
                                    gpui::Corner::TopLeft
                                })
                                .position(position + point(
                                    px(if banner_menu { -4. } else { 4. }),
                                    px(6. * amount),
                                ))
                                .snap_to_window_with_margin(gpui::Edges::all(px(12.)))
                                .child(card),
                        ),
                    interactive,
                ))
                .into_any_element(),
            );
        }

        Some(motion::pointer_events(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .when(
                    interactive && !matches!(self.dialog, Some(Dialog::ProfileBannerCrop(_))),
                    |el| el.track_focus(&scope),
                )
                .bg(gpui::Rgba {
                    a: amount * (184. / 255.),
                    ..Default::default()
                })
                .flex()
                .items_center()
                .justify_center()
                .when(session_dialog, |el| {
                    el.on_mouse_move(cx.listener(|s, event: &gpui::MouseMoveEvent, _, cx| {
                        if let Some(redraw) = s.move_room_pointer(event) {
                            if redraw {
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|s, event: &gpui::MouseUpEvent, window, cx| {
                            if s.finish_suggestion_drag(event.position, window) {
                                cx.notify();
                            }
                        }),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, _, cx| {
                        if matches!(s.dialog, Some(Dialog::ProfileBannerCrop(_))) {
                            s.cancel_listener_banner_crop();
                        } else {
                            s.dialog = None;
                            s.feedback.clear();
                        }
                        cx.notify();
                    }),
                )
                .child(card),
            interactive,
        ))
    }
}

impl Render for Desk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        profile_scope!("render");
        let ui_font = self.library.data.ui_font;
        let font_options = crate::fonts::UiFont::OPTIONS;
        if self.page == Page::Settings && self.settings_section == SettingsSection::Appearance
            && self.loaded_ui_fonts.len() < font_options.len()
        {
            let missing = font_options.into_iter().filter(|font| !self.loaded_ui_fonts.contains(font));
            if let Err(error) = crate::fonts::load_ui_fonts(cx.text_system(), missing) {
                eprintln!("Failed to load the font previews: {error}");
            }
            self.loaded_ui_fonts = font_options.to_vec();
        } else if !self.loaded_ui_fonts.contains(&ui_font) {
            self.loaded_ui_fonts.push(ui_font);
            if let Err(error) = crate::fonts::load_ui_fonts(cx.text_system(), [ui_font]) {
                eprintln!("Failed to load {}: {error}", ui_font.label());
            }
        }
        let (custom, dark_accent) = self.displayed_theme_colors();
        let previous_palette = palette();
        let sync_colors = self.theme_motion.display(
            self.library.data.theme,
            custom,
            dark_accent,
            self.library.data.lyrics.reduce_motion || self.theme_edit.is_some(),
            window,
        );
        if previous_palette != palette() {
            window.refresh_cached_views();
        }
        window.set_interactive_colors_immediate(sync_colors);
        theme::sync_window_border(window, &mut self.window_border_color);
        #[cfg(feature = "profiling")]
        if self.benchmark {
            crate::profile::record_draw();
        }
        window.set_interactive_style_animations(!self.library.data.lyrics.reduce_motion);
        self.update_profile_media(window, cx);
        self.update_sidebar_motion(window);
        if matches!(self.dialog, Some(Dialog::ListeningSession)) && self.social.room.is_none() {
            self.dialog = None;
        }
        self.sync_dialog_focus(window, cx);
        self.update_dialog_motion(window);
        self.sync_share_media(window, cx);
        let show_lyrics = self.page == Page::Lyrics || self.library.data.lyrics.mini;
        if show_lyrics {
            self.ensure_lyrics(false);
        }

        let fullscreen_theater = window.is_fullscreen() && self.page == Page::Lyrics;
        let side_width = self.sidebar_width(window);
        let topbar = (!fullscreen_theater).then(|| {
            DeskPanes::cached(&self.panes.titlebar, div().h(px(60.)).flex_shrink_0())
        });
        let sidebar = (!fullscreen_theater).then(|| {
            DeskPanes::cached(&self.panes.sidebar, div().w(px(side_width)).min_h_0().flex_shrink_0())
        });
        let main = if self.page == Page::Home {
            div().relative().flex_1().min_w_0().min_h_0()
                .bg(rgb(palette().panel))
                .child(self.home_backdrop())
                .child(DeskPanes::cached(&self.panes.main, div().size_full()))
                .into_any_element()
        } else if self.page == Page::Lyrics {
            div()
                .id("theater")
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(DeskPanes::cached(&self.panes.lyrics_backdrop, div().absolute().inset_0()))
                .child(DeskPanes::cached(&self.panes.lyrics, div().size_full()))
                .into_any_element()
        } else {
            if self.page == Page::Profile && self.listener_view.minute_changed() {
                let pane = self.panes.main.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(pane));
            }
            DeskPanes::cached(&self.panes.main, div().flex_1().min_w_0().min_h_0())
        };
        self.playback_clock.read(cx);
        let player_bar =
            DeskPanes::cached(&self.panes.transport, div().w_full().h(px(78.)).flex_shrink_0());
        let show_mini = self.page != Page::Lyrics && self.library.data.lyrics.mini;
        let mini_lyrics = (show_mini || self.mini_lyrics_motion.progress() > 0.)
            .then(|| self.render_mini_lyrics(window, cx))
            .flatten();
        let mini_amount = self.mini_lyrics_motion.update(
            show_mini && mini_lyrics.is_some(),
            self.library.data.lyrics.reduce_motion,
            window,
        );
        let mini_lyrics = mini_lyrics.zip(mini_amount).map(|(strip, amount)| {
            div()
                .h((px(54.) + gpui::px(1.)) * amount)
                .flex_shrink_0()
                .overflow_hidden()
                .child(motion::pointer_events(strip.opacity(amount), show_mini))
        });
        let dialog = self.render_dialog(window, cx);
        let invite = self.render_listening_invite(
            fullscreen_theater,
            mini_amount.unwrap_or(0.),
            window,
            cx,
        );
        let action_notice = self.action_notice.as_mut().and_then(|notice| {
            let reduced = self.library.data.lyrics.reduce_motion;
            let amount = notice
                .reveal
                .update(notice.expiry.is_some(), reduced, window)?;
            let changed =
                motion::active_reveal(&mut notice.changed_at, motion::SECTION_DURATION, reduced);
            let inset = px(86.) + (px(54.) + gpui::px(1.)) * mini_amount.unwrap_or(0.);
            let message = div()
                .min_w_0()
                .text_size(text_px(14.))
                .line_height(px(19.))
                .text_color(rgb(palette().heading))
                .child(notice.message.clone());
            let card = context_menu_surface()
                .rounded(px(10.))
                .max_w(px(460.).min(window.viewport_size().width - px(40.)))
                .px(px(12.))
                .py(px(9.))
                .flex()
                .items_center()
                .gap(px(9.))
                .child(
                    div()
                        .w(px(2.))
                        .h(px(15.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rgb(palette().accent)),
                )
                .child(motion::reveal_at(changed, message));
            Some(
                div()
                    .absolute()
                    .left(px(20.))
                    .bottom(inset - px(6.) * (1. - amount))
                    .child(motion::panel_fade(card, amount)),
            )
        });
        if action_notice.is_none() {
            self.action_notice = None;
        }

        if show_lyrics && self.state.playing && !window.is_minimized()
            && let Some(delay) = self.next_lyric_delay()
        {
            Self::schedule_playback_tick(&mut self.lyric_tick, delay, |desk| {
                let entity = if desk.page == Page::Lyrics {
                    desk.panes.lyrics.entity_id()
                } else {
                    desk.playback_clock.entity_id()
                };
                (&mut desk.lyric_tick, entity)
            }, cx);
        } else {
            self.lyric_tick.take();
        }

        div()
            .id("desk-root")
            .relative()
            .size_full()
            // The entire theater pane is opaque. Its base can be painted once
            // behind the opaque title, sidebar and transport surfaces.
            .bg(rgb(palette().shell))
            .text_color(rgb(palette().text))
            .font_family(ui_font.family())
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(
                cx.listener(|s, e: &gpui::MouseMoveEvent, window, cx| {
                    if s.update_highlight_drag(e.position.x, !e.dragging()) {
                        cx.notify();
                        return;
                    }
                    if let Some(drag) = s.queue_motion.drag.as_mut() {
                        if !e.dragging() {
                            s.cancel_queue_drag();
                            cx.notify();
                        } else {
                            drag.pointer.move_to(e.position);
                            if drag.pointer.active {
                                App::notify(cx, s.panes.main.entity_id());
                            }
                        }
                        return;
                    }
                    if s.move_reorder_pointer(e, cx) {
                        return;
                    }
                    match s.drag {
                        Some(Drag::Seek) => {
                            if !e.dragging() {
                                s.drag = None;
                                s.drag_seek = None;
                                cx.notify();
                            } else if let Some(b) = s.seek_bar.get()
                                && s.state.duration > 0.
                            {
                                s.drag_seek = Some(ratio_for_x(b, e.position.x) * s.state.duration);
                                cx.notify();
                            }
                        }
                        Some(Drag::Volume { .. }) => {
                            if !e.dragging() {
                                s.drag = None;
                                s.save_playback_preferences();
                                cx.notify();
                            } else if let Some(b) = s.vol_bar.get() {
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
                            {
                                App::notify(cx, s.panes.lyrics_backdrop.entity_id());
                            }
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, e: &gpui::MouseUpEvent, window, cx| {
                    if s.finish_drag(e.position, window) {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, e: &gpui::MouseUpEvent, window, cx| {
                    if s.finish_drag(e.position, window) {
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
            .when_some(action_notice, |el, notice| {
                el.child(motion::pointer_events(notice, false))
            })
            .children(invite)
            .when_some(dialog, |el, d| el.child(d))
    }
}

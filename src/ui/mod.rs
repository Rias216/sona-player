use crate::{
    core::app::{
        Confirmation, Desk, Dialog, Drag, Notification, NotificationKind, Page, PlaylistEditor,
        PlaylistImport, SEARCH_HISTORY_LIMIT, SettingsSection, UI_SCALE, timestamp,
    },
    library::{
        SearchHistoryEntry, ShuffleMode,
        catalog::{AlbumHit, ArtistCredit, RelatedArtist, Track},
    },
    playback::player::Message,
    social::ReceivedShare,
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
pub(crate) mod artwork;
mod color_picker;
mod dialogs;
pub(crate) mod fonts;
mod home;
pub(crate) mod icons;
pub(crate) mod input;
mod lyrics;
mod mixes;
mod motion;
mod notifications;
mod player_bar;
mod queue;
mod search;
mod settings;
mod social;
mod palette;
mod theme;
pub(crate) use color_picker::{ThemePicker, ThemePickerMotion};
pub(crate) use dialogs::{DialogKeys, DialogMotion};
use dialogs::{
    context_menu_header, context_menu_surface, modal_button, modal_footer, modal_header,
    modal_icon, modal_surface, modal_title,
};
pub(crate) use home::{HomeMotion, LibraryIndex, ShelfMotion};
use home::{labeled_tile, song_count};
use input::Input;
pub(crate) use motion::{
    MeasuredReveal, NavigationMotion, PopupHeight, ReorderList, Reveal, Tween, WheelMotion,
};
pub(crate) use notifications::NotificationMotion;
use notifications::{notification_card, notification_time};
pub(crate) use player_bar::ProgressDisplay;
pub(crate) use queue::QueueMotion;
#[cfg(target_os = "windows")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use search::search_spinner;
use social::ProfileImage;
pub(crate) use social::{
    BannerCrop, ListenerView, ListeningInviteMotion, SessionPanelMotion, ShareDraft, ShareMedia,
    ThemeShareDraft, shared_listener_profile,
};
pub(crate) use theme::ThemeMotion;
use theme::{accent_rgba, mix_color, palette};
#[cfg(target_os = "windows")]
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{
        IsZoomed, PostMessageW, SW_MAXIMIZE, SW_RESTORE, ShowWindowAsync, WM_CLOSE,
    },
};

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

pub(crate) struct DeskPanes {
    main: Entity<DeskPane>,
    titlebar: Entity<DeskPane>,
    sidebar: Entity<DeskPane>,
    transport: Entity<DeskPane>,
    lyrics: Entity<DeskPane>,
    lyrics_backdrop: Entity<DeskPane>,
    home_backdrop: Entity<DeskPane>,
    mini_lyrics: Entity<DeskPane>,
}

#[derive(Clone, Copy)]
enum Pane {
    Main,
    Titlebar,
    Sidebar,
    Transport,
    Lyrics,
    LyricsBackdrop,
    HomeBackdrop,
    MiniLyrics,
}

#[derive(Default)]
struct PaneStamps {
    initialized: bool,
    was_page: Option<Page>,
    sidebar: u64,
    titlebar: u64,
    transport: u64,
    home_backdrop: u64,
}

struct StampHash(u64);

impl StampHash {
    fn new() -> Self {
        Self(0xcbf29ce484222325)
    }

    fn feed<T: std::hash::Hash + ?Sized>(&mut self, value: &T) -> &mut Self {
        value.hash(self);
        self
    }
}

impl std::hash::Hasher for StampHash {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 ^= value;
        self.0 = self.0.wrapping_mul(0x517cc1b727220a95);
    }
}

fn pane_hash<T: std::hash::Hash>(value: &T) -> u64 {
    let mut h = StampHash::new();
    h.feed(value);
    h.0
}

fn theme_stamp() -> u64 {
    let p = palette();
    let mut h = StampHash::new();
    h.feed(&[
        p.shell,
        p.chrome,
        p.sidebar,
        p.panel,
        p.elevated,
        p.hover,
        p.active,
        p.border,
        p.outline,
        p.text,
        p.muted,
        p.accent,
        p.home_line,
    ]);
    h.0
}

struct DeskPane {
    owner: WeakEntity<Desk>,
    pane: Pane,
}

impl DeskPanes {
    pub(crate) fn home_backdrop_id(&self) -> gpui::EntityId {
        self.home_backdrop.entity_id()
    }

    pub(crate) fn transport_id(&self) -> gpui::EntityId {
        self.transport.entity_id()
    }

    pub(crate) fn new(cx: &mut Context<Desk>) -> Self {
        let owner = cx.weak_entity();
        let mut create = |pane| {
            cx.new(|_| DeskPane {
                owner: owner.clone(),
                pane,
            })
        };
        let panes = Self {
            main: create(Pane::Main),
            titlebar: create(Pane::Titlebar),
            sidebar: create(Pane::Sidebar),
            transport: create(Pane::Transport),
            lyrics: create(Pane::Lyrics),
            lyrics_backdrop: create(Pane::LyricsBackdrop),
            home_backdrop: create(Pane::HomeBackdrop),
            mini_lyrics: create(Pane::MiniLyrics),
        };
        let mut stamps = PaneStamps::default();
        cx.observe_self(move |desk, cx| {
            let panes = &desk.panes;
            let theme = theme_stamp();
            let page_key = match desk.page {
                Page::Playlist(id) => (1u8, id),
                Page::Artist(id) => (2u8, id),
                Page::Album(id) => (3u8, id),
                Page::Mix(i) => (4u8, i as u64),
                Page::Friend(pk) => (5u8, crate::core::app::key_hash(&pk.to_hex())),
                other => (0u8, pane_hash(&std::mem::discriminant(&other))),
            };
            let sidebar_stamp = {
                let mut h = StampHash::new();
                h.feed(&desk.library.revision)
                    .feed(&page_key)
                    .feed(&desk.sidebar_customizing)
                    .feed(&desk.sidebar_drag_width.map(f32::to_bits))
                    .feed(&matches!(desk.drag, Some(Drag::Sidebar { .. })))
                    .feed(&desk.offline_tracks.len())
                    .feed(&desk.pending_downloads.len())
                    .feed(&theme);
                h.0
            };
            let titlebar_stamp = {
                let mut h = StampHash::new();
                h.feed(&(desk.page == Page::Settings))
                    .feed(&(desk.page == Page::Profile))
                    .feed(&!desk.history.is_empty())
                    .feed(&!desk.forward.is_empty())
                    .feed(&desk.editing_search)
                    .feed(desk.search_input.value.as_str())
                    .feed(&desk.search_pending)
                    .feed(&desk.search_failed)
                    .feed(&desk.search_selection)
                    .feed(&(
                        desk.search_results.tracks.len(),
                        desk.search_results.artists.len(),
                        desk.search_results.albums.len(),
                        desk.dialog.is_some(),
                        matches!(desk.dialog, Some(Dialog::Notifications)),
                        desk.dialog_motion.is_some(),
                        desk.notifications_unread,
                        desk.notifications.len(),
                        desk.library.revision,
                        std::mem::discriminant(&desk.app_update),
                        theme,
                    ));
                h.0
            };
            let transport_stamp = {
                let track = desk
                    .state
                    .track
                    .as_ref()
                    .map(|track| (&track.id, &track.title, &track.album, &track.album_id));
                let mut h = StampHash::new();
                h.feed(&desk.state.playing)
                    .feed(&desk.state.position.to_bits())
                    .feed(&desk.state.duration.to_bits())
                    .feed(&track)
                    .feed(&desk.upcoming.first().map(|t| &t.id))
                    .feed(&std::mem::discriminant(&desk.shuffle))
                    .feed(&std::mem::discriminant(&desk.repeat))
                    .feed(&desk.volume.to_bits())
                    .feed(&desk.audible_volume.to_bits())
                    .feed(&(
                        desk.drag.is_some(),
                        desk.drag_seek.map(f64::to_bits),
                        desk.seek_preview.map(f64::to_bits),
                        desk.liked_ids.len(),
                        desk.queue.len(),
                        desk.page == Page::Lyrics,
                        desk.library.revision,
                        desk.social.room.is_some(),
                        theme,
                    ));
                h.0
            };
            let home_stamp = pane_hash(&(
                desk.library.data.lyrics.reduce_motion,
                theme,
            ));

            let force = !stamps.initialized;
            stamps.initialized = true;
            let page_changed = stamps.was_page != Some(desk.page);
            stamps.was_page = Some(desk.page);

            if force
                || desk.sidebar_motion.is_some()
                || desk.sidebar_drag_width.is_some()
                || desk.sidebar_reorder.is_animating()
                || stamps.sidebar != sidebar_stamp
            {
                stamps.sidebar = sidebar_stamp;
                App::notify(cx, panes.sidebar.entity_id());
            }

            if force
                || desk.editing_search
                || desk.search_pending
                || desk.search_motion.is_active()
                || desk.dialog_motion.is_some()
                || matches!(desk.dialog, Some(Dialog::Notifications))
                || stamps.titlebar != titlebar_stamp
            {
                stamps.titlebar = titlebar_stamp;
                App::notify(cx, panes.titlebar.entity_id());
            }

            if force
                || desk.volume_motion.is_some()
                || desk.progress_display.is_some()
                || stamps.transport != transport_stamp
            {
                stamps.transport = transport_stamp;
                App::notify(cx, panes.transport.entity_id());
            }

            if desk.page == Page::Lyrics {
                App::notify(cx, panes.lyrics.entity_id());
                App::notify(cx, panes.lyrics_backdrop.entity_id());
            } else {
                App::notify(cx, panes.main.entity_id());
                if desk.page == Page::Home
                    && (force || page_changed || stamps.home_backdrop != home_stamp)
                {
                    stamps.home_backdrop = home_stamp;
                    App::notify(cx, panes.home_backdrop.entity_id());
                }
                if desk.library.data.lyrics.mini || desk.mini_lyrics_motion.progress() > 0. {
                    App::notify(cx, panes.mini_lyrics.entity_id());
                }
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
                    Pane::HomeBackdrop => desk.home_backdrop().into_any_element(),
                    Pane::MiniLyrics => {
                        desk.playback_clock.read(cx);
                        desk.render_mini_lyrics(window, cx)
                            .map_or_else(|| Empty.into_any_element(), IntoElement::into_any_element)
                    }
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

#[cfg(target_os = "windows")]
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

pub(crate) const SHORTCUT_KEY: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl"
};
pub(crate) const QUEUE_SHORTCUT: &str = if cfg!(target_os = "macos") { "J" } else { "Q" };

pub(crate) fn shortcut_modifier(modifiers: gpui::Modifiers) -> bool {
    modifiers.secondary()
        && if cfg!(target_os = "macos") {
            !modifiers.control
        } else {
            !modifiers.platform
        }
}

const BORDER_SUBTLE: u32 = 0xffffff17;
const DESTRUCTIVE_TINT: u32 = 0xff9fa9;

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
    QrCode,
    Device(crate::device_sync::DevicePlatform),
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
    #[cfg(target_os = "windows")]
    Minimize,
    Maximize(bool),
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
        Icon::QrCode => "icons/qr-code.svg",
        Icon::Device(platform) => icons::device_icon(platform),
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
        #[cfg(target_os = "windows")]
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
            let icon = if amount == 1. {
                Icon::Pause
            } else {
                Icon::Play
            };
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

fn cover_tile(cover: Option<artwork::CoverArt>, size_px: f32, radius_px: f32) -> Div {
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
    cover: Option<artwork::CoverArt>,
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
    covers: Vec<Option<artwork::CoverArt>>,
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
    covers: &mut artwork::Covers,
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
            playlist
                .tracks
                .iter()
                .take(4)
                .map(|track| covers.get(track, window, cx))
                .collect(),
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
    control
        .style()
        .border_color
        .get_or_insert(rgba(0x00000000).into());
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
    keyboard_control(div().id(id))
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
        .bg(rgb(if on {
            palette().accent
        } else {
            palette().active
        }))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgb(if on {
                palette().accent_hover
            } else {
                palette().outline
            }))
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
    action_button(
        id,
        label,
        None,
        if primary {
            ButtonTone::Primary
        } else {
            ButtonTone::Secondary
        },
        on_click,
    )
}

#[derive(Clone, Copy)]
enum ButtonTone {
    Secondary,
    Primary,
    Destructive,
}

fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<Icon>,
    tone: ButtonTone,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let colors = palette();
    let (tint, text, glyph) = match tone {
        ButtonTone::Secondary => (colors.accent, colors.text, colors.muted),
        ButtonTone::Primary => (colors.accent, colors.on_accent, colors.on_accent),
        ButtonTone::Destructive => (DESTRUCTIVE_TINT, 0x34171e, 0x34171e),
    };
    let (top, bottom, border, hover, pressed) = match tone {
        ButtonTone::Primary => (
            colors.accent_hover,
            colors.accent,
            colors.accent,
            colors.accent_hover,
            colors.accent,
        ),
        ButtonTone::Destructive => (
            mix_color(tint, 0xffffff, 0.24),
            tint,
            tint,
            mix_color(tint, 0xffffff, 0.32),
            mix_color(tint, text, 0.10),
        ),
        ButtonTone::Secondary => (
            mix_color(colors.elevated, tint, 0.10),
            mix_color(colors.pill, tint, 0.06),
            mix_color(colors.border, tint, 0.095),
            mix_color(colors.hover, tint, 0.10),
            mix_color(colors.active, tint, 0.06),
        ),
    };
    div()
        .id(id)
        .h(px(36.))
        .px(px(14.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .rounded_full()
        .border_1()
        .border_color(rgb(border))
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgb(top), 0.),
            linear_color_stop(rgb(bottom), 1.),
        ))
        .cursor_pointer()
        .whitespace_nowrap()
        .text_size(text_px(14.))
        .line_height(px(18.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(text))
        .hover(move |style| {
            style
                .bg(rgb(hover))
                .border_color(rgb(mix_color(border, tint, 0.22)))
        })
        .active(move |style| style.bg(rgb(pressed)))
        .when_some(icon, |button, icon| {
            button.child(draw_icon(icon, 15., rgb(glyph).into()))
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
        "pageup" => current + (maximum / 10.).max(step * 2.),
        "pagedown" => current - (maximum / 10.).max(step * 2.),
        "home" => 0.,
        "end" => maximum,
        _ => return None,
    };
    Some(value.clamp(0., maximum))
}

fn settings_slider(
    id: impl Into<ElementId>,
    value: i32,
    range: std::ops::RangeInclusive<i32>,
    step: i32,
    set: impl Fn(&mut Desk, i32) + 'static,
    cx: &Context<Desk>,
) -> Stateful<Div> {
    let (min, max) = range.into_inner();
    keyboard_control(div().id(id))
        .rounded(px(5.))
        .on_key_down(
            cx.listener(move |s, event: &gpui::KeyDownEvent, window, cx| {
                if let Some(offset) = slider_key(
                    &event.keystroke,
                    f64::from(value - min),
                    f64::from(max - min),
                    f64::from(step),
                ) {
                    window.prevent_default();
                    cx.stop_propagation();
                    let steps = (offset / f64::from(step)).round() as i32;
                    let target = (min + steps * step).clamp(min, max);
                    if target != value {
                        set(s, target);
                        cx.notify();
                    }
                }
            }),
        )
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
        if self.finish_suggestion_drag(position, window)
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
        let (dragged, change) =
            self.listener_view
                .overview_reorder
                .finish(position, &self.scroll, window);
        if dragged {
            if self.page == Page::Profile
                && let Some((from, to)) = change
            {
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
        let (dragged, change) =
            self.sidebar_settings_reorder
                .finish(position, &self.scroll, window);
        let appearance =
            self.page == Page::Settings && self.settings_section == SettingsSection::Appearance;
        if dragged {
            if appearance && let Some((from, to)) = change {
                self.reorder_sidebar(from, to);
            }
            return true;
        }
        let (dragged, change) = self.theme_reorder.finish(position, &self.scroll, window);
        if appearance && let Some((from, to)) = change {
            self.edit(|lib| lib.reorder_theme(from, to));
        }
        dragged
    }

    fn move_reorder_pointer(
        &mut self,
        event: &gpui::MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> bool {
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
        if let Some(redraw) = overview
            .or_else(|| self.sidebar_settings_reorder.move_pointer(event))
            .or_else(|| self.theme_reorder.move_pointer(event))
        {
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

    fn is_liked(&self, id: &str) -> bool {
        self.liked_ids.contains(id)
    }

    pub(crate) fn page_title(&self, page: Page) -> String {
        match page {
            Page::Home => "Home".into(),
            Page::Browse => "Browse".into(),
            Page::Radio => "Radio".into(),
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
            Page::Friend(peer) => self
                .library
                .data
                .social
                .contacts
                .get(&peer)
                .filter(|contact| self.library.data.social.enabled && contact.mutual())
                .map_or_else(
                    || "Friend profile".into(),
                    |contact| contact.name().to_owned(),
                ),
            Page::Downloads => "Downloads".into(),
            Page::Settings => "Settings".into(),
            Page::Lyrics => "Lyrics".into(),
            Page::Mixes => "Your Mixes".into(),
            Page::Mix(index) => format!("Daily Mix {}", index + 1),
            Page::TransitionMix => "Shuffle Transitions".into(),
            Page::Station(index) => mixes::STATION_NAMES[index].into(),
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
                        .opacity(if dimmed {
                            label_alpha * 0.55
                        } else {
                            label_alpha
                        })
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
                el.child(labeled_tile(title, label).opacity(if dimmed {
                    label_alpha * 0.55
                } else {
                    label_alpha
                }))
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
        let can_back = !self.history.is_empty();
        let can_forward = !self.forward.is_empty();
        let history_btn = |id: &'static str, icon: Icon, enabled: bool, back: bool| {
            div()
                .id(id)
                .size(px(30.))
                .rounded(px(8.))
                .bg(rgb(palette().elevated))
                .border_1()
                .border_color(rgb(if enabled {
                    palette().outline
                } else {
                    palette().border
                }))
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
                        .tooltip(control_tooltip(match (cfg!(target_os = "macos"), back) {
                            (true, true) => "Back (Option+←)",
                            (true, false) => "Forward (Option+→)",
                            (false, true) => "Back (Alt+←)",
                            (false, false) => "Forward (Alt+→)",
                        }))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.travel(back);
                            cx.notify();
                        }))
                })
                .child(draw_icon(
                    icon,
                    14.,
                    rgb(if enabled {
                        palette().text
                    } else {
                        palette().dim
                    })
                    .into(),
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
            .w_full()
            .h(px(38.))
            .px(px(14.))
            .rounded_full()
            .bg(rgb(if search_focused {
                palette().hover
            } else {
                palette().elevated
            }))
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
                s.bg(rgb(palette().hover))
                    .border_color(rgb(if search_focused {
                        palette().home_line
                    } else {
                        palette().outline
                    }))
            })
            .on_key_down(cx.listener(|s, event: &gpui::KeyDownEvent, window, cx| {
                if s.editing_search || s.dialog.is_some() {
                    return;
                }
                let key = &event.keystroke;
                let activate =
                    !key.modifiers.modified() && matches!(key.key.as_str(), "enter" | "space");
                let typing = !key.modifiers.control
                    && !key.modifiers.alt
                    && !key.modifiers.platform
                    && key
                        .key_char
                        .as_ref()
                        .is_some_and(|text| text.chars().any(|c| !c.is_control()));
                let paste = shortcut_modifier(key.modifiers)
                    && !key.modifiers.shift
                    && !key.modifiers.alt
                    && key.key == "v";
                if !(activate || typing || paste) {
                    return;
                }
                s.open_search(window);
                if !activate {
                    s.search_input.key(key, cx);
                    s.update_search(paste, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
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
        let search_menu =
            search_focused && matches!(self.dialog, Some(Dialog::Track(..) | Dialog::AddTo(..)));
        if self.dialog.is_none() || search_menu {
            if let Some(size) = self.search_motion.update(
                search_focused,
                self.library.data.lyrics.reduce_motion,
                window,
            ) {
                search_control = search_control.child(deferred(motion::pointer_events(
                    self.render_search_dropdown(compact, size, window, cx),
                    search_focused,
                )));
            }
        } else if !search_focused {
            self.search_motion = Default::default();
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
        let unread = self.notifications_unread || self.library.data.social.shares.unread();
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
                rgb(if notifications_open || unread {
                    palette().accent
                } else {
                    palette().muted
                })
                .into(),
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
                    s.read_share_notifications();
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

        #[cfg(target_os = "windows")]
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
        let drag_space =
            div()
                .flex_1()
                .min_w(px(8.))
                .h_full()
                .when(cfg!(target_os = "macos"), |el| {
                    el.on_mouse_down(MouseButton::Left, |event, window, _| {
                        if event.click_count == 2 {
                            window.titlebar_double_click();
                        } else {
                            window.start_window_move();
                        }
                    })
                });
        let controls = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(drag_space)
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
                .tooltip(move |_, cx| {
                    cx.new(|_| settings::SidebarTooltip(format!("Settings ({SHORTCUT_KEY}+,)")))
                        .into()
                })
                .occlude(),
            )
            .child(div().ml(px(4.)).flex_shrink_0().child(profile));
        #[cfg(target_os = "windows")]
        let controls = controls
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
            ));
        div()
            .id("topbar")
            .w_full()
            .h(px(60.))
            .pl(if cfg!(target_os = "macos") && !window.is_fullscreen() {
                gpui::px(82.)
            } else {
                px(if compact { 12. } else { 18. })
            })
            .when(cfg!(target_os = "macos"), |el| {
                el.pr(px(if compact { 12. } else { 18. }))
            })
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
            .child(controls)
            .into_any_element()
    }
    fn collection_play_button(
        &self,
        id: &'static str,
        size: f32,
        count: usize,
        playing: bool,
        loaded: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let enabled = loaded || count > 0;
        div()
            .id(id)
            .size(even_px(size))
            .rounded_full()
            .bg(rgb(if enabled {
                palette().accent
            } else {
                palette().active
            }))
            .flex()
            .items_center()
            .justify_center()
            .when(enabled, |el| {
                keyboard_control(el)
                    .cursor_pointer()
                    .tooltip(control_tooltip(if playing {
                        "Pause"
                    } else if loaded {
                        "Resume"
                    } else {
                        "Play"
                    }))
                    .hover(|s| s.bg(rgb(palette().accent_hover)))
                    .focus_visible(|s| s.border_color(rgb(palette().on_accent)))
                    .when(!loaded, |el| {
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
                        if loaded {
                            s.toggle();
                        } else {
                            s.play_index(0);
                        }
                        cx.notify();
                    }))
            })
            .child(playback_glyph(
                playing,
                size * 0.42,
                rgb(if enabled {
                    palette().on_accent
                } else {
                    palette().dim
                })
                .into(),
            ))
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
        let summary = || {
            let count = song_count(count);
            let seconds = tracks.iter().try_fold(0_u64, |sum, t| {
                (t.duration > 0).then_some(sum + u64::from(t.duration))
            });
            match seconds {
                None | Some(0) => count,
                Some(s @ 1..60) => format!("{count} · {s} sec"),
                Some(s @ 60..3600) => format!("{count} · {} min", s / 60),
                Some(s) if s / 60 % 60 == 0 => format!("{count} · {} hr", s / 3600),
                Some(s) => format!("{count} · {} hr {} min", s / 3600, s / 60 % 60),
            }
        };

        let (kicker, title, subtitle, art_el, can_fav, is_fav, pl_id) = match self.page {
            Page::Liked => (
                "PLAYLIST",
                "Liked Songs".to_owned(),
                summary(),
                liked_badge(art_sz, 4.).shadow_2xl().into_any_element(),
                false,
                false,
                None,
            ),
            Page::Playlist(id) => {
                let summary = summary();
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
                    summary,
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
                format!(
                    "Familiar songs you rarely hear together · {}",
                    song_count(count)
                ),
                self.transition_cover(art_sz, 10., window, cx)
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

        let play_circle = self.collection_play_button(
            "hero-play",
            52.,
            count,
            is_this_playing,
            is_this_loaded,
            cx,
        );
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
                        s.dialog = Some(Dialog::Confirm(Confirmation::DeletePlaylist(id)));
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
        let track_key = crate::core::app::key_hash(&track.id);
        let row_track_id = track.id.clone();
        let search_id = search_row.then(|| track.id.clone());
        let row_id = search_id.as_ref().map_or_else(
            || ElementId::from(("track-row", i)),
            |id| ElementId::Name(format!("search-track-{id}").into()),
        );

        let main_click = keyboard_control(div().id(("row-main", i)))
            .rounded(px(4.))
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
            .on_click(cx.listener(move |s, event: &ClickEvent, _, cx| {
                if page == Page::Queue
                    && !event.is_keyboard()
                    && (s.queue_motion.cancelled_press
                        || s.queue_motion
                            .drag
                            .as_ref()
                            .is_some_and(|drag| drag.pointer.active))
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
                                el.child(layer().opacity(amount).child(draw_icon(
                                    Icon::Pause,
                                    13.,
                                    accent,
                                )))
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
                            .text_color(rgb(if is_current {
                                palette().accent
                            } else {
                                palette().text
                            }))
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
            .map(|row| {
                if search_row {
                    row.on_mouse_up(
                        MouseButton::Right,
                        Self::search_track_menu(t_rclick, Some((page, i)), cx),
                    )
                } else {
                    row.on_mouse_down(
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
                }
            })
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
                            if liked {
                                palette().accent
                            } else {
                                palette().muted
                            },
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
                    .when(page != Page::Queue, |el| {
                        el.child(
                            keyboard_control(icon_btn(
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
                            ))
                            .tooltip(control_tooltip("More options")),
                        )
                    }),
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
            || self.theme_reorder.has_press()
            || limit <= px(0.)
        {
            self.main_wheel = None;
            return;
        }

        cx.stop_propagation();
        let delta = event.delta.pixel_delta(window.line_height()).y;
        self.main_wheel = WheelMotion::retarget(
            self.main_wheel.take(),
            self.scroll.offset().y,
            limit,
            delta,
            0.105,
        );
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
            Page::Profile => self
                .render_listener(compact, side_width, window, cx)
                .into_any_element(),
            Page::Friend(peer) => self
                .render_friend_profile(peer, side_width, window, cx)
                .into_any_element(),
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
                        Page::TransitionMix => {
                            "Like or play at least two different songs to build this mix."
                        }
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
                            .when(
                                matches!(
                                    page,
                                    Page::Liked
                                        | Page::Playlist(_)
                                        | Page::Recent
                                        | Page::Downloads
                                        | Page::TransitionMix
                                ),
                                |el| el.child(self.find_music_button(cx)),
                            ),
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
                    .child(
                        self.navigation_motion
                            .render(content, self.library.data.lyrics.reduce_motion),
                    ),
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
        let page = self.page;
        let count = indices.len();
        let height = px(if page == Page::Search {
            60.
        } else {
            TRACK_ROW_HEIGHT
        });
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
            let position_key = animate_downloads
                .then(|| ("download-row-order", crate::core::app::key_hash(&track.id)));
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
}

impl Render for Desk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui_font = self.library.data.ui_font;
        if !self.loaded_ui_fonts.contains(&ui_font) {
            self.loaded_ui_fonts.push(ui_font);
            if let Err(error) = crate::ui::fonts::load_ui_fonts(cx.text_system(), [ui_font]) {
                eprintln!("Failed to load {}: {error}", ui_font.label());
            }
        }
        if !self.loaded_font_previews
            && self.page == Page::Settings
            && self.settings_section == SettingsSection::Appearance
        {
            self.loaded_font_previews = true;
            let missing = crate::ui::fonts::UiFont::OPTIONS
                .into_iter()
                .filter(|font| !self.loaded_ui_fonts.contains(font));
            if let Err(error) = crate::ui::fonts::load_ui_font_previews(cx.text_system(), missing) {
                eprintln!("Failed to load the font previews: {error}");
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
        #[cfg(target_os = "windows")]
        theme::sync_window_border(window, &mut self.window_border_color);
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
        let topbar = (!fullscreen_theater)
            .then(|| DeskPanes::cached(&self.panes.titlebar, div().h(px(60.)).flex_shrink_0()));
        let sidebar = (!fullscreen_theater).then(|| {
            DeskPanes::cached(
                &self.panes.sidebar,
                div().w(px(side_width)).min_h_0().flex_shrink_0(),
            )
        });
        let main = if self.page == Page::Home {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .bg(rgb(palette().panel))
                .child(DeskPanes::cached(
                    &self.panes.home_backdrop,
                    div().absolute().inset_0(),
                ))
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
                .child(DeskPanes::cached(
                    &self.panes.lyrics_backdrop,
                    div().absolute().inset_0(),
                ))
                .child(DeskPanes::cached(&self.panes.lyrics, div().size_full()))
                .into_any_element()
        } else {
            if self.page == Page::Profile && self.listener_view.minute_changed() {
                let pane = self.panes.main.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(pane));
            }
            DeskPanes::cached(&self.panes.main, div().flex_1().min_w_0().min_h_0())
        };
        let player_bar = DeskPanes::cached(
            &self.panes.transport,
            div().w_full().h(px(78.)).flex_shrink_0(),
        );
        let show_mini = self.page != Page::Lyrics && self.library.data.lyrics.mini;
        let has_mini = show_mini && self.has_mini_lyrics();
        let mini_amount = self.mini_lyrics_motion.update(
            has_mini,
            self.library.data.lyrics.reduce_motion,
            window,
        );
        let mini_lyrics = mini_amount.map(|amount| {
            div()
                .h((px(54.) + gpui::px(1.)) * amount)
                .flex_shrink_0()
                .overflow_hidden()
                .child(motion::pointer_events(
                    div().size_full().opacity(amount).child(DeskPanes::cached(
                        &self.panes.mini_lyrics,
                        div().size_full(),
                    )),
                    show_mini,
                ))
        });
        let dialog = self.render_dialog(window, cx);
        let invite =
            self.render_listening_invite(fullscreen_theater, mini_amount.unwrap_or(0.), window, cx);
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

        if show_lyrics
            && self.state.playing
            && !window.is_minimized()
            && let Some(delay) = self.next_lyric_delay()
        {
            Self::schedule_playback_tick(
                &mut self.lyric_tick,
                delay,
                |desk| {
                    let entity = if desk.page == Page::Lyrics {
                        desk.panes.lyrics.entity_id()
                    } else {
                        desk.panes.mini_lyrics.entity_id()
                    };
                    (&mut desk.lyric_tick, entity)
                },
                cx,
            );
        } else {
            self.lyric_tick.take();
        }

        let travel = |back| {
            cx.listener(move |s, _: &gpui::MouseUpEvent, _, cx| {
                if s.dialog.is_none()
                    && s.drag.is_none()
                    && s.listener_name.is_none()
                    && s.theme_edit.is_none()
                    && s.theater.number_edit.is_none()
                    && s.theater.offset_input.is_none()
                {
                    s.travel(back);
                    cx.notify();
                }
            })
        };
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
            .on_mouse_up(
                MouseButton::Navigate(gpui::NavigationDirection::Back),
                travel(true),
            )
            .on_mouse_up(
                MouseButton::Navigate(gpui::NavigationDirection::Forward),
                travel(false),
            )
            .on_mouse_move(cx.listener(|s, e: &gpui::MouseMoveEvent, window, cx| {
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
            }))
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

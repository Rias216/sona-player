#![windows_subsystem = "windows"]
#[cfg(feature = "profiling")]
mod profile;

macro_rules! profile_scope {
    ($name:literal) => {
        #[cfg(feature = "profiling")]
        let _span = {
            static SITE: crate::profile::Site = crate::profile::Site::new(concat!(module_path!(), "::", $name));
            SITE.enter()
        };
    };
}
mod art;
mod audio;
mod catalog;
mod compat;
mod discord;
mod downloads;
mod engine;
mod fonts;
mod icons;
mod library;
mod lyrics;
mod mixes;
mod mp4;
mod net;
mod player;
mod playlist_import;
mod social;
mod stream;
mod view;

use anyhow::{Context as _, Result};
use catalog::{
    AlbumDetails, ArtistProfile, ArtistRelease, Catalog, RelatedArtist, SearchResults, Track, TrackData,
};
use gpui::{prelude::*, *};
use library::{
    Collection, FollowedArtist, Library, PlaybackPreferences, Repeat, ResumePoint,
    SearchHistoryEntry, ShuffleMode,
};
use player::{Event, Message, State};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    io::BufRead,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, mpsc::Sender},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    Audio,
    Appearance,
    Lyrics,
    Integrations,
    Shortcuts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Browse,
    Radio,
    Featured,
    Search,
    Liked,
    Playlists,
    Playlist(u64),
    Albums,
    Artists,
    Artist(u64),
    Album(u64),
    Queue,
    Recent,
    Profile,
    Friend(nostr::prelude::PublicKey),
    Mixes,
    Mix(usize),
    TransitionMix,
    Station(usize),
    Downloads,
    Settings,
    Lyrics,
}

struct NavigationEntry {
    page: Page,
    scroll: Point<Pixels>,
}

fn key_hash(value: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in value.trim().bytes() {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[derive(Default)]
struct ArtistPageState {
    name: String,
    browse_id: Option<String>,
    fallback_avatar: String,
    loading: bool,
    error: Option<String>,
    shown_error: Option<String>,
    error_motion: view::MeasuredReveal,
    profile: Option<ArtistProfile>,
    tracks: Vec<Track>,
    plays: Vec<String>,
    show_all_popular: bool,
    popular_motion: view::Reveal,
    discography_tab: usize,
    discography_changed: Option<Instant>,
    profile_arrived: Option<(Instant, Rc<[Track]>)>,
}

#[derive(Clone, Default)]
struct AlbumPageState {
    browse_id: String,
    title: String,
    artist: String,
    artist_credits: Vec<catalog::ArtistCredit>,
    subtitle: String,
    cover: String,
    loading: bool,
    error: Option<String>,
    tracks: Vec<Track>,
    details_arrived: Option<Instant>,
}

#[derive(Clone, Copy)]
enum NotificationKind {
    Activity,
    Download,
    Playback,
    Friends,
    ListenTogether,
}

#[derive(Clone)]
struct Notification {
    id: u64,
    at: u64,
    kind: NotificationKind,
    message: String,
}

struct ActionNotice {
    message: String,
    expiry: Option<Task<()>>,
    reveal: view::Reveal,
    changed_at: Option<Instant>,
}

enum PreloadJob {
    Artist {
        key: u64,
        name: String,
        browse_id: Option<String>,
    },
    Album {
        key: u64,
        browse_id: String,
        artist: String,
        title: String,
        cover: String,
    },
}

#[derive(Clone, Copy)]
enum Drag {
    Seek,
    Volume { initial: f64, audible: f64 },
    Sidebar { start: Pixels, width: f32 },
}

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(160);
const SEARCH_PRELOAD_COUNT: usize = 2;
const SEARCH_HISTORY_LIMIT: usize = 7;
const SEARCH_SUGGESTIONS: [&str; 4] = [
    "Daft Punk Get Lucky",
    "Kavinsky Nightcall",
    "Tame Impala Currents",
    "Nujabes Feather",
];
const UI_SCALE: f32 = 0.84;

#[derive(Clone)]
enum Dialog {
    Track(Track, Option<(Page, usize)>, Point<Pixels>),
    Sidebar(library::SidebarItem, Point<Pixels>),
    Friend(nostr::prelude::PublicKey, Point<Pixels>),
    ProfileAvatar(Point<Pixels>),
    ProfileBanner(Point<Pixels>),
    ProfileBannerCrop(view::BannerCrop),
    OverviewCardSize(library::OverviewPanel, Point<Pixels>),
    AddTo(Track, Point<Pixels>),
    PlaylistEditor(PlaylistEditor, Point<Pixels>),
    Delete(u64),
    Notifications,
    ListeningSession,
    SendSong(Track, Rc<RefCell<view::ShareDraft>>),
    ReceivedSong(Arc<social::ReceivedShare>),
}

#[derive(Clone)]
enum PlaylistEditor {
    New(Option<Track>),
    Rename(u64),
    Import(PlaylistImport),
    Saved(u64),
}

#[derive(Clone)]
enum PlaylistImport {
    Link,
    Loading {
        request: Option<Arc<()>>,
        source: &'static str,
        progress: playlist_import::Progress,
        started: Instant,
    },
    Review(Rc<playlist_import::ImportedPlaylist>),
}

#[derive(Default)]
struct Input {
    value: String,
    cursor: usize,
    anchor: Option<usize>,
}
impl Input {
    fn set(&mut self, value: String, selected: bool) {
        self.cursor = value.len();
        self.value = value;
        self.anchor = selected.then_some(0);
    }

    fn selection(&self) -> Option<std::ops::Range<usize>> {
        let anchor = self.anchor.filter(|&anchor| anchor != self.cursor)?;
        Some(anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    fn select_all(&mut self) {
        self.cursor = self.value.len();
        self.anchor = Some(0);
    }

    fn replace(&mut self, range: std::ops::Range<usize>, text: &str) {
        self.cursor = range.start + text.len();
        self.value.replace_range(range, text);
        self.anchor = None;
    }

    fn key(&mut self, key: &Keystroke, cx: &App) {
        self.edit_key(key, cx, false, usize::MAX);
    }

    fn edit_key(&mut self, key: &Keystroke, cx: &App, multiline: bool, max_chars: usize) {
        use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

        if key.modifiers.alt || key.modifiers.platform {
            return;
        }

        let previous = || {
            if key.modifiers.control {
                self.value[..self.cursor]
                    .unicode_word_indices()
                    .next_back()
                    .map_or(0, |(start, _)| start)
            } else {
                GraphemeCursor::new(self.cursor, self.value.len(), true)
                    .prev_boundary(&self.value, 0)
                    .ok()
                    .flatten()
                    .unwrap_or(0)
            }
        };
        let next = || {
            if key.modifiers.control {
                self.value
                    .unicode_word_indices()
                    .find(|&(start, _)| start > self.cursor)
                    .map_or(self.value.len(), |(start, _)| start)
            } else {
                GraphemeCursor::new(self.cursor, self.value.len(), true)
                    .next_boundary(&self.value, 0)
                    .ok()
                    .flatten()
                    .unwrap_or(self.value.len())
            }
        };

        let selection = self.selection();
        let collapse = !key.modifiers.shift && !key.modifiers.control;
        let destination = match key.key.as_str() {
            "left" if collapse && selection.is_some() => {
                selection.as_ref().map(|range| range.start)
            }
            "right" if collapse && selection.is_some() => selection.as_ref().map(|range| range.end),
            "left" => Some(previous()),
            "right" => Some(next()),
            "home" => Some(0),
            "end" => Some(self.value.len()),
            _ => None,
        };
        if let Some(cursor) = destination {
            self.anchor = key
                .modifiers
                .shift
                .then_some(self.anchor.unwrap_or(self.cursor));
            self.cursor = cursor;
            return;
        }

        let insert = match (key.modifiers.control, key.key.as_str()) {
            (_, "backspace") => {
                let range = selection.unwrap_or_else(|| previous()..self.cursor);
                self.replace(range, "");
                return;
            }
            (_, "delete") => {
                let range = selection.unwrap_or_else(|| self.cursor..next());
                self.replace(range, "");
                return;
            }
            (true, "a") => {
                self.select_all();
                return;
            }
            (true, "c" | "x") => {
                if let Some(range) = selection {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        self.value[range.clone()].to_owned(),
                    ));
                    if key.key == "x" {
                        self.replace(range, "");
                    }
                }
                return;
            }
            (true, "v") => cx.read_from_clipboard().and_then(|item| item.text()),
            (true, _) => None,
            (false, "space") => Some(" ".into()),
            (false, "enter") if multiline => Some("\n".into()),
            (false, _) => key.key_char.clone(),
        };
        if let Some(insert) = insert {
            let range = selection.unwrap_or(self.cursor..self.cursor);
            let remaining = max_chars.saturating_sub(
                self.value[..range.start].chars().count() + self.value[range.end..].chars().count(),
            );
            let text: String = insert
                .chars()
                .filter(|c| !c.is_control() || (multiline && *c == '\n'))
                .take(remaining.min(2048))
                .collect();
            if !text.is_empty() {
                self.replace(range, &text);
            }
        }
    }
}

struct Desk {
    focus: FocusHandle,
    search_focus: FocusHandle,
    page: Page,
    history: Vec<NavigationEntry>,
    forward: Vec<NavigationEntry>,
    search_input: Input,
    playlist_input: Input,
    listener_name: Option<Input>,
    listener_view: view::ListenerView,
    theme_edit: Option<view::ThemePicker>,
    theme_picker_motion: [view::ThemePickerMotion; 3],
    theme_row_motion: [view::MeasuredReveal; 3],
    theme_motion: view::ThemeMotion,
    window_border_color: Option<u32>,
    editing_search: bool,
    dialog: Option<Dialog>,
    dialog_keys: view::DialogKeys,
    featured: Vec<Track>,
    starters: Vec<Track>,
    mixes: [mixes::Mix; 3],
    transition_mix: Vec<Track>,
    daily_day: u64,
    mix_discovery: mixes::MixDiscovery,
    mix_jobs: async_channel::Sender<mixes::MixJob>,
    audience_jobs: async_channel::Sender<Track>,
    stations: [Vec<Track>; 3],
    downloads: downloads::Downloads,
    offline_tracks: Vec<Track>,
    pending_downloads: Vec<Track>,
    download_motion: view::DownloadMotion,
    notifications: VecDeque<Notification>,
    next_notification_id: u64,
    notifications_unread: bool,
    notification_motion: view::NotificationMotion,
    share_media: Option<view::ShareMedia>,
    last_listened: Option<String>,
    found: Vec<Track>,
    found_artists: Vec<RelatedArtist>,
    library: Collection,
    library_index: view::LibraryIndex,
    liked_ids: HashSet<String>,
    artists: HashMap<u64, ArtistPageState>,
    album_lookup: HashMap<String, Vec<(String, String, ArtistRelease)>>,
    albums: HashMap<u64, AlbumPageState>,
    catalog: Catalog,
    events_tx: async_channel::Sender<Event>,
    preload_tx: async_channel::Sender<PreloadJob>,
    queue: Vec<Track>,
    upcoming: Vec<Track>,
    queue_motion: view::QueueMotion,
    playback_cycle: Vec<Track>,
    played: Vec<Track>,
    context: Page,
    shuffle: ShuffleMode,
    repeat: Repeat,
    session_taste: mixes::SessionTaste,
    volume: f64,
    audible_volume: f64,
    search: async_channel::Sender<Option<(u64, String)>>,
    search_query: String,
    search_debounce: Option<Task<()>>,
    search_pending: bool,
    search_failed: bool,
    search_selection: Option<usize>,
    search_scroll: ScrollHandle,
    search_bounds: Cell<Option<Bounds<Pixels>>>,
    search_motion: view::PopupHeight,
    search_results_at: Option<Instant>,
    search_pending_since: Option<Instant>,
    progress_display: Option<view::ProgressDisplay>,
    mini_lyrics_motion: view::Reveal,
    volume_motion: Option<view::Tween>,
    seek_hover_motion: std::rc::Rc<std::cell::RefCell<view::Tween>>,
    dialog_motion: Option<view::DialogMotion>,
    theater_settings_motion: view::Reveal,
    theater_versions_motion: view::Reveal,
    request: u64,
    notice: String,
    feedback: String,
    action_notice: Option<ActionNotice>,
    player: Sender<Message>,
    state: State,
    updated: Instant,
    panes: view::DeskPanes,
    loaded_ui_fonts: Vec<fonts::UiFont>,
    playback_clock: Entity<()>,
    lyric_tick: Option<(Instant, Task<()>)>,
    transport_tick: Option<(Instant, Task<()>)>,
    covers: art::Covers,
    scroll: ScrollHandle,
    main_wheel: Option<view::WheelMotion>,
    track_rows_top: [Option<Pixels>; 2],
    seek_bar: Cell<Option<Bounds<Pixels>>>,
    vol_bar: Cell<Option<Bounds<Pixels>>>,
    seek_focus: FocusHandle,
    volume_focus: FocusHandle,
    drag: Option<Drag>,
    settings_slider_drag: Option<&'static str>,
    drag_seek: Option<f64>,
    seek_preview: Option<f64>,
    sidebar_drag_width: Option<f32>,
    sidebar_motion: Option<(f32, Instant)>,
    sidebar_customizing: bool,
    sidebar_scroll: gpui::ScrollHandle,
    sidebar_reorder: view::ReorderList<library::SidebarItem>,
    sidebar_settings_reorder: view::ReorderList<library::SidebarItem>,
    home_motion: view::HomeMotion,
    navigation_motion: view::NavigationMotion,
    settings_tab_changed: Option<Instant>,
    lyrics: lyrics::Loader,
    discord: Option<discord::Service>,
    discord_status: discord::Status,
    discord_lyric_tick: Option<Task<()>>,
    social: social::Social,
    listening_invite_motion: view::ListeningInviteMotion,
    session_panel_motion: view::SessionPanelMotion,
    theater: lyrics::TheaterState,
    settings_section: SettingsSection,
    last_preload: Option<String>,
    last_warm: Option<String>,
    hover_warm: Option<(String, Task<()>)>,
    benchmark: bool,
    benchmark_foreground: bool,
}

fn timestamp(v: f64) -> String {
    let s = v.max(0.) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

impl Desk {
    fn download(&mut self, track: Track, cx: &mut Context<Self>) {
        self.dialog = None;
        if self.downloads.path(&track.id).is_some()
            || self
                .pending_downloads
                .iter()
                .any(|pending| pending.id == track.id)
        {
            return;
        }
        if self.player.send(Message::Download(track.clone())).is_ok() {
            self.pending_downloads.push(track);
            if self.page != Page::Downloads {
                self.show_action_notice("Download started", cx);
            }
        } else {
            self.add_notification_as(NotificationKind::Download, "Could not start the download".into());
        }
    }

    fn download_finished(&mut self, track: Track, result: Result<()>, cx: &mut Context<Self>) {
        self.pending_downloads
            .retain(|pending| pending.id != track.id);
        let message = match result {
            Ok(()) => {
                self.refresh_downloads();
                format!("Downloaded {}", track.title)
            }
            Err(error) => {
                eprintln!("Download failed for {}: {error:#}", track.id);
                self.show_action_notice("Download failed. Try again from the song’s menu.", cx);
                format!("Couldn’t download {}", track.title)
            }
        };
        self.add_notification_as(NotificationKind::Download, message);
    }

    fn remove_download(&mut self, track: &Track, cx: &mut Context<Self>) {
        match self.downloads.remove(&track.id) {
            Ok(()) => {
                self.refresh_downloads();
                self.upcoming
                    .retain(|next| next.id != track.id || self.context != Page::Downloads);
                self.sync_preload();
                self.show_action_notice("Download removed", cx);
            }
            Err(error) => {
                eprintln!("Could not remove download {}: {error:#}", track.id);
                self.show_action_notice("Couldn’t remove download", cx);
                self.add_notification_as(NotificationKind::Download, format!("Couldn’t remove {}", track.title));
            }
        }
        self.dialog = None;
    }

    fn refresh_downloads(&mut self) {
        let tracks = self.downloads.tracks();
        if self.page == Page::Downloads && !self.library.data.lyrics.reduce_motion {
            self.download_motion.library_changed(&self.offline_tracks, &tracks);
        }
        self.offline_tracks = tracks;
    }

    fn add_notification(&mut self, message: String) {
        self.add_notification_as(NotificationKind::Activity, message);
    }

    fn add_notification_as(&mut self, kind: NotificationKind, message: String) {
        let open = matches!(self.dialog, Some(Dialog::Notifications));
        if !self
            .notifications
            .front()
            .is_some_and(|notice| notice.message == message)
        {
            self.next_notification_id = self.next_notification_id.wrapping_add(1);
            self.notifications.push_front(Notification {
                id: self.next_notification_id,
                at: library::unix_time_ms(),
                kind,
                message,
            });
            self.notifications.truncate(12);
        }
        self.notifications_unread |= !open;
    }

    fn show_action_notice(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let message = message.into();
        let reading_time = (1.2 + message.chars().count() as f32 / 18.).clamp(3., 8.);
        let expiry = cx.spawn(async move |desk, cx| {
            cx.background_executor().timer(Duration::from_secs_f32(reading_time)).await;
            let _ = desk.update(cx, |desk, cx| {
                if let Some(notice) = desk.action_notice.as_mut() {
                    notice.expiry.take();
                }
                cx.notify();
            });
        });
        if let Some(notice) = &mut self.action_notice {
            if notice.message != message {
                notice.changed_at = Some(Instant::now());
                notice.message = message;
            }
            notice.expiry = Some(expiry);
        } else {
            self.action_notice = Some(ActionNotice {
                message,
                expiry: Some(expiry),
                reveal: Default::default(),
                changed_at: None,
            });
        }
    }

    fn resume_home(&mut self) {
        if self.state.track.is_some() || self.size_of(Page::Queue) > 0 {
            self.toggle();
        } else if self.library.data.recent.is_empty() {
            self.play_from(Page::Home, 0);
        } else {
            let position = self.saved_position(&self.library.data.recent[0].id);
            self.play_from_at(Page::Recent, 0, position);
        }
    }

    fn saved_position(&self, track_id: &str) -> f64 {
        self.library
            .data
            .resume
            .as_ref()
            .filter(|resume| resume.track_id == track_id && resume.position.is_finite())
            .map_or(0., |resume| resume.position.max(0.))
    }

    fn remember_position(&mut self) {
        let Some(track) = self
            .state
            .track
            .as_ref()
            .filter(|track| track.id != "fixture")
        else {
            return;
        };
        if self.state.duration == 0. || self.last_listened.as_ref() != Some(&track.id) {
            return;
        }
        let elapsed = self.elapsed();
        let position = if elapsed + 0.5 >= self.state.duration {
            0.
        } else {
            elapsed
        };
        let track_id = track.id.clone();
        if let Err(error) = self.library.edit(move |library| {
            library.resume = Some(ResumePoint { track_id, position });
            Ok(())
        }) {
            self.add_notification(format!("Could not save playback position: {error}"));
        }
    }

    fn record_recent(&mut self, track: Track) {
        if self.last_listened.as_ref() == Some(&track.id) || track.id == "fixture" {
            return;
        }
        self.last_listened = Some(track.id.clone());
        if self
            .edit(move |library| {
                let count = library.taste.plays.entry(track.id.clone()).or_default();
                *count = count.saturating_add(1);
                library.recent.retain(|old| old.id != track.id);
                library.recent.insert(0, track);
                library.recent.truncate(100);
                Ok(())
            })
            .is_some()
        {
            self.ensure_daily_mixes();
            self.warm_mix_seeds();
            if self.page == Page::Home {
                self.warm_recent_albums();
            }
        }
    }

    fn search_for(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Page::Search);
        self.open_search(window);
        self.search_input.set(query, false);
        self.update_search(true, cx);
        self.close_search();
    }

    fn open_search(&mut self, window: &mut Window) {
        if self.page == Page::Lyrics && window.is_fullscreen() {
            self.navigate(Page::Search);
        }
        self.search_focus.focus(window);
        self.dialog = None;
        self.theater.number_edit = None;
        self.theater.offset_input = None;
        self.theater.offset_invalid = false;
        self.feedback.clear();
        if !self.editing_search {
            self.editing_search = true;
            if !self.search_pending && !self.found.is_empty() {
                self.warm_search_results();
            }
        }
    }
    fn close_search(&mut self) {
        if self.editing_search {
            if self.page != Page::Search {
                let _ = self.player.send(Message::WarmSearch(Vec::new()));
            }
        }
        self.editing_search = false;
        self.search_input.anchor = None;
        self.search_selection = None;
    }
    fn navigate(&mut self, page: Page) {
        self.close_search();
        if self.page != page {
            self.history.push(NavigationEntry {
                page: self.page,
                scroll: self.scroll.offset(),
            });
            self.forward.clear();
            self.enter_page(page);
        }
        self.dialog = None;
        self.feedback.clear();
    }
    fn travel(&mut self, back: bool) {
        let current = NavigationEntry {
            page: self.page,
            scroll: self.scroll.offset(),
        };
        let (from, to) = if back {
            (&mut self.history, &mut self.forward)
        } else {
            (&mut self.forward, &mut self.history)
        };
        if let Some(entry) = from.pop() {
            to.push(current);
            self.close_search();
            self.enter_page(entry.page);
            self.scroll.set_offset(entry.scroll);
            self.dialog = None;
            self.feedback.clear();
        }
    }
    fn toggle_panel(&mut self, page: Page) {
        if self.page != page {
            self.navigate(page);
        } else if self.history.is_empty() {
            self.navigate(Page::Home);
        } else {
            self.travel(true);
        }
    }
    fn enter_page(&mut self, page: Page) {
        if self.context != Page::TransitionMix
            && (matches!(page, Page::Mixes | Page::Browse)
                || (page == Page::TransitionMix && !matches!(self.page, Page::Mixes | Page::Browse)))
        {
            self.transition_mix = mixes::transition_mix(&self.library.data, mixes::current_day());
        }
        self.theater_settings_motion = Default::default();
        self.theater_versions_motion = Default::default();
        self.theme_edit = None;
        self.theme_picker_motion = Default::default();
        self.listener_name = None;
        self.settings_slider_drag = None;
        if page != Page::Settings {
            self.sidebar_settings_reorder.cancel();
        }
        self.theater.number_edit = None;
        if page != Page::Profile {
            self.listener_view.reset_hover();
            if self.page == Page::Profile {
                self.listener_view.stop_tab_transition();
                self.listener_view.reset_list_motion();
            }
        }
        if self.page == Page::Search {
            let _ = self.player.send(Message::WarmSearch(Vec::new()));
        }
        self.hover_warm = None;
        self.lyric_tick.take();
        if page == Page::Lyrics {
            self.theater.entered = Some(Instant::now());
            self.theater.last_frame = None;
            self.ensure_lyrics(false);
        }
        if self.page == Page::Lyrics && page != Page::Lyrics {
            self.theater.offset_input = None;
            self.theater.version_changed_at = None;
            self.theater.last_frame = None;
            self.theater.painted_lyrics.borrow_mut().clear();
            self.theater.settings_open = false;
            self.theater.versions_open = false;
        }
        if self.page == Page::Home && page != Page::Home {
            self.home_motion.reset();
        }
        if self.page == Page::Queue && page != Page::Queue {
            self.queue_motion = Default::default();
        }
        match self.page {
            Page::Downloads => self.download_motion = Default::default(),
            Page::Artist(key) => {
                if let Some(artist) = self.artists.get_mut(&key) {
                    artist.profile_arrived = None;
                }
            }
            Page::Album(key) => {
                if let Some(album) = self.albums.get_mut(&key) {
                    album.details_arrived = None;
                }
            }
            _ => {}
        }
        self.page = page;
        self.navigation_motion
            .begin(!self.library.data.lyrics.reduce_motion && page != Page::Lyrics);
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.main_wheel = None;
        self.track_rows_top = [None; 2];
        match page {
            Page::Home | Page::Mixes | Page::Radio | Page::Mix(_) | Page::Station(_) => {
                self.ensure_daily_mixes();
                if page == Page::Home {
                    self.warm_recent_albums();
                }
            }
            Page::Downloads => self.offline_tracks = self.downloads.tracks(),
            Page::Liked | Page::Playlist(_) | Page::Album(_) => self.warm_index(0),
            Page::Artist(key) => {
                self.warm_index(0);
                let album = self.artists.get(&key).and_then(|artist| {
                    let release = artist.profile.as_ref()?.albums.first()?;
                    Some((artist.name.clone(), release.clone()))
                });
                if let Some((artist_name, release)) = album {
                    self.preload_album(release, artist_name);
                }
            }
            Page::Artists => self.preload_library_artists(),
            Page::Profile => self.backfill_listener_genres(),
            Page::Search if !self.search_pending && !self.found.is_empty() => {
                self.warm_search_results()
            }
            _ => {}
        }
    }
    fn prepare_artist(
        &mut self,
        name: String,
        browse_id: Option<String>,
        fallback_avatar: Option<String>,
        priority: bool,
    ) -> Option<u64> {
        let trimmed = name.trim().to_owned();
        if trimmed.is_empty() && browse_id.as_deref().unwrap_or_default().is_empty() {
            return None;
        }
        let key_src = if trimmed.is_empty() {
            browse_id.clone().unwrap_or_default()
        } else {
            trimmed.clone()
        };
        let key = key_hash(&key_src);
        let needs_fetch = {
            let entry = self.artists.entry(key).or_insert_with(|| ArtistPageState {
                name: trimmed.clone(),
                ..Default::default()
            });
            if !trimmed.is_empty() && entry.name.is_empty() {
                entry.name = trimmed.clone();
            }
            if let Some(id) = browse_id.as_ref().filter(|id| !id.is_empty())
                && entry.browse_id.is_none()
            {
                entry.browse_id = Some(id.clone());
            }
            if let Some(avatar) = fallback_avatar.as_ref().filter(|u| !u.is_empty())
                && entry.fallback_avatar.is_empty()
            {
                entry.fallback_avatar = avatar.clone();
            }
            if priority && entry.tracks.is_empty() {
                let mut seen = HashSet::new();
                for track in self
                    .library
                    .data
                    .recent
                    .iter()
                    .chain(&self.library.data.liked)
                    .chain(self.library.data.playlists.iter().flat_map(|p| &p.tracks))
                    .chain(&self.starters)
                    .chain(&self.featured)
                {
                    if track.credits_cow().iter().any(|credit| {
                        credit.name.eq_ignore_ascii_case(&entry.name)
                            || entry
                                .browse_id
                                .as_ref()
                                .is_some_and(|id| id == &credit.browse_id)
                    }) && seen.insert(track.id.clone())
                    {
                        entry.tracks.push(track.clone());
                    }
                }
            }
            entry.profile.is_none() && !entry.loading && (priority || entry.error.is_none())
        };

        if needs_fetch {
            let (fetch_name, fetch_id) = {
                let entry = self.artists.get_mut(&key).unwrap();
                entry.loading = true;
                entry.error = None;
                (entry.name.clone(), entry.browse_id.clone())
            };
            if priority {
                let catalog = self.catalog.clone();
                let tx = self.events_tx.clone();
                thread::spawn(move || {
                    let result = catalog.fetch_artist(&fetch_name, fetch_id.as_deref());
                    let _ = tx.send_blocking(Event::Artist(key, result));
                });
            } else if self
                .preload_tx
                .try_send(PreloadJob::Artist {
                    key,
                    name: fetch_name,
                    browse_id: fetch_id,
                })
                .is_err()
                && let Some(entry) = self.artists.get_mut(&key)
            {
                entry.loading = false;
            }
        }
        Some(key)
    }
    fn preload_artist(
        &mut self,
        name: String,
        browse_id: Option<String>,
        fallback_avatar: Option<String>,
    ) {
        self.prepare_artist(name, browse_id, fallback_avatar, false);
    }
    fn open_artist(
        &mut self,
        name: String,
        browse_id: Option<String>,
        fallback_avatar: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(key) = self.prepare_artist(name, browse_id, fallback_avatar, true) {
            self.navigate(Page::Artist(key));
            cx.notify();
        }
    }
    fn prepare_album(
        &mut self,
        release: ArtistRelease,
        artist_name: String,
        priority: bool,
    ) -> Option<u64> {
        if release.browse_id.is_empty() {
            return None;
        }
        let key = key_hash(&release.browse_id);
        let needs_fetch = {
            let entry = self.albums.entry(key).or_insert_with(|| AlbumPageState {
                browse_id: release.browse_id.clone(),
                title: release.title.clone(),
                artist: artist_name.clone(),
                subtitle: release.subtitle.clone(),
                cover: release.thumbnail.clone(),
                ..Default::default()
            });
            entry.tracks.is_empty() && !entry.loading && (priority || entry.error.is_none())
        };
        if needs_fetch {
            let (bid, artist, title, cover) = {
                let entry = self.albums.get_mut(&key).unwrap();
                entry.loading = true;
                entry.error = None;
                (
                    entry.browse_id.clone(),
                    entry.artist.clone(),
                    entry.title.clone(),
                    entry.cover.clone(),
                )
            };
            if priority {
                let catalog = self.catalog.clone();
                let tx = self.events_tx.clone();
                thread::spawn(move || {
                    let result = catalog.fetch_album(&bid, &artist, &title, &cover);
                    let _ = tx.send_blocking(Event::Album(key, result));
                });
            } else if self
                .preload_tx
                .try_send(PreloadJob::Album {
                    key,
                    browse_id: bid,
                    artist,
                    title,
                    cover,
                })
                .is_err()
                && let Some(entry) = self.albums.get_mut(&key)
            {
                entry.loading = false;
            }
        }
        Some(key)
    }
    fn preload_album(&mut self, release: ArtistRelease, artist_name: String) {
        self.prepare_album(release, artist_name, false);
    }

    fn album_for_track(&self, track: &Track) -> Option<ArtistRelease> {
        if let Some(release) = track.album_release() {
            return Some(release);
        }
        if track.album.is_empty() {
            return None;
        }
        let candidates = self.album_lookup.get(&track.album.to_ascii_lowercase())?;
        let artists = track.credits_cow();
        candidates
            .iter()
            .find(|(browse_id, artist_name, _)| {
                artists.iter().any(|artist| {
                    (!artist.browse_id.is_empty() && artist.browse_id == *browse_id)
                        || artist.name.eq_ignore_ascii_case(artist_name)
                })
            })
            .map(|(_, _, release)| release.clone())
    }
    fn open_album(&mut self, release: ArtistRelease, artist_name: String, cx: &mut Context<Self>) {
        if let Some(key) = self.prepare_album(release, artist_name, true) {
            self.navigate(Page::Album(key));
            cx.notify();
        }
    }
    fn preload_library_artists(&mut self) {
        let mut seen = HashSet::new();
        let mut queue: Vec<(String, Option<String>, Option<String>)> = Vec::new();
        for followed in self.library.data.followed_artists.iter().take(10) {
            let norm = followed.name.trim().to_ascii_lowercase();
            if !norm.is_empty() && seen.insert(norm) {
                queue.push((
                    followed.name.clone(),
                    (!followed.browse_id.is_empty()).then(|| followed.browse_id.clone()),
                    (!followed.thumbnail.is_empty()).then(|| followed.thumbnail.clone()),
                ));
            }
        }
        for track in self
            .library
            .data
            .recent
            .iter()
            .chain(&self.library.data.liked)
            .chain(self.library.data.playlists.iter().flat_map(|p| &p.tracks))
            .chain(&self.starters)
        {
            if queue.len() >= 10 {
                break;
            }
            let norm = track.artist.trim().to_ascii_lowercase();
            if !norm.is_empty() && seen.insert(norm) {
                queue.push((
                    track.artist.clone(),
                    (!track.artist_id.is_empty()).then(|| track.artist_id.clone()),
                    None,
                ));
            }
        }
        for (name, bid, avatar) in queue {
            self.preload_artist(name, bid, avatar);
        }
    }
    fn warm_recent_albums(&mut self) {
        let mut seen = HashSet::new();
        // Resolve album links for the recent shelf. Other cards warm their detail on hover.
        let credits: Vec<_> = self.library.data.recent.iter()
            .take(12)
            .filter(|track| !track.album.is_empty() && self.album_for_track(track).is_none())
            .filter_map(|track| track.credits().into_iter().next())
            .filter(|credit| !credit.name.is_empty() && seen.insert(mixes::identity(&credit.name)))
            .take(6)
            .collect();
        for credit in credits {
            let browse_id = (!credit.browse_id.is_empty()).then_some(credit.browse_id);
            self.preload_artist(credit.name, browse_id, None);
        }
    }
    fn apply_artist_profile(
        &mut self,
        key: u64,
        result: Result<ArtistProfile>,
    ) {
        let visible = self.page == Page::Artist(key);
        let Some(entry) = self.artists.get_mut(&key) else {
            return;
        };
        if visible && entry.loading && !self.library.data.lyrics.reduce_motion {
            let visible_tracks = if entry.show_all_popular { 25 } else { 5 };
            entry.profile_arrived = Some((
                Instant::now(),
                entry.tracks.iter().take(visible_tracks).cloned().collect(),
            ));
        }
        entry.loading = false;
        match result {
            Ok(profile) => {
                if !profile.name.is_empty() {
                    entry.name = profile.name.clone();
                }
                if !profile.browse_id.is_empty() {
                    entry.browse_id = Some(profile.browse_id.clone());
                }
                if !profile.top_tracks.is_empty() {
                    entry.tracks = profile.top_tracks.iter().map(|t| t.track.clone()).collect();
                    entry.plays = profile.top_tracks.iter().map(|t| t.plays.clone()).collect();
                }
                let artist_name = entry.name.clone();
                let preload_album = visible.then(|| profile.albums.first().cloned()).flatten();
                for release in profile.albums.iter().chain(&profile.singles) {
                    if release.title.is_empty() {
                        continue;
                    }
                    let bucket = self
                        .album_lookup
                        .entry(release.title.to_ascii_lowercase())
                        .or_default();
                    if !bucket.iter().any(|(bid, pname, existing)| {
                        existing.browse_id == release.browse_id
                            && (*bid == profile.browse_id
                                || pname.eq_ignore_ascii_case(&profile.name))
                    }) {
                        bucket.push((
                            profile.browse_id.clone(),
                            profile.name.clone(),
                            release.clone(),
                        ));
                    }
                }
                let Some(entry) = self.artists.get_mut(&key) else {
                    return;
                };
                entry.profile = Some(profile);
                entry.error = None;

                if let Some(release) = preload_album {
                    self.preload_album(release, artist_name);
                }
                if visible {
                    self.warm_index(0);
                }
            }
            Err(error) => {
                entry.error = Some(error.to_string());
            }
        }
    }
    fn apply_album_details(
        &mut self,
        key: u64,
        result: Result<AlbumDetails>,
    ) {
        let Some(entry) = self.albums.get_mut(&key) else {
            return;
        };
        if self.page == Page::Album(key) && entry.loading && !self.library.data.lyrics.reduce_motion {
            entry.details_arrived = Some(Instant::now());
        }
        entry.loading = false;
        match result {
            Ok(details) => {
                if !details.title.is_empty() {
                    entry.title = details.title;
                }
                if !details.artist.is_empty() {
                    entry.artist = details.artist;
                }
                entry.artist_credits = details.artist_credits;
                if !details.subtitle.is_empty() {
                    entry.subtitle = details.subtitle;
                }
                if !details.cover.is_empty() {
                    entry.cover = details.cover;
                }
                entry.tracks = details.tracks;
                entry.error = None;
                if self.page == Page::Album(key) {
                    self.warm_index(0);
                }
            }
            Err(error) => {
                entry.error = Some(error.to_string());
            }
        }
    }
    fn shuffle_play(&mut self, page: Page) {
        let len = self.list(page).len();
        if len == 0 {
            return;
        }
        if self.shuffle == ShuffleMode::Off {
            self.shuffle = ShuffleMode::On;
            self.save_playback_preferences();
        }
        let start = fastrand::usize(..len);
        self.play_from(page, start);
    }
    fn is_following_artist(&self, name: &str, browse_id: &str) -> bool {
        self.library.data.followed_artists.iter().any(|artist| {
            (!browse_id.is_empty() && artist.browse_id == browse_id)
                || (!name.is_empty() && artist.name.eq_ignore_ascii_case(name))
        })
    }
    fn toggle_follow_artist(&mut self, name: String, browse_id: String, thumbnail: String) {
        self.edit(move |lib| {
            if let Some(pos) = lib.followed_artists.iter().position(|artist| {
                (!browse_id.is_empty() && artist.browse_id == browse_id)
                    || (!name.is_empty() && artist.name.eq_ignore_ascii_case(&name))
            }) {
                lib.followed_artists.remove(pos);
            } else {
                lib.followed_artists.insert(
                    0,
                    FollowedArtist {
                        name,
                        browse_id,
                        thumbnail,
                    },
                );
            }
            Ok(())
        });
    }
    fn size_of(&self, page: Page) -> usize {
        match page {
            Page::Queue => self.queue.len() + self.upcoming.len(),
            _ => self.list(page).len(),
        }
    }
    fn list(&self, page: Page) -> &[Track] {
        match page {
            Page::Home => &self.starters,
            Page::Recent => &self.library.data.recent,
            Page::Mix(index) => self
                .mixes
                .get(index)
                .map(|mix| mix.tracks.as_slice())
                .unwrap_or_default(),
            Page::TransitionMix => &self.transition_mix,
            Page::Station(index) => self
                .stations
                .get(index)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            Page::Downloads => &self.offline_tracks,
            Page::Featured => &self.featured,
            Page::Search => &self.found,
            Page::Liked => &self.library.data.liked,
            Page::Playlist(id) => self
                .library
                .data
                .playlists
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.tracks.as_slice())
                .unwrap_or_default(),
            Page::Artist(id) => self
                .artists
                .get(&id)
                .map(|a| a.tracks.as_slice())
                .unwrap_or_default(),
            Page::Album(id) => self
                .albums
                .get(&id)
                .map(|a| a.tracks.as_slice())
                .unwrap_or_default(),
            Page::Queue => &self.queue,
            _ => &[],
        }
    }
    fn track_at(&self, page: Page, i: usize) -> Option<&Track> {
        if page == Page::Queue && i >= self.queue.len() {
            self.upcoming.get(i - self.queue.len())
        } else {
            self.list(page).get(i)
        }
    }
    fn move_queue_track(&mut self, from: usize, id: &str, to: usize, target_id: &str) {
        if from == to
            || self
                .track_at(Page::Queue, from)
                .is_none_or(|track| track.id != id)
            || self
                .track_at(Page::Queue, to)
                .is_none_or(|track| track.id != target_id)
        {
            return;
        }
        let manual_len = self.queue.len();
        let track = if from < manual_len {
            self.queue.remove(from)
        } else {
            self.upcoming.remove(from - manual_len)
        };
        if to < manual_len {
            self.queue.insert(to.min(self.queue.len()), track);
        } else {
            self.upcoming
                .insert((to - manual_len).min(self.upcoming.len()), track);
        }
        self.sync_preload();
    }
    fn sync_preload_for(&mut self, current: Option<&Track>) {
        let next = if self.social.is_following()
            || self.social.playback_locked()
            || self.social.waiting_for_song()
        {
            None
        } else if self.repeat == Repeat::One {
            current.cloned()
        } else {
            self.queue
                .first()
                .or(self.upcoming.first())
                .or_else(|| {
                    (self.repeat == Repeat::All && self.shuffle == ShuffleMode::Off)
                        .then(|| self.playback_cycle.first())
                        .flatten()
                })
                .cloned()
        };
        let next_id = next.as_ref().map(|t| t.id.clone());
        if next_id != self.last_preload {
            self.last_preload = next_id;
            let _ = self.player.send(Message::Preload(next));
        }
    }
    fn sync_preload(&mut self) {
        let current = self.state.track.clone();
        self.sync_preload_for(current.as_ref());
    }
    fn warm_track(&mut self, t: Track) {
        if t.id != "fixture" && self.last_warm.as_deref() != Some(t.id.as_str()) {
            self.last_warm = Some(t.id.clone());
            let _ = self.player.send(Message::WarmTrack(t));
        }
    }
    fn warm_index(&mut self, i: usize) {
        if let Some(t) = self.track_at(self.page, i).cloned() {
            self.warm_track(t);
        }
    }
    fn warm_for_click(&mut self, i: usize) {
        let _ = self.player.send(Message::PrimeOutput);
        self.warm_index(i);
    }
    fn record_track_outcome(&mut self, track: &Track, ended: bool) {
        let listen_secs = if ended {
            self.state.duration.max(self.elapsed())
        } else {
            self.elapsed()
        };
        self.session_taste.record_outcome(track, listen_secs, ended);
    }

    fn request_endless_seed(&mut self, track: &Track) {
        if track.id != "fixture"
            && !track.id.is_empty()
            && !self.mix_discovery.requested.contains(&track.id)
            && self
                .mix_jobs
                .try_send(mixes::MixJob::Radio(track.clone()))
                .is_ok()
        {
            self.mix_discovery.requested.insert(track.id.clone());
        }
        if track.id != "fixture"
            && !track.id.is_empty()
            && !track.artist.is_empty()
            && !track.title.is_empty()
            && !self.mix_discovery.audience_requests.contains(&track.id)
            && self
                .library
                .data
                .taste
                .audience
                .get(&track.id)
                .is_none_or(|data| mixes::current_day().saturating_sub(data.day) >= 7)
            && let Ok(displaced) = self.audience_jobs.force_send(track.clone())
        {
            if let Some(old) = displaced {
                self.mix_discovery.audience_requests.remove(&old.id);
            }
            self.mix_discovery
                .audience_requests
                .insert(track.id.clone());
        }
        if let Some(credit) = track.credits().into_iter().next() {
            let key = mixes::identity(&credit.name);
            if !self.library.data.taste.genres.contains_key(&key)
                && !self.mix_discovery.genre_requests.contains(&key)
                && self
                    .mix_jobs
                    .try_send(mixes::MixJob::Genre(credit.name))
                    .is_ok()
            {
                self.mix_discovery.genre_requests.insert(key);
            }
        }
    }

    fn refresh_endless_queue(&mut self, current_override: Option<&Track>) {
        if self.shuffle != ShuffleMode::Endless {
            return;
        }
        let current = current_override.or(self.state.track.as_ref());
        self.upcoming = mixes::build_endless_queue(
            &self.session_taste,
            &self.library.data,
            &self.mix_discovery,
            &self.playback_cycle,
            &self.starters,
            &self.featured,
            &self.mixes,
            &self.stations,
            current,
            &self.queue,
            18,
        );
    }

    fn play(&mut self, t: Track) {
        self.play_at(t, 0.);
    }

    fn is_current_track(&self, id: &str) -> bool {
        self.state
            .track
            .as_ref()
            .is_some_and(|track| track.id == id)
    }

    fn play_at(&mut self, t: Track, position: f64) {
        self.play_at_with(t, position, Some(false), true);
    }

    fn playback_track(&self, track: Track) -> Track {
        let known = self
            .offline_tracks
            .iter()
            .find(|known| known.id == track.id)
            .or_else(|| self.library.data.listener.tracks.get(&track.id))
            .or_else(|| self.library.data.recent.iter().find(|known| known.id == track.id));
        match known {
            Some(known) => track.with_known_metadata(known),
            None => track,
        }
    }

    fn play_at_with(&mut self, t: Track, position: f64, ended: Option<bool>, selected: bool) {
        if !self.take_playback_control() {
            return;
        }
        let t = self.playback_track(t);
        self.record_track_switch(&t, ended, selected);
        self.start_dj_song(&t);
        let message = if position > 0. {
            Message::Resume(t.clone(), position)
        } else {
            Message::Play(t.clone())
        };
        let _ = self.player.send(message);
        self.sync_preload_for(Some(&t));
    }
    fn record_track_switch(&mut self, t: &Track, ended: Option<bool>, selected: bool) {
        if let Some(old) = self.state.track.clone().filter(|old| old.id != t.id) {
            if let Some(ended) = ended {
                self.record_track_outcome(&old, ended);
            }
            self.played.push(old);
            if self.played.len() > 100 {
                self.played.remove(0);
            }
        }
        self.session_taste.record_play(t, selected);
        if self.shuffle == ShuffleMode::Endless {
            self.request_endless_seed(t);
            self.refresh_endless_queue(Some(t));
        }
        self.close_search();
        self.last_warm = Some(t.id.clone());
    }

    fn on_song_blended(&mut self, old: Track, next: Track) {
        let manual = self.queue.first().is_some_and(|t| t.id == next.id);
        if manual {
            self.queue.remove(0);
        } else if self.upcoming.first().is_some_and(|t| t.id == next.id) {
            self.upcoming.remove(0);
        } else if self.queue.is_empty()
            && self.upcoming.is_empty()
            && self.repeat == Repeat::All
            && self.shuffle == ShuffleMode::Off
            && self.playback_cycle.first().is_some_and(|t| t.id == next.id)
        {
            self.upcoming = self.playback_cycle[1..].to_vec();
        }
        if self.state.track.as_ref().is_some_and(|t| t.id == old.id) {
            self.record_track_switch(&next, Some(true), manual);
        }
        self.sync_preload_for(Some(&next));
    }

    fn play_from(&mut self, page: Page, i: usize) {
        self.play_from_at(page, i, 0.);
    }

    fn play_from_at(&mut self, page: Page, i: usize, position: f64) {
        if self.social.playback_locked() {
            return;
        }
        let Some(t) = self.track_at(page, i).cloned() else {
            return;
        };
        if page == Page::Queue {
            if i < self.queue.len() {
                self.queue.drain(..=i);
            } else {
                self.upcoming.drain(..=i - self.queue.len());
                self.queue.clear();
            }
        } else {
            if page == Page::TransitionMix {
                self.set_shuffle(ShuffleMode::Off);
            }
            self.context = page;
            self.playback_cycle = self.list(page).to_vec();
            match self.shuffle {
                ShuffleMode::On => {
                    self.upcoming.clone_from(&self.playback_cycle);
                    self.upcoming.remove(i);
                    fastrand::shuffle(&mut self.upcoming);
                }
                ShuffleMode::Endless => {
                    self.upcoming.clear();
                }
                ShuffleMode::Off => {
                    self.upcoming = self.playback_cycle[i + 1..].to_vec();
                }
            }
        }
        self.play_at(t, position);
    }
    fn play_index(&mut self, i: usize) {
        self.play_from(self.page, i);
    }
    fn play_track_row(&mut self, page: Page, index: usize, id: &str) {
        if self
            .track_at(page, index)
            .is_some_and(|track| track.id == id)
        {
            if page != Page::Queue && self.is_current_track(id) {
                self.toggle();
            } else {
                self.play_from(page, index);
            }
        }
    }
    fn enqueue(&mut self, track: Track, next: bool, cx: &mut Context<Self>) {
        if next {
            self.queue.insert(0, track);
        } else {
            self.queue.push(track);
        }
        self.sync_preload();
        self.show_action_notice(
            if next {
                "Added to play next"
            } else {
                "Added to queue"
            },
            cx,
        );
    }
    fn next(&mut self, ended: bool) {
        if (ended && (self.social.is_following() || self.social.waiting_for_song()))
            || !self.take_playback_control()
        {
            return;
        }
        if ended && self.repeat == Repeat::One {
            if let Some(t) = self.state.track.clone() {
                self.play_at_with(t, 0., None, false);
            }
            return;
        }
        if !self.queue.is_empty() {
            let t = self.queue.remove(0);
            self.play_at_with(t, 0., Some(ended), true);
            return;
        }
        if self.shuffle == ShuffleMode::Endless {
            if let Some(old) = self.state.track.clone() {
                self.record_track_outcome(&old, ended);
            }
            self.refresh_endless_queue(None);
            if !self.upcoming.is_empty() {
                let t = self.upcoming.remove(0);
                self.play_at_with(t, 0., None, false);
            }
            return;
        }
        if !self.upcoming.is_empty() {
            let t = self.upcoming.remove(0);
            self.play_at_with(t, 0., Some(ended), false);
        } else if self.repeat == Repeat::All && !self.playback_cycle.is_empty() {
            self.upcoming.clone_from(&self.playback_cycle);
            if self.shuffle == ShuffleMode::On {
                fastrand::shuffle(&mut self.upcoming);
                if self.upcoming.len() > 1
                    && self
                        .state
                        .track
                        .as_ref()
                        .is_some_and(|track| track.id == self.upcoming[0].id)
                {
                    self.upcoming.swap(0, 1);
                }
            }
            let track = self.upcoming.remove(0);
            self.play_at_with(track, 0., Some(ended), false);
        } else if matches!(self.context, Page::Station(_)) {
            self.play_from(self.context, 0);
        }
    }
    fn previous(&mut self) {
        if !self.take_playback_control() || self.social.waiting_for_song() {
            return;
        }
        if self.elapsed() > 3. || self.played.is_empty() {
            let _ = self.player.send(Message::SeekTo(0.));
        } else if let Some(t) = self.played.pop() {
            if let Some(current) = self.state.track.clone() {
                self.queue.insert(0, current);
            }
            self.session_taste.record_play(&t, true);
            if self.shuffle == ShuffleMode::Endless {
                self.request_endless_seed(&t);
                self.refresh_endless_queue(Some(&t));
            }
            let _ = self.player.send(Message::Play(t.clone()));
            self.sync_preload_for(Some(&t));
        }
    }
    fn toggle(&mut self) {
        if !self.take_playback_control() {
            return;
        }
        if self.social.waiting_for_song()
            && let Some(track) = self.state.track.clone()
        {
            self.play(track);
            return;
        }
        if self.state.track.is_some() {
            let _ = self.player.send(Message::Toggle);
        } else if self.size_of(Page::Queue) > 0 {
            self.play_from(Page::Queue, 0);
        } else if self.page == Page::Home || self.list(self.page).is_empty() {
            self.resume_home();
        } else {
            self.play_index(0);
        }
    }
    fn elapsed(&self) -> f64 {
        (self.state.position
            + if self.state.playing {
                self.updated.elapsed().as_secs_f64()
            } else {
                0.
            })
        .min(self.state.duration)
    }
    fn seek_to(&mut self, target: f64) {
        if self.state.track.is_some()
            && self.state.duration > 0.
            && self.take_playback_control()
            && !self.social.waiting_for_song()
        {
            let target = target.clamp(0., self.state.duration);
            if self.player.send(Message::SeekTo(target)).is_ok() && self.social.room.is_none() {
                self.state.position = target;
                self.updated = Instant::now();
                self.publish_social();
            }
        }
    }
    fn change_volume(&mut self, v: f64) {
        self.volume = v.clamp(0., 1.);
        if self.volume > 0. {
            self.audible_volume = self.volume;
        }
        let _ = self.player.send(Message::Volume(self.volume));
    }
    fn sync_loudness(&self) {
        let playback = self.library.data.playback;
        let _ = self.player.send(Message::Loudness {
            enabled: playback.loudness_normalization,
            target_lufs: playback.loudness_target_lufs,
            boost_quiet: playback.loudness_boost,
        });
    }

    fn set_song_blend(&mut self, seconds: u8) {
        let seconds = seconds.min(library::MAX_SONG_BLEND_SECONDS);
        if self.library.data.playback.song_blend_seconds != seconds {
            self.edit(|lib| {
                lib.playback.song_blend_seconds = seconds;
                Ok(())
            });
            let _ = self.player.send(Message::SongBlend(seconds));
        }
    }

    fn sync_equalizer(&self) {
        let _ = self
            .player
            .send(Message::Equalizer(self.library.data.playback.equalizer));
    }

    fn save_playback_preferences(&mut self) {
        let current = self.library.data.playback;
        let preferences = PlaybackPreferences {
            volume: self.volume,
            audible_volume: self.audible_volume,
            shuffle: self.shuffle,
            repeat: self.repeat,
            ..current
        };
        self.edit(|library| {
            library.playback = preferences;
            Ok(())
        });
    }

    fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
        self.sync_preload();
        self.save_playback_preferences();
    }

    fn cycle_repeat(&mut self) {
        self.set_repeat(match self.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        });
    }
    fn set_shuffle(&mut self, mode: ShuffleMode) {
        if self.shuffle == mode {
            return;
        }
        self.shuffle = mode;
        match self.shuffle {
            ShuffleMode::On => {
                let active_id = self.state.track.as_ref().map(|t| t.id.clone());
                if !self.playback_cycle.is_empty() {
                    self.upcoming = self
                        .playback_cycle
                        .iter()
                        .filter(|t| active_id.as_deref() != Some(t.id.as_str()))
                        .cloned()
                        .collect();
                }
                fastrand::shuffle(&mut self.upcoming);
            }
            ShuffleMode::Endless => {
                if let Some(current) = self.state.track.clone() {
                    self.session_taste.record_play(&current, true);
                    self.request_endless_seed(&current);
                }
                self.refresh_endless_queue(None);
            }
            ShuffleMode::Off => {
                let list = self.list(self.context);
                if let Some(active) = &self.state.track
                    && let Some(pos) = list.iter().position(|t| t.id == active.id)
                {
                    self.upcoming = list[pos + 1..].to_vec();
                } else {
                    let order: Vec<_> = list.iter().map(|t| t.id.clone()).collect();
                    self.upcoming.retain(|t| order.contains(&t.id));
                    self.upcoming.sort_by_key(|t| {
                        order
                            .iter()
                            .position(|id| id == &t.id)
                            .unwrap_or(usize::MAX)
                    });
                }
            }
        }
        self.sync_preload();
        self.save_playback_preferences();
    }

    fn toggle_shuffle(&mut self) {
        self.set_shuffle(self.shuffle.next());
    }
    fn edit<T>(&mut self, f: impl FnOnce(&mut Library) -> Result<T>) -> Option<T> {
        let liked = self.library.data.liked.clone();
        let playlists = self.library.data.playlists.clone();
        let recent = self.library.data.recent.clone();
        let followed = self.library.data.followed_artists.clone();
        match self.library.edit(f) {
            Ok(v) => {
                let library = &self.library.data;
                if !liked.same_snapshot(&library.liked) || !playlists.same_snapshot(&library.playlists) {
                    self.library_index = Default::default();
                } else if !recent.same_snapshot(&library.recent) || !followed.same_snapshot(&library.followed_artists) {
                    self.library_index.invalidate_artists();
                }
                self.feedback.clear();
                Some(v)
            }
            Err(e) => {
                self.feedback = e.to_string();
                None
            }
        }
    }
    fn like(&mut self, t: Track) -> bool {
        let t_saved = t.clone();
        let Some(now_liked) = self.edit(move |lib| {
            if let Some(i) = lib.liked.iter().position(|s| s.id == t_saved.id) {
                lib.liked.remove(i);
                Ok(false)
            } else {
                lib.liked.insert(0, t_saved);
                Ok(true)
            }
        }) else {
            self.add_notification("Could not update Liked Songs".into());
            return false;
        };
        if now_liked {
            self.liked_ids.insert(t.id.clone());
        } else {
            self.liked_ids.remove(&t.id);
        }
        self.session_taste.record_like(&t, now_liked);
        if self.shuffle == ShuffleMode::Endless {
            if now_liked {
                self.request_endless_seed(&t);
            }
            self.refresh_endless_queue(None);
            self.sync_preload();
        }
        self.ensure_daily_mixes();
        self.warm_mix_seeds();
        true
    }
    fn favorite(&mut self) {
        let page = self.page;
        self.edit(|lib| {
            match page {
                Page::Featured => lib.night_drive_saved = !lib.night_drive_saved,
                Page::Playlist(id) => {
                    let p = lib.playlist_mut(id)?;
                    p.favorite = !p.favorite;
                }
                _ => {}
            }
            Ok(())
        });
    }
    fn close_playlist_editor(&mut self) {
        if matches!(self.dialog, Some(Dialog::PlaylistEditor(..))) {
            self.dialog = None;
            self.feedback.clear();
        }
    }
    fn open_playlist_editor(&mut self, editor: PlaylistEditor, position: Point<Pixels>) {
        let value = if let PlaylistEditor::Rename(id) = editor {
            self.library
                .data
                .playlists
                .iter()
                .find(|playlist| playlist.id == id)
                .map(|playlist| playlist.name.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        self.close_search();
        self.listener_name = None;
        self.close_theme_picker();
        self.theater.number_edit = None;
        self.theater.offset_input = None;
        self.feedback.clear();
        self.playlist_input.set(value, true);
        self.dialog = Some(Dialog::PlaylistEditor(editor, position));
    }
    fn commit_playlist_name(&mut self) {
        let Some(Dialog::PlaylistEditor(editor, position)) = self.dialog.clone() else {
            return;
        };
        let name = self.playlist_input.value.trim().to_owned();
        if name.is_empty() {
            self.feedback = "Enter a playlist name".into();
            return;
        }
        match editor {
            PlaylistEditor::Rename(id) => {
                if self
                    .edit(move |lib| {
                        lib.playlist_mut(id)?.name = name;
                        Ok(())
                    })
                    .is_some()
                {
                    self.close_playlist_editor();
                }
            }
            PlaylistEditor::New(add) => {
                if let Some(id) = self.edit(move |lib| lib.create(name, add)) {
                    self.dialog = Some(Dialog::PlaylistEditor(PlaylistEditor::Saved(id), position));
                }
            }
            _ => {}
        }
    }
    fn paste_playlist_link(&mut self, cx: &App) {
        if let Some(link) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let link = link.trim().chars().filter(|c| !c.is_control()).take(2048);
            self.playlist_input.set(link.collect(), false);
            self.feedback.clear();
        } else {
            self.feedback = "Copy a playlist link first.".into();
        }
    }
    fn start_playlist_import(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::PlaylistEditor(PlaylistEditor::Import(PlaylistImport::Link), position)) =
            self.dialog
        else {
            return;
        };
        let link = match playlist_import::PlaylistLink::parse(&self.playlist_input.value) {
            Ok(link) => link,
            Err(error) => {
                self.feedback = error.to_string();
                return;
            }
        };
        let active = Arc::new(());
        let request = Arc::downgrade(&active);
        self.dialog = Some(Dialog::PlaylistEditor(
            PlaylistEditor::Import(PlaylistImport::Loading {
                request: Some(active),
                source: link.service_name(),
                progress: playlist_import::Progress::Fetching(0),
                started: Instant::now(),
            }),
            position,
        ));
        self.feedback.clear();
        enum Update {
            Progress(playlist_import::Progress),
            Finished(Result<playlist_import::ImportedPlaylist>),
        }
        let (tx, rx) = async_channel::unbounded();
        let catalog = self.catalog.clone();
        let worker_request = request.clone();
        thread::spawn(move || {
            let result = playlist_import::fetch(
                &catalog,
                link,
                || worker_request.strong_count() == 0,
                |progress| {
                    let _ = tx.try_send(Update::Progress(progress));
                },
            );
            let _ = tx.try_send(Update::Finished(result));
        });
        cx.spawn(async move |desk, cx| {
            loop {
                let update = rx.recv().await.unwrap_or_else(|_| {
                    Update::Finished(Err(anyhow::anyhow!(
                        "Playlist import stopped unexpectedly."
                    )))
                });
                let listening = desk
                    .update(cx, |s, cx| {
                        let Some(Dialog::PlaylistEditor(
                            PlaylistEditor::Import(PlaylistImport::Loading {
                                request: Some(active),
                                progress,
                                ..
                            }),
                            position,
                        )) = &mut s.dialog
                        else {
                            return false;
                        };
                        if !request.ptr_eq(&Arc::downgrade(active)) {
                            return false;
                        }
                        cx.notify();
                        let position = *position;
                        match update {
                            Update::Progress(next) => {
                                *progress = next;
                                true
                            }
                            Update::Finished(Ok(playlist)) => {
                                let complete = playlist.skipped == 0
                                    && !playlist.spotify_preview_limit_reached;
                                s.dialog = Some(Dialog::PlaylistEditor(
                                    PlaylistEditor::Import(PlaylistImport::Review(Rc::new(
                                        playlist,
                                    ))),
                                    position,
                                ));
                                if complete {
                                    s.commit_playlist_import();
                                }
                                false
                            }
                            Update::Finished(Err(error)) => {
                                s.feedback = error.to_string();
                                s.dialog = Some(Dialog::PlaylistEditor(
                                    PlaylistEditor::Import(PlaylistImport::Link),
                                    position,
                                ));
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !listening {
                    break;
                }
            }
        })
        .detach();
    }
    fn commit_playlist_import(&mut self) {
        let Some(Dialog::PlaylistEditor(
            PlaylistEditor::Import(PlaylistImport::Review(playlist)),
            position,
        )) = self.dialog.clone()
        else {
            return;
        };
        if let Some(id) =
            self.edit(move |lib| lib.create(playlist.name.clone(), playlist.tracks.clone()))
        {
            self.dialog = Some(Dialog::PlaylistEditor(PlaylistEditor::Saved(id), position));
        }
    }
    fn add_to(&mut self, id: u64, t: Track, cx: &mut Context<Self>) {
        if let Some(added) = self.edit(|lib| {
            let p = lib.playlist_mut(id)?;
            if p.tracks.iter().any(|a| a.id == t.id) {
                return Ok(false);
            }
            p.tracks.push(t);
            Ok(true)
        }) {
            self.dialog = None;
            self.show_action_notice(
                if added {
                    "Added to playlist"
                } else {
                    "Already in this playlist"
                },
                cx,
            );
        } else {
            self.show_action_notice("Could not update playlist", cx);
        }
    }
    fn remove_row(&mut self, i: usize) -> bool {
        let removed = match self.page {
            Page::Playlist(id) => {
                let tracks = self.list(self.page);
                if let Some(track) = tracks.get(i) {
                    let track_id = track.id.clone();
                    let occurrence = tracks[..i].iter().filter(|t| t.id == track_id).count();
                    self.edit(|lib| {
                        let tracks = &mut lib.playlist_mut(id)?.tracks;
                        if let Some((index, _)) = tracks
                            .iter()
                            .enumerate()
                            .filter(|(_, t)| t.id == track_id)
                            .nth(occurrence)
                        {
                            tracks.remove(index);
                            return Ok(true);
                        }
                        Ok(false)
                    })
                    .unwrap_or(false)
                } else {
                    false
                }
            }
            Page::Queue if i < self.queue.len() => {
                self.queue.remove(i);
                self.sync_preload();
                true
            }
            Page::Queue if i < self.size_of(Page::Queue) => {
                self.upcoming.remove(i - self.queue.len());
                self.sync_preload();
                true
            }
            _ => false,
        };
        self.dialog = None;
        removed
    }
    fn warm_search_results(&self) {
        let ids = self
            .found
            .iter()
            .take(SEARCH_PRELOAD_COUNT)
            .map(|track| track.id.clone())
            .collect();
        let _ = self.player.send(Message::WarmSearch(ids));
    }
    fn update_search(&mut self, immediate: bool, cx: &mut Context<Self>) {
        let query = self.search_input.value.trim();
        if query == self.search_query
            && !(immediate && (self.search_debounce.is_some() || self.search_failed))
        {
            return;
        }
        self.search_query = query.to_owned();
        self.request += 1;
        self.search_debounce = None;
        self.search_failed = false;
        self.search_selection = None;
        self.found.clear();
        self.found_artists.clear();
        self.search_results_at = None;
        self.search_scroll.set_offset(point(px(0.), px(0.)));
        self.hover_warm = None;
        let _ = self.player.send(Message::WarmSearch(Vec::new()));

        self.search_pending = !self.search_query.is_empty();
        if !immediate || !self.search_pending {
            let _ = self.search.force_send(None);
        }
        if !self.search_pending {
            self.notice.clear();
            self.search_pending_since = None;
            if self.page == Page::Search {
                self.scroll.set_offset(point(px(0.), px(0.)));
            }
        } else if immediate {
            self.search_pending_since.get_or_insert_with(Instant::now);
            self.dispatch_search();
        } else {
            self.search_pending_since.get_or_insert_with(Instant::now);
            self.notice = "Searching…".into();
            let request = self.request;
            self.search_debounce = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(SEARCH_DEBOUNCE).await;
                let _ = weak.update(cx, |desk, _| {
                    if desk.request == request {
                        desk.dispatch_search();
                    }
                });
            }));
        }
    }
    fn dispatch_search(&mut self) {
        self.search_debounce = None;
        self.notice = "Searching…".into();
        let _ = self
            .search
            .force_send(Some((self.request, self.search_query.clone())));
    }
    fn record_search_entry(&mut self, entry: SearchHistoryEntry) {
        self.edit(move |library| {
            library::push_search_history(&mut library.search_history, entry);
            Ok(())
        });
    }

    fn record_search_history(&mut self, query: &str) {
        self.record_search_entry(SearchHistoryEntry {
            query: query.to_owned(),
            track: None,
            artist: None,
        });
    }

    fn remove_search_history(&mut self, index: usize) {
        self.edit(move |library| {
            if index < library.search_history.len() {
                library.search_history.remove(index);
            }
            Ok(())
        });
        self.search_selection = None;
    }

    fn clear_search_history(&mut self) {
        self.edit(|library| {
            library.search_history.clear();
            Ok(())
        });
        self.search_selection = None;
        self.search_scroll.set_offset(point(px(0.), px(0.)));
    }

    fn search_suggestion(&self, index: usize) -> Option<SearchHistoryEntry> {
        if self.library.data.search_history.is_empty() {
            SEARCH_SUGGESTIONS
                .get(index)
                .map(|query| SearchHistoryEntry {
                    query: (*query).into(),
                    track: None,
                    artist: None,
                })
        } else {
            self.library.data.search_history.get(index).cloned()
        }
    }

    fn open_search_suggestion(&mut self, index: usize, dropdown: bool, cx: &mut Context<Self>) {
        let Some(entry) = self.search_suggestion(index) else {
            return;
        };
        if let Some(track) = entry.track.clone() {
            self.record_search_entry(entry);
            self.close_search();
            if self.is_current_track(&track.id) {
                self.toggle();
            } else {
                self.play(track);
            }
        } else if let Some(artist) = entry.artist.clone() {
            self.record_search_entry(entry);
            self.open_artist(
                artist.name,
                (!artist.browse_id.is_empty()).then_some(artist.browse_id),
                (!artist.thumbnail.is_empty()).then_some(artist.thumbnail),
                cx,
            );
        } else {
            self.search_input.set(entry.query.clone(), false);
            if dropdown {
                self.record_search_entry(entry);
                self.update_search(true, cx);
            } else {
                self.submit(cx);
            }
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.value.trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.record_search_history(&query);
        self.navigate(Page::Search);
        self.update_search(true, cx);
    }
    fn play_search_track(&mut self, id: &str) {
        if (self.editing_search || self.page == Page::Search)
            && let Some(index) = self.found.iter().position(|track| track.id == id)
        {
            if !self.is_current_track(id) {
                self.record_search_entry(SearchHistoryEntry {
                    query: self.search_query.clone(),
                    track: Some(self.found[index].clone()),
                    artist: None,
                });
            }
            self.play_track_row(Page::Search, index, id);
            self.close_search();
        }
    }

    fn open_search_result(&mut self, index: usize, cx: &mut Context<Self>) {
        let artist_count = self.found_artists.len().min(3);
        if index < artist_count {
            let artist = self.found_artists[index].clone();
            self.record_search_entry(SearchHistoryEntry {
                query: self.search_query.clone(),
                track: None,
                artist: Some(artist.clone()),
            });
            self.open_artist(
                artist.name,
                Some(artist.browse_id),
                Some(artist.thumbnail),
                cx,
            );
        } else if let Some(track) = self.found.get(index - artist_count).cloned() {
            self.play_search_track(&track.id);
        }
    }

    fn apply_search_results(&mut self, result: Result<SearchResults>) {
        self.search_pending = false;
        self.search_pending_since = None;
        self.search_selection = None;
        self.search_results_at = (!self.library.data.lyrics.reduce_motion).then(Instant::now);
        self.search_scroll.set_offset(point(px(0.), px(0.)));
        self.hover_warm = None;
        match result {
            Ok(SearchResults { tracks, artists }) => {
                self.notice = format!(
                    "{} {} · {} {}",
                    tracks.len(),
                    if tracks.len() == 1 { "song" } else { "songs" },
                    artists.len(),
                    if artists.len() == 1 {
                        "artist"
                    } else {
                        "artists"
                    },
                );
                self.found = tracks;
                self.found_artists = artists;
                if self.editing_search || self.page == Page::Search {
                    self.warm_search_results();
                }
                if let Some(first) = self.found.first().cloned()
                    && !first.artist.is_empty()
                {
                    let bid = (!first.artist_id.is_empty()).then(|| first.artist_id.clone());
                    self.preload_artist(first.artist.clone(), bid, None);
                }
            }
            Err(error) => {
                self.search_failed = true;
                eprintln!("Search failed: {error}");
                self.notice = "Couldn’t load search results.".into();
                self.found.clear();
                self.found_artists.clear();
            }
        }
        if self.page == Page::Search {
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        if self.benchmark {
            println!(
                "{}",
                json!({"event":"search","query":self.search_query,
                "count":self.found.len(),"first":self.found.first(),"second":self.found.get(1),
                "artists":self.found_artists.iter().map(|artist| json!({"name":artist.name,"id":artist.browse_id})).collect::<Vec<_>>(),
                "message":self.notice})
            );
        }
    }
    fn move_search_selection(&mut self, down: bool, window: &Window, cx: &Context<Self>) {
        let artists = self.found_artists.len().min(3);
        let suggestions = self.search_query.is_empty();
        let count = if suggestions {
            if self.library.data.search_history.is_empty() {
                SEARCH_SUGGESTIONS.len()
            } else {
                self.library
                    .data
                    .search_history
                    .len()
                    .min(SEARCH_HISTORY_LIMIT)
            }
        } else {
            self.found.len() + artists
        };
        if count == 0 || self.search_pending {
            return;
        }
        let last = count - 1;
        let index = match (self.search_selection, down) {
            (None, true) => 0,
            (None, false) => last,
            (Some(index), true) => (index + 1).min(last),
            (Some(index), false) => index.saturating_sub(1),
        };
        self.search_selection = Some(index);
        let section_headers = if suggestions || artists == 0 {
            0
        } else {
            1 + usize::from(index >= artists)
        };
        let item = index + section_headers;
        self.search_scroll.scroll_to_item(item);
        if self.search_scroll.bounds_for_item(item).is_none() {
            // A keystroke can arrive before the first layout has initialized the scroll viewport.
            let desk = cx.weak_entity();
            let request = self.request;
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, cx| {
                    let _ = desk.update(cx, |desk, cx| {
                        if desk.editing_search
                            && desk.request == request
                            && desk.search_selection == Some(index)
                        {
                            desk.search_scroll.scroll_to_item(item);
                            cx.notify();
                        }
                    });
                });
            });
        }
    }
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if self.handle_song_share_key(k, window, cx) {
            return;
        }
        if matches!(self.dialog, Some(Dialog::ProfileBannerCrop(_))) {
            match k.key.as_str() {
                "escape" => self.cancel_listener_banner_crop(),
                "enter" => self.save_listener_banner_crop(),
                _ => return,
            }
            cx.notify();
            return;
        }
        if k.key == "escape"
            && self.page == Page::Profile
            && self.dialog.is_none()
            && !self.editing_search
            && self.dismiss_profile_genre()
        {
            cx.notify();
            return;
        }
        if self.page == Page::Profile && !self.editing_search && self.dialog.is_none()
            && let Some(input) = self.listener_name.as_mut()
        {
            match k.key.as_str() {
                "escape" => {
                    self.listener_name = None;
                    self.feedback.clear();
                }
                "enter" => self.save_listener_name(),
                _ => {
                    input.key(k, cx);
                    self.feedback.clear();
                }
            }
            cx.notify();
            return;
        }
        if self.page == Page::Profile && self.listener_view.friends_selected()
            && !self.editing_search && self.dialog.is_none()
            && k.key == "v" && k.modifiers.control && !k.modifiers.shift && !k.modifiers.alt
        {
            self.paste_social(cx);
            return;
        }
        if self.page == Page::Settings
            && self.settings_section == SettingsSection::Appearance
            && !self.editing_search
            && self.dialog.is_none()
            && let Some(picker) = self.theme_edit.as_mut()
        {
            match k.key.as_str() {
                "escape" => self.close_theme_picker(),
                "enter" => self.save_theme_color(),
                _ => picker.key(k, cx),
            }
            cx.notify();
            return;
        }
        if let Some(edit) = &mut self.theater.number_edit {
            match k.key.as_str() {
                "escape" => self.theater.number_edit = None,
                "enter" => self.commit_theater_number(),
                _ => {
                    edit.input.key(k, cx);
                    edit.invalid = false;
                }
            }
            cx.notify();
            return;
        }
        if self.page == Page::Lyrics && self.theater.offset_input.is_some() {
            match k.key.as_str() {
                "escape" => {
                    self.theater.offset_input = None;
                    self.theater.offset_invalid = false;
                }
                "enter" => self.commit_lyrics_offset(),
                _ => {
                    self.theater.offset_input.as_mut().unwrap().key(k, cx);
                    self.theater.offset_invalid = false;
                }
            }
            cx.notify();
            return;
        }
        if k.key == "escape" {
            let stopped_drag = self.cancel_queue_drag()
                | self.listener_view.overview_reorder.cancel()
                | self.sidebar_reorder.cancel()
                | self.sidebar_settings_reorder.cancel()
                | self.session_panel_motion.suggestion_reorder.cancel();
            let closed_overlay =
                self.dialog.is_some() || self.editing_search || self.drag.is_some() || stopped_drag;
            self.dialog = None;
            if self.editing_search {
                self.focus.focus(window);
            }
            self.close_search();
            if let Some(Drag::Volume { initial, audible }) = self.drag.take() {
                self.change_volume(initial);
                self.audible_volume = audible;
                let saved = self.library.data.playback;
                if saved.volume != initial || saved.audible_volume != audible {
                    self.save_playback_preferences();
                }
            }
            self.drag_seek = None;
            self.seek_preview = None;
            self.sidebar_drag_width = None;
            self.feedback.clear();
            if self.page == Page::Lyrics && !closed_overlay {
                if self.theater.settings_open {
                    self.theater.settings_open = false;
                } else if self.theater.versions_open {
                    self.theater.versions_open = false;
                } else if self.theater.timing {
                    self.toggle_lyric_timing();
                } else if window.is_fullscreen() {
                    window.toggle_fullscreen();
                } else {
                    self.toggle_lyrics();
                }
            } else if !closed_overlay && window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        } else if k.key == "f11" && !e.is_held {
            window.toggle_fullscreen();
        } else if let Some(Dialog::PlaylistEditor(editor, _)) = &self.dialog {
            match (editor, k.key.as_str()) {
                (PlaylistEditor::Import(PlaylistImport::Link), "enter") => {
                    self.start_playlist_import(cx);
                }
                (PlaylistEditor::Import(PlaylistImport::Review(_)), "enter") => {
                    self.commit_playlist_import();
                }
                (PlaylistEditor::New(_) | PlaylistEditor::Rename(_), "enter") => {
                    self.commit_playlist_name();
                }
                (PlaylistEditor::Saved(id), "enter") => self.navigate(Page::Playlist(*id)),
                (
                    PlaylistEditor::New(_)
                    | PlaylistEditor::Rename(_)
                    | PlaylistEditor::Import(PlaylistImport::Link),
                    _,
                ) => {
                    self.playlist_input.key(k, cx);
                    self.feedback.clear();
                }
                _ => return,
            }
        } else if self.dialog.is_some() {
            if self.dialog_keys.handle(k, window) {
                cx.notify();
            }
            return;
        } else if k.modifiers.control && k.modifiers.shift && k.key == "l" {
            self.toggle_lyrics();
        } else if k.modifiers.control && k.modifiers.shift && k.key == "q" {
            self.toggle_panel(Page::Queue);
        } else if k.modifiers.control && matches!(k.key.as_str(), "k" | "l" | "f") {
            self.open_search(window);
            self.search_input.select_all();
        } else if k.modifiers.control && k.key == "," {
            self.navigate(Page::Settings);
            self.focus.focus(window);
        } else if k.modifiers.control && k.key == "n" {
            let x = (self.sidebar_width(window) + 16.) * UI_SCALE;
            self.open_playlist_editor(PlaylistEditor::New(None), point(px(x), px(85.)));
        } else if k.modifiers.alt && matches!(k.key.as_str(), "left" | "right") {
            self.travel(k.key == "left");
        } else if k.key == "tab"
            && !(k.modifiers.control || k.modifiers.alt || k.modifiers.platform)
        {
            self.close_search();
            self.dialog = None;
            if k.modifiers.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            window.prevent_default();
        } else if self.editing_search {
            match k.key.as_str() {
                "enter" => {
                    if let Some(index) = self.search_selection {
                        if self.search_query.is_empty() {
                            self.open_search_suggestion(index, true, cx);
                        } else {
                            self.open_search_result(index, cx);
                        }
                    } else {
                        self.submit(cx);
                    }
                    if !self.editing_search {
                        self.focus.focus(window);
                    }
                }
                "up" | "down" => self.move_search_selection(k.key == "down", window, cx),
                _ => {
                    self.search_input.key(k, cx);
                    self.update_search(k.modifiers.control && k.key == "v", cx);
                }
            }
        } else if k.modifiers.control && matches!(k.key.as_str(), "left" | "right") {
            if k.key == "left" {
                self.previous();
            } else {
                self.next(false);
            }
        } else if k.modifiers.control && matches!(k.key.as_str(), "up" | "down" | "m") {
            let volume = match k.key.as_str() {
                "up" => self.volume + 0.05,
                "down" => self.volume - 0.05,
                _ if self.volume > 0. => 0.,
                _ => self.audible_volume,
            };
            self.change_volume(volume);
            self.save_playback_preferences();
        } else if k.key == "space" && !e.is_held && !k.modifiers.modified() {
            if window.focused(cx).is_none() || self.focus.is_focused(window) {
                self.toggle();
            }
        } else if !k.modifiers.modified() && matches!(k.key.as_str(), "left" | "right") {
            self.seek_to(self.elapsed() + if k.key == "left" { -10. } else { 10. });
        } else {
            return;
        }
        cx.notify();
    }
    fn bench(&mut self, line: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        match cmd {
            #[cfg(feature = "profiling")]
            "profile" => {
                let detail = match self.page {
                    Page::Artist(id) => self.artists.get(&id).map(|state| state.profile.is_some()),
                    Page::Album(id) => self.albums.get(&id).map(|state| {
                        !state.loading && state.error.is_none() && !state.tracks.is_empty()
                    }),
                    _ => None,
                };
                println!("{}", json!({"event":"profile","scopes":profile::snapshot(),
                    "draw_intervals_us":profile::take_draw_intervals(),
                    "page":self.page_title(self.page), "scroll":f32::from(self.scroll.offset().y),
                    "width":f32::from(window.viewport_size().width), "height":f32::from(window.viewport_size().height),
                    "scale":window.scale_factor(),"fullscreen":window.is_fullscreen(),"detail":detail,
                    "downloads":self.offline_tracks.len(),"pending":self.pending_downloads.len(),
                    "liked":self.library.data.liked.len(),"position":self.elapsed(),
                    "artwork":self.theater.artwork.is_some(),"lyric_line":self.theater.active,
                    "lyric_timing":self.theater.timing,"lyric_rows_cached":self.theater.shaped_lines.len(),
                    "track":self.state.track.as_ref().map(|track| &track.id),"status":self.state.status,
                    "queue":self.queue.len(),"upcoming":self.upcoming.len(),"playing":self.state.playing}));
                return;
            }
            "frame" => {
                window.on_next_frame(|_, cx| {
                    // GPUI invokes the frame callback before drawing on Windows.
                    // The foreground task runs when the frame handler returns.
                    cx.spawn(async |_| println!("{}", json!({"event":"frame"})))
                        .detach();
                });
            }
            "settings-tab" => {
                let section = match arg {
                    "appearance" => SettingsSection::Appearance,
                    "lyrics" => SettingsSection::Lyrics,
                    "integrations" => SettingsSection::Integrations,
                    "shortcuts" => SettingsSection::Shortcuts,
                    _ => SettingsSection::Audio,
                };
                self.navigate(Page::Settings);
                self.select_settings_section(section);
            }
            "seed-lyrics" => {
                if let Some(track) = self.state.track.clone() {
                    self.lyrics.seed_profile(track);
                }
            }
            #[cfg(feature = "profiling")]
            "friends" => self.benchmark_friends(arg, cx),
            #[cfg(feature = "profiling")]
            "resize" => {
                if let Some((w, h)) = arg.split_once('x')
                    && let (Ok(w), Ok(h)) = (w.parse::<u16>(), h.parse::<u16>())
                {
                    window.resize(size(px(w as f32), px(h as f32)));
                }
            }
            "download-first" => {
                if let Some(track) = self.found.first().cloned() {
                    self.download(track, cx);
                }
            }
            #[cfg(feature = "profiling")]
            "remove-download" => {
                if let Some(track) = self
                    .offline_tracks
                    .iter()
                    .find(|track| track.id == arg)
                    .cloned()
                {
                    self.remove_download(&track, cx);
                }
            }
            #[cfg(feature = "profiling")]
            "like-first" => {
                if let Some(track) = self.found.first().cloned() {
                    self.like(track);
                }
            }
            #[cfg(feature = "profiling")]
            "shuffle" => self.set_shuffle(if arg == "endless" {
                ShuffleMode::Endless
            } else {
                ShuffleMode::Off
            }),
            #[cfg(feature = "profiling")]
            "mini-lyrics" => {
                self.edit(|library| {
                    library.lyrics.mini = arg == "on";
                    Ok(())
                });
            }
            "seed-views" => {
                self.found = self.library.data.liked.iter().take(60).cloned().collect();
                self.albums.insert(0, AlbumPageState {
                    title: "Benchmark album".into(), artist: "Benchmark artist".into(),
                    tracks: self.library.data.liked.to_vec(), ..Default::default()
                });
                self.artists.insert(0, ArtistPageState {
                    name: "Benchmark artist".into(), tracks: self.found.clone(),
                    profile: Some(ArtistProfile { name: "Benchmark artist".into(),
                        bio: "Benchmark biography".into(), ..Default::default() }),
                    ..Default::default()
                });
                let half = self.library.data.liked.len() / 2;
                self.queue = self.library.data.liked[..half].to_vec();
                self.upcoming = self.library.data.liked[half..].to_vec();
            }
            "search" => {
                self.open_search(window);
                self.search_input.set(arg.into(), false);
                self.update_search(false, cx);
            }
            "play" => {
                if let Some(t) = Track::from_link(arg).or_else(|| self.found.first().cloned()) {
                    self.play(t);
                }
            }
            "fixture" => self.play(TrackData {
                id: "fixture".into(),
                title: "Local audio control".into(),
                ..Default::default()
            }.into()),
            "toggle" => self.toggle(),
            "lyrics" => self.navigate(Page::Lyrics),
            "view" => match arg {
                "browse" => self.navigate(Page::Browse),
                "radio" => self.navigate(Page::Radio),
                "featured" => self.navigate(Page::Featured),
                "playlists" => self.navigate(Page::Playlists),
                "albums" => self.navigate(Page::Albums),
                "artists" => self.navigate(Page::Artists),
                "queue" => self.navigate(Page::Queue),
                "recent" => self.navigate(Page::Recent),
                "profile" => self.navigate(Page::Profile),
                "friends" => self.open_friends_tab(),
                "mixes" => self.navigate(Page::Mixes),
                "downloads" => self.navigate(Page::Downloads),
                "playlist" => {
                    if let Some(p) = self.library.data.playlists.first() {
                        self.navigate(Page::Playlist(p.id));
                    }
                }
                "seed-artist" => self.navigate(Page::Artist(0)),
                "seed-album" => self.navigate(Page::Album(0)),
                "station" => self.navigate(Page::Station(0)),
                "home" => self.navigate(Page::Home),
                "search" => self.navigate(Page::Search),
                "liked" => self.navigate(Page::Liked),
                "settings" => self.navigate(Page::Settings),
                "lyrics" => self.navigate(Page::Lyrics),
                "appearance" => {
                    self.navigate(Page::Lyrics);
                    self.toggle_lyrics_settings();
                }
                #[cfg(feature = "profiling")]
                "timing" => self.toggle_lyric_timing(),
                "mix" => self.navigate(Page::Mix(0)),
                "transition-mix" => self.navigate(Page::TransitionMix),
                "sidebar" => self.toggle_sidebar(window),
                "fullscreen" => window.toggle_fullscreen(),
                "artist" => {
                    if let Some(artist) = self.found_artists.first().cloned() {
                        self.open_artist(
                            artist.name,
                            Some(artist.browse_id),
                            Some(artist.thumbnail),
                            cx,
                        );
                    }
                }
                #[cfg(feature = "profiling")]
                "album" => {
                    if let Page::Artist(id) = self.page
                        && let Some(profile) = self.artists.get(&id).and_then(|state| state.profile.as_ref())
                        && let Some(release) = profile.albums.first().or(profile.singles.first()).cloned()
                    {
                        self.open_album(release, profile.name.clone(), cx);
                    }
                }
                "track-menu" => {
                    if let Some(track) = self.found.get(1).cloned() {
                        self.dialog = Some(Dialog::Track(
                            track,
                            Some((Page::Search, 1)),
                            point(
                                window.viewport_size().width * 0.93,
                                window.viewport_size().height * 0.68,
                            ),
                        ));
                    }
                }
                _ => {}
            },
            "inspect-view" => {
                let sidebar = &self.library.data.sidebar;
                let synced = self.state.track.as_ref()
                    .and_then(|track| self.lyrics_version(track))
                    .is_none_or(|version| version.synced());
                println!(
                    "{}",
                    json!({
                        "event": "view",
                        "page": self.page_title(self.page),
                        "width": f32::from(window.viewport_size().width),
                        "height": f32::from(window.viewport_size().height),
                        "sidebar": self.sidebar_width(window),
                        "collapsed": sidebar.collapsed,
                        "sidebarItems": self.library.data.sidebar_items(),
                        "hiddenItems": sidebar.hidden_items,
                        "appearanceOpen": self.theater.settings_open,
                        "activeLine": self.theater.active,
                        "fullscreen": window.is_fullscreen(),
                        "active": window.is_window_active(),
                        "scrollY": f32::from(self.scroll.offset().y),
                        "lyricFontSize": self.theater_text_metrics(window, synced).0,
                        "theaterPreset": self.library.data.lyrics.look.preset_name(),
                        "menu": matches!(self.dialog, Some(Dialog::Track(..) | Dialog::Sidebar(..) | Dialog::Friend(..))),
                    })
                );
            }
            "play-result" => {
                if let Ok(index) = arg.parse() {
                    self.play_from(Page::Search, index);
                }
            }
            "sample" => {
                let _ = self.player.send(Message::Sample);
                return;
            }
            "seek" => {
                if let Ok(v) = arg.parse() {
                    let _ = self.player.send(Message::Seek(v));
                }
            }
            #[cfg(feature = "profiling")]
            "seek-to" => {
                if let Ok(position) = arg.parse::<f64>()
                    && position.is_finite()
                {
                    let _ = self.player.send(Message::SeekTo(position));
                }
            }
            "scroll" => {
                if let Ok(y) = arg.parse::<f32>()
                    && y.is_finite()
                {
                    self.scroll.set_offset(point(px(0.), gpui::px(-y.max(0.))));
                }
            }
            "queue" => {
                if let Some(t) = arg.parse::<usize>().ok().and_then(|i| self.found.get(i)) {
                    self.queue.push(t.clone());
                    self.sync_preload();
                }
            }
            "minimize" => window.minimize_window(),
            "quit" => {
                self.remember_position();
                cx.quit();
            }
            _ => {}
        }
        cx.notify();
    }
}

fn set_window_icon(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{
                GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW,
                SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
            },
        },
        core::PCWSTR,
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut std::ffi::c_void);
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let resource = PCWSTR(1usize as *const u16);
        let load = |cx_metric, cy_metric| {
            LoadImageW(
                Some(module.into()),
                resource,
                IMAGE_ICON,
                GetSystemMetrics(cx_metric),
                GetSystemMetrics(cy_metric),
                LR_SHARED,
            )
        };
        if let Ok(big) = load(SM_CXICON, SM_CYICON) {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big.0 as isize)),
            );
        }
        if let Ok(small) = load(SM_CXSMICON, SM_CYSMICON) {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small.0 as isize)),
            );
        }
    }
}

fn main() {
    install_panic_hook();

    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let has = |flag: &str| {
        args.iter()
            .any(|arg| arg.as_os_str() == std::ffi::OsStr::new(flag))
    };

    if let Some(index) = args.iter().position(|arg| arg == "--install-check") {
        let Some(path) = args.get(index + 1) else {
            compat::emit_console("--install-check requires a report path");
            std::process::exit(2);
        };
        std::process::exit(compat::run_installer(PathBuf::from(path)));
    }
    if has("--compat-check") {
        std::process::exit(compat::run());
    }
    if has("--version") || has("-V") {
        compat::emit_console(&format!(
            "Sona {} ({} build, {} {})\n",
            env!("CARGO_PKG_VERSION"),
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
            std::env::consts::OS,
            std::env::consts::ARCH,
        ));
        std::process::exit(0);
    }
    if has("--help") || has("-h") {
        compat::emit_console(
            "Sona music player\n\n\
             Usage: sona.exe [options] [Listen Together magnet link]\n\n\
             Options:\n\
               --compat-check   Run environment diagnostics and write compat-report.json\n\
               --version, -V    Print the version and exit\n\
               --help, -h       Print this help and exit\n\n\
             Application data is stored in %LOCALAPPDATA%\\Sona.\n\
             Set SONA_DATA_DIR to override the data directory.\n",
        );
        std::process::exit(0);
    }

    if let Err(error) = run() {
        report_fatal(&error);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let benchmark = std::env::args().any(|s| s == "--benchmark");
    let launch_room = (!benchmark).then(|| {
        std::env::args_os().skip(1).find_map(|arg| social::Magnet::parse(arg.to_str()?))
    }).flatten();
    #[cfg(feature = "profiling")]
    if benchmark && std::env::var_os("SONA_BENCH_OFFLINE").is_some() {
        profile::set_offline();
    }
    let benchmark_foreground = benchmark && std::env::var_os("SONA_BENCH_FOREGROUND").is_some();
    let data = if benchmark {
        PathBuf::from(std::env::var_os("SONA_BENCH_DIR").context("Set SONA_BENCH_DIR")?)
    } else {
        let sona = compat::data_dir()?;
        let legacy = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|local| local.join("MusicDesk"));
        if let Some(legacy) = legacy
            && !sona.join("library.json").exists()
            && legacy.join("library.json").exists()
        {
            let _ = std::fs::create_dir_all(&sona);
            let _ = std::fs::copy(legacy.join("library.json"), sona.join("library.json"));
        }
        sona
    };
    std::fs::create_dir_all(&data)?;
    let mut library = Collection::open(data.join("library.json"))?;
    let playback = library.data.playback;
    let featured: Vec<Track> =
        serde_json::from_slice(include_bytes!("../assets/night-drive.json"))?;
    let starters: Vec<Track> =
        serde_json::from_slice(include_bytes!("../assets/home-tracks.json"))?;
    let mix_discovery = mixes::MixDiscovery::default();
    let today = mixes::current_day();
    let daily_valid = library.data.daily.day == today
        && library
            .data
            .daily
            .mixes
            .iter()
            .all(|mix| !mix.tracks.is_empty())
        && library
            .data
            .daily
            .stations
            .iter()
            .all(|station| !station.is_empty());
    let (mixes, stations) = if daily_valid {
        (
            library.data.daily.mixes.clone(),
            library.data.daily.stations.clone(),
        )
    } else {
        let mixes = mixes::recommend(&library.data, &starters, &featured, &mix_discovery);
        let stations =
            mixes::build_stations(&library.data, &starters, &featured, &mix_discovery, today);
        let stored_mixes = mixes.clone();
        let stored_stations = stations.clone();
        let _ = library.edit(move |lib| {
            lib.daily = library::DailySnapshot {
                day: today,
                mixes: stored_mixes,
                stations: stored_stations,
            }.into();
            Ok(())
        });
        (mixes, stations)
    };
    let downloads = downloads::Downloads::new(&data);
    let offline_tracks = downloads.tracks();
    let (ui, events) = async_channel::unbounded();
    let fixture = if benchmark {
        std::env::var_os("SONA_FIXTURE").and_then(|p| url::Url::from_file_path(Path::new(&p)).ok())
    } else {
        None
    };
    let net = net::NetClient::new(stream::USER_AGENT)?;
    net::NetClient::init_shared(&net);
    let playback_log = player::PlaybackLog::default();
    let (player, worker) = player::start(
        ui.clone(),
        benchmark,
        fixture,
        net.clone(),
        Some(data.clone()),
        playback_log.clone(),
    );
    if playback.volume != 1. {
        let _ = player.send(Message::Volume(playback.volume.clamp(0., 1.)));
    }
    if !playback.loudness_normalization
        || playback.loudness_target_lufs != -14.0
        || playback.loudness_boost
    {
        let _ = player.send(Message::Loudness {
            enabled: playback.loudness_normalization,
            target_lufs: playback.loudness_target_lufs,
            boost_quiet: playback.loudness_boost,
        });
    }
    let _ = player.send(Message::SongBlend(playback.song_blend_seconds));
    if playback.equalizer.enabled {
        let _ = player.send(Message::Equalizer(playback.equalizer));
    }
    if let Some(first) = featured.first().cloned() {
        let _ = player.send(Message::WarmTrack(first));
    }
    let finish = player.clone();
    let (search, requests) = async_channel::bounded::<Option<(u64, String)>>(1);
    let catalog = Catalog::new(net);
    let warm_catalog = catalog.clone();
    thread::spawn(move || warm_catalog.warm_up());
    for _ in 0..2 {
        let catalog = catalog.clone();
        let requests = requests.clone();
        let updates = ui.clone();
        thread::spawn(move || {
            while let Ok(job) = requests.recv_blocking() {
                if let Some((id, query)) = job
                    && updates
                        .send_blocking(Event::Search(id, catalog.search(&query)))
                        .is_err()
                {
                    break;
                }
            }
        });
    }
    let ui_events_tx = ui.clone();
    let app_catalog = catalog.clone();
    let (preload_tx, preload_rx) = async_channel::bounded::<PreloadJob>(64);
    for _ in 0..2 {
        let catalog = catalog.clone();
        let preload_rx = preload_rx.clone();
        let updates = ui.clone();
        thread::spawn(move || {
            while let Ok(job) = preload_rx.recv_blocking() {
                match job {
                    PreloadJob::Artist {
                        key,
                        name,
                        browse_id,
                    } => {
                        let result = catalog.fetch_artist(&name, browse_id.as_deref());
                        if updates.send_blocking(Event::Artist(key, result)).is_err() {
                            break;
                        }
                    }
                    PreloadJob::Album {
                        key,
                        browse_id,
                        artist,
                        title,
                        cover,
                    } => {
                        let result = catalog.fetch_album(&browse_id, &artist, &title, &cover);
                        if updates.send_blocking(Event::Album(key, result)).is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    if benchmark {
        thread::spawn(move || {
            for l in std::io::stdin().lock().lines().map_while(Result::ok) {
                if ui.send_blocking(Event::Bench(l)).is_err() {
                    break;
                }
            }
        });
    }
    let profile_playback = playback_log.clone();
    Application::new()
        .with_assets(art::EmbeddedAssets)
        .run(move |cx: &mut App| {
        let ui_font = library.data.ui_font;
        if let Err(error) = fonts::load(cx.text_system(), ui_font) {
            eprintln!("Failed to load bundled fonts: {error}");
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let screen = cx.primary_display().map(|display| display.bounds().size);
        let window_size = screen.map_or(size(px(1405.), px(690.)), |screen| {
            size(
                px(1672. * UI_SCALE).min(screen.width - px(40.)),
                px(822. * UI_SCALE).min(screen.height - px(90.)),
            )
        });
        let bounds = Bounds::centered(None, window_size, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(720.), px(490.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Sona".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        cx.open_window(options, move |window, app| {
            set_window_icon(window);
            let desk = app.new(|cx| {
                window.set_rem_size(px(15.));
                let focus = cx.focus_handle();
                focus.focus(window);
                cx.on_focus_lost(window, |desk: &mut Desk, window, _| {
                    desk.focus.focus(window);
                })
                .detach();
                cx.spawn_in(window, async move |view, cx| {
                    while let Ok(event) = events.recv().await {
                        if view
                            .update_in(cx, |desk: &mut Desk, window, cx| {
                                match event {
                                    Event::Player(state) => {
                                        let paused = desk.state.playing && state.status == "Paused";
                                        if desk.state.track.as_ref().map(|t| &t.id)
                                            != state.track.as_ref().map(|t| &t.id)
                                        {
                                            if matches!(desk.drag, Some(Drag::Seek)) {
                                                desk.drag = None;
                                                desk.drag_seek = None;
                                            }
                                            desk.seek_preview = None;
                                        }
                                        if let Some(track) = state.track.clone() {
                                            if state.playing {
                                                desk.record_recent(track.clone());
                                            }
                                            if !track.artist.is_empty() && track.id != "fixture" {
                                                let bid = (!track.artist_id.is_empty())
                                                    .then(|| track.artist_id.clone());
                                                desk.preload_artist(
                                                    track.artist.clone(),
                                                    bid,
                                                    None,
                                                );
                                            }
                                        }
                                        desk.state = state;
                                        desk.updated = desk.state.sampled_at;
                                        desk.update_dj_song();
                                        if paused {
                                            desk.remember_position();
                                        }
                                        desk.sync_discord(cx);
                                        desk.publish_social();
                                    }
                                    Event::Ended => desk.next(true),
                                    Event::Listen(track) => desk.record_listen(track),
                                    Event::ListeningTime => {
                                        match profile_playback.save(&mut desk.library) {
                                            Ok(true) => desk.listener_view.invalidate(),
                                            Ok(false) => return,
                                            Err(error) => {
                                                eprintln!("Could not save listening time: {error:#}");
                                                return;
                                            }
                                        }
                                    }
                                    Event::Blended(old, next) => desk.on_song_blended(old, next),
                                    Event::Search(id, result) if id == desk.request => {
                                        desk.apply_search_results(result)
                                    }
                                    Event::Artist(key, result) => {
                                        desk.apply_artist_profile(key, result)
                                    }
                                    Event::Album(key, result) => {
                                        desk.apply_album_details(key, result)
                                    }
                                    Event::Lyrics(request, source, result) => {
                                        if desk.benchmark {
                                            println!("{}", json!({"event":"lyrics", "source":format!("{source:?}"),
                                                "versions":result.as_ref().ok().map(Vec::len),
                                                "synced":result.as_ref().ok().and_then(|versions| versions.first()).is_some_and(|version| version.synced()),
                                                "lines":result.as_ref().ok().and_then(|versions| versions.first()).map(|version| version.lines.len()),
                                                "error":result.as_ref().err().map(ToString::to_string)}));
                                        }
                                        desk.lyrics.receive(request, source, result);
                                        desk.sync_discord(cx);
                                    }
                                    Event::Discord(status) => desk.discord_status = status,
                                    Event::Social(generation, event) => {
                                        desk.receive_social(generation, event, cx);
                                    }
                                    Event::Tempo(id, bpm) if id != "fixture" => {
                                        if !desk.library.data.taste.tempos.contains_key(&id) {
                                            let saved_id = id.clone();
                                            desk.edit(move |library| {
                                                library.taste.tempos.entry(saved_id).or_insert(bpm);
                                                Ok(())
                                            });
                                        }
                                        if desk.shuffle == ShuffleMode::Endless {
                                            desk.refresh_endless_queue(None);
                                            desk.sync_preload();
                                        }
                                    }
                                    Event::MixRadio(seed, Ok(tracks)) => {
                                        let cached: Vec<Track> =
                                            tracks.iter().take(24).cloned().collect();
                                        desk.mix_discovery.radio.insert(seed.clone(), tracks);
                                        desk.edit(move |library| {
                                            library.taste.radio_cache.insert(seed, cached);
                                            while library.taste.radio_cache.len() > 18 {
                                                if let Some(oldest) = library
                                                    .taste
                                                    .radio_cache
                                                    .keys()
                                                    .next()
                                                    .cloned()
                                                {
                                                    library.taste.radio_cache.remove(&oldest);
                                                } else {
                                                    break;
                                                }
                                            }
                                            Ok(())
                                        });
                                        if desk.shuffle == ShuffleMode::Endless {
                                            desk.refresh_endless_queue(None);
                                            desk.sync_preload();
                                        }
                                    }
                                    Event::Audience(seed, result) => {
                                        desk.mix_discovery.audience_requests.remove(&seed);
                                        if let Ok(matches) = result {
                                            desk.listener_view.invalidate();
                                            desk.edit(move |lib| {
                                                matches.save(seed, &mut lib.taste);
                                                Ok(())
                                            });
                                            if desk.shuffle == ShuffleMode::Endless {
                                                desk.refresh_endless_queue(None);
                                                desk.sync_preload();
                                            }
                                        }
                                    }
                                    Event::MixRadio(seed, Err(_)) => {
                                        desk.mix_discovery.requested.remove(&seed);
                                    }
                                    Event::MixGenres(artist, result) => {
                                        desk.mix_discovery.genre_requests.remove(&artist);
                                        if let Ok(genres) = result {
                                            let needs_recording_lookup = genres.is_empty();
                                            desk.listener_view.invalidate();
                                            desk.edit(|library| {
                                                library.taste.genres.entry(artist).or_insert(genres);
                                                Ok(())
                                            });
                                            if needs_recording_lookup && desk.page == Page::Profile {
                                                desk.backfill_listener_genres();
                                            }
                                            if desk.shuffle == ShuffleMode::Endless {
                                                desk.refresh_endless_queue(None);
                                                desk.sync_preload();
                                            }
                                        }
                                    }
                                    Event::ListenerGenre(id, result) => desk.receive_listener_genre(id, result),
                                    Event::Download(track, result) => {
                                        #[cfg(feature = "profiling")]
                                        if desk.benchmark {
                                            println!("{}", json!({"event":"download","id":track.id,
                                                "error":result.as_ref().err().map(ToString::to_string)}));
                                        }
                                        desk.download_finished(track, result, cx)
                                    }
                                    Event::PlaybackFailed(message) => {
                                        desk.add_notification_as(NotificationKind::Playback, message);
                                        desk.social_playback_failed();
                                    }
                                    Event::Bench(line) => {
                                        desk.bench(&line, window, cx);
                                        return;
                                    }
                                    _ => {}
                                }
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
                if benchmark {
                    println!("{}", json!({"event":"ready","pid":std::process::id()}));
                }
                let daily_day = library.data.daily.day;
                let liked_ids = library.data.liked.iter().map(|t| t.id.clone()).collect();
                let panes = view::DeskPanes::new(cx);
                let playback_clock = cx.new(|_| ());
                let mut desk = Desk {
                    focus,
                    search_focus: cx.focus_handle(),
                    page: Page::Home,
                    history: vec![],
                    forward: vec![],
                    search_input: Input::default(),
                    playlist_input: Input::default(),
                    listener_name: None,
                    listener_view: view::ListenerView::default(),
                    theme_edit: None,
                    theme_picker_motion: Default::default(),
                    theme_row_motion: Default::default(),
                    theme_motion: Default::default(),
                    window_border_color: None,
                    editing_search: false,
                    dialog: None,
                    dialog_keys: view::DialogKeys::new(cx),
                    featured,
                    starters,
                    mixes,
                    transition_mix: Vec::new(),
                    daily_day,
                    mix_discovery,
                    audience_jobs: mixes::audience::worker(app_catalog.clone(), ui_events_tx.clone()),
                    mix_jobs: mixes::workers(app_catalog.clone(), ui_events_tx.clone()),
                    stations,
                    downloads,
                    offline_tracks,
                    pending_downloads: vec![],
                    download_motion: Default::default(),
                    notifications: VecDeque::new(),
                    next_notification_id: 0,
                    notifications_unread: false,
                    notification_motion: Default::default(),
                    share_media: None,
                    last_listened: None,
                    found: vec![],
                    found_artists: vec![],
                    library,
                    library_index: Default::default(),
                    liked_ids,
                    artists: HashMap::new(),
                    album_lookup: HashMap::new(),
                    albums: HashMap::new(),
                    catalog: app_catalog.clone(),
                    events_tx: ui_events_tx.clone(),
                    preload_tx: preload_tx.clone(),
                    queue: vec![],
                    upcoming: vec![],
                    queue_motion: Default::default(),
                    playback_cycle: vec![],
                    played: vec![],
                    context: Page::Home,
                    shuffle: playback.shuffle,
                    repeat: playback.repeat,
                    session_taste: mixes::SessionTaste::default(),
                    volume: playback.volume.clamp(0., 1.),
                    audible_volume: playback.audible_volume.clamp(0.01, 1.),
                    search,
                    search_query: String::new(),
                    search_debounce: None,
                    search_pending: false,
                    search_failed: false,
                    search_selection: None,
                    search_scroll: ScrollHandle::new(),
                    search_bounds: Cell::new(None),
                    search_motion: Default::default(),
                    search_results_at: None,
                    search_pending_since: None,
                    progress_display: None,
                    mini_lyrics_motion: Default::default(),
                    volume_motion: None,
                    seek_hover_motion: Default::default(),
                    dialog_motion: None,
                    theater_settings_motion: Default::default(),
                    theater_versions_motion: Default::default(),
                    request: 0,
                    notice: String::new(),
                    feedback: String::new(),
                    action_notice: None,
                    player,
                    state: State::default(),
                    updated: Instant::now(),
                    panes,
                    loaded_ui_fonts: vec![ui_font],
                    playback_clock,
                    lyric_tick: None,
                    transport_tick: None,
                    covers: Default::default(),
                    scroll: ScrollHandle::new(),
                    main_wheel: None,
                    track_rows_top: [None; 2],
                    seek_bar: Cell::new(None),
                    vol_bar: Cell::new(None),
                    seek_focus: cx.focus_handle().tab_index(0).tab_stop(true),
                    volume_focus: cx.focus_handle().tab_index(0).tab_stop(true),
                    drag: None,
                    settings_slider_drag: None,
                    drag_seek: None,
                    seek_preview: None,
                    sidebar_drag_width: None,
                    sidebar_motion: None,
                    sidebar_customizing: false,
                    sidebar_scroll: Default::default(),
                    sidebar_reorder: Default::default(),
                    sidebar_settings_reorder: Default::default(),
                    home_motion: view::HomeMotion::default(),
                    navigation_motion: Default::default(),
                    settings_tab_changed: None,
                    lyrics: lyrics::Loader::new(app_catalog.clone(), ui_events_tx.clone()),
                    discord: None,
                    discord_status: Default::default(),
                    discord_lyric_tick: None,
                    social: Default::default(),
                    listening_invite_motion: Default::default(),
                    session_panel_motion: Default::default(),
                    theater: Default::default(),
                    settings_section: SettingsSection::Audio,
                    last_preload: None,
                    last_warm: None,
                    hover_warm: None,
                    benchmark,
                    benchmark_foreground,
                };
                desk.warm_recent_albums();
                desk.warm_mix_seeds();
                if !benchmark {
                    desk.start_social(cx);
                    if let Some(magnet) = launch_room {
                        desk.preview_magnet(magnet);
                    }
                }
                desk
            });
            let weak = desk.downgrade();
            window.on_window_should_close(app, move |_, cx| {
                let _ = weak.update(cx, |desk, _| desk.remember_position());
                true
            });
            desk
        })
        .expect("open Sona");
        cx.activate(true);
    });
    let _ = finish.send(Message::Quit);
    let _ = worker.join();
    if playback_log.has_pending() {
        let mut library = Collection::open(data.join("library.json"))?;
        playback_log.save(&mut library)?;
    }
    Ok(())
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("unnamed");
        let message = format!("panic on thread {thread}: {info}");
        compat::append_log(&message);
        if std::env::var_os("SONA_NO_DIALOG").is_none() {
            let log = compat::log_path()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "the application data directory".into());
            show_error_dialog(&format!(
                "Sona encountered an unexpected error.\n\n{info}\n\nA log was written to:\n{log}"
            ));
        }
        default_hook(info);
    }));
}

fn report_fatal(error: &anyhow::Error) {
    let message = format!("fatal: {error:#}");
    compat::append_log(&message);
    if std::env::var_os("SONA_NO_DIALOG").is_none() {
        let log = compat::log_path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "the application data directory".into());
        show_error_dialog(&format!(
            "Sona could not start.\n\n{error:#}\n\nA log was written to:\n{log}"
        ));
    }
}

fn show_error_dialog(message: &str) {
    use windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        core::{HSTRING, w},
    };
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("Sona"),
            MB_OK | MB_ICONERROR,
        );
    }
}

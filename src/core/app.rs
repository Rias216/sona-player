pub(super) mod startup;

#[cfg(feature = "profiling")]
use super::profiling;
use super::{compatibility, network, update};
#[cfg(feature = "profiling")]
use crate::playback::engine;
use crate::{
    library::{
        self, Collection, FollowedArtist, Library, PlaybackPreferences, Repeat, ResumePoint,
        SearchHistoryEntry, ShuffleMode,
        catalog::{
            self, AlbumDetails, AlbumHit, ArtistProfile, ArtistRelease, Catalog, RelatedArtist,
            SearchResults, Track, TrackData,
        },
        downloads, playlist_import,
    },
    mixes,
    playback::{
        discord, lyrics,
        player::{Event, Message, State},
    },
    social,
    ui::{self, artwork, fonts, input::Input},
};
use anyhow::Result;
use gpui::{prelude::*, *};
use serde_json::json;
#[cfg(feature = "profiling")]
use std::path::Path;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    Audio,
    Appearance,
    Lyrics,
    Integrations,
    Shortcuts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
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

pub(crate) struct NavigationEntry {
    pub(crate) page: Page,
    scroll: Point<Pixels>,
}

pub(crate) fn key_hash(value: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in value.trim().bytes() {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[derive(Default)]
pub(crate) struct ArtistPageState {
    pub(crate) name: String,
    pub(crate) browse_id: Option<String>,
    pub(crate) fallback_avatar: String,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) shown_error: Option<String>,
    pub(crate) error_motion: ui::MeasuredReveal,
    pub(crate) profile: Option<ArtistProfile>,
    pub(crate) tracks: Vec<Track>,
    pub(crate) plays: Vec<String>,
    pub(crate) show_all_popular: bool,
    pub(crate) popular_motion: ui::Reveal,
    pub(crate) discography_tab: usize,
    pub(crate) discography_extra_batches: usize,
    pub(crate) discography_changed: Option<Instant>,
    pub(crate) discography_motion: ui::ShelfMotion<ArtistRelease>,
    pub(crate) profile_arrived: Option<(Instant, Rc<[Track]>)>,
}

impl ArtistPageState {
    pub(crate) fn discography(&self) -> Option<(usize, &[ArtistRelease])> {
        let profile = self.profile.as_ref()?;
        if self.discography_tab == 1 && !profile.singles.is_empty() || profile.albums.is_empty() {
            (!profile.singles.is_empty()).then_some((1, &profile.singles))
        } else {
            Some((0, &profile.albums))
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct AlbumPageState {
    pub(crate) browse_id: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) artist_credits: Vec<catalog::ArtistCredit>,
    pub(crate) subtitle: String,
    pub(crate) cover: String,
    pub(crate) loading: bool,
    queued_preload: Option<Arc<AtomicBool>>,
    pub(crate) error: Option<String>,
    pub(crate) tracks: Vec<Track>,
    pub(crate) details_arrived: Option<Instant>,
}

#[derive(Clone, Copy)]
pub(crate) enum NotificationKind {
    Activity,
    Download,
    Playback,
    Friends,
    ListenTogether,
}

#[derive(Clone)]
pub(crate) struct Notification {
    pub(crate) id: u64,
    pub(crate) at: u64,
    pub(crate) kind: NotificationKind,
    pub(crate) message: String,
}

pub(crate) struct ActionNotice {
    pub(crate) message: String,
    pub(crate) expiry: Option<Task<()>>,
    pub(crate) reveal: ui::Reveal,
    pub(crate) changed_at: Option<Instant>,
}

enum PreloadJob {
    Artist {
        key: u64,
        name: String,
        browse_id: Option<String>,
    },
    Album {
        key: u64,
        claimed: Arc<AtomicBool>,
        browse_id: String,
        artist: String,
        title: String,
        cover: String,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum Drag {
    Seek,
    Volume { initial: f64, audible: f64 },
    Sidebar { start: Pixels, width: f32 },
}

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(160);
const SEARCH_PRELOAD_COUNT: usize = 2;
const ALBUM_PRELOAD_COUNT: usize = 2;
pub(crate) const SEARCH_HISTORY_LIMIT: usize = 7;
const SEARCH_SUGGESTIONS: [&str; 4] = [
    "Daft Punk Get Lucky",
    "Kavinsky Nightcall",
    "Tame Impala Currents",
    "Nujabes Feather",
];
pub(crate) const UI_SCALE: f32 = 0.84;

#[derive(Clone)]
pub(crate) enum Dialog {
    Track(Track, Option<(Page, usize)>, Point<Pixels>),
    Sidebar(library::SidebarItem, Point<Pixels>),
    Friend(nostr::prelude::PublicKey, Point<Pixels>),
    ProfileAvatar(Point<Pixels>),
    ProfileBanner(Point<Pixels>),
    ProfileBannerCrop(ui::BannerCrop),
    OverviewCardSize(library::OverviewPanel, Point<Pixels>),
    AddTo(Track, Point<Pixels>),
    PlaylistEditor(PlaylistEditor, Point<Pixels>),
    Confirm(Confirmation),
    Notifications,
    ListeningSession,
    SendSong(Track, Rc<RefCell<ui::ShareDraft>>),
    ReceivedSong(Arc<social::ReceivedShare>),
}

#[derive(Clone, Copy)]
pub(crate) enum Confirmation {
    DeletePlaylist(u64),
    ClearQueue,
}

#[derive(Clone)]
pub(crate) enum PlaylistEditor {
    New(Option<Track>),
    Rename(u64),
    Import(PlaylistImport),
    Saved(u64),
}

#[derive(Clone)]
pub(crate) enum PlaylistImport {
    Link,
    Loading {
        request: Option<Arc<()>>,
        source: &'static str,
        progress: playlist_import::Progress,
        started: Instant,
    },
    Review(Rc<playlist_import::ImportedPlaylist>),
}

pub(crate) struct Desk {
    pub(crate) focus: FocusHandle,
    pub(crate) search_focus: FocusHandle,
    pub(crate) page: Page,
    pub(crate) history: Vec<NavigationEntry>,
    pub(crate) forward: Vec<NavigationEntry>,
    pub(crate) search_input: Input,
    pub(crate) playlist_input: Input,
    pub(crate) listener_name: Option<Input>,
    pub(crate) listener_view: ui::ListenerView,
    pub(crate) theme_edit: Option<ui::ThemePicker>,
    pub(crate) theme_picker_motion: [ui::ThemePickerMotion; 3],
    pub(crate) theme_row_motion: [ui::MeasuredReveal; 3],
    pub(crate) theme_motion: ui::ThemeMotion,
    pub(crate) window_border_color: Option<u32>,
    pub(crate) editing_search: bool,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) dialog_keys: ui::DialogKeys,
    pub(crate) featured: Vec<Track>,
    pub(crate) starters: Vec<Track>,
    pub(crate) mixes: [mixes::Mix; 3],
    pub(crate) transition_mix: Vec<Track>,
    pub(crate) daily_day: u64,
    pub(crate) mix_discovery: mixes::MixDiscovery,
    pub(crate) mix_jobs: async_channel::Sender<mixes::MixJob>,
    audience_jobs: async_channel::Sender<Track>,
    pub(crate) stations: [Vec<Track>; 3],
    pub(crate) downloads: downloads::Downloads,
    pub(crate) offline_tracks: Vec<Track>,
    pub(crate) pending_downloads: Vec<Track>,
    pub(crate) download_motion: ui::DownloadMotion,
    pub(crate) notifications: VecDeque<Notification>,
    next_notification_id: u64,
    pub(crate) notifications_unread: bool,
    pub(crate) notification_motion: ui::NotificationMotion,
    pub(crate) app_update: update::State,
    pub(crate) share_media: Option<ui::ShareMedia>,
    last_listened: Option<String>,
    pub(crate) found: Vec<Track>,
    pub(crate) found_artists: Vec<RelatedArtist>,
    pub(crate) found_albums: Vec<AlbumHit>,
    pub(crate) library: Collection,
    pub(crate) library_index: ui::LibraryIndex,
    pub(crate) liked_ids: HashSet<String>,
    pub(crate) artists: HashMap<u64, ArtistPageState>,
    album_lookup: HashMap<String, Vec<(String, String, ArtistRelease)>>,
    pub(crate) albums: HashMap<u64, AlbumPageState>,
    catalog: Catalog,
    pub(crate) events_tx: async_channel::Sender<Event>,
    preload_tx: async_channel::Sender<PreloadJob>,
    pub(crate) queue: Vec<Track>,
    pub(crate) upcoming: Vec<Track>,
    pub(crate) queue_motion: ui::QueueMotion,
    playback_cycle: Vec<Track>,
    played: Vec<Track>,
    pub(crate) context: Page,
    pub(crate) shuffle: ShuffleMode,
    pub(crate) repeat: Repeat,
    session_taste: mixes::SessionTaste,
    pub(crate) volume: f64,
    pub(crate) audible_volume: f64,
    search: async_channel::Sender<Option<(u64, String)>>,
    pub(crate) search_query: String,
    search_debounce: Option<Task<()>>,
    pub(crate) search_pending: bool,
    pub(crate) search_failed: bool,
    pub(crate) search_selection: Option<usize>,
    pub(crate) search_scroll: ScrollHandle,
    pub(crate) search_bounds: Cell<Option<Bounds<Pixels>>>,
    pub(crate) search_motion: ui::PopupHeight,
    pub(crate) search_results_at: Option<Instant>,
    pub(crate) search_pending_since: Option<Instant>,
    pub(crate) progress_display: Option<ui::ProgressDisplay>,
    pub(crate) mini_lyrics_motion: ui::Reveal,
    pub(crate) volume_motion: Option<ui::Tween>,
    pub(crate) seek_hover_motion: std::rc::Rc<std::cell::RefCell<ui::Tween>>,
    pub(crate) dialog_motion: Option<ui::DialogMotion>,
    pub(crate) theater_settings_motion: ui::Reveal,
    pub(crate) theater_versions_motion: ui::Reveal,
    pub(crate) request: u64,
    pub(crate) notice: String,
    pub(crate) feedback: String,
    pub(crate) action_notice: Option<ActionNotice>,
    pub(crate) player: Sender<Message>,
    pub(crate) state: State,
    pub(crate) updated: Instant,
    pub(crate) panes: ui::DeskPanes,
    pub(crate) loaded_ui_fonts: Vec<fonts::UiFont>,
    pub(crate) loaded_font_previews: bool,
    pub(crate) playback_clock: Entity<()>,
    pub(crate) lyric_tick: Option<(Instant, Task<()>)>,
    pub(crate) transport_tick: Option<(Instant, Task<()>)>,
    pub(crate) covers: artwork::Covers,
    pub(crate) scroll: ScrollHandle,
    pub(crate) main_wheel: Option<ui::WheelMotion>,
    pub(crate) track_rows_top: [Option<Pixels>; 2],
    pub(crate) seek_bar: Cell<Option<Bounds<Pixels>>>,
    pub(crate) vol_bar: Cell<Option<Bounds<Pixels>>>,
    pub(crate) seek_focus: FocusHandle,
    pub(crate) volume_focus: FocusHandle,
    pub(crate) drag: Option<Drag>,
    pub(crate) settings_slider_drag: Option<&'static str>,
    pub(crate) drag_seek: Option<f64>,
    pub(crate) seek_preview: Option<f64>,
    pub(crate) sidebar_drag_width: Option<f32>,
    pub(crate) sidebar_motion: Option<(f32, Instant)>,
    pub(crate) sidebar_customizing: bool,
    pub(crate) sidebar_scroll: gpui::ScrollHandle,
    pub(crate) sidebar_reorder: ui::ReorderList<library::SidebarItem>,
    pub(crate) sidebar_settings_reorder: ui::ReorderList<library::SidebarItem>,
    pub(crate) home_motion: ui::HomeMotion,
    pub(crate) navigation_motion: ui::NavigationMotion,
    pub(crate) settings_tab_changed: Option<Instant>,
    pub(crate) lyrics: lyrics::Loader,
    pub(crate) discord: Option<discord::Service>,
    pub(crate) discord_status: discord::Status,
    pub(crate) discord_lyric_tick: Option<Task<()>>,
    pub(crate) social: social::Social,
    pub(crate) listening_invite_motion: ui::ListeningInviteMotion,
    pub(crate) session_panel_motion: ui::SessionPanelMotion,
    pub(crate) theater: lyrics::TheaterState,
    pub(crate) settings_section: SettingsSection,
    last_preload: Option<String>,
    pub(crate) last_warm: Option<String>,
    pub(crate) hover_warm: Option<(String, Task<()>)>,
    pub(crate) benchmark: bool,
    pub(crate) benchmark_foreground: bool,
}

pub(crate) fn timestamp(v: f64) -> String {
    let s = v.max(0.) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

impl Desk {
    pub(crate) fn download(&mut self, track: Track, cx: &mut Context<Self>) {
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
            self.add_notification_as(
                NotificationKind::Download,
                "Could not start the download".into(),
            );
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

    pub(crate) fn remove_download(&mut self, track: &Track, cx: &mut Context<Self>) {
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
                self.add_notification_as(
                    NotificationKind::Download,
                    format!("Couldn’t remove {}", track.title),
                );
            }
        }
        self.dialog = None;
    }

    fn refresh_downloads(&mut self) {
        let tracks = self.downloads.tracks();
        if self.page == Page::Downloads && !self.library.data.lyrics.reduce_motion {
            self.download_motion
                .library_changed(&self.offline_tracks, &tracks);
        }
        self.offline_tracks = tracks;
    }

    pub(crate) fn add_notification(&mut self, message: String) {
        self.add_notification_as(NotificationKind::Activity, message);
    }

    fn start_update_checks(&self, cx: &mut Context<Self>) {
        if !update::enabled() {
            return;
        }
        let sender = self.events_tx.clone();
        cx.spawn(async move |_, cx| {
            let mut delay = Duration::from_secs(3);
            loop {
                cx.background_executor().timer(delay).await;
                let result = cx
                    .background_executor()
                    .spawn(async { update::check(&network::NetClient::shared()?) })
                    .await;
                match result {
                    Ok(Some(release)) => {
                        if sender
                            .send(Event::AppUpdate(update::Event::Available(release)))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        compatibility::append_log(&format!("Update check failed: {error:#}"))
                    }
                }
                delay = Duration::from_secs(6 * 60 * 60);
            }
        })
        .detach();
    }

    fn receive_update(&mut self, event: update::Event, cx: &mut Context<Self>) {
        match event {
            update::Event::Available(release)
                if matches!(self.app_update, update::State::Idle)
                    || matches!(&self.app_update, update::State::Available(current) | update::State::Failed(current)
                        if release.version > current.version) =>
            {
                self.notifications_unread |= !matches!(self.dialog, Some(Dialog::Notifications));
                self.show_action_notice(
                    format!("Sona {} is available in Notifications", release.version),
                    cx,
                );
                self.app_update = update::State::Available(release);
            }
            update::Event::Progress(percent)
                if matches!(self.app_update, update::State::Downloading(_)) =>
            {
                self.app_update = update::State::Downloading(percent);
            }
            update::Event::Downloaded(release, result) => match result {
                Ok(staged) => {
                    self.notifications_unread |=
                        !matches!(self.dialog, Some(Dialog::Notifications));
                    self.show_action_notice("Update ready. Restart Sona from Notifications", cx);
                    self.app_update = update::State::Ready(staged);
                }
                Err(error) => {
                    compatibility::append_log(&format!("Update download failed: {error:#}"));
                    self.app_update = update::State::Failed(release);
                }
            },
            _ => {}
        }
    }

    pub(crate) fn download_app_update(&mut self, cx: &mut Context<Self>) {
        let (update::State::Available(release) | update::State::Failed(release)) = &self.app_update
        else {
            return;
        };
        let release = release.clone();
        let sender = self.events_tx.clone();
        self.app_update = update::State::Downloading(0);
        cx.background_spawn(async move {
            let result = network::NetClient::shared().and_then(|net| {
                update::download(&net, release.clone(), |percent| {
                    let _ = sender.try_send(Event::AppUpdate(update::Event::Progress(percent)));
                })
            });
            let _ = sender
                .send(Event::AppUpdate(update::Event::Downloaded(release, result)))
                .await;
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn restart_for_update(&mut self, cx: &mut Context<Self>) {
        if let update::State::Ready(staged) = &mut self.app_update {
            match staged.launch() {
                Ok(()) => {
                    self.app_update = update::State::Restarting;
                    self.remember_position();
                    cx.quit();
                }
                Err(error) => {
                    compatibility::append_log(&format!("Could not start Sona update: {error:#}"));
                    self.app_update = update::State::Failed(staged.release.clone());
                    self.show_action_notice(
                        "Could not start the update. Retry in Notifications.",
                        cx,
                    );
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn add_notification_as(&mut self, kind: NotificationKind, message: String) {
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

    pub(crate) fn show_action_notice(
        &mut self,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let message = message.into();
        let reading_time = (1.2 + message.chars().count() as f32 / 18.).clamp(3., 8.);
        let expiry = cx.spawn(async move |desk, cx| {
            cx.background_executor()
                .timer(Duration::from_secs_f32(reading_time))
                .await;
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

    pub(crate) fn resume_home(&mut self) {
        if self.state.track.is_some() || self.size_of(Page::Queue) > 0 {
            self.toggle();
        } else if self.library.data.recent.is_empty() {
            self.play_from(Page::Home, 0);
        } else {
            let position = self.saved_position(&self.library.data.recent[0].id);
            self.play_from_at(Page::Recent, 0, position);
        }
    }

    pub(crate) fn saved_position(&self, track_id: &str) -> f64 {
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

    pub(crate) fn search_for(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Page::Search);
        self.open_search(window);
        self.search_input.set(query, false);
        self.update_search(true, cx);
        self.close_search();
    }

    pub(crate) fn open_search(&mut self, window: &mut Window) {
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
            if !self.search_pending && !self.search_query.is_empty() {
                self.warm_search_results();
            }
        }
    }
    pub(crate) fn close_search(&mut self) {
        if self.editing_search {
            if self.page != Page::Search {
                let _ = self.player.send(Message::WarmSearch(Vec::new()));
            }
        }
        self.editing_search = false;
        self.search_input.anchor = None;
        self.search_selection = None;
    }
    pub(crate) fn navigate(&mut self, page: Page) {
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
    pub(crate) fn travel(&mut self, back: bool) {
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
    pub(crate) fn toggle_panel(&mut self, page: Page) {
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
                || (page == Page::TransitionMix
                    && !matches!(self.page, Page::Mixes | Page::Browse)))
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
                    artist.discography_motion = Default::default();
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
                self.warm_discography(key, 0);
            }
            Page::Artists => self.preload_library_artists(),
            Page::Profile => self.backfill_listener_genres(),
            Page::Search if !self.search_pending && !self.search_query.is_empty() => {
                self.warm_search_results()
            }
            _ => {}
        }
    }
    pub(crate) fn prepare_artist(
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
    pub(crate) fn preload_artist(
        &mut self,
        name: String,
        browse_id: Option<String>,
        fallback_avatar: Option<String>,
    ) {
        self.prepare_artist(name, browse_id, fallback_avatar, false);
    }
    pub(crate) fn open_artist(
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
    pub(crate) fn prepare_album(
        &mut self,
        release: ArtistRelease,
        artist_name: String,
        priority: bool,
    ) -> Option<u64> {
        if release.browse_id.is_empty() {
            return None;
        }
        let key = key_hash(&release.browse_id);
        let entry = self.albums.entry(key).or_insert_with(|| AlbumPageState {
            browse_id: release.browse_id,
            title: release.title,
            artist: artist_name,
            subtitle: release.subtitle,
            cover: release.thumbnail,
            ..Default::default()
        });
        if entry.loading {
            // Opening an album can claim a queued preload before a worker starts it.
            if !priority
                || !entry
                    .queued_preload
                    .take()
                    .is_some_and(|claimed| !claimed.swap(true, Ordering::Relaxed))
            {
                return Some(key);
            }
        } else if !entry.tracks.is_empty() || (!priority && entry.error.is_some()) {
            return Some(key);
        }
        entry.loading = true;
        entry.error = None;
        let (browse_id, artist, title, cover) = (
            entry.browse_id.clone(),
            entry.artist.clone(),
            entry.title.clone(),
            entry.cover.clone(),
        );
        if priority {
            let catalog = self.catalog.clone();
            let tx = self.events_tx.clone();
            thread::spawn(move || {
                let result = catalog.fetch_album(&browse_id, &artist, &title, &cover);
                let _ = tx.send_blocking(Event::Album(key, result));
            });
        } else {
            let claimed = Arc::new(AtomicBool::new(false));
            if self
                .preload_tx
                .try_send(PreloadJob::Album {
                    key,
                    claimed: claimed.clone(),
                    browse_id,
                    artist,
                    title,
                    cover,
                })
                .is_ok()
            {
                entry.queued_preload = Some(claimed);
            } else {
                entry.loading = false;
            }
        }
        Some(key)
    }
    pub(crate) fn preload_album(&mut self, release: ArtistRelease, artist_name: String) {
        self.prepare_album(release, artist_name, false);
    }

    pub(crate) fn warm_discography(&mut self, key: u64, start: usize) {
        let Some(artist) = self.artists.get(&key) else {
            return;
        };
        let Some((_, releases)) = artist.discography() else {
            return;
        };
        let name = artist.name.clone();
        let releases: Vec<_> = releases
            .iter()
            .skip(start)
            .take(ALBUM_PRELOAD_COUNT)
            .cloned()
            .collect();
        for release in releases {
            self.preload_album(release, name.clone());
        }
    }

    pub(crate) fn album_for_track(&self, track: &Track) -> Option<ArtistRelease> {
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
    pub(crate) fn open_album(
        &mut self,
        release: ArtistRelease,
        artist_name: String,
        cx: &mut Context<Self>,
    ) {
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
        let credits: Vec<_> = self
            .library
            .data
            .recent
            .iter()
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
    fn apply_artist_profile(&mut self, key: u64, result: Result<ArtistProfile>) {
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

                if visible {
                    self.warm_index(0);
                    self.warm_discography(key, 0);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.albums.get_mut(&key) else {
            return;
        };
        if self.page == Page::Album(key) && entry.loading && !self.library.data.lyrics.reduce_motion
        {
            entry.details_arrived = Some(Instant::now());
        }
        entry.loading = false;
        entry.queued_preload = None;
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
                    self.covers.preload_url(&entry.cover, window, cx);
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
    pub(crate) fn shuffle_play(&mut self, page: Page) {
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
    pub(crate) fn is_following_artist(&self, name: &str, browse_id: &str) -> bool {
        self.library.data.followed_artists.iter().any(|artist| {
            (!browse_id.is_empty() && artist.browse_id == browse_id)
                || (!name.is_empty() && artist.name.eq_ignore_ascii_case(name))
        })
    }
    pub(crate) fn toggle_follow_artist(
        &mut self,
        name: String,
        browse_id: String,
        thumbnail: String,
    ) {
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
    pub(crate) fn size_of(&self, page: Page) -> usize {
        match page {
            Page::Queue => self.queue.len() + self.upcoming.len(),
            _ => self.list(page).len(),
        }
    }
    pub(crate) fn list(&self, page: Page) -> &[Track] {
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
    pub(crate) fn track_at(&self, page: Page, i: usize) -> Option<&Track> {
        if page == Page::Queue && i >= self.queue.len() {
            self.upcoming.get(i - self.queue.len())
        } else {
            self.list(page).get(i)
        }
    }
    pub(crate) fn move_queue_track(&mut self, from: usize, id: &str, to: usize, target_id: &str) {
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
    pub(crate) fn sync_preload(&mut self) {
        let current = self.state.track.clone();
        self.sync_preload_for(current.as_ref());
    }
    pub(crate) fn warm_track(&mut self, t: Track) {
        if t.id != "fixture" && self.last_warm.as_deref() != Some(t.id.as_str()) {
            self.last_warm = Some(t.id.clone());
            let _ = self.player.send(Message::WarmTrack(t));
        }
    }
    pub(crate) fn warm_index(&mut self, i: usize) {
        if let Some(t) = self.track_at(self.page, i).cloned() {
            self.warm_track(t);
        }
    }
    pub(crate) fn warm_for_click(&mut self, i: usize) {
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

    pub(crate) fn play(&mut self, t: Track) {
        self.play_at(t, 0.);
    }

    pub(crate) fn is_current_track(&self, id: &str) -> bool {
        self.state
            .track
            .as_ref()
            .is_some_and(|track| track.id == id)
    }

    pub(crate) fn play_at(&mut self, t: Track, position: f64) {
        self.play_at_with(t, position, Some(false), true);
    }

    pub(crate) fn playback_track(&self, track: Track) -> Track {
        let known = self
            .offline_tracks
            .iter()
            .find(|known| known.id == track.id)
            .or_else(|| self.library.data.listener.tracks.get(&track.id))
            .or_else(|| {
                self.library
                    .data
                    .recent
                    .iter()
                    .find(|known| known.id == track.id)
            });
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
    pub(crate) fn record_track_switch(&mut self, t: &Track, ended: Option<bool>, selected: bool) {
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

    pub(crate) fn play_from(&mut self, page: Page, i: usize) {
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
    pub(crate) fn play_index(&mut self, i: usize) {
        self.play_from(self.page, i);
    }
    pub(crate) fn play_track_row(&mut self, page: Page, index: usize, id: &str) {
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
    pub(crate) fn enqueue(&mut self, track: Track, next: bool, cx: &mut Context<Self>) {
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
    pub(crate) fn next(&mut self, ended: bool) {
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
    pub(crate) fn previous(&mut self) {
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
    pub(crate) fn toggle(&mut self) {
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
    pub(crate) fn elapsed(&self) -> f64 {
        (self.state.position
            + if self.state.playing {
                self.updated.elapsed().as_secs_f64()
            } else {
                0.
            })
        .min(self.state.duration)
    }
    pub(crate) fn seek_to(&mut self, target: f64) {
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
    pub(crate) fn change_volume(&mut self, v: f64) {
        self.volume = v.clamp(0., 1.);
        if self.volume > 0. {
            self.audible_volume = self.volume;
        }
        let _ = self.player.send(Message::Volume(self.volume));
    }
    pub(crate) fn sync_loudness(&self) {
        let playback = self.library.data.playback;
        let _ = self.player.send(Message::Loudness {
            enabled: playback.loudness_normalization,
            target_lufs: playback.loudness_target_lufs,
            boost_quiet: playback.loudness_boost,
        });
    }

    pub(crate) fn set_song_blend(&mut self, seconds: u8) {
        let seconds = seconds.min(library::MAX_SONG_BLEND_SECONDS);
        if self.library.data.playback.song_blend_seconds != seconds {
            self.edit(|lib| {
                lib.playback.song_blend_seconds = seconds;
                Ok(())
            });
            let _ = self.player.send(Message::SongBlend(seconds));
        }
    }

    pub(crate) fn sync_equalizer(&self) {
        let _ = self
            .player
            .send(Message::Equalizer(self.library.data.playback.equalizer));
    }

    pub(crate) fn save_playback_preferences(&mut self) {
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

    pub(crate) fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
        self.sync_preload();
        self.save_playback_preferences();
    }

    pub(crate) fn cycle_repeat(&mut self) {
        self.set_repeat(match self.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        });
    }
    pub(crate) fn set_shuffle(&mut self, mode: ShuffleMode) {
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

    pub(crate) fn toggle_shuffle(&mut self) {
        self.set_shuffle(self.shuffle.next());
    }
    pub(crate) fn edit<T>(&mut self, f: impl FnOnce(&mut Library) -> Result<T>) -> Option<T> {
        let liked = self.library.data.liked.clone();
        let playlists = self.library.data.playlists.clone();
        let recent = self.library.data.recent.clone();
        let followed = self.library.data.followed_artists.clone();
        match self.library.edit(f) {
            Ok(v) => {
                let library = &self.library.data;
                if !liked.same_snapshot(&library.liked)
                    || !playlists.same_snapshot(&library.playlists)
                {
                    self.library_index = Default::default();
                } else if !recent.same_snapshot(&library.recent)
                    || !followed.same_snapshot(&library.followed_artists)
                {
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
    pub(crate) fn like(&mut self, t: Track) -> bool {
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
    pub(crate) fn favorite(&mut self) {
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
    pub(crate) fn close_playlist_editor(&mut self) {
        if matches!(self.dialog, Some(Dialog::PlaylistEditor(..))) {
            self.dialog = None;
            self.feedback.clear();
        }
    }
    pub(crate) fn open_playlist_editor(&mut self, editor: PlaylistEditor, position: Point<Pixels>) {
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
    pub(crate) fn commit_playlist_name(&mut self) {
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
    pub(crate) fn paste_playlist_link(&mut self, cx: &App) {
        if let Some(link) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let link = link.trim().chars().filter(|c| !c.is_control()).take(2048);
            self.playlist_input.set(link.collect(), false);
            self.feedback.clear();
        } else {
            self.feedback = "Copy a playlist link first.".into();
        }
    }
    pub(crate) fn start_playlist_import(&mut self, cx: &mut Context<Self>) {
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
    pub(crate) fn commit_playlist_import(&mut self) {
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
    pub(crate) fn add_to(&mut self, id: u64, t: Track, cx: &mut Context<Self>) {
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
    pub(crate) fn remove_row(&mut self, i: usize) -> bool {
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
    fn warm_search_results(&mut self) {
        let ids = self
            .found
            .iter()
            .take(SEARCH_PRELOAD_COUNT)
            .map(|track| track.id.clone())
            .collect();
        let _ = self.player.send(Message::WarmSearch(ids));

        let albums: Vec<_> = self
            .found_albums
            .iter()
            .take(ALBUM_PRELOAD_COUNT)
            .cloned()
            .collect();
        for hit in albums {
            self.preload_album(hit.release, hit.artist);
        }
        if let Some(artist) = self
            .found_artists
            .first()
            .filter(|artist| {
                self.found.is_empty() || artist.name.eq_ignore_ascii_case(&self.search_query)
            })
            .cloned()
        {
            self.preload_artist(artist.name, Some(artist.browse_id), Some(artist.thumbnail));
        } else if let Some(first) = self
            .found
            .first()
            .filter(|track| !track.artist.is_empty())
            .cloned()
        {
            let bid = (!first.artist_id.is_empty()).then(|| first.artist_id.clone());
            self.preload_artist(first.artist.clone(), bid, None);
        }
    }
    pub(crate) fn update_search(&mut self, immediate: bool, cx: &mut Context<Self>) {
        let query = self.search_input.value.trim();
        if query == self.search_query
            && !(immediate && (self.search_debounce.is_some() || self.search_failed))
        {
            return;
        }
        if self.page == Page::Search && query != self.search_query {
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        self.search_query = query.to_owned();
        self.request += 1;
        self.search_debounce = None;
        self.search_failed = false;
        self.search_selection = None;
        self.found.clear();
        self.found_artists.clear();
        self.found_albums.clear();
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
    pub(crate) fn record_search_entry(&mut self, entry: SearchHistoryEntry) {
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

    pub(crate) fn remove_search_history(&mut self, index: usize) {
        self.edit(move |library| {
            if index < library.search_history.len() {
                library.search_history.remove(index);
            }
            Ok(())
        });
        self.search_selection = None;
    }

    pub(crate) fn clear_search_history(&mut self) {
        self.edit(|library| {
            library.search_history.clear();
            Ok(())
        });
        self.search_selection = None;
        self.search_scroll.set_offset(point(px(0.), px(0.)));
    }

    pub(crate) fn search_suggestion(&self, index: usize) -> Option<SearchHistoryEntry> {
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

    pub(crate) fn open_search_suggestion(
        &mut self,
        index: usize,
        dropdown: bool,
        cx: &mut Context<Self>,
    ) {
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

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.value.trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.record_search_history(&query);
        self.navigate(Page::Search);
        self.update_search(true, cx);
    }
    pub(crate) fn play_search_track(&mut self, id: &str) {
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

    pub(crate) fn dropdown_result_counts(&self) -> (usize, usize, usize) {
        (
            self.found_artists.len().min(3),
            self.found_albums.len().min(3),
            self.found.len(),
        )
    }

    pub(crate) fn open_search_album(&mut self, hit: AlbumHit, cx: &mut Context<Self>) {
        let query = self.search_query.clone();
        self.record_search_history(&query);
        self.open_album(hit.release, hit.artist, cx);
    }

    fn open_search_result(&mut self, index: usize, cx: &mut Context<Self>) {
        let (artists, albums, _) = self.dropdown_result_counts();
        if index < artists {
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
        } else if index < artists + albums {
            self.open_search_album(self.found_albums[index - artists].clone(), cx);
        } else if let Some(track) = self.found.get(index - artists - albums).cloned() {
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
            Ok(SearchResults {
                tracks,
                artists,
                albums,
            }) => {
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
                if !albums.is_empty() {
                    let label = if albums.len() == 1 { "album" } else { "albums" };
                    self.notice
                        .push_str(&format!(" · {} {label}", albums.len()));
                }
                self.found = tracks;
                self.found_artists = artists;
                self.found_albums = albums;
                if self.editing_search || self.page == Page::Search {
                    self.warm_search_results();
                }
            }
            Err(error) => {
                self.search_failed = true;
                eprintln!("Search failed: {error}");
                self.notice = "Couldn’t load search results.".into();
                self.found.clear();
                self.found_artists.clear();
                self.found_albums.clear();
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
                "albums":self.found_albums.iter().map(|hit| json!({"title":hit.release.title,"artist":hit.artist,"id":hit.release.browse_id})).collect::<Vec<_>>(),
                "message":self.notice})
            );
        }
    }
    fn move_search_selection(&mut self, down: bool, window: &Window, cx: &Context<Self>) {
        let (artists, albums, songs) = self.dropdown_result_counts();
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
            artists + albums + songs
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
        let section_headers = if suggestions {
            0
        } else {
            usize::from(artists > 0)
                + usize::from(albums > 0 && index >= artists)
                + usize::from(artists + albums > 0 && index >= artists + albums)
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
    pub(crate) fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let ctrl =
            k.modifiers.control && !k.modifiers.shift && !k.modifiers.alt && !k.modifiers.platform;
        if e.is_held && matches!(k.key.as_str(), "escape" | "f11") {
            return;
        }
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
        if self.page == Page::Profile
            && !self.editing_search
            && self.dialog.is_none()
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
        if self.page == Page::Profile
            && self.listener_view.friends_selected()
            && !self.editing_search
            && self.dialog.is_none()
            && k.key == "v"
            && k.modifiers.control
            && !k.modifiers.shift
            && !k.modifiers.alt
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
            if k.key == "tab" || !self.dialog_keys.playlist_text_focused(window) {
                if self.dialog_keys.handle(k, window) {
                    cx.notify();
                }
                return;
            }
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
        } else if k.modifiers.control && (k.modifiers.alt || k.modifiers.platform) {
            return;
        } else if k.modifiers.control && k.modifiers.shift && k.key == "l" && !e.is_held {
            self.toggle_lyrics();
        } else if k.modifiers.control && k.modifiers.shift && k.key == "q" && !e.is_held {
            self.toggle_panel(Page::Queue);
        } else if ctrl && matches!(k.key.as_str(), "k" | "l" | "f") {
            self.open_search(window);
            self.search_input.select_all();
        } else if ctrl && matches!(k.key.as_str(), "," | "/") {
            self.navigate(Page::Settings);
            if k.key == "/" {
                self.select_settings_section(SettingsSection::Shortcuts);
            }
            self.focus.focus(window);
        } else if ctrl && k.key == "n" && !e.is_held {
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
        } else if ctrl && !e.is_held && matches!(k.key.as_str(), "left" | "right") {
            if k.key == "left" {
                self.previous();
            } else {
                self.next(false);
            }
        } else if ctrl && matches!(k.key.as_str(), "up" | "down" | "m") {
            if e.is_held && k.key == "m" {
                return;
            }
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
                let gpui_perf: serde_json::Map<String, serde_json::Value> =
                    gpui::gpui_perf_snapshot()
                        .into_iter()
                        .map(|(name, calls, ns)| (name.into(), json!({"calls": calls, "ns": ns})))
                        .collect();
                println!(
                    "{}",
                    json!({"event":"profile","scopes":profiling::snapshot(),
                    "gpui": gpui_perf,
                    "draw_intervals_us":profiling::take_draw_intervals(),
                    "page":self.page_title(self.page), "scroll":f32::from(self.scroll.offset().y),
                    "width":f32::from(window.viewport_size().width), "height":f32::from(window.viewport_size().height),
                    "scale":window.scale_factor(),"fullscreen":window.is_fullscreen(),"detail":detail,
                    "downloads":self.offline_tracks.len(),"pending":self.pending_downloads.len(),
                    "liked":self.library.data.liked.len(),"position":self.elapsed(),
                    "artwork":self.theater.artwork.is_some(),"lyric_line":self.theater.active,
                    "lyric_timing":self.theater.timing,"lyric_rows_cached":self.theater.shaped_lines.len(),
                    "track":self.state.track.as_ref().map(|track| &track.id),"status":self.state.status,
                    "queue":self.queue.len(),"upcoming":self.upcoming.len(),"playing":self.state.playing})
                );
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
                self.albums.insert(
                    0,
                    AlbumPageState {
                        title: "Benchmark album".into(),
                        artist: "Benchmark artist".into(),
                        tracks: self.library.data.liked.to_vec(),
                        ..Default::default()
                    },
                );
                self.artists.insert(
                    0,
                    ArtistPageState {
                        name: "Benchmark artist".into(),
                        tracks: self.found.clone(),
                        profile: Some(ArtistProfile {
                            name: "Benchmark artist".into(),
                            bio: "Benchmark biography".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                );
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
            #[cfg(feature = "profiling")]
            "bench-pipelines" => {
                let covers_t0 = Instant::now();
                let cover_ids = [
                    "hJQjWKq7vrc",
                    "kiUsJJboQNM",
                    "HYaNTTOn41w",
                    "eH7tI8RiF5s",
                    "LfgNorryffc",
                    "K8v_DaCcORQ",
                    "khnokW3Mw24",
                    "X2NmCohQcHw",
                    "Qzp6Xigrts0",
                    "2Hwp0tA7IAM",
                    "uSDWUx7S8dw",
                    "PvM79DJ2PmM",
                    "SoH0BWBmVZY",
                    "P0Nryn0YZ-A",
                ];
                let decoded_covers: Vec<_> = (0..3)
                    .flat_map(|_| {
                        cover_ids.iter().filter_map(|id| {
                            network::NetClient::shared()
                                .ok()?
                                .block_on_bench(artwork::Cover::load_image(id))
                        })
                    })
                    .collect();
                let cover_decode_ms = covers_t0.elapsed().as_secs_f64() * 1000.0;

                let blur_t0 = Instant::now();
                let mut blur_count = 0usize;
                for cover in decoded_covers.iter().take(14) {
                    for blur in [
                        lyrics::Blur::Gaussian,
                        lyrics::Blur::Directional,
                        lyrics::Blur::Liquid,
                        lyrics::Blur::Bloom,
                    ] {
                        if artwork::TheaterArtwork::new(cover, blur, 45, None).is_some() {
                            blur_count += 1;
                        }
                    }
                }
                let theater_blur_ms = blur_t0.elapsed().as_secs_f64() * 1000.0;

                let audio_t0 = Instant::now();
                let mut audio_samples = 0usize;
                if let Some(wav_path) = std::env::var_os("SONA_FIXTURE") {
                    for _ in 0..3 {
                        if let Ok((samples, _, _)) = engine::bench_audio_pipeline(
                            Path::new(&wav_path),
                            &self.library.data.playback.equalizer,
                        ) {
                            audio_samples += samples;
                        }
                    }
                }
                let audio_ms = audio_t0.elapsed().as_secs_f64() * 1000.0;

                let stats_t0 = Instant::now();
                let now = library::unix_time();
                let mut stats_acc = 0usize;
                for _ in 0..10 {
                    stats_acc += ui::bench_stats(&self.library.data, now);
                }
                let stats_ms = stats_t0.elapsed().as_secs_f64() * 1000.0;

                let mix_t0 = Instant::now();
                let day = mixes::current_day();
                let mut mix_acc = 0usize;
                for _ in 0..10 {
                    let m = mixes::recommend(
                        &self.library.data,
                        &self.starters,
                        &self.featured,
                        &self.mix_discovery,
                    );
                    let s = mixes::build_stations(
                        &self.library.data,
                        &self.starters,
                        &self.featured,
                        &self.mix_discovery,
                        day,
                    );
                    let q = mixes::build_endless_queue(
                        &self.session_taste,
                        &self.library.data,
                        &self.mix_discovery,
                        &self.playback_cycle,
                        &self.starters,
                        &self.featured,
                        &m,
                        &s,
                        self.state.track.as_ref(),
                        &self.queue,
                        30,
                    );
                    mix_acc += m[0].tracks.len() + s[1].len() + q.len();
                }
                let mixes_ms = mix_t0.elapsed().as_secs_f64() * 1000.0;

                let serde_t0 = Instant::now();
                let mut serde_bytes = 0usize;
                for _ in 0..5 {
                    let json_bytes = serde_json::to_vec(&self.library.data).unwrap_or_default();
                    serde_bytes += json_bytes.len();
                    let _: library::Library =
                        Track::with_shared_metadata(|| serde_json::from_slice(&json_bytes))
                            .unwrap_or_default();
                }
                let serde_ms = serde_t0.elapsed().as_secs_f64() * 1000.0;

                println!(
                    "{}",
                    json!({
                        "event": "bench-pipelines",
                        "covers": decoded_covers.len(),
                        "cover_decode_ms": cover_decode_ms,
                        "blurs": blur_count,
                        "theater_blur_ms": theater_blur_ms,
                        "audio_samples": audio_samples,
                        "audio_ms": audio_ms,
                        "stats_acc": stats_acc,
                        "stats_ms": stats_ms,
                        "mix_acc": mix_acc,
                        "mixes_ms": mixes_ms,
                        "serde_bytes": serde_bytes,
                        "serde_ms": serde_ms,
                    })
                );
                return;
            }
            "fixture" => self.play(
                TrackData {
                    id: "fixture".into(),
                    title: "Local audio control".into(),
                    thumbnail: if arg.is_empty() {
                        String::new()
                    } else {
                        arg.into()
                    },
                    ..Default::default()
                }
                .into(),
            ),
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
                        && let Some(profile) = self
                            .artists
                            .get(&id)
                            .and_then(|state| state.profile.as_ref())
                        && let Some(release) =
                            profile.albums.first().or(profile.singles.first()).cloned()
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
                let synced = self
                    .state
                    .track
                    .as_ref()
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
                    gpui::App::notify(cx, self.panes.transport_id());
                    if self.page == Page::Lyrics {
                        gpui::App::notify(cx, self.panes.lyrics_id());
                    } else if self.library.data.lyrics.mini {
                        gpui::App::notify(cx, self.panes.mini_lyrics_id());
                    }
                    return;
                }
            }
            "scroll" => {
                if let Ok(y) = arg.parse::<f32>()
                    && y.is_finite()
                {
                    self.scroll.set_offset(point(px(0.), gpui::px(-y.max(0.))));
                    gpui::App::notify(
                        cx,
                        if self.page == Page::Lyrics {
                            self.panes.lyrics_id()
                        } else {
                            self.panes.main_id()
                        },
                    );
                    if self.page == Page::Home {
                        gpui::App::notify(cx, self.panes.home_backdrop_id());
                    }
                    return;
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

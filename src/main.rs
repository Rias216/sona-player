#![windows_subsystem = "windows"]
mod art;
mod audio;
mod catalog;
mod downloads;
mod engine;
mod library;
mod mp4;
mod net;
mod player;
mod stream;
mod view;

use anyhow::{Context as _, Result};
use catalog::{AlbumDetails, ArtistProfile, ArtistRelease, Catalog, Track};
use gpui::{prelude::*, *};
use library::{Collection, FollowedArtist, Library, ResumePoint};
use player::{Event, Message, State};
use serde_json::json;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    io::BufRead,
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    thread,
    time::{Duration, Instant},
};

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
    Mixes,
    Mix(usize),
    Station(usize),
    Downloads,
}

fn key_hash(value: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in value.trim().to_ascii_lowercase().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn artist_matches(track_artist: &str, target: &str) -> bool {
    let a = track_artist.trim().to_ascii_lowercase();
    let b = target.trim().to_ascii_lowercase();
    !a.is_empty() && !b.is_empty() && (a == b || a.contains(&b) || b.contains(&a))
}

#[derive(Clone, Default)]
struct ArtistPageState {
    name: String,
    browse_id: Option<String>,
    fallback_avatar: String,
    loading: bool,
    error: Option<String>,
    profile: Option<ArtistProfile>,
    tracks: Vec<Track>,
    plays: Vec<String>,
    show_all_popular: bool,
    discography_tab: usize,
}

#[derive(Clone, Default)]
struct AlbumPageState {
    browse_id: String,
    title: String,
    artist: String,
    subtitle: String,
    cover: String,
    loading: bool,
    error: Option<String>,
    tracks: Vec<Track>,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drag {
    Seek,
    Volume,
}

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(160);
const SEARCH_PRELOAD_COUNT: usize = 2;
const UI_SCALE: f32 = 0.84;

#[derive(Clone)]
enum Dialog {
    Track(Track, usize),
    AddTo(Track),
    Name {
        rename: Option<u64>,
        add: Option<Track>,
    },
    Delete(u64),
    Notifications,
    Settings,
}

#[derive(Default)]
struct Input {
    value: String,
    selected: bool,
    cursor: usize,
}
impl Input {
    fn set(&mut self, value: String, selected: bool) {
        self.cursor = value.len();
        self.value = value;
        self.selected = selected;
    }
    fn key(&mut self, key: &Keystroke, cx: &App) {
        let previous = |s: &str, i| s[..i].char_indices().next_back().map_or(0, |(p, _)| p);
        let next = |s: &str, i| s[i..].char_indices().nth(1).map_or(s.len(), |(p, _)| i + p);
        let insert = if key.modifiers.control {
            match key.key.as_str() {
                "a" => {
                    self.selected = true;
                    return;
                }
                "c" if self.selected => {
                    return;
                }
                "v" => cx.read_from_clipboard().and_then(|i| i.text()),
                _ => None,
            }
        } else {
            match key.key.as_str() {
                "left" => {
                    self.cursor = if self.selected {
                        0
                    } else {
                        previous(&self.value, self.cursor)
                    };
                    self.selected = false;
                    return;
                }
                "right" => {
                    self.cursor = if self.selected {
                        self.value.len()
                    } else {
                        next(&self.value, self.cursor)
                    };
                    self.selected = false;
                    return;
                }
                "home" | "end" => {
                    self.cursor = if key.key == "home" {
                        0
                    } else {
                        self.value.len()
                    };
                    self.selected = false;
                    return;
                }
                "backspace" | "delete" => {
                    if self.selected {
                        self.set(String::new(), false);
                    } else if key.key == "backspace" {
                        let p = previous(&self.value, self.cursor);
                        self.value.drain(p..self.cursor);
                        self.cursor = p;
                    } else {
                        let p = next(&self.value, self.cursor);
                        self.value.drain(self.cursor..p);
                    }
                    return;
                }
                "space" => Some(" ".into()),
                _ => key.key_char.clone(),
            }
        };
        if let Some(s) = insert {
            if self.selected {
                self.set(String::new(), false);
            }
            let text: String = s.chars().filter(|c| !c.is_control()).take(2048).collect();
            self.value.insert_str(self.cursor, &text);
            self.cursor += text.len();
        }
    }
}

struct Desk {
    focus: FocusHandle,
    page: Page,
    history: Vec<Page>,
    forward: Vec<Page>,
    search_input: Input,
    name_input: Input,
    editing_search: bool,
    dialog: Option<Dialog>,
    featured: Vec<Track>,
    starters: Vec<Track>,
    mixes: [Vec<Track>; 3],
    stations: [Vec<Track>; 3],
    downloads: downloads::Downloads,
    offline_tracks: Vec<Track>,
    pending_downloads: Vec<Track>,
    notifications: VecDeque<String>,
    notifications_unread: bool,
    last_listened: Option<String>,
    found: Vec<Track>,
    library: Collection,
    artists: HashMap<u64, ArtistPageState>,
    albums: HashMap<u64, AlbumPageState>,
    catalog: Catalog,
    events_tx: async_channel::Sender<Event>,
    preload_tx: async_channel::Sender<PreloadJob>,
    queue: Vec<Track>,
    upcoming: Vec<Track>,
    played: Vec<Track>,
    context: Page,
    shuffle: bool,
    repeat_one: bool,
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
    request: u64,
    notice: String,
    feedback: String,
    player: Sender<Message>,
    state: State,
    updated: Instant,
    tick: Option<Task<()>>,
    covers: art::Covers,
    scroll: ScrollHandle,
    seek_bar: Cell<Option<Bounds<Pixels>>>,
    vol_bar: Cell<Option<Bounds<Pixels>>>,
    drag: Option<Drag>,
    drag_seek: Option<f64>,
    last_preload: Option<String>,
    last_warm: Option<String>,
    hover_warm: Option<(String, Task<()>)>,
    benchmark: bool,
}

fn timestamp(v: f64) -> String {
    let s = v.max(0.) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

impl Desk {
    fn download(&mut self, track: Track) {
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
        } else {
            self.add_notification("Could not start the download".into());
        }
    }

    fn download_finished(&mut self, track: Track, result: Result<()>) {
        self.pending_downloads
            .retain(|pending| pending.id != track.id);
        let message = match result {
            Ok(()) => {
                self.offline_tracks = self.downloads.tracks();
                format!("Downloaded {}", track.title)
            }
            Err(error) => format!("Could not download {}: {error}", track.title),
        };
        self.add_notification(message);
    }

    fn remove_download(&mut self, track: &Track) {
        match self.downloads.remove(&track.id) {
            Ok(()) => {
                self.offline_tracks = self.downloads.tracks();
                self.upcoming
                    .retain(|next| next.id != track.id || self.context != Page::Downloads);
                self.sync_preload();
            }
            Err(error) => {
                self.add_notification(format!("Could not remove {}: {error}", track.title))
            }
        }
        self.dialog = None;
    }

    fn add_notification(&mut self, message: String) {
        if self.notifications.front() != Some(&message) {
            self.notifications.push_front(message);
            self.notifications.truncate(12);
        }
        self.notifications_unread = true;
    }

    fn resume_home(&mut self) {
        if self.state.track.is_some() {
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
            .library
            .data
            .recent
            .first()
            .is_some_and(|old| old.id == track.id)
        {
            return;
        }
        self.edit(move |library| {
            library.recent.retain(|old| old.id != track.id);
            library.recent.insert(0, track);
            library.recent.truncate(100);
            Ok(())
        });
    }

    fn search_for(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Page::Search);
        self.open_search(window);
        self.search_input.set(query, false);
        self.update_search(true, cx);
        self.close_search();
    }

    fn open_search(&mut self, window: &mut Window) {
        self.focus.focus(window);
        self.dialog = None;
        if !self.editing_search {
            self.editing_search = true;
            if !self.search_pending && !self.found.is_empty() {
                self.warm_search_results();
            }
        }
    }
    fn close_search(&mut self) {
        if self.editing_search && self.page != Page::Search {
            let _ = self.player.send(Message::WarmSearch(Vec::new()));
        }
        self.editing_search = false;
        self.search_input.selected = false;
        self.search_selection = None;
    }
    fn navigate(&mut self, page: Page) {
        self.close_search();
        if self.page != page {
            self.history.push(self.page);
            self.forward.clear();
            self.enter_page(page);
        }
        self.dialog = None;
        self.feedback.clear();
    }
    fn travel(&mut self, back: bool) {
        let (from, to) = if back {
            (&mut self.history, &mut self.forward)
        } else {
            (&mut self.forward, &mut self.history)
        };
        if let Some(page) = from.pop() {
            to.push(self.page);
            self.close_search();
            self.enter_page(page);
            self.dialog = None;
            self.feedback.clear();
        }
    }
    fn enter_page(&mut self, page: Page) {
        if self.page == Page::Search {
            let _ = self.player.send(Message::WarmSearch(Vec::new()));
        }
        self.hover_warm = None;
        self.page = page;
        self.scroll.set_offset(point(px(0.), px(0.)));
        match page {
            Page::Downloads => self.offline_tracks = self.downloads.tracks(),
            Page::Liked | Page::Playlist(_) | Page::Album(_) => self.warm_index(0),
            Page::Artist(key) => {
                self.warm_index(0);
                let albums = self.artists.get(&key).and_then(|a| {
                    a.profile
                        .as_ref()
                        .map(|p| (a.name.clone(), p.albums.clone()))
                });
                if let Some((artist_name, albums)) = albums {
                    for release in albums.into_iter().take(4) {
                        self.preload_album(release, artist_name.clone());
                    }
                }
            }
            Page::Artists => self.preload_library_artists(),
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
            if entry.tracks.is_empty() {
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
                    if artist_matches(&track.artist, &entry.name) && seen.insert(track.id.clone()) {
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
    fn open_album(&mut self, release: ArtistRelease, artist_name: String, cx: &mut Context<Self>) {
        if let Some(key) = self.prepare_album(release, artist_name, true) {
            self.navigate(Page::Album(key));
            cx.notify();
        }
    }
    fn preload_library_artists(&mut self) {
        let mut seen = HashSet::new();
        let mut queue: Vec<(String, Option<String>, Option<String>)> = Vec::new();
        for followed in &self.library.data.followed_artists {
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
            let norm = track.artist.trim().to_ascii_lowercase();
            if !norm.is_empty() && seen.insert(norm) {
                queue.push((
                    track.artist.clone(),
                    (!track.artist_id.is_empty()).then(|| track.artist_id.clone()),
                    None,
                ));
            }
            if queue.len() >= 10 {
                break;
            }
        }
        for (name, bid, avatar) in queue {
            self.preload_artist(name, bid, avatar);
        }
    }
    fn apply_artist_profile(
        &mut self,
        key: u64,
        result: Result<ArtistProfile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.artists.get_mut(&key) else {
            return;
        };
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
                let banner = profile.banner.clone();
                let avatar = profile.avatar.clone();
                let top_album_covers: Vec<String> = profile
                    .albums
                    .iter()
                    .take(6)
                    .map(|a| a.thumbnail.clone())
                    .collect();
                let top_track_thumbs: Vec<Track> = profile
                    .top_tracks
                    .iter()
                    .take(5)
                    .map(|t| t.track.clone())
                    .collect();
                let preload_albums: Vec<ArtistRelease> = if self.page == Page::Artist(key) {
                    profile.albums.iter().take(4).cloned().collect()
                } else {
                    profile.albums.iter().take(2).cloned().collect()
                };
                entry.profile = Some(profile);
                entry.error = None;

                // Warm banner, avatar, top track & album cover images immediately into asset cache.
                self.covers.preload_url(&banner, Some(window), cx);
                self.covers.preload_url(&avatar, Some(window), cx);
                for url in top_album_covers {
                    self.covers.preload_url(&url, Some(window), cx);
                }
                for track in top_track_thumbs {
                    self.covers.preload_track(&track, Some(window), cx);
                }
                for release in preload_albums {
                    self.preload_album(release, artist_name.clone());
                }
                if self.page == Page::Artist(key) {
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.albums.get_mut(&key) else {
            return;
        };
        entry.loading = false;
        match result {
            Ok(details) => {
                if !details.title.is_empty() {
                    entry.title = details.title;
                }
                if !details.artist.is_empty() {
                    entry.artist = details.artist;
                }
                if !details.subtitle.is_empty() {
                    entry.subtitle = details.subtitle;
                }
                if !details.cover.is_empty() {
                    entry.cover = details.cover;
                }
                let cover = entry.cover.clone();
                entry.tracks = details.tracks;
                entry.error = None;
                self.covers.preload_url(&cover, Some(window), cx);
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
        self.shuffle = true;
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
            Page::Mix(index) => self.mixes.get(index).map(Vec::as_slice).unwrap_or_default(),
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
    fn sync_preload_for(&mut self, current: Option<&Track>) {
        let next = if self.repeat_one {
            current.cloned()
        } else {
            self.queue.first().or(self.upcoming.first()).cloned()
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
    fn play(&mut self, t: Track) {
        self.play_at(t, 0.);
    }

    fn play_at(&mut self, t: Track, position: f64) {
        if let Some(old) = self.state.track.clone().filter(|old| old.id != t.id) {
            self.played.push(old);
            if self.played.len() > 100 {
                self.played.remove(0);
            }
        }
        self.close_search();
        self.last_warm = Some(t.id.clone());
        let message = if position > 0. {
            Message::Resume(t.clone(), position)
        } else {
            Message::Play(t.clone())
        };
        let _ = self.player.send(message);
        self.sync_preload_for(Some(&t));
    }
    fn play_from(&mut self, page: Page, i: usize) {
        self.play_from_at(page, i, 0.);
    }

    fn play_from_at(&mut self, page: Page, i: usize, position: f64) {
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
            self.context = page;
            self.upcoming = self.list(page)[i + 1..].to_vec();
            if self.shuffle {
                fastrand::shuffle(&mut self.upcoming);
            }
        }
        self.play_at(t, position);
    }
    fn play_index(&mut self, i: usize) {
        self.play_from(self.page, i);
    }
    fn next(&mut self, ended: bool) {
        if ended && self.repeat_one {
            if let Some(t) = self.state.track.clone() {
                self.play(t);
            }
        } else if !self.queue.is_empty() {
            let t = self.queue.remove(0);
            self.play(t);
        } else if !self.upcoming.is_empty() {
            let t = self.upcoming.remove(0);
            self.play(t);
        } else if matches!(self.context, Page::Station(_)) {
            self.play_from(self.context, 0);
        }
    }
    fn previous(&mut self) {
        if self.elapsed() > 3. || self.played.is_empty() {
            let _ = self.player.send(Message::SeekTo(0.));
        } else if let Some(t) = self.played.pop() {
            if let Some(current) = self.state.track.clone() {
                self.queue.insert(0, current);
            }
            let _ = self.player.send(Message::Play(t.clone()));
            self.sync_preload_for(Some(&t));
        }
    }
    fn toggle(&mut self) {
        if self.state.track.is_some() {
            let _ = self.player.send(Message::Toggle);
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
    fn change_volume(&mut self, v: f64) {
        self.volume = v.clamp(0., 1.);
        if self.volume > 0. {
            self.audible_volume = self.volume;
        }
        let _ = self.player.send(Message::Volume(self.volume));
    }
    fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        if self.shuffle {
            fastrand::shuffle(&mut self.upcoming);
        } else {
            let order: Vec<_> = self
                .list(self.context)
                .iter()
                .map(|t| t.id.clone())
                .collect();
            self.upcoming.sort_by_key(|t| {
                order
                    .iter()
                    .position(|id| id == &t.id)
                    .unwrap_or(usize::MAX)
            });
        }
        self.sync_preload();
    }
    fn edit<T>(&mut self, f: impl FnOnce(&mut Library) -> Result<T>) -> Option<T> {
        match self.library.edit(f) {
            Ok(v) => {
                self.feedback.clear();
                Some(v)
            }
            Err(e) => {
                self.feedback = e.to_string();
                None
            }
        }
    }
    fn like(&mut self, t: Track) {
        self.edit(move |lib| {
            if let Some(i) = lib.liked.iter().position(|s| s.id == t.id) {
                lib.liked.remove(i);
            } else {
                lib.liked.insert(0, t);
            }
            Ok(())
        });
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
    fn name_dialog(&mut self, rename: Option<u64>, add: Option<Track>) {
        let name = rename
            .and_then(|id| self.library.data.playlists.iter().find(|p| p.id == id))
            .map(|p| p.name.clone())
            .unwrap_or_default();
        self.name_input.set(name, true);
        self.feedback.clear();
        self.dialog = Some(Dialog::Name { rename, add });
    }
    fn commit_name(&mut self) {
        let Some(Dialog::Name { rename, add }) = self.dialog.clone() else {
            return;
        };
        let name = self.name_input.value.trim().to_owned();
        if name.is_empty() {
            self.feedback = "Enter a playlist name".into();
            return;
        }
        let id = self.edit(move |lib| {
            if let Some(id) = rename {
                lib.playlist_mut(id)?.name = name;
                Ok(id)
            } else {
                lib.create(name, add)
            }
        });
        if let Some(id) = id {
            self.navigate(Page::Playlist(id));
        }
    }
    fn add_to(&mut self, id: u64, t: Track) {
        if self
            .edit(|lib| {
                let p = lib.playlist_mut(id)?;
                if !p.tracks.iter().any(|a| a.id == t.id) {
                    p.tracks.push(t);
                }
                Ok(())
            })
            .is_some()
        {
            self.dialog = None;
        }
    }
    fn remove_row(&mut self, i: usize) {
        match self.page {
            Page::Playlist(id) => {
                if let Some(t) = self.track_at(self.page, i).cloned() {
                    self.edit(|lib| {
                        lib.playlist_mut(id)?.tracks.retain(|x| x.id != t.id);
                        Ok(())
                    });
                }
            }
            Page::Queue if i < self.queue.len() => {
                self.queue.remove(i);
                self.sync_preload();
            }
            Page::Queue if i < self.size_of(Page::Queue) => {
                self.upcoming.remove(i - self.queue.len());
                self.sync_preload();
            }
            _ => {}
        }
        self.dialog = None;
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
        self.hover_warm = None;
        let _ = self.player.send(Message::WarmSearch(Vec::new()));

        self.search_pending = !self.search_query.is_empty();
        if !immediate || !self.search_pending {
            let _ = self.search.force_send(None);
        }
        if !self.search_pending {
            self.found.clear();
            self.notice.clear();
            self.search_scroll.set_offset(point(px(0.), px(0.)));
            if self.page == Page::Search {
                self.scroll.set_offset(point(px(0.), px(0.)));
            }
        } else if immediate {
            self.dispatch_search();
        } else {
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
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.search_input.value.trim().is_empty() {
            return;
        }
        self.navigate(Page::Search);
        self.update_search(true, cx);
    }
    fn apply_search_results(&mut self, result: Result<Vec<Track>>) {
        self.search_pending = false;
        self.search_selection = None;
        self.search_scroll.set_offset(point(px(0.), px(0.)));
        self.hover_warm = None;
        match result {
            Ok(tracks) => {
                self.notice = format!("{} songs", tracks.len());
                self.found = tracks;
                if self.editing_search || self.page == Page::Search {
                    self.warm_search_results();
                }
                if let Some(first) = self.found.first().cloned()
                    && !first.artist.is_empty()
                {
                    let bid = (!first.artist_id.is_empty()).then(|| first.artist_id);
                    self.preload_artist(first.artist, bid, None);
                }
            }
            Err(error) => {
                self.search_failed = true;
                self.notice = format!("Search failed · {error}");
                self.found.clear();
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
                "message":self.notice})
            );
        }
    }
    fn move_search_selection(&mut self, down: bool) {
        if self.found.is_empty() || self.search_pending {
            return;
        }
        let last = self.found.len() - 1;
        let index = match (self.search_selection, down) {
            (None, true) => 0,
            (None, false) => last,
            (Some(index), true) => (index + 1).min(last),
            (Some(index), false) => index.saturating_sub(1),
        };
        self.search_selection = Some(index);
        self.search_scroll.scroll_to_item(index);
    }
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.key == "escape" {
            self.dialog = None;
            self.close_search();
            self.drag = None;
            self.drag_seek = None;
            self.feedback.clear();
        } else if matches!(self.dialog, Some(Dialog::Name { .. })) {
            if k.key == "enter" {
                self.commit_name();
            } else {
                self.name_input.key(k, cx);
            }
        } else if self.dialog.is_some() {
            return;
        } else if k.modifiers.control && matches!(k.key.as_str(), "k" | "l" | "f") {
            self.open_search(window);
            self.search_input.selected = true;
        } else if k.modifiers.control && k.key == "n" {
            self.name_dialog(None, None);
        } else if k.modifiers.alt && matches!(k.key.as_str(), "left" | "right") {
            self.travel(k.key == "left");
        } else if self.editing_search {
            match k.key.as_str() {
                "enter" => {
                    if let Some(index) = self.search_selection {
                        self.play_from(Page::Search, index);
                    } else {
                        self.submit(cx);
                    }
                }
                "up" | "down" => self.move_search_selection(k.key == "down"),
                _ => {
                    self.search_input.key(k, cx);
                    self.update_search(k.modifiers.control && k.key == "v", cx);
                }
            }
        } else if k.key == "space" {
            self.toggle();
        } else if k.key == "left" || k.key == "right" {
            let _ = self
                .player
                .send(Message::Seek(if k.key == "left" { -10. } else { 10. }));
        } else {
            return;
        }
        cx.notify();
    }
    fn bench(&mut self, line: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        match cmd {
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
            "fixture" => self.play(Track {
                id: "fixture".into(),
                title: "Local audio control".into(),
                ..Default::default()
            }),
            "toggle" => self.toggle(),
            "sample" => {
                let _ = self.player.send(Message::Sample);
            }
            "seek" => {
                if let Ok(v) = arg.parse() {
                    let _ = self.player.send(Message::Seek(v));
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

fn daily_mixes(library: &Library, starters: &[Track], featured: &[Track]) -> [Vec<Track>; 3] {
    let mut mixes: [Vec<Track>; 3] = Default::default();
    let mut seen = std::collections::HashSet::new();
    let tracks = library
        .recent
        .iter()
        .take(18)
        .chain(library.liked.iter().take(12))
        .chain(starters)
        .chain(featured)
        .filter(|track| seen.insert(track.id.as_str()));
    for (index, track) in tracks.enumerate() {
        mixes[index % 3].push(track.clone());
    }
    mixes
}

fn your_station(library: &Library, starters: &[Track], featured: &[Track]) -> Vec<Track> {
    let mut seen = std::collections::HashSet::new();
    library
        .recent
        .iter()
        .chain(&library.liked)
        .chain(featured)
        .chain(starters)
        .filter(|track| seen.insert(track.id.as_str()))
        .cloned()
        .collect()
}

fn discovery_station(library: &Library, starters: &[Track], featured: &[Track]) -> Vec<Track> {
    let known: std::collections::HashSet<_> = library
        .recent
        .iter()
        .chain(&library.liked)
        .map(|track| track.id.as_str())
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut tracks: Vec<Track> = starters
        .iter()
        .chain(featured)
        .filter(|track| !known.contains(track.id.as_str()) && seen.insert(track.id.as_str()))
        .cloned()
        .collect();
    tracks.extend(
        starters
            .iter()
            .chain(featured)
            .filter(|track| seen.insert(track.id.as_str()))
            .cloned(),
    );
    tracks
}

fn main() -> Result<()> {
    let benchmark = std::env::args().any(|s| s == "--benchmark");
    let data = if benchmark {
        PathBuf::from(std::env::var_os("SONA_BENCH_DIR").context("Set SONA_BENCH_DIR")?)
    } else {
        let local =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is missing")?);
        let sona = local.join("Sona");
        let legacy = local.join("MusicDesk");
        if !sona.join("library.json").exists() && legacy.join("library.json").exists() {
            let _ = std::fs::create_dir_all(&sona);
            let _ = std::fs::copy(legacy.join("library.json"), sona.join("library.json"));
        }
        sona
    };
    std::fs::create_dir_all(&data)?;
    let library = Collection::open(data.join("library.json"))?;
    let featured: Vec<Track> =
        serde_json::from_slice(include_bytes!("../assets/night-drive.json"))?;
    let starters: Vec<Track> =
        serde_json::from_slice(include_bytes!("../assets/home-tracks.json"))?;
    let mixes = daily_mixes(&library.data, &starters, &featured);
    let stations = [
        featured.clone(),
        your_station(&library.data, &starters, &featured),
        discovery_station(&library.data, &starters, &featured),
    ];
    let downloads = downloads::Downloads::new(&data);
    let offline_tracks = downloads.tracks();
    let (ui, events) = async_channel::unbounded();
    let fixture = if benchmark {
        std::env::var_os("SONA_FIXTURE").and_then(|p| url::Url::from_file_path(Path::new(&p)).ok())
    } else {
        None
    };
    let net = net::NetClient::new(stream::USER_AGENT)?;
    let (player, worker) = player::start(
        ui.clone(),
        benchmark,
        fixture,
        net.clone(),
        Some(data.clone()),
    );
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
    Application::new().run(move |cx: &mut App| {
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
            let desk = app.new(|cx| {
                window.set_rem_size(px(16. * UI_SCALE));
                let focus = cx.focus_handle();
                focus.focus(window);
                cx.spawn_in(window, async move |view, cx| {
                    while let Ok(event) = events.recv().await {
                        if view
                            .update_in(cx, |desk: &mut Desk, window, cx| {
                                match event {
                                    Event::Player(state) => {
                                        let paused = desk.state.playing && state.status == "Paused";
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
                                        desk.updated = Instant::now();
                                        if paused {
                                            desk.remember_position();
                                        }
                                    }
                                    Event::Ended => desk.next(true),
                                    Event::Search(id, result) if id == desk.request => {
                                        desk.apply_search_results(result)
                                    }
                                    Event::Artist(key, result) => {
                                        desk.apply_artist_profile(key, result, window, cx)
                                    }
                                    Event::Album(key, result) => {
                                        desk.apply_album_details(key, result, window, cx)
                                    }
                                    Event::Download(track, result) => {
                                        desk.download_finished(track, result)
                                    }
                                    Event::PlaybackFailed(message) => {
                                        desk.add_notification(message)
                                    }
                                    Event::Bench(line) => desk.bench(&line, window, cx),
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
                let mut desk = Desk {
                    focus,
                    page: Page::Home,
                    history: vec![],
                    forward: vec![],
                    search_input: Input::default(),
                    name_input: Input::default(),
                    editing_search: false,
                    dialog: None,
                    featured,
                    starters,
                    mixes,
                    stations,
                    downloads,
                    offline_tracks,
                    pending_downloads: vec![],
                    notifications: VecDeque::new(),
                    notifications_unread: false,
                    last_listened: None,
                    found: vec![],
                    library,
                    artists: HashMap::new(),
                    albums: HashMap::new(),
                    catalog: app_catalog.clone(),
                    events_tx: ui_events_tx.clone(),
                    preload_tx: preload_tx.clone(),
                    queue: vec![],
                    upcoming: vec![],
                    played: vec![],
                    context: Page::Home,
                    shuffle: false,
                    repeat_one: false,
                    volume: 1.,
                    audible_volume: 1.,
                    search,
                    search_query: String::new(),
                    search_debounce: None,
                    search_pending: false,
                    search_failed: false,
                    search_selection: None,
                    search_scroll: ScrollHandle::new(),
                    search_bounds: Cell::new(None),
                    request: 0,
                    notice: String::new(),
                    feedback: String::new(),
                    player,
                    state: State::default(),
                    updated: Instant::now(),
                    tick: None,
                    covers: Default::default(),
                    scroll: ScrollHandle::new(),
                    seek_bar: Cell::new(None),
                    vol_bar: Cell::new(None),
                    drag: None,
                    drag_seek: None,
                    last_preload: None,
                    last_warm: None,
                    hover_warm: None,
                    benchmark,
                };
                desk.preload_library_artists();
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
    Ok(())
}

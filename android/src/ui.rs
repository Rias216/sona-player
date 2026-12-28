#[path = "../../src/ui/fonts.rs"]
#[rustfmt::skip]
#[allow(dead_code)]
mod fonts;
#[path = "../../src/ui/icons.rs"]
#[rustfmt::skip]
mod icons;
mod appearance;
mod device;
mod discovery;
mod input;
mod library;
mod lyrics;
#[path = "../../src/ui/palette.rs"]
#[allow(dead_code)]
mod palette;
mod profile;
mod raster;
mod settings;
mod social;

use crate::{
    catalog::{
        AlbumDetails, ArtistProfile, Catalog, SearchRequest, SearchResults, SearchSection, Track,
    },
    downloads::Downloads,
    library::{PlaybackPreferences, ThemePreset},
    media::{self, Snapshot},
    network::NetClient,
    playlist_import::{self, PlaylistLink},
};
use device::PlaybackTarget;
use gpui::{prelude::*, *};
use input::{Changed, Input, Submit};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod motion;
mod theme;
use motion::{NavDirection, NavigationMotion, SharedScrub, SmoothScroll, ThemeMotion};
use theme::{CustomTheme, Theme, palette};

const PAGE_GUTTER: f32 = 18.;
const TRACK_ROW_HEIGHT: f32 = 62.;
const QUEUE_GRIP_WIDTH: f32 = 44.;

pub(crate) struct Assets;

fn embedded_cover(path: &str) -> Option<&'static [u8]> {
    macro_rules! covers {
        ($($name:literal),+ $(,)?) => {
            match path {
                $(concat!("covers/", $name, ".jpg") => {
                    Some(include_bytes!(concat!("../../assets/covers/", $name, ".jpg")))
                })+
                "covers/hJQjWKq7vrc.jpg" => Some(include_bytes!("../../assets/home/icedancer.jpg")),
                "covers/kiUsJJboQNM.jpg" => Some(include_bytes!("../../assets/home/cold-visions.jpg")),
                "covers/HYaNTTOn41w.jpg" => Some(include_bytes!("../../assets/home/talk-nice.jpg")),
                "covers/eH7tI8RiF5s.jpg" => Some(include_bytes!("../../assets/home/rumer.jpg")),
                "covers/dX3k_QDnzHE.jpg" => Some(include_bytes!("../../assets/covers/K8v_DaCcORQ.jpg")),
                "profile-banner.jpg" => Some(include_bytes!("../../assets/profile-banner.jpg")),
                "sona-wave.jpg" => Some(include_bytes!("../../assets/home/wave.jpg")),
                "sona-logo.svg" => Some(include_bytes!("../../assets/logo.svg")),
                _ => None,
            }
        };
    }
    covers!(
        "X2NmCohQcHw",
        "uSDWUx7S8dw",
        "SoH0BWBmVZY",
        "Qzp6Xigrts0",
        "PvM79DJ2PmM",
        "P0Nryn0YZ-A",
        "LfgNorryffc",
        "khnokW3Mw24",
        "K8v_DaCcORQ",
        "2Hwp0tA7IAM",
    )
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(icons::svg_bytes(path)
            .or_else(|| embedded_cover(path))
            .map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CoverImage {
    Thumbnail(u32),
    Player(u32),
    VideoStill(u32),
    Blurred,
    Aurora,
    AuroraScrim { background: u32, top: u32 },
}

struct CoverAsset;

static COVER_REQUESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
static COVER_DECODES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

impl Asset for CoverAsset {
    type Source = (SharedString, CoverImage);
    type Output = Option<Arc<RenderImage>>;

    fn load(
        (source, style): Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let bytes = match embedded_cover(&source) {
                Some(embedded) => Cow::Borrowed(embedded),
                None => {
                    let _permit = COVER_REQUESTS.acquire().await.ok()?;
                    Cow::Owned(NetClient::shared().ok()?.get_cover(&source).await.ok()?)
                }
            };
            let _permit = COVER_DECODES.acquire().await.ok()?;
            let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(4096);
            limits.max_image_height = Some(4096);
            reader.limits(limits);
            let image = reader.decode().ok()?;
            let mut pixels = match style {
                CoverImage::Player(side) => {
                    if image.width().max(image.height()) <= side {
                        image.into_rgba8()
                    } else {
                        image
                            .resize(side, side, image::imageops::FilterType::Lanczos3)
                            .into_rgba8()
                    }
                }
                CoverImage::VideoStill(_) if image.width() < 480 => return None,
                CoverImage::Thumbnail(side) | CoverImage::VideoStill(side) => {
                    if image.width().max(image.height()) <= side {
                        image.into_rgba8()
                    } else {
                        image.thumbnail(side, side).into_rgba8()
                    }
                }
                CoverImage::Blurred => image.thumbnail(64, 64).blur(7.5).into_rgba8(),
                CoverImage::Aurora => lyrics::aurora(&image),
                CoverImage::AuroraScrim { background, top } => {
                    lyrics::aurora_with_scrim(&image, background, top)
                }
            };
            for px in pixels.as_mut().chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Home,
    Search,
    Library,
    Profile,
}

impl Tab {
    const fn index(self) -> i8 {
        match self {
            Self::Home => 0,
            Self::Search => 1,
            Self::Library => 2,
            Self::Profile => 3,
        }
    }
}

fn scroll_element_id(tab: Tab, page: Option<Page>) -> (&'static str, u64) {
    match page {
        Some(Page::Settings) => ("scroll-page-settings", 0),
        Some(Page::Audio) => ("scroll-page-audio", 0),
        Some(Page::TheaterSettings) => ("scroll-page-theater-settings", 0),
        Some(Page::Room) => ("scroll-page-room", 0),
        Some(Page::Notifications) => ("scroll-page-notifications", 0),
        Some(Page::ShareSong) => ("scroll-page-share-song", 0),
        Some(Page::ReceivedSong) => ("scroll-page-received-song", 0),
        Some(Page::SendTheme) => ("scroll-page-send-theme", 0),
        Some(Page::LibraryAlbums) => ("scroll-library-albums", 0),
        Some(Page::LibraryArtists) => ("scroll-library-artists", 0),
        Some(Page::ImportLink) => ("scroll-import-link", 0),
        Some(Page::ImportReview) => ("scroll-import-review", 0),
        Some(Page::ClearQueue) => ("scroll-clear-queue", 0),
        Some(Page::Appearance) => ("scroll-page-appearance", 0),
        Some(Page::ThemeColor(role)) => ("scroll-theme-color", role as u64),
        Some(Page::SaveTheme) => ("scroll-theme-save", 0),
        Some(Page::ThemeOptions(index)) => ("scroll-theme-options", index as u64),
        Some(Page::ProfileEdit) => ("scroll-page-profile-edit", 0),
        Some(Page::ProfileLayout) => ("scroll-page-profile-layout", 0),
        Some(Page::DeviceSync) => ("scroll-page-device-sync", 0),
        Some(Page::UnlinkDevice(peer)) => ("scroll-unlink-device", peer),
        Some(Page::Friends) => ("scroll-page-friends", 0),
        Some(Page::Liked) => ("scroll-page-liked", 0),
        Some(Page::Downloads) => ("scroll-page-downloads", 0),
        Some(Page::History) => ("scroll-page-history", 0),
        Some(Page::Playlist(i)) => ("scroll-page-playlist", i),
        Some(Page::PlaylistPick) => ("scroll-page-playlist-pick", 0),
        Some(Page::PlaylistEdit(i)) => ("scroll-page-playlist-edit", i.unwrap_or(0)),
        Some(Page::PlaylistDelete(i)) => ("scroll-page-playlist-delete", i),
        Some(Page::Artist) => ("scroll-page-artist", 0),
        Some(Page::Album) => ("scroll-page-album", 0),
        Some(Page::NowPlaying) => ("scroll-page-now-playing", 0),
        Some(Page::Queue) => ("scroll-page-queue", 0),
        Some(Page::Lyrics) => ("scroll-page-lyrics", 0),
        Some(Page::DailyMixes) => ("scroll-page-daily-mixes", 0),
        Some(Page::MixesRadio) => ("scroll-page-mixes-radio", 0),
        Some(Page::Mix(i)) => ("scroll-page-mix", i as u64),
        Some(Page::TransitionMix) => ("scroll-page-transitions", 0),
        Some(Page::Stations) => ("scroll-page-stations", 0),
        Some(Page::Station(i)) => ("scroll-page-station", i as u64),
        None => ("scroll-tab", tab.index() as u64),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Settings,
    Audio,
    TheaterSettings,
    Room,
    Notifications,
    ShareSong,
    ReceivedSong,
    SendTheme,
    LibraryAlbums,
    LibraryArtists,
    ImportLink,
    ImportReview,
    ClearQueue,
    Appearance,
    ThemeColor(appearance::ColorRole),
    SaveTheme,
    ThemeOptions(usize),
    ProfileEdit,
    ProfileLayout,
    DeviceSync,
    UnlinkDevice(u64),
    Friends,
    Liked,
    Downloads,
    History,
    Playlist(u64),
    PlaylistPick,
    PlaylistEdit(Option<u64>),
    PlaylistDelete(u64),
    Artist,
    Album,
    NowPlaying,
    Queue,
    Lyrics,
    DailyMixes,
    MixesRadio,
    Mix(usize),
    TransitionMix,
    Stations,
    Station(usize),
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Audio => "Audio & EQ",
            Self::TheaterSettings => "Lyrics Theater",
            Self::Room => "Listen Together",
            Self::Notifications => "Notifications",
            Self::ShareSong => "Send a song",
            Self::ReceivedSong => "Shared song",
            Self::SendTheme => "Send a theme",
            Self::LibraryAlbums => "Albums",
            Self::LibraryArtists => "Artists",
            Self::ImportLink => "Import playlist",
            Self::ImportReview => "Review playlist",
            Self::ClearQueue => "Clear queue",
            Self::Appearance => "Appearance",
            Self::ThemeColor(role) => role.label(),
            Self::SaveTheme => "Save theme",
            Self::ThemeOptions(_) => "Theme options",
            Self::ProfileEdit => "Edit profile",
            Self::ProfileLayout => "Dashboard layout",
            Self::DeviceSync => "Sync devices",
            Self::UnlinkDevice(_) => "Unlink device",
            Self::Friends => "Friends",
            Self::Liked => "Liked Songs",
            Self::Downloads => "Downloads",
            Self::History => "Recently played",
            Self::Playlist(_) => "Playlist",
            Self::PlaylistPick => "Add to playlist",
            Self::PlaylistEdit(None) => "New playlist",
            Self::PlaylistEdit(Some(_)) => "Rename playlist",
            Self::PlaylistDelete(_) => "Delete playlist",
            Self::Artist => "Artist",
            Self::Album => "Album",
            Self::NowPlaying => "Now playing",
            Self::Queue => "Queue",
            Self::Lyrics => "Lyrics Theater",
            Self::DailyMixes => "Daily Mixes",
            Self::MixesRadio => "Mixes & Radio",
            Self::Mix(_) => "Daily Mix",
            Self::TransitionMix => "Transition Mix",
            Self::Stations => "Discovery Radio",
            Self::Station(_) => "Radio station",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HomeFilter {
    All,
    Playlists,
    Releases,
}

struct QueueDrag {
    from: usize,
    to: usize,
    playing_index: usize,
    track_ids: Vec<String>,
}

#[derive(Clone, PartialEq, Eq)]
enum CatalogRequest {
    Artist {
        id: String,
        name: String,
    },
    Album {
        id: String,
        name: String,
        artist: String,
        cover: String,
    },
}

impl CatalogRequest {
    fn page(&self) -> Page {
        match self {
            Self::Artist { .. } => Page::Artist,
            Self::Album { .. } => Page::Album,
        }
    }

    fn load(&self, catalog: &Catalog) -> anyhow::Result<CatalogContent> {
        match self {
            Self::Artist { id, name } => catalog
                .fetch_artist(name, (!id.is_empty()).then_some(id.as_str()))
                .map(CatalogContent::Artist),
            Self::Album {
                id,
                name,
                artist,
                cover,
            } => catalog
                .fetch_album(id, artist, name, cover)
                .map(CatalogContent::Album),
        }
    }
}

enum CatalogContent {
    Artist(ArtistProfile),
    Album(AlbumDetails),
}

struct CatalogDetail {
    generation: u64,
    request: CatalogRequest,
    result: Option<Result<CatalogContent, ()>>,
}

struct AlbumArtwork {
    album: String,
    source: Option<SharedString>,
    fetched_at: Instant,
}

struct PageEntry {
    page: Page,
    scroll: ScrollHandle,
    tracks: UniformListScrollHandle,
    artist_rails: [ScrollHandle; 3],
    detail: Option<CatalogDetail>,
    show_artist_songs: bool,
}

impl PageEntry {
    fn new(page: Page) -> Self {
        Self {
            page,
            scroll: ScrollHandle::new(),
            tracks: UniformListScrollHandle::default(),
            artist_rails: std::array::from_fn(|_| ScrollHandle::new()),
            detail: None,
            show_artist_songs: false,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    theme: Theme,
    listener_name: String,
    local_art: Option<crate::device_sync::Art>,
    profile_layout: profile::ProfileLayout,
    device: Option<device::SavedDevice>,
    custom_theme: CustomTheme,
    dark_accent: Option<u32>,
    theme_presets: Vec<ThemePreset>,
    follow_windows_theme: bool,
    playback: PlaybackPreferences,
    font: fonts::UiFont,
    reduce_motion: bool,
    liked: Vec<Track>,
    followed_artists: Vec<crate::library::index::FollowedArtist>,
    #[serde(deserialize_with = "crate::library::search_history::deserialize_search_history")]
    search_history: Vec<crate::library::search_history::SearchHistoryEntry>,
    recent: Vec<Track>,
    playlists: Vec<Playlist>,
    #[serde(skip_serializing_if = "Option::is_none")]
    collection_edits: Option<Arc<crate::device_sync::CollectionEdits>>,
    lyrics: HashMap<String, lyrics::Preference>,
    theater_look: lyrics::Look,
    theater_style: Option<crate::lyrics_data::Look>,
    lyrics_offset_ms: i32,
    taste: crate::ranking::Taste,
}

type Playlist = crate::device_sync::Playlist;

#[derive(Default)]
struct LibraryWrites {
    revision: u64,
    committed: Arc<Mutex<u64>>,
}

impl LibraryWrites {
    fn write(
        path: &std::path::Path,
        saved: &Saved,
        revision: u64,
        committed: &Mutex<u64>,
    ) -> anyhow::Result<()> {
        let mut committed = committed.lock().unwrap();
        if revision <= *committed {
            return Ok(());
        }
        let temp = path.with_extension("part");
        let file = fs::File::create(&temp)?;
        serde_json::to_writer(&file, saved)?;
        file.sync_all()?;
        fs::rename(temp, path)?;
        *committed = revision;
        Ok(())
    }
}

pub(crate) struct Sona {
    tab: Tab,
    home_filter: HomeFilter,
    home_filter_fade: motion::Tween,
    home_artist: Option<ArtistProfile>,
    home_artist_seed: String,
    releases: Vec<crate::catalog::HomeRelease>,
    loading_releases: bool,
    pages: Vec<PageEntry>,
    navigation: NavigationMotion,
    page_focus: Option<((Tab, Option<Page>), FocusHandle)>,
    sheet_revision: u64,
    theme_motion: ThemeMotion,
    chrome_color: Option<u32>,
    tab_scrolls: [ScrollHandle; 4],
    tab_scroll_follow: SmoothScroll,
    home_rails: [ScrollHandle; 5],
    track_menu: Option<Track>,
    closing_track_menu: Option<Track>,
    track_menu_reveal: motion::Tween,
    color_picker: Option<appearance::ColorPicker>,
    theme_hex: Entity<Input>,
    preset_name: Entity<Input>,
    theme_to_save: Option<crate::library::ThemeColors>,
    theme_to_share: Option<ThemePreset>,
    room: crate::social::Room,
    room_tick: Option<Task<()>>,
    share_inbox: crate::social::ShareInbox,
    share_note: Entity<Input>,
    share_draft: Option<social::ShareDraft>,
    received_song: Option<Arc<crate::social::ReceivedShare>>,
    received_image_preview: Option<Arc<Image>>,
    image_request: u64,
    waveform_request: u64,
    search: Entity<Input>,
    import_link: Entity<Input>,
    playlist_name: Entity<Input>,
    listener_name: Entity<Input>,
    queue_earlier: bool,
    queue_drag: Option<QueueDrag>,
    playlist_seed: Option<Track>,
    query: u64,
    search_debounce: Option<Task<()>>,
    search_jobs: Option<async_channel::Sender<(u64, SearchRequest)>>,
    import_review: Option<playlist_import::ImportedPlaylist>,
    import_status: Option<String>,
    last_local_track: Option<String>,
    queue_menu_index: Option<usize>,
    results: SearchResults,
    search_status: Option<String>,
    import_cancel: Option<Arc<AtomicBool>>,
    search_filter: Option<SearchSection>,
    detail_generation: u64,
    playback_artwork: VecDeque<AlbumArtwork>,
    artwork_request: bool,
    lyric_loader: Option<crate::lyrics_data::Loader>,
    lyric_scroll: ListState,
    lyric_layout: Option<(String, String, u8, Size<Pixels>)>,
    lyric_follow: Option<(Instant, f32)>,
    lyric_manual_until: Option<std::time::Instant>,
    lyric_active: Option<usize>,
    lyric_emphasis: (Option<usize>, Option<usize>, Instant),
    lyric_controls: bool,
    scrub: SharedScrub,
    eq_drag: Option<settings::EqDrag>,
    discovery: self::discovery::Discovery,
    profile: profile::Profile,
    device: device::Device,
    catalog: Option<Catalog>,
    directory: Option<PathBuf>,
    library_path: Option<PathBuf>,
    library_writes: LibraryWrites,
    library_index: RefCell<self::library::LibraryIndex>,
    downloads: Vec<Track>,
    downloading: HashSet<String>,
    playback: Snapshot,
    saved: Saved,
    message: Option<String>,
    last_message_text: Option<String>,
    message_revision: u64,
    _message_timer: Option<Task<()>>,
    _events: Task<()>,
    clock: Option<Task<()>>,
    loaded_fonts: Vec<fonts::UiFont>,
    font_previews_loaded: bool,
    _input: Subscription,
    _search_changed: Subscription,
    _theme_hex_changed: Subscription,
    _theme_hex_submit: Subscription,
    _preset_submit: Subscription,
    _import_input: Subscription,
    _playlist_input: Subscription,
    _listener_input: Subscription,
}

impl Sona {
    pub fn new(directory: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let _trace = gpui::android_trace::Section::begin(c"Sona initialize model");
        let mut library_path = directory
            .as_ref()
            .map(|dir| dir.join("mobile-library.json"));
        let mut message = None;
        let saved: Saved = library_path.as_deref().map_or_else(Saved::default, |path| {
            let result = fs::read(path)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?));
            match result {
                Ok(saved) => saved,
                Err(error) => {
                    if !error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                    {
                        log::error!("Could not read the music library: {error:#}");
                        message = Some("Could not read your saved library".into());
                    }
                    Saved::default()
                }
            }
        });
        if let Err(error) = fonts::load(cx.text_system(), saved.font) {
            log::warn!("Could not load Sona's font: {error:#}");
        }
        let loaded_fonts = vec![saved.font];
        if message.is_some() {
            library_path = None;
        }
        let downloads = directory
            .as_deref()
            .map_or_else(Vec::new, |dir| Downloads::new(dir).tracks());
        let catalog = NetClient::shared()
            .map(Catalog::new)
            .map_err(|error| {
                log::error!("Could not start the catalog client: {error:#}");
                message = Some("Music search is unavailable".into());
            })
            .ok();
        let (mode, custom, dark) = saved.theme_colors().selection();
        theme::set_palette(mode.colors(custom, dark));
        cx.set_reduce_motion(saved.reduce_motion);
        let mut theme_motion = ThemeMotion::new();
        theme_motion.set_target(palette(), true);
        let theme_hex = cx.new(|cx| Input::new("#RRGGBB", cx).clearable());
        let theme_hex_changed = cx.subscribe(&theme_hex, |this, _, _: &Changed, cx| {
            this.update_theme_hex(cx);
        });
        let theme_hex_submit = cx.subscribe(&theme_hex, |this, _, _: &Submit, cx| {
            this.apply_color_picker(cx);
        });
        let preset_name = cx.new(|cx| Input::new("", cx).clearable());
        let preset_submit = cx.subscribe(&preset_name, |this, _, _: &Submit, cx| {
            this.save_theme_preset(cx);
        });
        let search = cx.new(|cx| {
            Input::new("Songs, artists, albums, or a link", cx)
                .with_glyph("icons/search.svg")
                .clearable()
        });
        let input = cx.subscribe(&search, |this, _, _: &Submit, cx| this.search(cx));
        let search_changed = cx.subscribe(&search, |this, _, _: &Changed, cx| this.live_search(cx));
        let import_link = cx.new(|cx| {
            Input::new("Playlist URL", cx)
                .with_glyph("icons/link.svg")
                .clearable()
        });
        let import_input = cx.subscribe(&import_link, |this, _, _: &Submit, cx| {
            this.submit_library_import(cx);
        });
        let search_jobs = catalog.clone().map(|catalog| {
            let (send, jobs) = async_channel::bounded::<(u64, SearchRequest)>(1);
            let (updates, receive) = async_channel::bounded(2);
            std::thread::spawn(move || {
                while let Ok((id, query)) = jobs.recv_blocking() {
                    if updates.send_blocking((id, catalog.search(query))).is_err() {
                        break;
                    }
                }
            });
            cx.spawn(async move |entity, cx| {
                while let Ok((id, result)) = receive.recv().await {
                    if entity
                        .update(cx, |this, cx| this.apply_search(id, result, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            send
        });
        let playlist_name = cx.new(|cx| Input::new("Playlist name", cx));
        let playlist_input = cx.subscribe(&playlist_name, |this, _, _: &Submit, cx| {
            if this.current_page() == Some(Page::ImportReview) {
                this.save_import(cx);
            } else {
                this.save_playlist(cx);
            }
        });
        let listener_name = cx.new(|cx| Input::new("Display name", cx));
        let listener_input = cx.subscribe(&listener_name, |this, _, _: &Submit, cx| {
            this.save_listener_name(cx)
        });
        let (lyric_events, lyric_updates) = async_channel::unbounded();
        let lyric_loader = catalog.clone().map(|catalog| {
            crate::lyrics_data::Loader::new(catalog, lyric_events, |request, source, versions| {
                (request, source, versions)
            })
        });
        cx.spawn(async move |entity, cx| {
            while let Ok((request, source, versions)) = lyric_updates.recv().await {
                if entity
                    .update(cx, |this, cx| {
                        if let Some(loader) = &mut this.lyric_loader {
                            loader.receive(request, source, versions);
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
        let events = media::subscribe();
        let event_task = cx.spawn(async move |entity, cx| {
            while let Ok(event) = events.recv().await {
                if entity
                    .update(cx, |this, cx| this.handle_media(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let _ = media::command("snapshot", "", 0);
        let mut sona = Self {
            tab: Tab::Home,
            home_filter: HomeFilter::All,
            home_filter_fade: motion::Tween::settled(1.),
            home_artist: None,
            home_artist_seed: String::new(),
            releases: Vec::new(),
            loading_releases: false,
            pages: Vec::new(),
            navigation: NavigationMotion::default(),
            page_focus: None,
            sheet_revision: 0,
            theme_motion,
            chrome_color: None,
            tab_scrolls: [
                ScrollHandle::new(),
                ScrollHandle::new(),
                ScrollHandle::new(),
                ScrollHandle::new(),
            ],
            tab_scroll_follow: SmoothScroll::default(),
            home_rails: std::array::from_fn(|_| ScrollHandle::new()),
            track_menu: None,
            closing_track_menu: None,
            track_menu_reveal: motion::Tween::settled(0.),
            color_picker: None,
            theme_hex,
            preset_name,
            theme_to_save: None,
            theme_to_share: None,
            room: crate::social::Room::default(),
            room_tick: None,
            share_inbox: crate::social::ShareInbox::default(),
            share_note: cx.new(|cx| Input::new("Add a note", cx)),
            share_draft: None,
            received_song: None,
            received_image_preview: None,
            image_request: 0,
            waveform_request: 0,
            search,
            import_link,
            playlist_name,
            listener_name,
            queue_earlier: false,
            queue_drag: None,
            playlist_seed: None,
            query: 0,
            search_debounce: None,
            search_jobs,
            import_review: None,
            import_status: None,
            last_local_track: None,
            queue_menu_index: None,
            results: SearchResults::default(),
            search_status: None,
            import_cancel: None,
            search_filter: None,
            detail_generation: 0,
            playback_artwork: VecDeque::new(),
            artwork_request: false,
            catalog,
            directory,
            library_path,
            library_writes: LibraryWrites::default(),
            library_index: RefCell::default(),
            lyric_loader,
            lyric_scroll: ListState::new(0, ListAlignment::Top, px(180.)),
            lyric_layout: None,
            lyric_follow: None,
            lyric_manual_until: None,
            lyric_active: None,
            lyric_emphasis: (None, None, Instant::now()),
            lyric_controls: false,
            scrub: motion::new_scrub(),
            eq_drag: None,
            discovery: self::discovery::Discovery::default(),
            profile: profile::Profile::default(),
            device: device::Device::default(),
            downloads,
            downloading: HashSet::new(),
            playback: Snapshot::default(),
            saved,
            message,
            last_message_text: None,
            message_revision: 0,
            _message_timer: None,
            _events: event_task,
            clock: None,
            loaded_fonts,
            font_previews_loaded: false,
            _input: input,
            _search_changed: search_changed,
            _theme_hex_changed: theme_hex_changed,
            _theme_hex_submit: theme_hex_submit,
            _preset_submit: preset_submit,
            _import_input: import_input,
            _playlist_input: playlist_input,
            _listener_input: listener_input,
        };
        sona.load_releases(cx);
        sona.update_device_art();
        sona.apply_playback_preferences();
        sona.refresh_discovery(cx);
        sona.refresh_home_artist(cx);
        sona.resume_device(cx);
        sona.refresh_profile(cx);
        sona
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        *self.library_index.get_mut() = self::library::LibraryIndex::default();
        let Some(path) = self.library_path.clone() else {
            self.message = Some("Could not save your library".into());
            return;
        };
        self.library_writes.revision += 1;
        let revision = self.library_writes.revision;
        let committed = self.library_writes.committed.clone();
        let saved = self.saved.clone();
        let write = cx.background_spawn(async move {
            LibraryWrites::write(&path, &saved, revision, &committed)
        });
        cx.spawn(async move |entity, cx| {
            if let Err(error) = write.await {
                log::error!("Could not save library: {error:#}");
                let _ = entity.update(cx, |this, cx| {
                    if this.library_writes.revision == revision {
                        this.message = Some("Could not save your library".into());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn save_collection(&mut self, cx: &mut Context<Self>) {
        self.capture_collection_edits();
        self.save(cx);
    }

    fn capture_collection_edits(&mut self) {
        if let Some(device) = &self.saved.device
            && device.settings.local != 0
        {
            let edits = self
                .saved
                .collection_edits
                .get_or_insert_with(Default::default);
            Arc::make_mut(edits).capture(
                device.settings.local,
                &self.saved.liked,
                &self.saved.playlists,
            );
        }
    }

    fn save_confirmed(&mut self) -> bool {
        *self.library_index.get_mut() = self::library::LibraryIndex::default();
        self.library_writes.revision += 1;
        let result = self
            .library_path
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("Library is unavailable"))
            .and_then(|path| {
                LibraryWrites::write(
                    path,
                    &self.saved,
                    self.library_writes.revision,
                    &self.library_writes.committed,
                )
            });
        if let Err(error) = result {
            log::error!("Could not save library: {error:#}");
            self.message = Some("Could not save your library".into());
            return false;
        }
        true
    }

    fn handle_media(&mut self, event: media::Event, cx: &mut Context<Self>) {
        match event {
            #[cfg(feature = "benchmark")]
            media::Event::BenchmarkRefresh => {}
            media::Event::Back => self.back(),
            media::Event::Waveform { request, waveform } => {
                self.receive_waveform(request, waveform);
            }
            media::Event::HistoryChanged => self.refresh_profile(cx),
            media::Event::PlaybackError(error) => self.message = Some(error),
            media::Event::QrScanned(code) => self.pair_from_qr(&code, cx),
            media::Event::QrScanFailed(reason) => self.device_scan_failed(reason, cx),
            media::Event::ImagePicked {
                purpose,
                request,
                bytes,
            } => self.received_image(purpose, request, bytes, cx),
            media::Event::SharedLink(text) => {
                if let Some(magnet) = text
                    .split_whitespace()
                    .find_map(crate::social::Magnet::parse)
                {
                    self.open_room_link(magnet, cx);
                    return;
                }
                if let Some(preset) = text
                    .split_whitespace()
                    .find_map(|part| ThemePreset::from_share_code(part).ok())
                {
                    self.add_theme_preset(preset, cx);
                    self.open(Page::Appearance);
                    cx.notify();
                    return;
                }
                self.navigation.start(NavDirection::Tab(1));
                self.tab = Tab::Search;
                self.pages.clear();
                self.track_menu = None;
                self.update_back();
                let link = text.split_whitespace().find(|candidate| {
                    Track::from_link(candidate).is_some() || PlaylistLink::parse(candidate).is_ok()
                });
                if let Some(link) = link {
                    self.search
                        .update(cx, |input, cx| input.set_value(link.to_owned(), cx));
                    self.search(cx);
                } else {
                    self.search_status =
                        Some("Share a YouTube Music track or a supported playlist link".into());
                }
            }
            media::Event::Playback {
                mut snapshot,
                queue_changed,
            } => {
                let previous = self.display_track_id();
                if !queue_changed {
                    snapshot.queue = std::mem::take(&mut self.playback.queue);
                }
                if snapshot.playing
                    && let Some(track) = snapshot.track()
                    && self.last_local_track.as_deref() != Some(&track.id)
                {
                    self.last_local_track = Some(track.id.clone());
                    let plays = self.saved.taste.plays.entry(track.id.clone()).or_default();
                    *plays = plays.saturating_add(1);
                    self.saved.recent.retain(|entry| entry.id != track.id);
                    self.saved.recent.insert(0, track.clone());
                    self.saved.recent.truncate(100);
                    self.refresh_home_artist(cx);
                    self.refresh_discovery(cx);
                    self.save(cx);
                }
                self.playback = snapshot;
                if self.room.active() {
                    self.drive_room(cx);
                    self.publish_device();
                }
                self.display_playback_changed(previous, cx);
            }
        }
        cx.notify();
    }

    fn display_track_id(&self) -> Option<String> {
        self.player_snapshot()
            .and_then(Snapshot::track)
            .map(|track| track.id.clone())
    }

    fn display_playback_changed(&mut self, previous: Option<String>, cx: &mut Context<Self>) {
        if self.display_track_id() != previous {
            *self.scrub.borrow_mut() = motion::ScrubState::default();
            if matches!(self.current_page(), Some(Page::Lyrics | Page::NowPlaying)) {
                self.lyric_active = None;
                self.lyric_emphasis = (None, None, Instant::now());
                self.lyric_layout = None;
                self.lyric_follow = None;
                self.lyric_manual_until = None;
                self.load_lyrics(false, cx);
            }
        }
        self.refresh_playback_clock(cx);
    }

    fn refresh_playback_clock(&mut self, cx: &mut Context<Self>) {
        let target = if matches!(self.current_page(), Some(Page::NowPlaying | Page::Lyrics)) {
            self.playback_target()
        } else {
            self.mini_playback_target()
        };
        if !self
            .snapshot_for(target)
            .is_some_and(|snapshot| snapshot.playing)
        {
            self.clock = None;
            return;
        }
        if self.clock.is_none() {
            self.clock = Some(cx.spawn(async move |entity, cx| {
                loop {
                    let Ok(delay) = entity.update(cx, |this, _| match this.current_page() {
                        Some(Page::Lyrics) => this.next_lyric_poll(),
                        Some(Page::Queue) => 1000,
                        _ if this.saved.reduce_motion => 1000,
                        _ => 240,
                    }) else {
                        break;
                    };
                    cx.background_executor()
                        .timer(Duration::from_millis(delay))
                        .await;
                    if entity
                        .update(cx, |this, cx| {
                            let need_lyrics = this.current_page() == Some(Page::Lyrics)
                                && !this.lyric_controls
                                && (this.lyric_at_playback().is_some_and(|(version, time)| {
                                    version.active_line(time) != this.lyric_emphasis.1
                                }) || this
                                    .lyric_manual_until
                                    .is_some_and(|until| Instant::now() >= until));
                            let need_player_clock = this.current_page() == Some(Page::NowPlaying)
                                && !this.scrub.borrow().dragging;
                            let need_mini_progress = !matches!(
                                this.current_page(),
                                Some(Page::Lyrics | Page::Queue | Page::NowPlaying)
                            ) && this
                                .snapshot_for(this.mini_playback_target())
                                .is_some_and(|snapshot| snapshot.playing);
                            if need_lyrics || need_player_clock || need_mini_progress {
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    fn sync_message_timer(&mut self, cx: &mut Context<Self>) {
        if self.message == self.last_message_text {
            return;
        }
        self.last_message_text = self.message.clone();
        if self.message.is_none() {
            self._message_timer = None;
            return;
        }
        self.message_revision += 1;
        let expected = self.message_revision;
        self._message_timer = Some(cx.spawn(async move |entity, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(3200))
                .await;
            let _ = entity.update(cx, |this, cx| {
                if this.message_revision == expected {
                    this.message = None;
                    this.last_message_text = None;
                    this._message_timer = None;
                    cx.notify();
                }
            });
        }));
    }

    fn open_track_menu(&mut self, track: Track) {
        gpui_mobile::hide_keyboard();
        self.close_playback_picker();
        self.closing_track_menu = None;
        self.queue_menu_index = None;
        self.track_menu = Some(track);
        self.track_menu_reveal = motion::Tween::settled(0.);
        self.track_menu_reveal.start(
            1.,
            Duration::from_millis(motion::SHEET_OPEN_MS),
            self.saved.reduce_motion,
        );
        self.sheet_revision += 1;
        media::haptic(0);
        self.update_back();
    }

    fn back(&mut self) {
        self.queue_drag = None;
        if self.close_playback_picker() {
            return;
        }
        if let Some(track) = self.track_menu.take() {
            if !self.saved.reduce_motion {
                self.closing_track_menu = Some(track);
                self.track_menu_reveal
                    .start(0., Duration::from_millis(185), false);
            }
        } else if self.current_page() == Some(Page::Lyrics) && self.lyric_controls {
            self.lyric_controls = false;
        } else {
            let dismissed = self.pages.pop().map(|entry| entry.page);
            match dismissed {
                Some(Page::PlaylistPick) => self.playlist_seed = None,
                Some(Page::NowPlaying) => *self.scrub.borrow_mut() = motion::ScrubState::default(),
                Some(Page::ShareSong) => {
                    self.share_draft = None;
                    self.waveform_request = self.waveform_request.wrapping_add(1);
                    let _ = media::request_waveform("", self.waveform_request);
                    self.image_request = self.image_request.wrapping_add(1);
                }
                Some(Page::ReceivedSong) => {
                    self.received_song = None;
                    self.received_image_preview = None;
                }
                Some(Page::SendTheme) => self.theme_to_share = None,
                Some(Page::ThemeColor(_)) => self.color_picker = None,
                Some(Page::SaveTheme) => self.theme_to_save = None,
                Some(Page::ImportLink) => {
                    self.cancel_import();
                    self.import_review = None;
                    self.import_status = None;
                }
                Some(Page::ImportReview) => {
                    self.import_review = None;
                    self.import_status = None;
                }
                _ => {}
            }
            let direction = if matches!(dismissed, Some(Page::NowPlaying | Page::Lyrics)) {
                NavDirection::ModalReturn
            } else {
                NavDirection::Pop
            };
            self.navigation.start(direction);
        }
        self.update_back();
    }

    fn current_page(&self) -> Option<Page> {
        self.pages.last().map(|entry| entry.page)
    }

    fn update_back(&self) {
        media::back_enabled(!self.pages.is_empty() || self.track_menu.is_some());
    }

    fn open(&mut self, page: Page) {
        self.queue_drag = None;
        self.close_playback_picker();
        gpui_mobile::hide_keyboard();
        self.track_menu = None;
        self.closing_track_menu = None;
        if self.current_page() != Some(page) || matches!(page, Page::Artist | Page::Album) {
            if page == Page::Queue {
                self.queue_earlier = false;
            }
            let direction = if matches!(page, Page::NowPlaying | Page::Lyrics) {
                NavDirection::ModalUp
            } else {
                NavDirection::Push
            };
            self.tab_scroll_follow.cancel();
            self.pages.push(PageEntry::new(page));
            self.navigation.start(direction);
        }
        self.update_back();
    }

    fn load_lyrics(&mut self, retry: bool, _: &mut Context<Self>) {
        let Some(playback) = self.player_snapshot() else {
            return;
        };
        let duration = playback.duration as f64 / 1000.;
        let Some(track) = playback.track().cloned() else {
            return;
        };
        if let Some(loader) = &mut self.lyric_loader {
            loader.load(&track, duration, retry);
        }
    }

    fn command(&mut self, name: &str, value: u64) {
        if self.room.locked(self.device.account) {
            self.message = Some("The room DJ controls playback".into());
            return;
        }
        if name == "next"
            && self.room.active()
            && let Some(local) = self.device.account
            && self.room.advance_suggestions(local, &self.playback, true)
        {
            self.publish_device();
            return;
        }
        if let Err(error) = media::command(name, "", value) {
            log::error!("Playback command failed: {error:#}");
            self.message = Some("Playback controls are unavailable".into());
        }
    }

    fn send_tracks(&mut self, name: &str, tracks: &[Track], index: usize) {
        if self.room.locked(self.device.account) {
            self.message = Some("The room DJ controls playback".into());
            return;
        }
        if let Err(error) = serde_json::to_string(tracks)
            .map_err(anyhow::Error::from)
            .and_then(|tracks| media::command(name, &tracks, index as u64))
        {
            log::error!("Could not send media queue: {error:#}");
            self.message = Some("Could not update the queue".into());
        } else if name == "replace" {
            if gpui_mobile::keyboard_height() > 0. {
                gpui_mobile::hide_keyboard();
            }
            if let Some(track) = tracks.get(index) {
                crate::autoplay::selected(track);
            }
            self.select_phone_playback();
        }
    }

    fn is_liked(&self, track: &Track) -> bool {
        self.saved.liked.iter().any(|entry| entry.id == track.id)
    }

    fn like(&mut self, track: Track, cx: &mut Context<Self>) {
        let liked = !self.is_liked(&track);
        crate::autoplay::liked(&track, liked);
        if !liked {
            self.saved.liked.retain(|entry| entry.id != track.id);
        } else {
            self.saved.liked.insert(0, track);
        }
        self.refresh_discovery(cx);
        self.save_collection(cx);
    }

    fn download(&mut self, track: Track, cx: &mut Context<Self>) {
        let Some(directory) = self.directory.clone() else {
            self.message = Some("Download storage is unavailable".into());
            return;
        };
        if !self.downloading.insert(track.id.clone()) {
            return;
        }
        let downloads = Downloads::new(&directory);
        let remove = downloads.path(&track.id).is_some();
        self.message = Some(
            if remove {
                "Removing download…"
            } else {
                "Downloading…"
            }
            .into(),
        );
        let track_id = track.id.clone();
        let work = cx.background_spawn(async move {
            if remove {
                downloads.remove(&track.id)?;
            } else {
                downloads.save(&track, media::resolver(&directory)?)?;
            }
            Ok::<_, anyhow::Error>(downloads.tracks())
        });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |this, cx| {
                this.downloading.remove(&track_id);
                this.message = match result {
                    Ok(tracks) => {
                        this.downloads = tracks;
                        Some(
                            if remove {
                                "Download removed"
                            } else {
                                "Available offline"
                            }
                            .into(),
                        )
                    }
                    Err(error) => Some(error.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_owned();
        if query.is_empty() {
            return;
        }
        gpui_mobile::hide_keyboard();
        self.search_debounce = None;
        self.cancel_import();
        self.import_review = None;
        self.import_status = None;
        self.search_status = None;
        self.search_filter = None;
        self.query += 1;
        self.results = SearchResults::default();
        if let Ok(link) = PlaylistLink::parse(&query) {
            self.start_import(link, cx);
        } else {
            crate::library::search_history::push_search_history(
                &mut self.saved.search_history,
                crate::library::search_history::SearchHistoryEntry {
                    query: query.clone(),
                    track: None,
                    artist: None,
                },
            );
            self.save(cx);
            self.dispatch_search(self.query, query);
        }
        cx.notify();
    }

    fn start_import(&mut self, link: PlaylistLink, cx: &mut Context<Self>) {
        self.cancel_import();
        self.import_review = None;
        gpui_mobile::hide_keyboard();
        let Some(catalog) = self.catalog.clone() else {
            self.import_status =
                Some("Playlist import is unavailable. Try again in a moment.".into());
            cx.notify();
            return;
        };
        let from_library = self.current_page() == Some(Page::ImportLink);
        self.import_status = Some(format!("Importing {} playlist…", link.service_name()));
        let cancel = Arc::new(AtomicBool::new(false));
        self.import_cancel = Some(cancel.clone());
        let (updates, progress) = async_channel::bounded(1);
        let work_cancel = cancel.clone();
        let work = cx.background_spawn(async move {
            playlist_import::fetch(
                &catalog,
                link,
                || work_cancel.load(Ordering::Relaxed),
                |update| {
                    let _ = updates.try_send(update);
                },
            )
        });
        let progress_cancel = cancel.clone();
        cx.spawn(async move |entity, cx| {
            while let Ok(update) = progress.recv().await {
                if entity
                    .update(cx, |this, cx| {
                        if this
                            .import_cancel
                            .as_ref()
                            .is_some_and(|active| Arc::ptr_eq(active, &progress_cancel))
                        {
                            this.import_status = Some(match update {
                                playlist_import::Progress::Fetching(checked) => {
                                    format!("Importing · {checked} songs read")
                                }
                                playlist_import::Progress::Matching {
                                    checked,
                                    matched,
                                    total,
                                } => {
                                    format!("Matching {checked} of {total} songs · {matched} found")
                                }
                            });
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |this, cx| {
                if !this
                    .import_cancel
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &cancel))
                {
                    return;
                }
                this.import_cancel = None;
                match result {
                    Ok(playlist) => {
                        this.playlist_name
                            .update(cx, |input, cx| input.set_value(playlist.name.clone(), cx));
                        this.import_review = Some(playlist);
                        this.import_status = None;
                        let on_origin = if from_library {
                            this.current_page() == Some(Page::ImportLink)
                        } else {
                            this.tab == Tab::Search && this.pages.is_empty()
                        };
                        if on_origin {
                            this.open(Page::ImportReview);
                        }
                    }
                    Err(error) => this.import_status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn live_search(&mut self, cx: &mut Context<Self>) {
        if self.tab != Tab::Search || !self.pages.is_empty() {
            return;
        }
        let query = self.search.read(cx).value().trim().to_owned();
        self.search_debounce = None;
        self.cancel_import();
        self.import_review = None;
        self.import_status = None;
        self.query += 1;
        let request = self.query;
        self.search_status = None;
        self.search_filter = None;
        self.results = SearchResults::default();
        if query.chars().count() >= 2 && !query.contains("://") {
            self.search_status = Some("Searching…".into());
            self.search_debounce = Some(cx.spawn(async move |entity, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(220))
                    .await;
                let _ = entity.update(cx, |this, cx| {
                    if this.query == request && this.tab == Tab::Search && this.pages.is_empty() {
                        this.dispatch_search(request, query);
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    fn dispatch_search(&mut self, request: u64, query: String) {
        if let Some(jobs) = &self.search_jobs {
            self.search_status = Some("Searching…".into());
            let job = SearchRequest {
                query,
                liked: self.saved.liked.clone().into(),
                recent: self.saved.recent.clone().into(),
                downloads: self.downloads.clone(),
                followed: self.saved.followed_artists.clone().into(),
                playlists: self
                    .saved
                    .playlists
                    .iter()
                    .map(|list| list.tracks.clone())
                    .collect(),
                plays: self.saved.taste.plays.clone(),
            };
            let _ = jobs.force_send((request, job));
        } else {
            self.search_status = Some("Search is unavailable. Try again in a moment.".into());
        }
    }

    fn apply_search(
        &mut self,
        request: u64,
        result: anyhow::Result<SearchResults>,
        cx: &mut Context<Self>,
    ) {
        if request != self.query {
            return;
        }
        match result {
            Ok(results) => {
                let query = self.search.read(cx).value().trim();
                self.search_status = if results.library_only {
                    Some("Catalog unavailable. Showing library matches.".into())
                } else {
                    results
                        .is_empty()
                        .then(|| format!("No matches for “{query}”"))
                };
                self.results = results;
            }
            Err(error) => {
                log::warn!("Search failed: {error:#}");
                self.search_status = Some("Could not load results. Search again to retry.".into());
                self.results = SearchResults::default();
            }
        }
        cx.notify();
    }

    fn cancel_import(&mut self) {
        if let Some(cancel) = self.import_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
            self.import_status = Some("Playlist import canceled".into());
        }
    }

    fn discard_library_import(&mut self) {
        if self
            .pages
            .iter()
            .any(|entry| entry.page == Page::ImportLink)
        {
            self.cancel_import();
            self.import_review = None;
            self.import_status = None;
        }
    }

    fn artist(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        self.open_catalog(CatalogRequest::Artist { id, name }, cx);
    }

    fn album(
        &mut self,
        id: String,
        title: String,
        artist: String,
        thumbnail: String,
        cx: &mut Context<Self>,
    ) {
        self.open_catalog(
            CatalogRequest::Album {
                id,
                name: title,
                artist,
                cover: thumbnail,
            },
            cx,
        );
    }

    fn open_catalog(&mut self, request: CatalogRequest, cx: &mut Context<Self>) {
        if self
            .catalog_detail()
            .is_none_or(|current| current.request != request)
        {
            self.open(request.page());
            self.load_catalog(request, cx);
        }
    }

    fn load_catalog(&mut self, request: CatalogRequest, cx: &mut Context<Self>) {
        self.detail_generation += 1;
        let generation = self.detail_generation;
        let cached = match &request {
            CatalogRequest::Artist { id, name } => self.home_artist.as_ref().filter(|artist| {
                if id.is_empty() {
                    artist.name.eq_ignore_ascii_case(name)
                } else {
                    artist.browse_id == *id
                }
            }),
            CatalogRequest::Album { .. } => None,
        };
        let result = cached
            .map(|artist| Ok(CatalogContent::Artist(artist.clone())))
            .or_else(|| self.catalog.is_none().then_some(Err(())));
        let pending = result.is_none();
        self.pages.last_mut().expect("catalog page is open").detail = Some(CatalogDetail {
            generation,
            request: request.clone(),
            result,
        });
        cx.notify();
        let Some(catalog) = self.catalog.clone().filter(|_| pending) else {
            return;
        };
        let work = cx.background_spawn(async move { request.load(&catalog) });
        cx.spawn(async move |entity, cx| {
            let result = work
                .await
                .map_err(|error| log::warn!("Could not load catalog page: {error:#}"));
            let _ = entity.update(cx, |this, cx| {
                if let Some(detail) = this
                    .pages
                    .iter_mut()
                    .filter_map(|entry| entry.detail.as_mut())
                    .find(|detail| detail.generation == generation)
                {
                    detail.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn catalog_detail(&self) -> Option<&CatalogDetail> {
        self.pages.last()?.detail.as_ref()
    }

    fn catalog_content(&self) -> Option<&CatalogContent> {
        self.catalog_detail()?.result.as_ref()?.as_ref().ok()
    }
}

fn icon(name: &'static str, color: u32, side: f32) -> Svg {
    svg()
        .path(name)
        .text_color(rgb(color))
        .size(px(side))
        .flex_none()
}

fn title(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .text_color(rgb(palette().text))
        .text_size(px(size))
        .font_weight(FontWeight::BOLD)
        .child(text.into())
}

fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(palette().muted))
        .text_size(px(13.))
        .child(text.into())
}

fn control(id: impl Into<ElementId>, glyph: &'static str, color: u32) -> Stateful<Div> {
    let eid = id.into();
    let key = motion::hash_tag_id("ctrl:", &eid);
    div()
        .id(eid)
        .relative()
        .overflow_hidden()
        .flex_none()
        .size(px(44.))
        .flex()
        .justify_center()
        .items_center()
        .rounded_full()
        .child(icon(glyph, color, 20.))
        .child(motion::tactile_layer(key, px(22.), palette().accent, 0.16))
}

fn pill(
    id: impl Into<ElementId>,
    label: &'static str,
    glyph: &'static str,
    selected: bool,
) -> Stateful<Div> {
    let eid = id.into();
    let key = motion::hash_tag_id("pill:", &eid);
    let (background, foreground, press_tint) = if selected {
        (palette().accent, palette().on_accent, palette().on_accent)
    } else {
        (palette().surface_end, palette().text, palette().accent)
    };
    div()
        .id(eid)
        .relative()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .h(px(44.))
        .px_3()
        .gap_2()
        .rounded(px(10.))
        .bg(rgb(background))
        .text_color(rgb(foreground))
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(14.))
        .border_1()
        .border_color(if selected {
            motion::rgba_f32(palette().accent, 0.25)
        } else {
            rgb(palette().border)
        })
        .child(icon(glyph, foreground, 16.))
        .child(label)
        .child(motion::tactile_layer(key, px(10.), press_tint, 0.14))
}

fn home_rail(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .mt_2()
        .flex()
        .gap(px(SHELF_GAP))
        .pr_2()
        .overflow_x_scroll()
        .restrict_scroll_to_axis()
}

fn faded_rail(
    id: &'static str,
    handle: &ScrollHandle,
    build: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> Div {
    let rail = build(home_rail(id).track_scroll(handle));
    div()
        .relative()
        .w_full()
        .child(rail)
        .child(motion::horizontal_rail_fades(handle.clone()))
}

// A cropped bundle of sound-wave contours cached as a single pre-rasterized bitmap.
fn wave_surface() -> Div {
    let colors = palette();
    div().absolute().inset_0().overflow_hidden().child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let scale = window.scale_factor();
                let w_px = (f32::from(bounds.size.width) * scale).round() as u32;
                let h_px = (f32::from(bounds.size.height) * scale).round() as u32;
                if let Some(image) = raster::wave_surface_image(
                    w_px,
                    h_px,
                    scale,
                    colors.background,
                    colors.glow,
                    colors.wave,
                    cx,
                ) {
                    let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
                }
            },
        )
        .size_full(),
    )
}

const SHELF_CARD: f32 = 151.;
const SHELF_GAP: f32 = 12.;

fn surface() -> Div {
    let colors = palette();
    div()
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(colors.border))
        .bg(linear_gradient(
            155.,
            linear_color_stop(rgb(colors.surface), 0.),
            linear_color_stop(rgb(colors.surface_end), 1.),
        ))
}

fn section_title(label: &'static str) -> Div {
    title(label, 21.)
        .line_height(px(27.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette().heading))
}

fn song_count(count: usize) -> String {
    format!("{count} {}", if count == 1 { "song" } else { "songs" })
}

fn emblem(glyph: &'static str, side: f32, highlighted: bool) -> Div {
    let colors = palette();
    div()
        .size(px(side))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .border_1()
        .border_color(rgba(0xffffff15))
        .bg(linear_gradient(
            135.,
            linear_color_stop(
                rgb(if highlighted {
                    colors.wave
                } else {
                    colors.active
                }),
                0.,
            ),
            linear_color_stop(rgb(colors.glow), 1.),
        ))
        .child(icon(
            glyph,
            if highlighted {
                colors.text
            } else {
                colors.accent
            },
            side * 0.44,
        ))
}

fn collection_link(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    art: impl IntoElement,
) -> Stateful<Div> {
    let id = id.into();
    let key = motion::hash_tag_id("collection-link:", &id);
    surface()
        .id(id)
        .relative()
        .overflow_hidden()
        .flex_1()
        .min_w_0()
        .h(px(60.))
        .px_2()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(
            div()
                .size(px(44.))
                .flex_none()
                .rounded(px(7.))
                .overflow_hidden()
                .child(art),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(title(name, 14.).line_height(px(16.)).line_clamp(2))
                .child(
                    caption(detail)
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .truncate(),
                ),
        )
        .child(motion::tactile_layer(key, px(12.), palette().accent, 0.14))
}

fn home_cover(
    id: (&'static str, usize),
    name: &str,
    subtitle: &str,
    art: impl IntoElement,
) -> Stateful<Div> {
    let key = motion::hash_tag_index("hc:", id.0, id.1);
    let cover_side = SHELF_CARD - 12.;
    surface()
        .id(id)
        .relative()
        .w(px(SHELF_CARD))
        .flex_none()
        .p(px(5.))
        .pb(px(10.))
        .overflow_hidden()
        .child(
            div()
                .size(px(cover_side))
                .rounded(px(8.))
                .overflow_hidden()
                .bg(rgb(palette().panel))
                .child(art),
        )
        .child(
            title(name.to_owned(), 14.)
                .line_height(px(18.))
                .px(px(4.))
                .mt_2()
                .truncate(),
        )
        .child(
            caption(subtitle.to_owned())
                .text_size(px(12.))
                .line_height(px(17.))
                .px(px(4.))
                .truncate(),
        )
        .child(motion::tactile_layer(key, px(12.), palette().accent, 0.13))
}

fn shelf_play(id: impl Into<ElementId>, playing: bool) -> Stateful<Div> {
    let colors = palette();
    let id = id.into();
    let key = motion::hash_tag_id("shelf-play:", &id);
    div()
        .id(id)
        .absolute()
        .right(px(3.))
        .bottom(px(3.))
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .size(px(35.))
                .rounded(px(9.))
                .overflow_hidden()
                .border_1()
                .border_color(rgba(0xffffff45))
                .bg(rgb(colors.accent))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(
                    if playing {
                        "icons/pause.svg"
                    } else {
                        "icons/play.svg"
                    },
                    colors.on_accent,
                    17.,
                ))
                .child(motion::tactile_layer(key, px(9.), colors.on_accent, 0.16)),
        )
}

fn choice_chip(label: &'static str, selected: bool) -> Stateful<Div> {
    let key = motion::hash_tag_str("chip:", label);
    div()
        .id(label)
        .relative()
        .overflow_hidden()
        .px_3()
        .min_h(px(44.))
        .rounded_full()
        .flex()
        .items_center()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .border_1()
        .border_color(if selected {
            motion::rgba_f32(palette().accent, 0.3)
        } else {
            motion::rgba_f32(palette().outline, 0.4)
        })
        .bg(rgb(if selected {
            palette().accent
        } else {
            palette().surface
        }))
        .text_color(rgb(if selected {
            palette().on_accent
        } else {
            palette().text
        }))
        .child(label)
        .child(motion::tactile_layer(
            key,
            px(22.),
            if selected {
                palette().on_accent
            } else {
                palette().accent
            },
            0.14,
        ))
}

fn artwork(url: &str) -> AnyElement {
    if url.starts_with("https://") {
        return asset_artwork(url.to_owned().into(), CoverImage::Thumbnail(720));
    }
    if embedded_cover(url).is_some() {
        return img(url.to_owned())
            .size_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element();
    }
    div()
        .size_full()
        .flex()
        .justify_center()
        .items_center()
        .bg(rgb(palette().surface))
        .child(icon("icons/note.svg", palette().muted, 22.))
        .into_any_element()
}

fn artist_portrait(source: SharedString, side: u32) -> AnyElement {
    let size = side as f32;
    if source.is_empty() {
        return emblem("icons/person.svg", size, false)
            .rounded_full()
            .into_any_element();
    }
    thumbnail_artwork((source, CoverImage::Thumbnail(side * 3)), None, size * 0.5)
}

fn asset_artwork(source: SharedString, style: CoverImage) -> AnyElement {
    let asset = (source, style);
    if let CoverImage::Thumbnail(side) = style {
        return thumbnail_artwork(asset, None, if side < 200 { 6. } else { 10. });
    }
    let fit = if matches!(style, CoverImage::AuroraScrim { .. }) {
        ObjectFit::Fill
    } else {
        ObjectFit::Cover
    };
    let corners = if style == CoverImage::Blurred {
        Corners::all(px(12.))
    } else {
        Corners::default()
    };
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            if !bounds.intersects(&window.content_mask().bounds) {
                return;
            }
            if let Some(image) = window.use_asset::<CoverAsset>(&asset, cx).flatten() {
                let image_bounds = fit.get_bounds(bounds, image.size(0));
                if let Err(error) =
                    window.paint_image(bounds, image_bounds, corners, image, 0, false)
                {
                    log::debug!("Could not draw artwork backdrop: {error:#}");
                }
            }
        },
    )
    .size_full()
    .into_any_element()
}

fn theater_artwork(
    source: SharedString,
    style: CoverImage,
    look: crate::lyrics_data::Look,
    elapsed: u64,
    animate: bool,
) -> Canvas<()> {
    let asset = (source, style);
    let at = Instant::now();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let Some(image) = window.use_asset::<CoverAsset>(&asset, cx).flatten() else {
                return;
            };
            let speed = f32::from(look.speed) / 700.;
            let seconds = elapsed as f32 / 1000.
                + if animate {
                    at.elapsed().as_secs_f32()
                } else {
                    0.
                };
            let phase = seconds * speed;
            let depth = (f32::from(look.depth) / 200.).clamp(0., 0.65);
            let shift = point(
                bounds.size.width * (phase.sin() * depth * 0.11),
                bounds.size.height * ((phase * 0.73).cos() * depth * 0.08),
            );
            let inset = point(bounds.size.width * 0.10, bounds.size.height * 0.10);
            let overscan = Bounds::new(
                bounds.origin - inset + shift,
                size(
                    bounds.size.width + inset.x * 2.,
                    bounds.size.height + inset.y * 2.,
                ),
            );
            let image_bounds = ObjectFit::Cover.get_bounds(overscan, image.size(0));
            let _ = window.paint_image(bounds, image_bounds, Corners::default(), image, 0, false);
            if animate {
                window.request_animation_frame();
            }
        },
    )
    .size_full()
}

fn thumbnail_artwork(
    preview: (SharedString, CoverImage),
    full_size: Option<(SharedString, CoverImage)>,
    radius: f32,
) -> AnyElement {
    let fade = matches!(preview.1, CoverImage::Thumbnail(side) if side >= 640);
    let radius = px(radius);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            if !bounds.intersects(&window.content_mask().bounds) {
                return;
            }
            let image = full_size
                .as_ref()
                .and_then(|asset| window.use_asset::<CoverAsset>(asset, cx).flatten())
                .or_else(|| window.use_asset::<CoverAsset>(&preview, cx).flatten());
            let corners = Corners::all(radius);
            if let Some(image) = image {
                let image_bounds = ObjectFit::Cover.get_bounds(bounds, image.size(0));
                match window.paint_image(bounds, image_bounds, corners, image, 0, false) {
                    Ok(()) => {
                        if fade {
                            let opacity =
                                motion::cover_opacity(&preview.0, window, cx.reduce_motion());
                            if opacity < 0.995 {
                                window.paint_quad(PaintQuad {
                                    corner_radii: corners,
                                    ..fill(
                                        bounds,
                                        motion::rgba_f32(palette().surface, 1. - opacity),
                                    )
                                });
                            }
                        }
                        return;
                    }
                    Err(error) => log::debug!("Could not draw cover art: {error:#}"),
                }
            }

            let colors = palette();
            window.paint_quad(PaintQuad {
                corner_radii: corners,
                ..fill(
                    bounds,
                    linear_gradient(
                        135.,
                        linear_color_stop(rgb(colors.glow), 0.),
                        linear_color_stop(rgb(colors.surface), 1.),
                    ),
                )
            });
            let note = size(px(19.), px(19.));
            let _ = window.paint_svg(
                Bounds::new(
                    bounds.center() - point(note.width / 2., note.height / 2.),
                    note,
                ),
                "icons/note.svg".into(),
                None,
                TransformationMatrix::unit(),
                rgb(colors.muted).into(),
                cx,
            );
        },
    )
    .size_full()
    .into_any_element()
}

fn cover_source(track: &Track) -> SharedString {
    #[cfg(feature = "benchmark")]
    if let Some(cover) = track.thumbnail.strip_prefix("benchmark:")
        && embedded_cover(cover).is_some()
    {
        return cover.to_owned().into();
    }
    if track.thumbnail.starts_with("https://") {
        track.thumbnail.clone().into()
    } else {
        let embedded = format!("covers/{}.jpg", track.id);
        if embedded_cover(&embedded).is_some() || !valid_video_id(&track.id) {
            embedded.into()
        } else {
            format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", track.id).into()
        }
    }
}

fn larger_music_thumbnail(source: &SharedString, side: u32) -> Option<SharedString> {
    let path = source.strip_prefix("https://lh3.googleusercontent.com/")?;
    let (key, options) = path.rsplit_once('=')?;
    let mut options = options.splitn(3, '-');
    let width: u32 = options.next()?.strip_prefix('w')?.parse().ok()?;
    let height: u32 = options.next()?.strip_prefix('h')?.parse().ok()?;
    if key.is_empty() || width == 0 || height == 0 || width != height || width >= side {
        return None;
    }
    let mut url = format!("https://lh3.googleusercontent.com/{key}=w{side}-h{side}");
    if let Some(options) = options.next() {
        url.push('-');
        url.push_str(options);
    }
    Some(url.into())
}

fn cover(track: &Track, side: u32) -> AnyElement {
    let source = cover_source(track);
    let downloadable = source.starts_with("https://");
    if !downloadable && embedded_cover(&source).is_none() {
        return artwork(&source);
    }
    let youtube_preview = source.starts_with("covers/")
        || (source.starts_with("https://i.ytimg.com/vi/") && source.ends_with("/mqdefault.jpg"));
    let full_size = if side >= 640 && youtube_preview && valid_video_id(&track.id) {
        Some((
            format!("https://i.ytimg.com/vi/{}/maxresdefault.jpg", track.id).into(),
            CoverImage::VideoStill(side),
        ))
    } else if side >= 640 {
        larger_music_thumbnail(&source, side).map(|url| (url, CoverImage::Thumbnail(side)))
    } else {
        None
    };
    let radius = if side >= 640 {
        14.
    } else if side > 144 {
        10.
    } else {
        6.
    };
    thumbnail_artwork((source, CoverImage::Thumbnail(side)), full_size, radius)
}

fn valid_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn collection_art(tracks: &[Track]) -> AnyElement {
    if tracks.is_empty() {
        return artwork("sona-wave.jpg");
    }
    let mut albums = HashSet::new();
    let covers = tracks
        .iter()
        .filter(|track| {
            let key = if track.album.is_empty() {
                &track.title
            } else {
                &track.album
            };
            albums.insert((track.artist.as_str(), key.as_str()))
        })
        .take(4)
        .collect::<Vec<_>>();
    if covers.len() == 4 {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_px()
            .children(covers.chunks(2).map(|pair| {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_px()
                    .children(pair.iter().map(|track| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(cover(track, 144))
                    }))
            }))
            .into_any_element()
    } else {
        cover(&tracks[0], 320)
    }
}

fn artist_banner(artist: &ArtistProfile, compact: bool) -> Div {
    let banner = if artist.banner.is_empty() {
        &artist.avatar
    } else {
        &artist.banner
    };
    div()
        .relative()
        .w_full()
        .h(px(if compact { 154. } else { 205. }))
        .rounded_xl()
        .overflow_hidden()
        .bg(linear_gradient(
            115.,
            linear_color_stop(rgb(palette().panel), 0.),
            linear_color_stop(
                rgb(theme::mix_color(palette().glow, palette().wave, 0.3)),
                1.,
            ),
        ))
        .when(!banner.is_empty(), |hero| {
            hero.child(div().absolute().size_full().child(asset_artwork(
                banner.to_owned().into(),
                CoverImage::Thumbnail(720),
            )))
        })
        .child(div().absolute().size_full().bg(linear_gradient(
            24.,
            linear_color_stop(rgba(0x0b0a15eb), 0.),
            linear_color_stop(rgba(0x10101816), 0.94),
        )))
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .justify_end()
                .p_4()
                .when(compact, |body| body.pr(px(62.)))
                .child(
                    title(artist.name.clone(), if compact { 30. } else { 36. })
                        .line_height(px(if compact { 36. } else { 42. }))
                        .truncate()
                        .text_color(rgb(0xffffff)),
                )
                .when(!artist.listeners.is_empty(), |body| {
                    body.child(caption(artist.listeners.clone()).text_color(rgb(0xe3deea)))
                }),
        )
}

fn release_header(name: &str, subtitle: &str, image: &str) -> Div {
    div()
        .relative()
        .w_full()
        .rounded_xl()
        .overflow_hidden()
        .bg(rgb(palette().surface))
        .child(
            div()
                .absolute()
                .size_full()
                .opacity(0.35)
                .child(if image.starts_with("https://") {
                    asset_artwork(image.to_owned().into(), CoverImage::Blurred).into_any_element()
                } else {
                    artwork("sona-wave.jpg")
                }),
        )
        .child(
            div()
                .relative()
                .flex()
                .items_end()
                .gap_3()
                .p_4()
                .child(
                    div()
                        .size(px(104.))
                        .flex_none()
                        .overflow_hidden()
                        .rounded_md()
                        .child(artwork(image)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(title(name.to_owned(), 25.))
                        .when(!subtitle.is_empty(), |text| {
                            text.child(caption(subtitle.to_owned()))
                        }),
                ),
        )
}

fn lyric_marks(version: Option<&lyrics::Version>, offset: i32) -> Vec<(u64, u64, bool)> {
    use crate::lyrics_data::SectionKind;
    let millis = |seconds: f64| (seconds * 1_000. + f64::from(offset)).max(0.) as u64;
    version
        .into_iter()
        .flat_map(|version| version.sections())
        .take(80)
        .map(|section| {
            (
                millis(section.start),
                section.end.map_or(u64::MAX, millis),
                section.kind == SectionKind::Chorus,
            )
        })
        .collect()
}

fn time(ms: u64) -> String {
    let secs = ms / 1_000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

impl Sona {
    fn header(
        &self,
        label: impl Into<SharedString>,
        back: bool,
        scroll: Option<ScrollHandle>,
        cx: &Context<Self>,
    ) -> Div {
        let home = !back && self.tab == Tab::Home;
        let label = if home { "Sona".into() } else { label.into() };
        let colors = palette();
        div()
            .relative()
            .flex()
            .items_center()
            .h(px(if back { 50. } else { 54. }))
            .flex_none()
            .pl(px(if back { 5. } else { PAGE_GUTTER }))
            .pr_2()
            .gap(px(if back { 4. } else { 8. }))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(colors.chrome), 0.),
                linear_color_stop(rgb(colors.background), 1.),
            ))
            .border_b_1()
            .border_color(motion::rgba_f32(colors.outline, 0.34))
            .when_some(scroll, |row, handle| {
                row.child(motion::sticky_header_scrim(handle).absolute().inset_0())
            })
            .when(back, |row| {
                row.child(
                    control("back", "icons/back.svg", palette().text).on_click(cx.listener(
                        |this, _, _, cx| {
                            media::haptic(0);
                            this.back();
                            cx.notify();
                        },
                    )),
                )
            })
            .when(home, |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(40.))
                        .h(px(29.))
                        .flex_none()
                        .rounded(px(7.))
                        .bg(rgb(palette().active))
                        .border_1()
                        .border_color(rgb(palette().outline))
                        .child(
                            svg()
                                .path("sona-logo.svg")
                                .w(px(31.))
                                .h(px(23.))
                                .text_color(rgb(palette().accent)),
                        ),
                )
            })
            .child(
                title(label, if home || back { 20. } else { 25. })
                    .line_height(px(31.))
                    .min_w_0()
                    .flex_1()
                    .truncate(),
            )
            .when(!back, |row| {
                let unread = self.has_unread_shares();
                row.child(
                    control(
                        "inbox",
                        "icons/bell.svg",
                        if unread {
                            palette().accent
                        } else {
                            palette().muted
                        },
                    )
                    .when(unread, |button| {
                        button.child(
                            div()
                                .absolute()
                                .top(px(10.))
                                .right(px(10.))
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(palette().accent)),
                        )
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open(Page::Notifications);
                        cx.notify();
                    })),
                )
                .child(
                    control("appearance", "icons/settings.svg", palette().muted).on_click(
                        cx.listener(|this, _, _, cx| {
                            media::haptic(0);
                            if !this.font_previews_loaded {
                                let remaining = fonts::UiFont::OPTIONS
                                    .into_iter()
                                    .filter(|font| !this.loaded_fonts.contains(font));
                                this.font_previews_loaded =
                                    fonts::load_ui_font_previews(cx.text_system(), remaining)
                                        .is_ok();
                            }
                            this.open(Page::Settings);
                            cx.notify();
                        }),
                    ),
                )
            })
    }

    fn tab_bar(&self, side: bool, cx: &Context<Self>) -> Div {
        let tabs = [
            (Tab::Home, "Home", "icons/home-outline.svg"),
            (Tab::Search, "Search", "icons/search.svg"),
            (Tab::Library, "Library", "icons/library.svg"),
            (Tab::Profile, "Profile", "icons/person.svg"),
        ];
        div()
            .relative()
            .flex_none()
            .flex()
            .when(side, |rail| {
                rail.w(px(76.))
                    .h_full()
                    .flex_col()
                    .justify_center()
                    .gap_2()
                    .px_2()
                    .bg(rgb(palette().chrome))
                    .border_r_1()
                    .border_color(rgb(palette().border))
            })
            .when(!side, |rail| {
                rail.h(px(52.))
                    .w_full()
                    .max_w(px(720.))
                    .mx_auto()
                    .items_center()
                    .child(div().absolute().top_0().left_0().right_0().h(px(2.)).child(
                        motion::sliding_pill_rail(
                            "main-tab-pill",
                            self.tab.index() as usize,
                            tabs.len(),
                            Some(22.),
                            2.,
                            rgb(palette().accent).into(),
                        ),
                    ))
            })
            .children(tabs.into_iter().map(|(tab, name, glyph)| {
                let selected = self.tab == tab;
                let key = motion::hash_tag_str("tab:", name);
                let foreground = if selected {
                    palette().accent
                } else {
                    palette().muted
                };
                div()
                    .id(name)
                    .relative()
                    .overflow_hidden()
                    .when(side, |item| {
                        item.h(px(54.))
                            .flex_none()
                            .rounded(px(9.))
                            .when(selected, |item| item.bg(rgb(palette().active)))
                    })
                    .when(!side, |item| item.flex_1().h_full())
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(rgb(foreground))
                    .child(icon(glyph, foreground, 20.))
                    .child(name)
                    .child(motion::tactile_layer(key, px(10.), palette().accent, 0.10))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        gpui_mobile::hide_keyboard();
                        media::haptic(0);
                        let was_same_root = this.tab == tab && this.pages.is_empty();
                        if was_same_root {
                            this.tab_scroll_follow.scroll_to_y(0.0);
                            cx.notify();
                            return;
                        }
                        this.tab_scroll_follow.cancel();
                        let delta = (tab.index() - this.tab.index()).clamp(-1, 1);
                        let direction = if this.pages.is_empty() {
                            NavDirection::Tab(delta)
                        } else {
                            NavDirection::Pop
                        };
                        this.tab = tab;
                        this.discard_library_import();
                        this.pages.clear();
                        this.color_picker = None;
                        this.theme_to_save = None;
                        this.navigation.start(direction);
                        this.track_menu = None;
                        this.queue_drag = None;
                        this.close_playback_picker();
                        this.playlist_seed = None;
                        this.update_back();
                        if tab == Tab::Profile {
                            this.refresh_profile(cx);
                        }
                        cx.notify();
                    }))
            }))
    }

    fn transport(&self, compact: bool, cx: &Context<Self>) -> Div {
        let Some(playback) = self.player_snapshot() else {
            return div();
        };
        let target = self.playback_target();
        let plays = playback.playing || playback.buffering && playback.wants_play;
        let repeat = playback.repeat;
        let endless = self.endless_active(target);
        let toggle_key = motion::hash_str("transport-toggle");
        let play_size = if compact { 54. } else { 68. };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .when(!self.playback_controls_available(), |row| row.opacity(0.5))
            .child(
                control(
                    "shuffle",
                    if endless {
                        "icons/infinity.svg"
                    } else {
                        "icons/shuffle.svg"
                    },
                    if playback.shuffle || endless {
                        palette().accent
                    } else {
                        palette().muted
                    },
                )
                .when(playback.shuffle || endless, |button| {
                    button.bg(motion::rgba_f32(palette().accent, 0.10))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    media::haptic(0);
                    this.playback_command(target, "shuffle", 0, cx)
                })),
            )
            .child(
                control("previous", "icons/prev.svg", palette().text).on_click(cx.listener(
                    move |this, _, _, cx| {
                        media::haptic(0);
                        this.playback_command(target, "previous", 0, cx)
                    },
                )),
            )
            .child(
                div()
                    .id("toggle")
                    .relative()
                    .overflow_hidden()
                    .flex_none()
                    .size(px(play_size))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(linear_gradient(
                        145.,
                        linear_color_stop(
                            rgb(theme::mix_color(palette().accent, 0xffffff, 0.22)),
                            0.,
                        ),
                        linear_color_stop(rgb(palette().accent), 1.),
                    ))
                    .border_1()
                    .border_color(motion::rgba_f32(palette().text, 0.16))
                    .child(motion::playback_glyph(
                        "transport-play-pause",
                        plays,
                        if compact { 21. } else { 24. },
                        palette().on_accent,
                    ))
                    .child(motion::tactile_layer(
                        toggle_key,
                        px(play_size * 0.5),
                        palette().on_accent,
                        0.16,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        media::haptic(1);
                        this.playback_command(target, "toggle", 0, cx)
                    })),
            )
            .child(
                control("next", "icons/next.svg", palette().text).on_click(cx.listener(
                    move |this, _, _, cx| {
                        media::haptic(0);
                        this.playback_command(target, "next", 0, cx)
                    },
                )),
            )
            .child(
                control(
                    "repeat",
                    "icons/repeat.svg",
                    if repeat != 0 {
                        palette().accent
                    } else {
                        palette().muted
                    },
                )
                .relative()
                .when(repeat != 0, |button| {
                    button.bg(motion::rgba_f32(palette().accent, 0.10))
                })
                .when(repeat == 1, |button| {
                    button.child(
                        div()
                            .absolute()
                            .bottom(px(4.))
                            .right(px(7.))
                            .text_size(px(10.))
                            .text_color(rgb(palette().accent))
                            .child("1"),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    media::haptic(0);
                    this.playback_command(target, "repeat", 0, cx)
                })),
            )
    }

    fn mini_player(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let target = self.mini_playback_target();
        let playback = self.snapshot_for(target)?;
        let track = playback.track()?;
        let plays = playback.playing || playback.buffering && playback.wants_play;
        let duration = playback.duration.max(u64::from(track.duration) * 1_000);
        let anchor_ms = playback.elapsed();
        let anchor_at = Instant::now();
        let bar = surface()
            .id("miniplayer")
            .relative()
            .mx(px(14.))
            .mt(px(7.))
            .mb(px(5.))
            .flex_none()
            .h(px(56.))
            .overflow_hidden()
            .flex()
            .items_center()
            .border_color(motion::rgba_f32(palette().outline, 0.74))
            .bg(linear_gradient(
                125.,
                linear_color_stop(rgb(palette().active), 0.),
                linear_color_stop(rgb(palette().elevated), 1.),
            ))
            .child(
                div()
                    .id("open-player")
                    .relative()
                    .overflow_hidden()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .pl_2()
                    .h_full()
                    .child(
                        div()
                            .size(px(40.))
                            .rounded(px(7.))
                            .overflow_hidden()
                            .flex_none()
                            .child(cover(track, 144)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                title(track.title.clone(), 14.)
                                    .line_height(px(18.))
                                    .truncate(),
                            )
                            .child(
                                caption(if target == PlaybackTarget::Pc {
                                    format!("{} · Windows PC", track.artist)
                                } else {
                                    track.artist.clone()
                                })
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .truncate(),
                            ),
                    )
                    .child(motion::tactile_layer(
                        motion::hash_str("miniplayer-open"),
                        px(11.),
                        palette().accent,
                        0.10,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        media::haptic(0);
                        this.open(Page::NowPlaying);
                        this.select_playback_target(target, cx);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("mini-toggle")
                    .relative()
                    .overflow_hidden()
                    .flex_none()
                    .size(px(44.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(motion::playback_glyph(
                        "mini-play-pause",
                        plays,
                        21.,
                        palette().accent,
                    ))
                    .child(motion::tactile_layer(
                        motion::hash_str("miniplayer-toggle"),
                        px(22.),
                        palette().accent,
                        0.13,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        media::haptic(1);
                        this.select_playback_target(target, cx);
                        this.playback_command(target, "toggle", 0, cx);
                    })),
            )
            .child(
                control("mini-next", "icons/next.svg", palette().muted)
                    .mr_1()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        media::haptic(0);
                        this.playback_command(target, "next", 0, cx);
                    })),
            )
            .child(
                motion::smooth_progress_strip(anchor_ms, anchor_at, duration, playback.playing)
                    .absolute()
                    .bottom_0()
                    .left(px(8.))
                    .right(px(8.))
                    .h(px(2.)),
            );

        if self.saved.reduce_motion {
            Some(bar.into_any_element())
        } else {
            Some(motion::enter_from_below(
                "miniplayer-appear",
                false,
                12.,
                200,
                bar.into_any_element(),
            ))
        }
    }

    fn empty_player(&self, label: &'static str, cx: &Context<Self>) -> AnyElement {
        let status = match self.playback_target() {
            PlaybackTarget::Phone => "Nothing playing on this phone",
            PlaybackTarget::Pc if self.player_snapshot().is_some() => "Nothing playing on the PC",
            PlaybackTarget::Pc => "Windows PC is unavailable",
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.header(label, true, None, cx))
            .child(
                div()
                    .flex_1()
                    .px_5()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(emblem("icons/note.svg", 72., false))
                    .child(section_title(status).text_center())
                    .child(
                        pill("find-to-play", "Find music", "icons/search.svg", true).on_click(
                            cx.listener(|this, _, window, cx| this.focus_search(window, cx)),
                        ),
                    )
                    .children(self.playback_devices(cx)),
            )
            .into_any_element()
    }

    fn refresh_playback_artwork(&mut self, cx: &mut Context<Self>) {
        if self.artwork_request {
            return;
        }
        let Some(track) = self.player_snapshot().and_then(Snapshot::track) else {
            return;
        };
        let album = &track.album_id;
        if album.is_empty()
            || self.playback_artwork.iter().any(|entry| {
                entry.album == *album
                    && (entry.source.is_some()
                        || entry.fetched_at.elapsed() < Duration::from_secs(30))
            })
        {
            return;
        }
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let album = album.clone();
        self.artwork_request = true;
        let fetch = cx.background_spawn(async move {
            let source = catalog
                .fetch_album_cover(&album)
                .ok()
                .flatten()
                .map(SharedString::from);
            AlbumArtwork {
                album,
                source,
                fetched_at: Instant::now(),
            }
        });
        cx.spawn(async move |entity, cx| {
            let artwork = fetch.await;
            let _ = entity.update(cx, |this, cx| {
                this.artwork_request = false;
                this.playback_artwork
                    .retain(|entry| entry.album != artwork.album);
                if this.playback_artwork.len() >= 24 {
                    this.playback_artwork.pop_front();
                }
                this.playback_artwork.push_back(artwork);
                cx.notify();
            });
        })
        .detach();
    }

    fn playback_album_artwork(&self, track: &Track) -> Option<SharedString> {
        self.playback_artwork
            .iter()
            .find(|entry| entry.album == track.album_id)
            .and_then(|entry| entry.source.clone())
    }

    fn player_artwork(
        &self,
        track: &Track,
        side: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let preview = cover_source(track);
        let album = self.playback_album_artwork(track);
        let source = album.as_ref().unwrap_or(&preview);
        let pixels = if side * window.scale_factor() > 960. {
            1440
        } else {
            960
        };
        let enlarged = larger_music_thumbnail(source, pixels);
        let stand_in = (album.is_none()
            && valid_video_id(&track.id)
            && (preview.starts_with("https://i.ytimg.com/vi/") || preview.starts_with("covers/")))
        .then(|| format!("https://i.ytimg.com/vi/{}/maxresdefault.jpg", track.id).into());
        let artwork = enlarged
            .into_iter()
            .chain(album)
            .chain(stand_in)
            .find_map(|source| {
                let style = if source.ends_with("/maxresdefault.jpg") {
                    CoverImage::VideoStill(pixels)
                } else {
                    CoverImage::Player(pixels)
                };
                window
                    .use_asset::<CoverAsset>(&(source.clone(), style), cx)
                    .flatten()
                    .map(|image| (source, image))
            });
        let opacity = artwork.as_ref().map_or(0., |(source, _)| {
            motion::cover_opacity(source, window, self.saved.reduce_motion)
        });
        div()
            .relative()
            .size_full()
            .when(opacity < 1., |art| art.child(cover(track, 480)))
            .when_some(artwork, |art, (_, image)| {
                art.child(
                    img(image)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .rounded(px(15.))
                        .object_fit(ObjectFit::Cover)
                        .opacity(opacity),
                )
            })
    }

    fn now_playing(
        &self,
        available: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(playback) = self.player_snapshot() else {
            return self.empty_player("Now playing", cx);
        };
        let Some(track) = playback.track() else {
            return self.empty_player("Now playing", cx);
        };
        let target = self.playback_target();
        let liked = self.is_liked(track);
        let to_like = track.clone();
        let for_menu = track.clone();
        let credits = track.credits_cow();
        let artist = credits.first().filter(|_| self.catalog.is_some()).cloned();
        let release = track.album_release().filter(|_| self.catalog.is_some());
        let duration = playback.duration.max(u64::from(track.duration) * 1_000);
        let elapsed = playback.elapsed();
        let anchor_at = Instant::now();
        let width = f32::from(available.width);
        let height = f32::from(available.height);
        let wide = width >= 620. && (height < 600. || width > height);
        let inset = if wide { 24. } else { 22. };
        let compact = !wide && height < 670.;
        let cover_side = if wide {
            (width * 0.42 - 40.).min(height - 74.).clamp(128., 400.)
        } else {
            (width - inset * 2.)
                .min((height - if compact { 350. } else { 338. }).max(142.))
                .clamp(128., 420.)
        };
        let extra_space = (height - cover_side - 350.).clamp(0., 130.);
        let view_np = cx.entity();
        let header_row = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(48.))
            .child(
                control("close-player", "icons/chevron-down.svg", palette().text).on_click(
                    cx.listener(|this, _, _, cx| {
                        media::haptic(0);
                        this.back();
                        cx.notify();
                    }),
                ),
            )
            .child(self.playback_device_button(false, cx).map_or_else(
                || {
                    title("Now Playing", 15.)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette().heading))
                        .into_any_element()
                },
                |button| button.rounded_full().text_size(px(13.)).into_any_element(),
            ))
            .child(
                control("player-menu", "icons/dots.svg", palette().text).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.open_track_menu(for_menu.clone());
                        cx.notify();
                    },
                )),
            );

        let art_stage = div().flex_none().child({
            let playing = playback.playing || playback.buffering && playback.wants_play;
            let inset = if playing { 0. } else { 3. };
            let card = div()
                .relative()
                .mx_auto()
                .size(px(cover_side - inset * 2.))
                .child(
                    canvas(
                        |_, _, _| {},
                        |bounds, _, window, cx| {
                            raster::paint_card_shadow_lg(bounds, px(16.), window, cx);
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(
                    div()
                        .relative()
                        .size_full()
                        .overflow_hidden()
                        .rounded(px(16.))
                        .border_1()
                        .border_color(rgba(0xffffff29))
                        .bg(rgb(palette().surface))
                        .child(self.player_artwork(track, cover_side, window, cx)),
                );
            let art = if self.saved.reduce_motion {
                card.into_any_element()
            } else {
                card.with_spring(
                    "np-art-presence",
                    SpringAnimation::new(SpringConfig::new(260., 24., 1.)).to(inset),
                    move |el, pad| el.size(px(cover_side - pad * 2.)),
                )
                .into_any_element()
            };
            div()
                .h(px(cover_side))
                .when(wide, |art| art.w(px(cover_side)))
                .when(!wide, |art| art.w_full())
                .flex()
                .items_center()
                .justify_center()
                .child(art)
        });

        let playing = playback.playing;
        let (shown_elapsed, is_scrubbing) = {
            let mut scrub = self.scrub.borrow_mut();
            (
                scrub.elapsed_override(elapsed, duration).unwrap_or(elapsed),
                scrub.dragging,
            )
        };
        let scrub_state = self.scrub.clone();
        let seek_entity = cx.entity();

        let artist_label = caption(track.artist.clone())
            .text_size(px(15.))
            .line_height(px(20.))
            .min_w_0()
            .truncate();
        let artist_label = if let Some(credit) = artist {
            div()
                .id("now-playing-artist")
                .h(px(32.))
                .flex()
                .items_center()
                .gap(px(5.))
                .child(artist_label)
                .child(icon("icons/forward.svg", palette().muted, 11.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    media::haptic(0);
                    this.artist(credit.browse_id.clone(), credit.name.clone(), cx);
                }))
                .into_any_element()
        } else {
            artist_label.into_any_element()
        };
        let track_title = title(track.title.clone(), if wide || compact { 27. } else { 30. })
            .id("now-playing-title")
            .line_height(px(if wide || compact { 32. } else { 36. }))
            .line_clamp(2)
            .when_some(release, |label, release| {
                let artist = track.artist.clone();
                label.on_click(cx.listener(move |this, _, _, cx| {
                    media::haptic(0);
                    this.album(
                        release.browse_id.clone(),
                        release.title.clone(),
                        artist.clone(),
                        release.thumbnail.clone(),
                        cx,
                    );
                }))
            });
        let controls = div()
            .flex()
            .flex_1()
            .min_w_0()
            .flex_col()
            .gap(px(if wide {
                5.
            } else if compact {
                8.
            } else {
                13.
            }))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(track_title)
                            .child(artist_label),
                    )
                    .child(
                        control(
                            "like-playing",
                            if liked {
                                "icons/heart-filled.svg"
                            } else {
                                "icons/heart-outline.svg"
                            },
                            palette().accent,
                        )
                        .bg(motion::rgba_f32(
                            palette().accent,
                            if liked { 0.16 } else { 0.07 },
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            media::haptic(1);
                            this.like(to_like.clone(), cx);
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div().id("now-playing-scrub").child(
                            motion::interactive_scrub_bar(
                                scrub_state,
                                elapsed,
                                anchor_at,
                                duration,
                                playing,
                                lyric_marks(
                                    self.lyrics_version(&track.id).as_deref(),
                                    self.saved
                                        .lyrics
                                        .get(&track.id)
                                        .map_or(self.saved.lyrics_offset_ms, |p| p.offset_ms),
                                ),
                                Rc::new(move |target_ms, _, cx| {
                                    let _ = seek_entity.update(cx, |this, cx| {
                                        this.playback_command(target, "seek", target_ms, cx);
                                        cx.notify();
                                        cx.spawn(async move |entity, cx| {
                                            cx.background_executor()
                                                .timer(Duration::from_secs(1))
                                                .await;
                                            let _ = entity.update(cx, |this, cx| {
                                                if this.current_page() == Some(Page::NowPlaying) {
                                                    cx.notify();
                                                }
                                            });
                                        })
                                        .detach();
                                    });
                                }),
                            )
                            .w_full()
                            .h(px(if wide || compact {
                                30.
                            } else {
                                36.
                            })),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(caption(time(shown_elapsed)).text_size(px(12.)).when(
                                is_scrubbing,
                                |lbl| {
                                    lbl.font_weight(FontWeight::BOLD)
                                        .text_color(rgb(palette().accent))
                                },
                            ))
                            .child(
                                caption(if self.saved.playback.show_remaining {
                                    format!("−{}", time(duration.saturating_sub(shown_elapsed)))
                                } else {
                                    time(duration)
                                })
                                .id("player-time-display")
                                .text_size(px(12.))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.saved.playback.show_remaining =
                                            !this.saved.playback.show_remaining;
                                        this.save(cx);
                                        media::haptic(0);
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            .child(self.transport(wide, cx).when(!wide, |row| row.my_1()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        pill("open-lyrics", "Lyrics Theater", "icons/lyrics.svg", false)
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| {
                                media::haptic(0);
                                this.open(Page::Lyrics);
                                this.lyric_controls = false;
                                this.lyric_layout = None;
                                this.lyric_follow = None;
                                this.lyric_manual_until = None;
                                this.lyric_active = None;
                                this.lyric_emphasis = (None, None, Instant::now());
                                this.load_lyrics(false, cx);
                                cx.notify();
                            })),
                    )
                    .when(target == PlaybackTarget::Phone, |row| {
                        row.child(
                            pill("open-queue", "Queue", "icons/queue.svg", false)
                                .flex_1()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    media::haptic(0);
                                    this.open(Page::Queue);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .children(self.playback_device_feedback().map(caption))
            .when(playback.buffering, |column| {
                column.child(caption("Buffering…"))
            })
            .when_some(playback.error.clone(), |column, error| {
                column.child(caption(error))
            });
        let body = div()
            .flex()
            .gap(px(if wide { 30. } else { 16. + extra_space * 0.10 }))
            .when(wide, |row| row.items_center())
            .when(!wide, |column| column.flex_col())
            .child(art_stage)
            .child(controls);

        let scroll = &self.pages.last().expect("now playing is open").scroll;
        let content = div()
            .id("now-playing-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .child(motion::SwipeDismissY::new(
                "np-swipe-dismiss",
                86.,
                54. ..380.,
                self.saved.reduce_motion,
                move |_, cx| {
                    let _ = view_np.update(cx, |this, cx| {
                        if this.current_page() == Some(Page::NowPlaying)
                            && this.track_menu.is_none()
                        {
                            this.back();
                            cx.notify();
                        }
                    });
                },
                div()
                    .max_w(px(if wide {
                        920.
                    } else {
                        (cover_side + inset * 2.).max(width.min(360.))
                    }))
                    .mx_auto()
                    .w_full()
                    .px(px(inset))
                    .pb(px(if wide { 10. } else { 20. }))
                    .flex()
                    .flex_col()
                    .gap(px(if wide { 4. } else { 10. + extra_space * 0.15 }))
                    .child(header_row)
                    .child(body)
                    .into_any_element(),
            ))
            .into_any_element();

        div()
            .id("now-playing")
            .relative()
            .size_full()
            .child(
                div().absolute().inset_0().child(asset_artwork(
                    self.playback_album_artwork(track)
                        .unwrap_or_else(|| cover_source(track)),
                    CoverImage::AuroraScrim {
                        background: palette().background,
                        top: palette().chrome,
                    },
                )),
            )
            .child(motion::elastic_scroll(
                "now-playing-elastic",
                scroll.clone(),
                self.saved.reduce_motion,
                content,
            ))
            .into_any_element()
    }

    fn lyrics_version(&self, id: &str) -> Option<Arc<lyrics::Version>> {
        let entry = self.lyric_loader.as_ref()?.entry(id)?;
        let selected = self
            .saved
            .lyrics
            .get(id)
            .and_then(|entry| entry.version.as_deref());
        entry
            .versions()
            .find(|version| Some(version.id.as_str()) == selected)
            .or_else(|| {
                entry
                    .versions()
                    .min_by_key(|version| (version.instrumental, !version.synced()))
            })
            .cloned()
    }

    fn lyric_at_playback(&self) -> Option<(Arc<lyrics::Version>, f64)> {
        let playback = self.player_snapshot()?;
        let track = playback.track()?;
        let version = self.lyrics_version(&track.id)?;
        let offset = self
            .saved
            .lyrics
            .get(&track.id)
            .map_or(self.saved.lyrics_offset_ms, |pref| pref.offset_ms);
        let lead = self.theater_look().lead_ms;
        let elapsed = playback.elapsed() as f64 / 1000.;
        let time = elapsed + (f64::from(lead) - f64::from(offset)) / 1000.;
        Some((version, time))
    }

    fn next_lyric_poll(&self) -> u64 {
        if self.lyric_controls {
            return 120;
        }
        let Some((version, time)) = self.lyric_at_playback() else {
            return 120;
        };
        let index = version.active_line(time).map_or(0, |index| index + 1);
        version
            .lines
            .get(index)
            .and_then(|line| line.time)
            .map_or(120, |at| {
                ((at - time) * 1000.).ceil().clamp(8., 120.) as u64
            })
    }

    fn theater(
        &mut self,
        available: Size<Pixels>,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(playback) = self.player_snapshot() else {
            return self.empty_player("Lyrics Theater", cx);
        };
        let Some(track) = playback.track().cloned() else {
            return self.empty_player("Lyrics Theater", cx);
        };
        let active_playback = playback.playing;
        let elapsed = playback.elapsed();
        let duration = playback.duration.max(u64::from(track.duration) * 1_000);
        let target = self.playback_target();
        let track_id = track.id.clone();
        let preference = self.saved.lyrics.get(&track_id);
        let offset = preference.map_or(self.saved.lyrics_offset_ms, |preference| {
            preference.offset_ms
        });
        let lyric_playback = self.lyric_at_playback();
        let active = lyric_playback
            .as_ref()
            .and_then(|(version, time)| version.active_line(*time));
        let look = self.theater_look();
        let wide = available.width >= px(620.) && available.width > available.height;
        let reading_width = if wide { 690. } else { 580. };
        let inset = if available.width < px(350.) { 12. } else { 18. };
        let scrim_overhang = px(inset) + (available.width - px(reading_width)).max(px(0.)) / 2.;
        let chrome = px(if wide { 125. } else { 179. });
        let measure = (f32::from(available.width) / 390.).clamp(0.87, 1.0);
        let lyric_size = ((f32::from(look.font_size) * 0.78 * measure).round() as u8).clamp(20, 46);
        let focal_fraction = (0.32 + f32::from(look.lines_before.min(3)) * 0.032).min(0.43);
        let lyric_focus = (available.height - chrome).max(px(90.)) * focal_fraction;
        let reduce_motion = self.saved.reduce_motion;
        let now = Instant::now();
        let shown_elapsed = self
            .scrub
            .borrow_mut()
            .elapsed_override(elapsed, duration)
            .unwrap_or(elapsed);
        let manual_paused = self.lyric_manual_until.is_some_and(|until| now < until);
        if !manual_paused {
            self.lyric_manual_until = None;
        }
        if self.lyric_emphasis.1 != active {
            self.lyric_emphasis = (self.lyric_emphasis.1, active, now);
        }
        let (previous_line, current_line, emphasis_changed) = self.lyric_emphasis;
        let emphasis = if reduce_motion || previous_line == current_line {
            1.
        } else {
            let progress = lyrics::transition_progress(
                now.saturating_duration_since(emphasis_changed),
                look.highlight_ms.min(800),
            );
            if progress < 1. {
                window.request_animation_frame();
            }
            progress
        };

        let entry = self
            .lyric_loader
            .as_ref()
            .and_then(|loader| loader.entry(&track_id));
        let available_versions: Vec<_> = entry
            .into_iter()
            .flat_map(|entry| entry.versions().cloned())
            .collect();
        let selected_version = lyric_playback.as_ref().map(|(version, _)| version);
        let (lines, versions) = match selected_version {
            Some(version) => {
                let versions = &available_versions;
                let lines = if version.instrumental {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(title("Instrumental", 27.).text_color(rgb(0xffffff)))
                        .into_any_element()
                } else {
                    let synced = version.synced();
                    let lyric_inset = px(10.);
                    let spacer_count = usize::from(synced);
                    let base_size = f32::from(lyric_size) * if synced { 1. } else { 0.88 };
                    let leading_space =
                        (lyric_focus - lyric_inset - px(base_size * 0.65)).max(px(12.));
                    let trailing_space = (available.height - lyric_focus - chrome).max(px(65.));
                    let top_scrim = motion::rgba_f32(palette().background, 0.55);
                    let bottom_scrim = motion::rgba_f32(palette().background, 0.84);
                    let clear_scrim = motion::rgba_f32(palette().background, 0.0);
                    let layout_changed =
                        self.lyric_layout
                            .as_ref()
                            .is_none_or(|(track, id, size, viewport)| {
                                track != &track_id
                                    || id != &version.id
                                    || *size != lyric_size
                                    || *viewport != available
                            });
                    if layout_changed {
                        self.lyric_layout =
                            Some((track_id.clone(), version.id.clone(), lyric_size, available));
                        self.lyric_scroll
                            .reset(version.lines.len() + spacer_count * 2);
                        self.lyric_active = None;
                        self.lyric_follow = None;
                        self.lyric_scroll.set_scroll_handler(cx.listener(
                            |this, _: &ListScrollEvent, _, cx| {
                                this.lyric_follow = None;
                                this.lyric_active = None;
                                this.lyric_manual_until =
                                    Some(Instant::now() + Duration::from_millis(3500));
                                cx.notify();
                            },
                        ));
                    }
                    let follow_line =
                        (synced && !version.lines.is_empty()).then(|| active.unwrap_or(0));
                    if !self.lyric_controls && !manual_paused && self.lyric_active != follow_line {
                        self.lyric_active = follow_line;
                        self.lyric_follow = follow_line.map(|_| (now, 0.));
                    }
                    if !self.lyric_controls
                        && let (Some(index), Some((started, previous))) =
                            (follow_line, self.lyric_follow)
                    {
                        if !layout_changed
                            && let Some(bounds) =
                                self.lyric_scroll.bounds_for_item(index + spacer_count)
                        {
                            let pane = self.lyric_scroll.viewport_bounds();
                            let desired_top = pane.top() + pane.size.height * focal_fraction
                                - bounds.size.height * 0.5;
                            let distance = bounds.top() + lyric_inset - desired_top;
                            let progress = if reduce_motion {
                                1.
                            } else {
                                lyrics::transition_progress(
                                    now.saturating_duration_since(started),
                                    look.scroll_ms.min(1200),
                                )
                            };
                            let delta = if previous < 1. {
                                distance * ((progress - previous) / (1. - previous))
                            } else {
                                distance
                            };
                            self.lyric_scroll.scroll_by(delta);
                            self.lyric_follow = (progress < 1. && distance.abs() > px(0.6))
                                .then_some((started, progress));
                        } else if started.elapsed() < Duration::from_millis(350) {
                            self.lyric_scroll.scroll_to(ListOffset {
                                item_ix: (index + spacer_count)
                                    .saturating_sub(usize::from(look.lines_before.min(3))),
                                offset_in_item: px(0.),
                            });
                        } else {
                            self.lyric_follow = None;
                        }
                        if self.lyric_follow.is_some() {
                            window.request_animation_frame();
                        }
                    }
                    let view = cx.entity();
                    let visible_version = Arc::clone(version);
                    let track_key = motion::hash_str(&track_id);
                    let scroller = list(self.lyric_scroll.clone(), move |slot, _, cx| {
                        if synced && slot == 0 {
                            return div().h(leading_space).into_any_element();
                        }
                        let index = slot - spacer_count;
                        if index == visible_version.lines.len() {
                            return div().h(trailing_space).into_any_element();
                        }
                        let line = &visible_version.lines[index];
                        view.update(cx, |_, cx| {
                            let seek = line.time.map(|seconds| {
                                ((seconds * 1_000.) + f64::from(offset)).max(0.) as u64
                            });
                            let style_at = |focus| {
                                if !synced {
                                    return (0.94, 0.);
                                }
                                if focus == Some(index) {
                                    return (1., 1.);
                                }
                                let idle = match focus {
                                    Some(focus) if index == focus + 1 => 0.68,
                                    Some(focus) if index < focus => 0.39,
                                    _ => 0.55,
                                };
                                (
                                    (idle * f32::from(look.inactive_opacity) / 55.).clamp(0., 0.95),
                                    0.,
                                )
                            };
                            let (old_opacity, old_highlight) = style_at(previous_line);
                            let (new_opacity, new_highlight) = style_at(current_line);
                            let highlight = motion::lerp(old_highlight, new_highlight, emphasis);
                            let text_color = motion::rgba_f32(
                                0xffffff,
                                motion::lerp(old_opacity, new_opacity, emphasis),
                            );
                            let line_key = track_key.wrapping_add(index as u64);
                            div()
                                .id(("lyric", index))
                                .relative()
                                .overflow_hidden()
                                .w_full()
                                .min_h(px(48.))
                                .py(px(if wide { 8. } else { 12. }))
                                .px(px(if wide { 14. } else { 12. }))
                                .rounded(px(9.))
                                .when(highlight > 0., |row| {
                                    row.bg(linear_gradient(
                                        90.,
                                        linear_color_stop(
                                            motion::rgba_f32(
                                                palette().accent,
                                                (0.055 + f32::from(look.glow) / 900.).min(0.17)
                                                    * highlight,
                                            ),
                                            0.,
                                        ),
                                        linear_color_stop(
                                            motion::rgba_f32(palette().accent, 0.),
                                            1.,
                                        ),
                                    ))
                                })
                                .flex()
                                .items_center()
                                .when_else(
                                    line.text.trim().is_empty(),
                                    |row| {
                                        row.child(
                                            icon("icons/lyrics.svg", palette().accent, 21.)
                                                .opacity(0.25 + 0.75 * highlight),
                                        )
                                    },
                                    |row| {
                                        row.child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_color(text_color)
                                                .text_size(px(base_size))
                                                .font_weight(FontWeight::BOLD)
                                                .line_height(px(base_size * 1.22))
                                                .child(line.text.trim().to_owned()),
                                        )
                                    },
                                )
                                .when(seek.is_some(), |row| {
                                    row.child(motion::tactile_layer(
                                        line_key,
                                        px(12.),
                                        palette().accent,
                                        0.10,
                                    ))
                                })
                                .when_some(seek, |row, seek| {
                                    row.on_click(cx.listener(move |this, _, _, cx| {
                                        media::haptic(0);
                                        this.lyric_manual_until = None;
                                        this.playback_command(target, "seek", seek, cx);
                                        cx.notify();
                                    }))
                                })
                                .into_any_element()
                        })
                    })
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pt(lyric_inset)
                    .pb(px(24.));

                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(scroller)
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left(-scrim_overhang)
                                .right(-scrim_overhang)
                                .h(px(26.))
                                .bg(linear_gradient(
                                    180.,
                                    linear_color_stop(top_scrim, 0.),
                                    linear_color_stop(clear_scrim, 1.),
                                )),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left(-scrim_overhang)
                                .right(-scrim_overhang)
                                .h(px(64.))
                                .bg(linear_gradient(
                                    0.,
                                    linear_color_stop(bottom_scrim, 0.),
                                    linear_color_stop(clear_scrim, 1.),
                                )),
                        )
                        .when(
                            version.synced() && manual_paused && active.is_some(),
                            |box_el| {
                                box_el.child(
                                    div()
                                        .absolute()
                                        .bottom(px(14.))
                                        .left_0()
                                        .right_0()
                                        .flex()
                                        .justify_end()
                                        .pr_2()
                                        .child(
                                            pill(
                                                "follow-lyrics",
                                                "Follow lyrics",
                                                "icons/lyrics.svg",
                                                true,
                                            )
                                            .text_size(px(13.))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    media::haptic(0);
                                                    this.lyric_manual_until = None;
                                                    this.lyric_active = None;
                                                    cx.notify();
                                                }),
                                            ),
                                        ),
                                )
                            },
                        )
                        .into_any_element()
                };
                (lines, Some((version, versions)))
            }
            None => {
                let is_loading = entry.is_some_and(|entry| entry.loading());
                let message = if is_loading {
                    "Finding synced lyrics"
                } else if entry.is_some_and(|entry| entry.failed()) {
                    "Could not load lyrics"
                } else if entry.is_some() {
                    "No lyrics found for this track"
                } else {
                    "Lyrics are unavailable"
                };
                let content = div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .when(is_loading, |col| {
                        col.px_2()
                            .gap_4()
                            .child(motion::lyric_placeholder())
                            .child(caption(message.to_owned()))
                    })
                    .when(!is_loading, |col| {
                        col.items_center()
                            .gap_3()
                            .child(caption(message.to_owned()))
                            .child(
                                pill("retry-lyrics", "Try again", "icons/repeat.svg", false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        media::haptic(0);
                                        this.load_lyrics(true, cx);
                                        cx.notify();
                                    })),
                            )
                    });
                (content.into_any_element(), None)
            }
        };
        let timing = versions.is_some_and(|(version, _)| version.synced());
        let bg_rgb = palette().background;
        let show_aurora = look.scene != crate::lyrics_data::Scene::Contrast;
        let opacity = (f32::from(look.artwork_opacity) / 100.).clamp(0., 1.);
        let shade = (f32::from(look.shade) / 100.).clamp(0., 1.);
        let marks = lyric_marks(selected_version.map(Arc::as_ref), offset);

        let settings_sheet = self.lyric_controls.then(|| {
            let panel = div()
                .id("theater-settings-panel")
                .relative()
                .w_full()
                .max_h((window.viewport_size().height * 0.86).min(px(480.)))
                .rounded_t_xl()
                .border_t_1()
                .border_color(motion::rgba_f32(palette().outline, 0.55))
                .bg(rgb(theme::mix_color(
                    palette().surface,
                    palette().glow,
                    0.25,
                )))
                .px_5()
                .pt_3()
                .pb_6()
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div().w_full().flex().justify_center().pb_1().child(
                                div()
                                    .w(px(36.))
                                    .h(px(4.))
                                    .rounded_full()
                                    .bg(motion::rgba_f32(palette().outline, 0.72)),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(title("Lyrics Theater", 22.))
                                .child(
                                    control(
                                        "close-lyric-controls",
                                        "icons/close.svg",
                                        palette().text,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.lyric_controls = false;
                                            this.lyric_active = None;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                        .child(self.theater_style_controls(cx))
                        .when_some(versions, |column, (version, versions)| {
                            column
                                .child(caption("Lyric version"))
                                .children(versions.iter().map(|candidate| {
                                    let active = candidate.id == version.id;
                                    let id = candidate.id.clone();
                                    let track_id = track_id.clone();
                                    div()
                                        .id(("lyric-version", crate::catalog::key_hash(&id)))
                                        .min_h(px(44.))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px_3()
                                        .rounded_lg()
                                        .bg(rgb(palette().surface))
                                        .child(
                                            caption(format!(
                                                "{} · {}",
                                                candidate.name,
                                                if candidate.synced() {
                                                    "Synced"
                                                } else if candidate.instrumental {
                                                    "Instrumental"
                                                } else {
                                                    "Plain"
                                                }
                                            ))
                                            .truncate(),
                                        )
                                        .when(active, |row| {
                                            row.child(icon(
                                                "icons/check.svg",
                                                palette().accent,
                                                16.,
                                            ))
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let global = this.saved.lyrics_offset_ms;
                                            this.saved
                                                .lyrics
                                                .entry(track_id.clone())
                                                .or_insert_with(|| lyrics::Preference {
                                                    offset_ms: global,
                                                    ..Default::default()
                                                })
                                                .version = Some(id.clone());
                                            this.lyric_active = None;
                                            this.lyric_follow = None;
                                            this.lyric_layout = None;
                                            media::haptic(0);
                                            this.save(cx);
                                            cx.notify();
                                        }))
                                }))
                        })
                        .when(timing, |column| {
                            column.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .justify_between()
                                    .child(
                                        pill("lyrics-earlier", "−0.1 s", "icons/clock.svg", false)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                media::haptic(0);
                                                this.adjust_lyric_timing(Some(-100), cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("lyrics-reset-timing")
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .h(px(46.))
                                            .child(caption(format!(
                                                "{:+.1} s",
                                                f64::from(offset) / 1_000.
                                            )))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                media::haptic(0);
                                                this.adjust_lyric_timing(None, cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        pill("lyrics-later", "+0.1 s", "icons/clock.svg", false)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                media::haptic(0);
                                                this.adjust_lyric_timing(Some(100), cx);
                                                cx.notify();
                                            })),
                                    ),
                            )
                        }),
                );

            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .justify_end()
                .bg(rgba(0x05040a78))
                .child(
                    div()
                        .id("dismiss-lyric-controls-backdrop")
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lyric_controls = false;
                            this.lyric_active = None;
                            cx.notify();
                        })),
                )
                .child(if self.saved.reduce_motion {
                    panel.into_any_element()
                } else {
                    motion::sheet_enter("theater-settings-sheet", false, panel.into_any_element())
                })
        });

        let backdrop = self
            .playback_album_artwork(&track)
            .unwrap_or_else(|| cover_source(&track));
        let header_art = self.playback_album_artwork(&track).map_or_else(
            || cover(&track, 144),
            |source| asset_artwork(source, CoverImage::Thumbnail(144)),
        );
        let colors = palette();

        let timeline = (duration > 0).then(|| {
            let entity = cx.entity();
            div()
                .min_w_0()
                .when(wide, |timeline| timeline.flex_1())
                .child(
                    motion::interactive_scrub_bar(
                        self.scrub.clone(),
                        elapsed,
                        now,
                        duration,
                        active_playback,
                        marks,
                        Rc::new(move |millis, _, cx| {
                            let _ = entity.update(cx, |this, cx| {
                                this.playback_command(target, "seek", millis, cx);
                                this.lyric_manual_until = None;
                                this.lyric_active = None;
                                cx.notify();
                            });
                        }),
                    )
                    .w_full()
                    .h(px(27.)),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(caption(time(shown_elapsed.min(duration))).text_size(px(11.)))
                        .child(
                            caption(if self.saved.playback.show_remaining {
                                format!("−{}", time(duration.saturating_sub(shown_elapsed)))
                            } else {
                                time(duration)
                            })
                            .text_size(px(11.)),
                        ),
                )
        });
        let footer = div()
            .flex_none()
            .w_full()
            .max_w(px(if wide { reading_width } else { 455. }))
            .mx_auto()
            .px(px(6.))
            .child(
                div()
                    .flex()
                    .when_else(wide, |row| row.items_center().gap_5(), |row| row.flex_col())
                    .children(timeline)
                    .child(self.transport(true, cx).when_else(
                        wide,
                        |transport| transport.w(px(274.)).ml_auto(),
                        |transport| transport.pt_1(),
                    )),
            )
            .children(self.playback_device_feedback().map(caption));

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(linear_gradient(
                155.,
                linear_color_stop(rgb(theme::mix_color(bg_rgb, colors.glow, 0.30)), 0.),
                linear_color_stop(rgb(bg_rgb), 1.),
            ))
            .when(show_aurora && opacity > 0., |stage| {
                let style = match look.background {
                    crate::lyrics_data::Background::Focus => CoverImage::Blurred,
                    _ => CoverImage::Aurora,
                };
                stage.child(
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(opacity)
                        .child(theater_artwork(
                            backdrop,
                            style,
                            look,
                            elapsed,
                            active_playback
                                && look.animated
                                && !reduce_motion
                                && !self.lyric_controls,
                        )),
                )
            })
            .child(div().absolute().inset_0().bg(linear_gradient(
                180.,
                linear_color_stop(motion::rgba_f32(bg_rgb, 0.14 + shade * 0.18), 0.),
                linear_color_stop(motion::rgba_f32(bg_rgb, 0.85 + shade * 0.15), 1.),
            )))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .max_w(px(reading_width))
                    .mx_auto()
                    .px(px(inset))
                    .pb(px(if wide { 4. } else { 12. }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .flex_none()
                            .h(px(if wide { 54. } else { 62. }))
                            .child(
                                control("back-from-theater", "icons/back.svg", colors.text)
                                    .ml(px(-6.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        media::haptic(0);
                                        this.back();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .size(px(35.))
                                    .flex_none()
                                    .rounded(px(7.))
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(rgba(0xffffff29))
                                    .child(header_art),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        title(track.title.clone(), 17.)
                                            .line_height(px(22.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(colors.text))
                                            .truncate(),
                                    )
                                    .child(
                                        caption(if target == PlaybackTarget::Pc {
                                            format!("{} · Windows PC", track.artist)
                                        } else {
                                            track.artist.clone()
                                        })
                                        .line_height(px(16.))
                                        .text_size(px(12.))
                                        .truncate(),
                                    ),
                            )
                            .children(self.playback_device_button(true, cx))
                            .child(
                                control("lyric-controls", "icons/settings.svg", colors.accent)
                                    .mr(px(-5.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        media::haptic(0);
                                        this.lyric_controls = !this.lyric_controls;
                                        this.lyric_active = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(lines)
                    .child(footer),
            )
            .children(settings_sheet)
            .into_any_element()
    }

    fn adjust_lyric_timing(&mut self, change: Option<i32>, cx: &mut Context<Self>) {
        if let Some(track_id) = self.display_track_id() {
            let global = self.saved.lyrics_offset_ms;
            let preference =
                self.saved
                    .lyrics
                    .entry(track_id)
                    .or_insert_with(|| lyrics::Preference {
                        offset_ms: global,
                        ..Default::default()
                    });
            preference.offset_ms = change.map_or(global, |step| {
                preference
                    .offset_ms
                    .saturating_add(step)
                    .clamp(-300_000, 300_000)
            });
            self.save(cx);
        }
    }

    fn rows(&self, tracks: &[Track], queue: bool, cx: &Context<Self>) -> Div {
        self.visible_track_rows(tracks, tracks.len(), queue, cx)
    }

    fn visible_track_rows(
        &self,
        tracks: &[Track],
        count: usize,
        queue: bool,
        cx: &Context<Self>,
    ) -> Div {
        let items: Rc<[Track]> = Rc::from(tracks);
        div()
            .w_full()
            .children(tracks.iter().take(count).enumerate().map(|(index, track)| {
                let items = Rc::clone(&items);
                self.track_row(
                    track,
                    index,
                    queue,
                    None,
                    move |this| this.send_tracks("replace", &items, index),
                    cx,
                )
            }))
    }

    fn track_row(
        &self,
        track: &Track,
        index: usize,
        queue: bool,
        metadata: Option<String>,
        play: impl Fn(&mut Self) + 'static,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let for_menu = track.clone();
        let playing = if queue {
            index == self.playback.index
        } else {
            self.playback
                .track()
                .is_some_and(|current| current.id == track.id)
        };
        let metadata = metadata.or_else(|| {
            (!queue && track.duration > 0).then(|| time(u64::from(track.duration) * 1_000))
        });
        let row_key = motion::hash_tag_index("tr:", &track.id, index);
        let drag = self.queue_drag.as_ref().filter(|_| queue);
        div()
            .id(("track", index))
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .h(px(TRACK_ROW_HEIGHT))
            .border_b_1()
            .border_color(motion::rgba_f32(palette().outline, 0.28))
            .when(playing, |row| {
                row.bg(motion::rgba_f32(palette().glow, 0.72)).rounded_md()
            })
            .when(drag.is_some_and(|drag| drag.from == index), |row| {
                row.bg(rgb(palette().active)).rounded(px(9.)).opacity(0.7)
            })
            .when(
                drag.is_some_and(|drag| drag.from != index && drag.to == index),
                |row| {
                    row.bg(motion::rgba_f32(palette().accent, 0.14))
                        .rounded(px(9.))
                        .border_color(rgb(palette().accent))
                },
            )
            .when(queue, |row| {
                row.child(
                    div()
                        .w(px(QUEUE_GRIP_WIDTH))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .items_center()
                        .child(if playing {
                            motion::equalizer_bars(self.playback.playing, palette().accent)
                                .w(px(14.))
                                .h(px(14.))
                                .into_any_element()
                        } else if self.queue_can_reorder() && index > self.playback.index {
                            icon("icons/grip.svg", palette().muted, 19.).into_any_element()
                        } else {
                            caption((index + 1).to_string()).into_any_element()
                        }),
                )
            })
            .child(
                div()
                    .id("play-track")
                    .relative()
                    .overflow_hidden()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .pl_1()
                    .h_full()
                    .rounded_md()
                    .child(
                        div()
                            .relative()
                            .size(px(43.))
                            .flex_none()
                            .rounded_md()
                            .overflow_hidden()
                            .child(cover(track, 144))
                            .when(playing && !queue, |art| {
                                art.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(rgba(0x0b0a1496))
                                        .child(
                                            motion::equalizer_bars(
                                                self.playback.playing,
                                                palette().accent,
                                            )
                                            .w(px(15.))
                                            .h(px(14.)),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .child(
                                title(track.title.clone(), 15.)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .when(playing, |title| title.text_color(rgb(palette().accent))),
                            )
                            .child(caption(track.artist.clone()).truncate()),
                    )
                    .child(motion::tactile_layer(
                        row_key,
                        px(8.),
                        palette().accent,
                        0.11,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        gpui_mobile::hide_keyboard();
                        if queue {
                            this.command("jump", index as u64);
                        } else {
                            play(this);
                        }
                        cx.notify();
                    })),
            )
            .when_some(metadata, |row, label| {
                row.child(caption(label).text_size(px(11.)).flex_none())
            })
            .child(if queue {
                control(
                    ("queue-track-menu", index),
                    "icons/dots.svg",
                    palette().muted,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_track_menu(for_menu.clone());
                    this.queue_menu_index = Some(index);
                    cx.notify();
                }))
            } else {
                control(("track-menu", index), "icons/dots.svg", palette().muted).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.open_track_menu(for_menu.clone());
                        cx.notify();
                    }),
                )
            })
    }

    fn shortcut(
        &self,
        label: &'static str,
        glyph: &'static str,
        page: Page,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let detail = match page {
            Page::Liked if self.saved.liked.is_empty() => "Save your favorites".into(),
            Page::Liked => song_count(self.saved.liked.len()),
            Page::Downloads => song_count(self.downloads.len()),
            Page::History => "Recent plays".into(),
            Page::DailyMixes => "Made for you".into(),
            Page::Stations => "Explore new music".into(),
            Page::LibraryAlbums => "Saved releases".into(),
            Page::LibraryArtists => "Followed artists".into(),
            Page::ImportReview => "Check songs before saving".into(),
            _ => String::new(),
        };
        let id = if page == Page::Liked && self.tab == Tab::Home {
            "home-liked"
        } else {
            label
        };
        collection_link(id, label, detail, emblem(glyph, 44., page == Page::Liked)).on_click(
            cx.listener(move |this, _, _, cx| {
                media::haptic(0);
                this.open(page);
                if matches!(page, Page::DailyMixes | Page::Stations | Page::MixesRadio) {
                    this.refresh_discovery(cx);
                }
                cx.notify();
            }),
        )
    }

    fn discovery_links(&self, cx: &Context<Self>) -> Div {
        div().flex().flex_col().gap_2().children(
            [
                ("Daily Mixes", "icons/grid.svg", Page::DailyMixes),
                ("Discovery Radio", "icons/radio.svg", Page::Stations),
            ]
            .map(|(label, glyph, page)| {
                self.shortcut(label, glyph, page, cx)
                    .flex_none()
                    .pr_3()
                    .child(icon("icons/forward.svg", palette().muted, 15.))
            }),
        )
    }

    fn section_link(
        &self,
        heading: &'static str,
        label: &'static str,
        page: Page,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(section_title(heading))
            .child(
                div()
                    .id(label)
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().muted))
                    .child(label)
                    .child(icon("icons/forward.svg", palette().muted, 13.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        media::haptic(0);
                        this.open(page);
                        if page == Page::MixesRadio {
                            this.refresh_discovery(cx);
                        }
                        cx.notify();
                    })),
            )
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = Tab::Search;
        self.discard_library_import();
        self.pages.clear();
        self.update_back();
        self.tab_scroll_follow.cancel();
        self.navigation.start(NavDirection::Tab(1));
        window.focus(&self.search.read(cx).focus_handle(cx), cx);
        gpui_mobile::show_keyboard();
        cx.notify();
    }

    pub(super) fn refresh_home_artist(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self
            .saved
            .recent
            .first()
            .or_else(|| self.saved.liked.first())
        else {
            return;
        };
        let Some(credit) = track.credits().into_iter().next() else {
            return;
        };
        if credit.name.is_empty() || self.home_artist_seed == credit.name {
            return;
        }
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let seed = credit.name;
        self.home_artist_seed = seed.clone();
        self.home_artist = None;
        let name = seed.clone();
        let task = cx.background_spawn(async move {
            catalog.fetch_artist(
                &name,
                (!credit.browse_id.is_empty()).then_some(credit.browse_id.as_str()),
            )
        });
        cx.spawn(async move |entity, cx| {
            let artist = task.await;
            let _ = entity.update(cx, |this, cx| {
                if this.home_artist_seed == seed {
                    this.home_artist = artist.ok();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn load_releases(&mut self, cx: &mut Context<Self>) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        if self.loading_releases {
            return;
        }
        self.loading_releases = true;
        let cache = self
            .directory
            .as_ref()
            .map(|directory| directory.join("home-releases.json"));
        let fetch = cx.background_spawn(async move {
            let day = crate::ranking::current_day();
            let saved = cache
                .as_ref()
                .and_then(|path| fs::read(path).ok())
                .and_then(|bytes| {
                    serde_json::from_slice::<(u64, Vec<crate::catalog::HomeRelease>)>(&bytes).ok()
                })
                .filter(|(_, albums)| !albums.is_empty());
            if let Some((cached_day, _)) = &saved
                && *cached_day == day
            {
                return Ok(saved.unwrap().1);
            }
            match catalog.new_releases() {
                Ok(releases) => {
                    if let Some(path) = cache
                        && let Ok(bytes) = serde_json::to_vec(&(day, &releases))
                    {
                        let temp = path.with_extension("part");
                        if fs::write(&temp, bytes).is_ok() {
                            let _ = fs::rename(temp, path);
                        }
                    }
                    Ok(releases)
                }
                Err(error) => saved.map(|(_, albums)| albums).ok_or(error),
            }
        });
        cx.spawn(async move |entity, cx| {
            let result = fetch.await;
            let _ = entity.update(cx, |this, cx| {
                this.loading_releases = false;
                match result {
                    Ok(albums) => this.releases = albums,
                    Err(error) => log::info!("Could not load new releases: {error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn home_filters(&self, cx: &Context<Self>) -> Div {
        div().flex().gap_3().children(
            [
                (HomeFilter::All, "All"),
                (HomeFilter::Playlists, "Playlists"),
                (HomeFilter::Releases, "Releases"),
            ]
            .map(|(filter, name)| {
                let selected = self.home_filter == filter;
                div()
                    .id(name)
                    .relative()
                    .h(px(44.))
                    .px_2()
                    .flex()
                    .items_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if selected {
                        palette().text
                    } else {
                        palette().muted
                    }))
                    .child(name)
                    .when(selected, |item| {
                        item.child(
                            div()
                                .absolute()
                                .bottom(px(3.))
                                .left_2()
                                .right_2()
                                .h(px(2.))
                                .rounded_full()
                                .bg(rgb(palette().accent)),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.home_filter != filter {
                            media::haptic(0);
                            this.home_filter = filter;
                            this.home_filter_fade = motion::Tween::settled(0.72);
                            this.home_filter_fade.start(
                                1.,
                                Duration::from_millis(180),
                                this.saved.reduce_motion,
                            );
                            this.tab_scroll_follow.cancel();
                            this.tab_scrolls[0].set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }
                    }))
            }),
        )
    }

    fn home_header(&self, wide: bool, cx: &Context<Self>) -> Div {
        let target = self.playback_target();
        let playing = self
            .player_snapshot()
            .is_some_and(|state| state.playing || state.buffering && state.wants_play);
        let has_track = self.player_snapshot().and_then(Snapshot::track).is_some();
        let play_label = if playing {
            "Pause"
        } else if has_track || !self.saved.recent.is_empty() {
            "Resume"
        } else {
            "Play"
        };
        let endless = self.endless_active(target);
        let shuffle = self.player_snapshot().is_some_and(|state| state.shuffle);
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(title("Home", 37.).line_height(px(46.)).min_w_0())
            .when(wide, |row| row.child(self.home_filters(cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        pill(
                            "home-resume",
                            play_label,
                            if playing {
                                "icons/pause.svg"
                            } else {
                                "icons/play.svg"
                            },
                            true,
                        )
                        .min_w(px(92.))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                media::haptic(1);
                                if has_track {
                                    this.playback_command(target, "toggle", 0, cx);
                                } else if !this.saved.recent.is_empty() {
                                    this.play_page(Page::History, 0);
                                } else if !this.discovery.stations[1].is_empty() {
                                    this.play_page(Page::Station(1), 0);
                                } else {
                                    this.focus_search(window, cx);
                                }
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        control(
                            "home-shuffle",
                            if endless {
                                "icons/infinity.svg"
                            } else {
                                "icons/shuffle.svg"
                            },
                            if shuffle || endless {
                                palette().accent
                            } else {
                                palette().text
                            },
                        )
                        .when(shuffle || endless, |button| {
                            button.bg(rgb(palette().active))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            media::haptic(0);
                            this.playback_command(target, "shuffle", 0, cx);
                        })),
                    ),
            )
    }

    fn home_quick_access(&self, columns: usize, cx: &Context<Self>) -> Div {
        let playlists = &self.saved.playlists;
        let mut shortcuts =
            vec![self.shortcut("Liked Songs", "icons/heart-filled.svg", Page::Liked, cx)];
        for (index, list) in playlists
            .iter()
            .enumerate()
            .filter(|(_, list)| list.favorite)
            .chain(
                playlists
                    .iter()
                    .enumerate()
                    .filter(|(_, list)| !list.favorite),
            )
            .take(2)
        {
            let id = list.id;
            shortcuts.push(
                collection_link(
                    ("quick-playlist", index),
                    list.name.clone(),
                    song_count(list.tracks.len()),
                    collection_art(&list.tracks),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    media::haptic(0);
                    this.open(Page::Playlist(id));
                    cx.notify();
                })),
            );
        }
        if !self.downloads.is_empty() {
            shortcuts.push(self.shortcut("Downloads", "icons/download.svg", Page::Downloads, cx));
        }
        let mut seen = HashSet::new();
        let playing = self.playback.playing || self.playback.buffering && self.playback.wants_play;
        let current = self.playback.track().map(|track| track.id.as_str());
        let limit = 4_usize.saturating_sub(shortcuts.len());
        let quick_tracks = [Page::History, Page::Liked, Page::Station(1)]
            .into_iter()
            .flat_map(|page| {
                self.page_tracks(page)
                    .iter()
                    .enumerate()
                    .map(move |(index, track)| (page, index, track))
            })
            .filter(|(_, _, track)| seen.insert(track.id.as_str()))
            .take(limit);
        shortcuts.extend(quick_tracks.map(|(page, index, track)| {
            let active = current == Some(track.id.as_str());
            collection_link(
                format!("home-quick-track-{}", track.id),
                track.title.clone(),
                track.artist.clone(),
                cover(track, 144),
            )
            .gap(px(7.))
            .when(active, |card| card.border_color(rgb(palette().wave)))
            .child(icon(
                if active && playing {
                    "icons/pause.svg"
                } else {
                    "icons/play.svg"
                },
                if active {
                    palette().accent
                } else {
                    palette().muted
                },
                12.,
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                media::haptic(1);
                this.play_shelf_track(page, index, cx);
                cx.notify();
            }))
        }));

        let rows = shortcuts.len().div_ceil(columns);
        let mut shortcuts = shortcuts.into_iter();
        div().flex().flex_col().gap_2().children((0..rows).map(|_| {
            div()
                .flex()
                .gap_2()
                .children(shortcuts.by_ref().take(columns).collect::<Vec<_>>())
        }))
    }

    fn home_listening_shelf(&self, cx: &Context<Self>) -> Div {
        let recent = !self.saved.recent.is_empty();
        let page = if recent {
            Page::History
        } else {
            Page::Station(1)
        };
        let (heading, label, destination) = if recent {
            ("Keep Listening", "History", Page::History)
        } else {
            ("Start Listening", "Explore", Page::Stations)
        };
        div()
            .child(self.section_link(heading, label, destination, cx))
            .child(faded_rail("home-recent", &self.home_rails[0], |rail| {
                let mut seen = HashSet::new();
                let tracks =
                    self.page_tracks(page)
                        .iter()
                        .enumerate()
                        .filter_map(|(index, track)| {
                            let credit = recent
                                .then(|| track.credits_cow().first().cloned())
                                .flatten();
                            let release = recent.then(|| track.album_release()).flatten();
                            let (key, name, subtitle, request) = if let Some(release) = release {
                                (
                                    ("album", release.browse_id.clone()),
                                    release.title.clone(),
                                    track.artist.clone(),
                                    Some(CatalogRequest::Album {
                                        id: release.browse_id,
                                        name: release.title,
                                        artist: track.artist.clone(),
                                        cover: release.thumbnail,
                                    }),
                                )
                            } else if let Some(credit) = credit {
                                (
                                    ("artist", crate::ranking::identity(&credit.name)),
                                    credit.name.clone(),
                                    "Artist".into(),
                                    Some(CatalogRequest::Artist {
                                        id: credit.browse_id,
                                        name: credit.name,
                                    }),
                                )
                            } else {
                                (
                                    ("track", track.id.clone()),
                                    track.title.clone(),
                                    track.artist.clone(),
                                    None,
                                )
                            };
                            seen.insert(key)
                                .then_some((index, track, name, subtitle, request))
                        });
                rail.children(
                    tracks
                        .take(12)
                        .map(|(index, track, name, subtitle, request)| {
                            let active = self
                                .playback
                                .track()
                                .is_some_and(|current| current.id == track.id);
                            let playing = active
                                && (self.playback.playing
                                    || self.playback.buffering && self.playback.wants_play);
                            let art = div().relative().size_full().child(cover(track, 420)).child(
                                shelf_play(("recent-play", index), playing).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        media::haptic(1);
                                        this.play_shelf_track(page, index, cx);
                                        cx.notify();
                                    },
                                )),
                            );
                            home_cover(("recent-cover", index), &name, &subtitle, art)
                                .when(active, |card| card.border_color(rgb(palette().wave)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    media::haptic(0);
                                    if let Some(request) =
                                        request.clone().filter(|_| this.catalog.is_some())
                                    {
                                        this.open_catalog(request, cx);
                                    } else {
                                        this.play_shelf_track(page, index, cx);
                                    }
                                    cx.notify();
                                }))
                        }),
                )
            }))
    }

    fn home(&self, available: Size<Pixels>, cx: &Context<Self>) -> Div {
        let all = self.home_filter == HomeFilter::All;
        let wide = available.width >= px(734.);
        let split = all && available.width >= px(700.) && available.height < px(460.);
        let playlists = &self.saved.playlists;
        let view = cx.entity();
        let feed = div()
            .when_else(
                split,
                |feed| feed.flex_1().min_w_0(),
                |feed| feed.px(px(PAGE_GUTTER)).pt_2(),
            )
            .flex()
            .flex_col()
            .gap(px(20.))
            .when(all, |feed| {
                feed.child(
                    div()
                        .child(self.section_link(
                            "Mixes & Radio",
                            "All mixes",
                            Page::MixesRadio,
                            cx,
                        ))
                        .child(self.discovery_shelf(cx)),
                )
            })
            .when(
                all && (!self.saved.recent.is_empty() || !self.discovery.stations[1].is_empty()),
                |feed| feed.child(self.home_listening_shelf(cx)),
            )
            .when_some(self.home_artist.as_ref().filter(|_| all), |feed, artist| {
                let name = artist.name.clone();
                let id = artist.browse_id.clone();
                feed.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .id("home-artist")
                                .relative()
                                .overflow_hidden()
                                .rounded_xl()
                                .child(artist_banner(artist, true))
                                .child(
                                    div()
                                        .absolute()
                                        .right_3()
                                        .bottom_3()
                                        .size(px(38.))
                                        .rounded_full()
                                        .bg(rgba(0x15121cc9))
                                        .border_1()
                                        .border_color(motion::rgba_f32(palette().accent, 0.35))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon("icons/forward.svg", palette().accent, 19.)),
                                )
                                .child(motion::tactile_layer(
                                    motion::hash_str("home-artist-card"),
                                    px(14.),
                                    palette().accent,
                                    0.12,
                                ))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    media::haptic(0);
                                    this.artist(id.clone(), name.clone(), cx)
                                })),
                        )
                        .when(!artist.top_tracks.is_empty(), |section| {
                            let top = artist
                                .top_tracks
                                .iter()
                                .take(4)
                                .map(|hit| hit.track.clone())
                                .collect::<Vec<_>>();
                            section.child(title("Popular songs", 20.).mt_2()).child(
                                div()
                                    .rounded_lg()
                                    .bg(rgb(palette().panel))
                                    .px_2()
                                    .child(self.rows(&top, false, cx)),
                            )
                        }),
                )
            })
            .when(self.home_filter != HomeFilter::Playlists, |feed| {
                feed.children(
                    [
                        (false, "New albums", "home-albums"),
                        (true, "New singles", "home-singles"),
                    ]
                    .into_iter()
                    .filter(|(single, _, _)| {
                        self.releases.iter().any(|album| album.single == *single)
                    })
                    .map(|(single, label, id)| {
                        div().child(section_title(label)).child(faded_rail(
                            id,
                            &self.home_rails[1 + usize::from(single)],
                            |rail| {
                                rail.children(
                                    self.releases
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, hit)| hit.single == single)
                                        .map(|(i, hit)| {
                                            let album = hit.clone();
                                            home_cover(
                                                ("release-cover", i),
                                                &album.title,
                                                &album.artist,
                                                asset_artwork(
                                                    album.cover.clone().into(),
                                                    CoverImage::Thumbnail(320),
                                                ),
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    media::haptic(0);
                                                    this.album(
                                                        album.id.clone(),
                                                        album.title.clone(),
                                                        album.artist.clone(),
                                                        album.cover.clone(),
                                                        cx,
                                                    );
                                                }),
                                            )
                                        }),
                                )
                            },
                        ))
                    }),
                )
            })
            .when(
                self.home_filter != HomeFilter::Playlists && self.releases.is_empty(),
                |feed| {
                    feed.child(div().child(section_title("New releases")).child(
                        if self.loading_releases {
                            home_rail("release-loading")
                                .children((0..3).map(|_| {
                                    div()
                                        .w(px(SHELF_CARD))
                                        .flex_none()
                                        .pb_2()
                                        .child(
                                            motion::placeholder(px(8.)).size(px(SHELF_CARD - 12.)),
                                        )
                                        .child(
                                            motion::placeholder(px(4.))
                                                .mt_2()
                                                .w(px(108.))
                                                .h(px(14.)),
                                        )
                                }))
                                .into_any_element()
                        } else {
                            pill(
                                "retry-releases",
                                "Reload releases",
                                "icons/repeat.svg",
                                false,
                            )
                            .mt_2()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_releases(cx);
                                cx.notify();
                            }))
                            .into_any_element()
                        },
                    ))
                },
            )
            .when(
                self.home_filter != HomeFilter::Releases && (!playlists.is_empty() || !all),
                |feed| {
                    feed.child(
                        div()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(section_title("Your playlists"))
                                    .child(
                                        control(
                                            "home-new-playlist",
                                            "icons/plus.svg",
                                            palette().accent,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.edit_playlist(None, cx)
                                            }),
                                        ),
                                    ),
                            )
                            .when(playlists.is_empty(), |section| {
                                section.child(caption("Create a playlist to keep songs together."))
                            })
                            .when(!playlists.is_empty(), |section| {
                                section.child(faded_rail(
                                    "home-playlists",
                                    &self.home_rails[3],
                                    |rail| {
                                        rail.child(self::library::visible_cards(
                                            playlists.len(),
                                            px(SHELF_CARD),
                                            px(SHELF_GAP),
                                            move |range, cx| {
                                                view.update(cx, |this, cx| {
                                                    range
                                                        .map(|i| this.home_playlist_card(i, cx))
                                                        .collect()
                                                })
                                            },
                                        ))
                                    },
                                ))
                            }),
                    )
                },
            );
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .overflow_hidden()
                    .child(wave_surface())
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .px(px(PAGE_GUTTER))
                            .pt(px(14.))
                            .pb(px(5.))
                            .gap(px(9.))
                            .child(self.home_header(wide || split, cx))
                            .when(all && !split, |hero| {
                                hero.child(self.home_quick_access(if wide { 4 } else { 2 }, cx))
                            })
                            .when(!wide && !split, |hero| hero.child(self.home_filters(cx))),
                    ),
            )
            .child(if split {
                div()
                    .px(px(PAGE_GUTTER))
                    .pt_1()
                    .flex()
                    .items_start()
                    .gap_4()
                    .child(
                        div()
                            .w(px(208.))
                            .flex_none()
                            .child(self.home_quick_access(1, cx)),
                    )
                    .child(feed)
            } else {
                feed
            })
    }

    fn home_playlist_card(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let list = &self.saved.playlists[index];
        let id = list.id;
        let count = list.tracks.len();
        let label = if count == 1 { "song" } else { "songs" };
        home_cover(
            ("playlist-cover", index),
            &list.name,
            &format!("{count} {label}"),
            collection_art(&list.tracks),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            media::haptic(0);
            this.open(Page::Playlist(id));
            cx.notify();
        }))
        .into_any_element()
    }

    fn search_best_match(&self, track: &Track, cx: &Context<Self>) -> Div {
        let current = self
            .playback
            .track()
            .is_some_and(|item| item.id == track.id);
        let playing = current && (self.playback.playing || self.playback.buffering);
        let for_menu = track.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("Best match"))
            .child(
                surface()
                    .flex()
                    .items_center()
                    .p_2()
                    .border_color(motion::rgba_f32(palette().accent, 0.21))
                    .bg(linear_gradient(
                        112.,
                        linear_color_stop(rgb(palette().glow), 0.),
                        linear_color_stop(rgb(palette().elevated), 1.),
                    ))
                    .child(
                        div()
                            .id("search-best-song")
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(66.))
                                    .flex_none()
                                    .rounded(px(8.))
                                    .overflow_hidden()
                                    .child(cover(track, 320)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        title(track.title.clone(), 18.)
                                            .line_height(px(22.))
                                            .line_clamp(2),
                                    )
                                    .child(caption(track.artist.clone()).truncate()),
                            )
                            .child(
                                div()
                                    .size(px(44.))
                                    .flex_none()
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(rgb(palette().accent))
                                    .child(motion::playback_glyph(
                                        "search-best-play-pause",
                                        playing,
                                        19.,
                                        palette().on_accent,
                                    )),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                gpui_mobile::hide_keyboard();
                                media::haptic(1);
                                if this.results.tracks.first().is_some_and(|track| {
                                    this.playback
                                        .track()
                                        .is_some_and(|item| item.id == track.id)
                                }) {
                                    this.select_phone_playback();
                                    this.command("toggle", 0);
                                } else {
                                    let results = this.results.tracks.clone();
                                    if !results.is_empty() {
                                        this.send_tracks("replace", &results, 0);
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        control("search-best-menu", "icons/dots.svg", palette().muted).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.open_track_menu(for_menu.clone());
                                cx.notify();
                            }),
                        ),
                    ),
            )
    }

    fn search_view(&self, cx: &Context<Self>) -> Div {
        let query = self.search.read(cx).value().trim();
        let idle = query.is_empty();
        let filter = self.search_filter;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(self.search.clone()))
                    .when(idle, |row| {
                        row.child(
                            control("paste-playlist-link", "icons/clipboard.svg", palette().muted)
                                .rounded(px(9.))
                                .bg(rgb(palette().surface))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let link = cx.read_from_clipboard().and_then(|item| item.text());
                                    if let Some(link) = link.filter(|link| PlaylistLink::parse(link.trim()).is_ok()) {
                                        this.search.update(cx, |input, cx| input.set_value(link.trim().to_owned(), cx));
                                        this.search(cx);
                                    } else {
                                        this.message = Some("Copy a public Spotify or YouTube Music playlist link first".into());
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(!idle, |row| {
                        row.child(
                            control("submit-search", "icons/forward.svg", palette().on_accent)
                                .rounded(px(9.))
                                .bg(rgb(palette().accent))
                                .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
                        )
                    }),
            )
            .when(idle && !self.saved.search_history.is_empty(), |content| {
                content.child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(section_title("Recent searches"))
                                .child(
                                    control("clear-searches", "icons/trash.svg", palette().muted)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.saved.search_history.clear();
                                            this.save(cx);
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(surface().px_2().children(
                            self.saved.search_history.iter().take(5).enumerate().map(
                                |(index, entry)| {
                                    let query = entry.query.clone();
                                    div()
                                        .id(("recent-search", index))
                                        .h(px(44.))
                                        .px_2()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .when(index > 0, |row| {
                                            row.border_t_1().border_color(rgb(palette().border))
                                        })
                                        .child(icon("icons/clock.svg", palette().muted, 16.))
                                        .child(
                                            title(query.clone(), 14.).flex_1().min_w_0().truncate(),
                                        )
                                        .child(icon("icons/forward.svg", palette().muted, 12.))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.search.update(cx, |input, cx| {
                                                input.set_value(query.clone(), cx)
                                            });
                                            this.search(cx);
                                        }))
                                },
                            ),
                        )),
                )
            })
            .when(idle, |content| {
                let (heading, tracks) = if self.saved.recent.is_empty() {
                    ("Discover songs", self.discovery.stations[1].as_slice())
                } else {
                    ("Recently played", self.saved.recent.as_slice())
                };
                content
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(section_title("Browse"))
                            .child(self.discovery_links(cx)),
                    )
                    .when(!tracks.is_empty(), |column| {
                        column.child(section_title(heading).mt_2()).child(self.rows(
                            &tracks[..tracks.len().min(5)],
                            false,
                            cx,
                        ))
                    })
            })
            .when(self.import_review.is_some(), |content| {
                content.child(self.shortcut(
                    "Review playlist",
                    "icons/library.svg",
                    Page::ImportReview,
                    cx,
                ))
            })
            .when(
                query.contains("://")
                    && self.import_cancel.is_none()
                    && self.import_review.is_none()
                    && self.search_status.is_none()
                    && self.import_status.is_none(),
                |content| {
                    content.child(
                        pill("review-link", "Import playlist", "icons/link.svg", true)
                            .self_start()
                            .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
                    )
                },
            )
            .when_some(self.search_status.clone(), |content, status| {
                content.child(surface().px_3().py_3().child(caption(status)))
            })
            .when_some(self.import_status.clone(), |content, status| {
                content.child(surface().px_3().py_3().child(caption(status)))
            })
            .when(self.import_cancel.is_some(), |content| {
                content.child(
                    pill("cancel-import", "Cancel import", "icons/close.svg", false)
                        .self_start()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_import();
                            cx.notify();
                        })),
                )
            })
            .when(!idle && !self.results.is_empty(), |content| {
                let filters = std::iter::once((None, "All")).chain(
                    SearchSection::ALL.into_iter()
                        .filter(|section| self.results.count(*section) > 0)
                        .map(|section| (Some(section), section.label())),
                );
                content
                    .child(div().flex().gap_2().children(filters.map(|(target, name)| {
                        choice_chip(name, filter == target).on_click(cx.listener(
                            move |this, _, _, cx| {
                                media::haptic(0);
                                this.search_filter = target;
                                this.tab_scrolls[Tab::Search.index() as usize]
                                    .set_offset(point(px(0.), px(0.)));
                                cx.notify();
                            },
                        ))
                    })))
                    .children(self.results.sections().into_iter().enumerate().filter_map(
                        |(position, section)| {
                            (filter.is_none_or(|filter| filter == section)
                                && self.results.count(section) > 0)
                                .then(|| self.search_result_section(section, position, cx))
                        },
                    ))
            })
    }

    fn search_result_section(
        &self,
        section: SearchSection,
        position: usize,
        cx: &Context<Self>,
    ) -> Div {
        let show_all = self.search_filter.is_none();
        let content = div().flex().flex_col();
        match section {
            SearchSection::Songs => {
                let featured = show_all && position == 0;
                let tracks = &self.results.tracks;
                let more = &tracks[usize::from(featured)..];
                let count = if show_all {
                    more.len().min(4)
                } else {
                    more.len()
                };
                content
                    .gap_2()
                    .when(featured, |content| {
                        content.child(self.search_best_match(&tracks[0], cx))
                    })
                    .when(count > 0, |content| {
                        content.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .when(show_all, |section| {
                                    section.child(section_title(if featured {
                                        "More songs"
                                    } else {
                                        "Songs"
                                    }))
                                })
                                .child(self.visible_track_rows(more, count, false, cx)),
                        )
                    })
            }
            SearchSection::Artists => content
                .when(show_all, |content| {
                    content.child(section_title(section.label()))
                })
                .children(
                    self.results
                        .artists
                        .iter()
                        .enumerate()
                        .map(|(index, artist)| {
                            let id = artist.browse_id.clone();
                            let name = artist.name.clone();
                            div()
                                .id(("artist", index))
                                .h(px(60.))
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_2()
                                .child(
                                    div()
                                        .size(px(44.))
                                        .rounded_full()
                                        .overflow_hidden()
                                        .flex_none()
                                        .child(artist_portrait(
                                            artist.thumbnail.clone().into(),
                                            44,
                                        )),
                                )
                                .child(
                                    title(artist.name.clone(), 15.)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate(),
                                )
                                .child(icon("icons/forward.svg", palette().muted, 14.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.artist(id.clone(), name.clone(), cx);
                                    cx.notify();
                                }))
                        }),
                ),
            SearchSection::Albums => content
                .when(show_all, |content| {
                    content.child(section_title(section.label()))
                })
                .children(
                    self.results
                        .albums
                        .iter()
                        .enumerate()
                        .map(|(index, album)| {
                            let id = album.release.browse_id.clone();
                            let name = album.release.title.clone();
                            let artist = album.artist.clone();
                            let thumbnail = album.release.thumbnail.clone();
                            div()
                                .id(("album", index))
                                .h(px(60.))
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_2()
                                .child(
                                    div()
                                        .size(px(44.))
                                        .rounded_md()
                                        .overflow_hidden()
                                        .flex_none()
                                        .child(asset_artwork(
                                            thumbnail.clone().into(),
                                            CoverImage::Thumbnail(144),
                                        )),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .child(title(name.clone(), 15.).truncate())
                                        .child(caption(album.release.subtitle.clone()).truncate()),
                                )
                                .child(icon("icons/forward.svg", palette().muted, 14.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.album(
                                        id.clone(),
                                        name.clone(),
                                        artist.clone(),
                                        thumbnail.clone(),
                                        cx,
                                    );
                                    cx.notify();
                                }))
                        }),
                ),
        }
    }

    fn library_view(&self, cx: &Context<Self>) -> Div {
        let view = cx.entity();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.shortcut(
                                "Liked Songs",
                                "icons/heart-filled.svg",
                                Page::Liked,
                                cx,
                            ))
                            .child(self.shortcut(
                                "Downloads",
                                "icons/download.svg",
                                Page::Downloads,
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.shortcut(
                                "Albums",
                                "icons/library.svg",
                                Page::LibraryAlbums,
                                cx,
                            ))
                            .child(self.shortcut(
                                "Artists",
                                "icons/person.svg",
                                Page::LibraryArtists,
                                cx,
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mt_2()
                    .child(section_title("Playlists"))
                    .child(
                        pill("new-playlist", "New playlist", "icons/plus.svg", true)
                            .on_click(cx.listener(|this, _, _, cx| this.edit_playlist(None, cx))),
                    ),
            )
            .when(!self.saved.playlists.is_empty(), |column| {
                column.child(self::library::visible_rows(
                    self.saved.playlists.len(),
                    px(55.),
                    px(8.),
                    move |range, cx| {
                        view.update(cx, |this, cx| {
                            range
                                .map(|index| this.library_playlist_row(index, cx))
                                .collect()
                        })
                    },
                ))
            })
            .child(
                collection_link(
                    "import-playlist",
                    "Import a playlist",
                    "Spotify or YouTube Music link",
                    emblem("icons/link.svg", 44., false),
                )
                .flex_none()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.cancel_import();
                    this.import_review = None;
                    this.import_status = None;
                    this.import_link
                        .update(cx, |input, cx| input.set_value(String::new(), cx));
                    media::haptic(0);
                    this.open(Page::ImportLink);
                    cx.notify();
                })),
            )
            .child(
                div()
                    .mt_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(section_title("Mixes & Radio"))
                    .child(self.discovery_links(cx)),
            )
    }

    fn library_playlist_row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let playlist = &self.saved.playlists[index];
        let id = playlist.id;
        surface()
            .id(("playlist", index))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .h(px(55.))
            .rounded_lg()
            .active(|s| s.bg(rgb(palette().surface)))
            .child(
                div()
                    .size(px(42.))
                    .flex_none()
                    .rounded_md()
                    .overflow_hidden()
                    .bg(rgb(palette().surface))
                    .child(collection_art(&playlist.tracks)),
            )
            .child(
                title(playlist.name.clone(), 15.)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .when(playlist.favorite, |row| {
                row.child(icon("icons/heart-filled.svg", palette().accent, 14.))
            })
            .child(caption(song_count(playlist.tracks.len())).flex_none())
            .child(icon("icons/forward.svg", palette().muted, 14.))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open(Page::Playlist(id));
                cx.notify();
            }))
            .into_any_element()
    }

    fn page_tracks(&self, page: Page) -> &[Track] {
        match page {
            Page::Queue => &self.playback.queue,
            Page::Liked => &self.saved.liked,
            Page::History => &self.saved.recent,
            Page::Downloads => &self.downloads,
            Page::Mix(index) => &self.discovery.mixes[index].tracks,
            Page::TransitionMix => &self.discovery.transitions,
            Page::Station(index) => &self.discovery.stations[index],
            Page::Album => match self.catalog_content() {
                Some(CatalogContent::Album(album)) => &album.tracks,
                _ => &[],
            },
            Page::Playlist(id) => self
                .saved
                .playlists
                .iter()
                .find(|playlist| playlist.id == id)
                .map_or(&[], |playlist| &playlist.tracks),
            _ => &[],
        }
    }

    fn play_page(&mut self, page: Page, index: usize) {
        let tracks = self.page_tracks(page).to_vec();
        if index < tracks.len() {
            self.send_tracks("replace", &tracks, index);
        }
    }

    fn play_shelf_track(&mut self, page: Page, index: usize, cx: &mut Context<Self>) {
        let is_current = self.page_tracks(page).get(index).is_some_and(|track| {
            self.playback
                .track()
                .is_some_and(|current| current.id == track.id)
        });
        if is_current {
            self.playback_command(PlaybackTarget::Phone, "toggle", 0, cx);
        } else {
            self.play_page(page, index);
        }
    }

    fn queue_can_reorder(&self) -> bool {
        !self.queue_earlier
            && !self.playback.shuffle
            && !self.room.locked(self.device.account)
            && self
                .playback
                .queue
                .len()
                .saturating_sub(self.playback.index)
                > 2
    }

    fn move_queue_track(&mut self, from: usize, to: usize) {
        if self.queue_can_reorder()
            && from != to
            && from.min(to) > self.playback.index
            && from.max(to) < self.playback.queue.len()
            && let Err(error) = media::command("move", &from.to_string(), to as u64)
        {
            log::error!("Could not reorder playback queue: {error:#}");
            self.message = Some("Could not move that song".into());
        }
    }

    fn queue_drag_gutter(&self, scroll: ScrollHandle, cx: &Context<Self>) -> Canvas<Hitbox> {
        let view = cx.entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    view.update(cx, |this, cx| {
                        let queue = &this.playback.queue;
                        let first = this.playback.index + 1;
                        let row_at = |y: Pixels| {
                            let local = f32::from(y - bounds.top() - scroll.offset().y);
                            first + (local / TRACK_ROW_HEIGHT).floor().max(0.) as usize
                        };
                        match event.phase {
                            TouchPhase::Started
                                if hitbox.is_hovered(window)
                                    && bounds.contains(&event.start_position)
                                    && this.queue_can_reorder() =>
                            {
                                let from = row_at(event.start_position.y);
                                if from < queue.len() {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                    this.queue_drag = Some(QueueDrag {
                                        from,
                                        to: from,
                                        playing_index: this.playback.index,
                                        track_ids: queue
                                            .iter()
                                            .map(|track| track.id.clone())
                                            .collect(),
                                    });
                                    media::haptic(0);
                                    cx.notify();
                                }
                            }
                            TouchPhase::Moved => {
                                let Some(drag) = &mut this.queue_drag else {
                                    return;
                                };
                                let y = event.position.y;
                                let upper = bounds.top() + px(26.);
                                let lower = bounds.bottom() - px(26.);
                                let step = (upper - y).max(px(0.)) - (y - lower).max(px(0.));
                                let previous = scroll.offset();
                                let offset = (previous.y + step * 0.35)
                                    .clamp(-scroll.max_offset().y, px(0.));
                                scroll.set_offset(point(previous.x, offset));
                                let to = row_at(y).min(queue.len().saturating_sub(1));
                                if drag.to != to {
                                    drag.to = to;
                                    media::haptic(0);
                                    cx.notify();
                                } else if previous.y != offset {
                                    cx.notify();
                                }
                            }
                            TouchPhase::Ended | TouchPhase::Cancelled => {
                                if let Some(drag) = this.queue_drag.take() {
                                    if event.phase == TouchPhase::Ended
                                        && drag.playing_index == this.playback.index
                                        && queue
                                            .iter()
                                            .map(|track| &track.id)
                                            .eq(drag.track_ids.iter())
                                    {
                                        this.move_queue_track(drag.from, drag.to);
                                    }
                                    cx.notify();
                                }
                            }
                            _ => {}
                        }
                    });
                });
            },
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .w(px(QUEUE_GRIP_WIDTH))
    }

    fn clear_queue_view(&self, cx: &Context<Self>) -> Div {
        surface()
            .flex()
            .flex_col()
            .p_4()
            .gap_3()
            .child(caption("Remove upcoming songs and keep the current track."))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        pill("confirm-clear", "Clear upcoming", "icons/trash.svg", true).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.command("clearUpcoming", 0);
                                this.back();
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        pill("cancel-clear", "Cancel", "icons/close.svg", false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.back();
                                cx.notify();
                            }),
                        ),
                    ),
            )
    }

    fn queue_view(&self, cx: &Context<Self>) -> AnyElement {
        let queue = &self.playback.queue;
        let index = self.playback.index;
        let Some(track) = queue.get(index) else {
            return self.track_page(Page::Queue, cx);
        };
        let current_track = track.clone();
        let earlier = self.queue_earlier && index > 0;
        let first = if earlier { 0 } else { index + 1 };
        let count = if earlier { index } else { queue.len() - first };
        let view = cx.entity();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(title("Now playing", 16.))
            .child(
                surface()
                    .relative()
                    .flex_none()
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .size_full()
                            .opacity(0.18)
                            .child(asset_artwork(
                                cover_source(track),
                                CoverImage::AuroraScrim {
                                    background: palette().surface,
                                    top: palette().surface,
                                },
                            )),
                    )
                    .child(
                        div()
                            .relative()
                            .p_3()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("queue-current")
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .size(px(56.))
                                            .flex_none()
                                            .rounded_md()
                                            .overflow_hidden()
                                            .child(cover(track, 144)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                title(track.title.clone(), 18.)
                                                    .text_color(rgb(palette().accent))
                                                    .truncate(),
                                            )
                                            .child(caption(track.artist.clone()).truncate()),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open(Page::NowPlaying);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                control(
                                    "queue-toggle",
                                    if self.playback.playing {
                                        "icons/pause.svg"
                                    } else {
                                        "icons/play.svg"
                                    },
                                    palette().on_accent,
                                )
                                .bg(rgb(palette().accent))
                                .on_click(cx.listener(|this, _, _, _| this.command("toggle", 0))),
                            )
                            .child(
                                control("queue-current-menu", "icons/dots.svg", palette().muted)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_track_menu(current_track.clone());
                                        this.queue_menu_index = Some(index);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .mt_2()
                    .flex_none()
                    .flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(title(if earlier { "Earlier" } else { "Up next" }, 22.))
                            .when(count > 0, |heading| {
                                heading.child(caption(song_count(count)).text_size(px(12.)))
                            }),
                    )
                    .when(!earlier && count > 0, |row| {
                        row.child(
                            control("clear-upcoming", "icons/trash.svg", palette().muted).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.open(Page::ClearQueue);
                                    cx.notify();
                                }),
                            ),
                        )
                    })
                    .when(index > 0, |row| {
                        row.child(
                            choice_chip(if earlier { "Up next" } else { "Earlier" }, false)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_earlier = !this.queue_earlier;
                                    if let Some(entry) = this.pages.last() {
                                        entry
                                            .tracks
                                            .0
                                            .borrow()
                                            .base_handle
                                            .set_offset(Point::default());
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(count == 0, |column| {
                column
                    .child(caption("Add songs from a track’s menu.").py_2())
                    .child(
                        pill("queue-find", "Find music", "icons/search.svg", false)
                            .self_start()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.focus_search(window, cx)),
                            ),
                    )
            })
            .when(count > 0, |column| {
                let scroll = &self.pages.last().expect("queue page is open").tracks;
                let list = uniform_list(
                    if earlier {
                        "earlier-tracks"
                    } else {
                        "next-tracks"
                    },
                    count,
                    move |range, _, cx| {
                        view.update(cx, |this, cx| {
                            range
                                .filter_map(|row| {
                                    let i = first + row;
                                    this.playback.queue.get(i).map(|track| {
                                        this.track_row(
                                            track,
                                            i,
                                            true,
                                            None,
                                            move |this| this.command("jump", i as u64),
                                            cx,
                                        )
                                    })
                                })
                                .collect()
                        })
                    },
                )
                .track_scroll(scroll)
                .flex_1()
                .w_full();
                let handle = scroll.0.borrow().base_handle.clone();
                column.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(motion::elastic_scroll(
                            ("queue-elastic", earlier as usize),
                            handle.clone(),
                            self.saved.reduce_motion,
                            list.into_any_element(),
                        ))
                        .when(
                            self.queue_can_reorder() || self.queue_drag.is_some(),
                            |list| list.child(self.queue_drag_gutter(handle, cx)),
                        ),
                )
            })
            .into_any_element()
    }

    fn empty_collection(
        &self,
        heading: &'static str,
        detail: &'static str,
        glyph: &'static str,
        cx: &Context<Self>,
    ) -> Div {
        surface()
            .w_full()
            .py_6()
            .px_4()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(emblem(glyph, 56., false).rounded(px(13.)))
            .child(title(heading, 20.).text_center())
            .child(caption(detail).max_w(px(280.)).text_center())
            .child(
                pill("empty-find-music", "Find music", "icons/search.svg", true)
                    .on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx))),
            )
    }

    fn track_page(&self, page: Page, cx: &Context<Self>) -> AnyElement {
        let tracks = self.page_tracks(page);
        if tracks.is_empty() {
            let (heading, detail, glyph) = match page {
                Page::Downloads => (
                    "No downloads yet",
                    "Download a song from its menu to listen offline.",
                    "icons/download.svg",
                ),
                Page::Liked => (
                    "No liked songs yet",
                    "Tap the heart on a song to keep it here.",
                    "icons/heart-outline.svg",
                ),
                Page::History => (
                    "No listening history yet",
                    "Songs appear here as you listen.",
                    "icons/clock.svg",
                ),
                Page::Queue => (
                    "The queue is empty",
                    "Play a song or add it to the queue from its menu.",
                    "icons/queue.svg",
                ),
                Page::Mix(_) | Page::TransitionMix | Page::Station(_) => (
                    "No songs yet",
                    "Listen to more music to help Sona build your mixes.",
                    "icons/radio.svg",
                ),
                Page::Playlist(_) => (
                    "Add your first song",
                    "Open a song’s menu and choose Add to playlist.",
                    "icons/note.svg",
                ),
                _ => (
                    "No songs yet",
                    "Find a song to add to your library.",
                    "icons/note.svg",
                ),
            };
            return self
                .empty_collection(heading, detail, glyph, cx)
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .when(!matches!(page, Page::Queue | Page::Playlist(_)), |column| {
                let play = pill("play-list", "Play", "icons/play.svg", true).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.play_page(page, 0);
                        cx.notify();
                    },
                ));
                if page == Page::Album {
                    return column.child(play.self_start());
                }
                column.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_3()
                        .p_3()
                        .rounded_lg()
                        .bg(rgb(palette().surface))
                        .child(
                            div()
                                .size(px(72.))
                                .rounded_md()
                                .overflow_hidden()
                                .child(collection_art(tracks)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(title(
                                    format!(
                                        "{} {}",
                                        tracks.len(),
                                        if tracks.len() == 1 { "song" } else { "songs" }
                                    ),
                                    18.,
                                ))
                                .child(
                                    caption(
                                        tracks
                                            .iter()
                                            .take(3)
                                            .map(|t| t.artist.as_str())
                                            .fold(Vec::new(), |mut artists, artist| {
                                                if !artist.is_empty() && !artists.contains(&artist)
                                                {
                                                    artists.push(artist);
                                                }
                                                artists
                                            })
                                            .join(" · "),
                                    )
                                    .truncate(),
                                ),
                        )
                        .child(play),
                )
            })
            .when(page == Page::Album, |column| {
                column.child(self.rows(tracks, false, cx))
            })
            .when(page != Page::Album, |column| {
                let view = cx.entity();
                let scroll = &self.pages.last().expect("track page is open").tracks;
                let list = uniform_list("tracks", tracks.len(), move |range, _, cx| {
                    view.update(cx, |this, cx| {
                        range
                            .take_while(|index| *index < this.page_tracks(page).len())
                            .map(|index| {
                                this.track_row(
                                    &this.page_tracks(page)[index],
                                    index,
                                    page == Page::Queue,
                                    None,
                                    move |this| this.play_page(page, index),
                                    cx,
                                )
                            })
                            .collect()
                    })
                })
                .track_scroll(scroll)
                .flex_1()
                .w_full();
                column.child(motion::elastic_scroll(
                    "track-list-elastic",
                    scroll.0.borrow().base_handle.clone(),
                    self.saved.reduce_motion,
                    list.into_any_element(),
                ))
            })
            .into_any_element()
    }

    fn catalog_placeholder(&self, cx: &Context<Self>) -> AnyElement {
        let Some(detail) = self.catalog_detail() else {
            return div().into_any_element();
        };
        let request = detail.request.clone();
        let subject = match &request {
            CatalogRequest::Artist { name, .. } => title(name.clone(), 27.).into_any_element(),
            CatalogRequest::Album {
                name,
                artist,
                cover,
                ..
            } => release_header(name, artist, cover).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(subject)
            .when_else(
                detail.result.is_none(),
                |column| {
                    column.child(caption("Loading catalog…")).children(
                        [156., 212., 130.]
                            .map(|width| motion::placeholder(px(6.)).w(px(width)).h(px(15.))),
                    )
                },
                |column| {
                    column.child(caption("Could not load this page.")).child(
                        pill("retry-catalog", "Try again", "icons/repeat.svg", true)
                            .self_start()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_catalog(request.clone(), cx);
                            })),
                    )
                },
            )
            .into_any_element()
    }

    fn page_content(
        &self,
        page: Option<Page>,
        available: Size<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        match page {
            Some(Page::Settings) => self.settings(cx).into_any_element(),
            Some(Page::Audio) => self.audio_settings(cx).into_any_element(),
            Some(Page::TheaterSettings) => self.theater_settings(cx).into_any_element(),
            Some(Page::Room) => self.room_view(cx).into_any_element(),
            Some(Page::Notifications) => self.notifications_view(cx).into_any_element(),
            Some(Page::ShareSong) => self.share_song_view(cx).into_any_element(),
            Some(Page::ReceivedSong) => self.received_song_view(cx).into_any_element(),
            Some(Page::SendTheme) => self.send_theme_view(cx).into_any_element(),
            Some(Page::LibraryAlbums) => self.library_albums(cx).into_any_element(),
            Some(Page::LibraryArtists) => self.library_artists(cx).into_any_element(),
            Some(Page::ImportLink) => self.library_import(cx).into_any_element(),
            Some(Page::ImportReview) => self.import_review(cx).into_any_element(),
            Some(Page::ClearQueue) => self.clear_queue_view(cx).into_any_element(),
            Some(Page::Appearance) => self.appearance(cx).into_any_element(),
            Some(Page::ThemeColor(_)) => self.color_picker_view(available, cx).into_any_element(),
            Some(Page::SaveTheme) => self.save_theme_view(cx).into_any_element(),
            Some(Page::ThemeOptions(index)) => self.theme_options(index, cx).into_any_element(),
            Some(Page::Liked) => self.track_page(Page::Liked, cx),
            Some(Page::Downloads) => self.track_page(Page::Downloads, cx),
            Some(Page::History) => self.track_page(Page::History, cx),
            Some(Page::Queue) => self.queue_view(cx),
            Some(Page::ProfileEdit) => self.profile_editor(cx),
            Some(Page::ProfileLayout) => self.profile_layout(cx).into_any_element(),
            Some(Page::DeviceSync) => self.device_view(cx),
            Some(Page::UnlinkDevice(peer)) => self.unlink_device_view(peer, cx),
            Some(Page::Friends) => self.friends_view(cx),
            Some(Page::DailyMixes) => self.discovery_index(true, cx).into_any_element(),
            Some(Page::Stations) => self.discovery_index(false, cx).into_any_element(),
            Some(Page::MixesRadio) => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(section_title("Daily Mixes"))
                .child(self.discovery_index(true, cx))
                .child(section_title("Radio").mt_2())
                .child(self.discovery_index(false, cx))
                .into_any_element(),
            Some(Page::Mix(index)) => self.track_page(Page::Mix(index), cx),
            Some(Page::TransitionMix) => self.track_page(Page::TransitionMix, cx),
            Some(Page::Station(index)) => self.track_page(Page::Station(index), cx),
            Some(Page::Playlist(index)) => self.playlist_page(index, cx),
            Some(Page::PlaylistPick) => self.playlist_picker(cx),
            Some(Page::PlaylistEdit(_)) => self.playlist_editor(cx),
            Some(Page::PlaylistDelete(index)) => self.playlist_delete(index, cx),
            Some(Page::Artist) => match self.catalog_content() {
                Some(CatalogContent::Artist(artist)) => {
                    let songs: Arc<[_]> = artist
                        .top_tracks
                        .iter()
                        .map(|row| row.track.clone())
                        .collect();
                    let expanded = self
                        .pages
                        .last()
                        .is_some_and(|entry| entry.show_artist_songs);
                    let preview_count = if expanded {
                        songs.len()
                    } else {
                        songs.len().min(5)
                    };
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(artist_banner(artist, false))
                        .child({
                            let followed = self.followed(artist);
                            let artist = artist.clone();
                            let queue = songs.clone();
                            let follow = pill(
                                "follow-artist",
                                if followed {
                                    "Following"
                                } else {
                                    "Follow artist"
                                },
                                if followed {
                                    "icons/check.svg"
                                } else {
                                    "icons/plus.svg"
                                },
                                followed,
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.toggle_artist(&artist, cx)),
                            );
                            div()
                                .flex()
                                .gap_2()
                                .when(!queue.is_empty(), |row| {
                                    row.child(
                                        pill("play-artist", "Play", "icons/play.svg", true)
                                            .flex_1()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.send_tracks("replace", &queue, 0);
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(follow.flex_1())
                        })
                        .when(!songs.is_empty(), |section| {
                            section
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(section_title("Popular songs"))
                                        .when(songs.len() > 5, |row| {
                                            row.child(
                                                choice_chip(
                                                    if expanded { "Show less" } else { "See more" },
                                                    false,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(entry) = this.pages.last_mut() {
                                                        entry.show_artist_songs =
                                                            !entry.show_artist_songs;
                                                        media::haptic(0);
                                                        cx.notify();
                                                    }
                                                })),
                                            )
                                        }),
                                )
                                .child(surface().px_2().child(self.visible_track_rows(
                                    &songs,
                                    preview_count,
                                    false,
                                    cx,
                                )))
                        })
                        .children(
                            [
                                ("Albums", "artist-albums", &artist.albums),
                                ("Singles", "artist-singles", &artist.singles),
                            ]
                            .into_iter()
                            .enumerate()
                            .filter(|(_, (_, _, releases))| !releases.is_empty())
                            .map(|(index, (label, id, releases))| {
                                let handle =
                                    &self.pages.last().expect("artist is open").artist_rails[index];
                                div().child(title(label, 22.)).child(faded_rail(
                                    id,
                                    handle,
                                    |rail| {
                                        rail.children(releases.iter().enumerate().map(
                                            |(i, release)| {
                                                let item = release.clone();
                                                let name = artist.name.clone();
                                                home_cover(
                                                    (id, i),
                                                    &item.title,
                                                    &item.subtitle,
                                                    artwork(&item.thumbnail),
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    media::haptic(0);
                                                    this.album(
                                                        item.browse_id.clone(),
                                                        item.title.clone(),
                                                        name.clone(),
                                                        item.thumbnail.clone(),
                                                        cx,
                                                    )
                                                }))
                                            },
                                        ))
                                    },
                                ))
                            }),
                        )
                        .when(!artist.related.is_empty(), |column| {
                            let handle =
                                &self.pages.last().expect("artist is open").artist_rails[2];
                            column.child(div().child(section_title("Related artists")).child(
                                faded_rail("related-artists", handle, |rail| {
                                    rail.children(artist.related.iter().enumerate().map(
                                        |(index, item)| {
                                            let item = item.clone();
                                            home_cover(
                                                ("related-artist", index),
                                                &item.name,
                                                &item.subtitle,
                                                div().size_full().p_2().child(
                                                    div()
                                                        .size_full()
                                                        .rounded_full()
                                                        .overflow_hidden()
                                                        .child(artist_portrait(
                                                            item.thumbnail.clone().into(),
                                                            (SHELF_CARD - 28.) as u32,
                                                        )),
                                                ),
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    media::haptic(0);
                                                    this.artist(
                                                        item.browse_id.clone(),
                                                        item.name.clone(),
                                                        cx,
                                                    );
                                                }),
                                            )
                                        },
                                    ))
                                }),
                            ))
                        })
                        .when(!artist.bio.is_empty(), |column| {
                            column
                                .child(title("About", 21.))
                                .child(caption(artist.bio.clone()))
                        })
                        .into_any_element()
                }
                _ => self.catalog_placeholder(cx),
            },
            Some(Page::Album) => match self.catalog_content() {
                Some(CatalogContent::Album(album)) => div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(release_header(&album.title, &album.artist, &album.cover))
                    .child(self.track_page(Page::Album, cx))
                    .into_any_element(),
                _ => self.catalog_placeholder(cx),
            },
            Some(Page::NowPlaying | Page::Lyrics) => {
                unreachable!("the player and theater have their own layouts")
            }
            None => match self.tab {
                Tab::Home => self.home(available, cx).into_any_element(),
                Tab::Search => self.search_view(cx).into_any_element(),
                Tab::Library => self.library_view(cx).into_any_element(),
                Tab::Profile => self.profile_view(available.width >= px(700.), cx),
            },
        }
    }

    fn menu(
        &self,
        track: &Track,
        height: Pixels,
        reveal: f32,
        reveal_velocity: f32,
        closing: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let queue_index = self.queue_menu_index.filter(|&index| {
            self.playback
                .queue
                .get(index)
                .is_some_and(|entry| entry.id == track.id)
        });
        let actions = [
            ("playNext", "Play next", "icons/next.svg"),
            ("append", "Add to queue", "icons/queue.svg"),
            (
                "like",
                if self.is_liked(track) {
                    "Remove from Liked Songs"
                } else {
                    "Like song"
                },
                "icons/heart-outline.svg",
            ),
            (
                "download",
                if self.downloads.iter().any(|entry| entry.id == track.id) {
                    "Remove download"
                } else {
                    "Download"
                },
                "icons/download.svg",
            ),
            ("artist", "Open artist", "icons/person.svg"),
            ("sendSong", "Send to a friend", "icons/forward.svg"),
            ("share", "Share link", "icons/link.svg"),
            ("playlist", "Add to playlist", "icons/plus.svg"),
            ("radio", "Start song radio", "icons/radio.svg"),
        ];
        let playlist = match self.current_page() {
            Some(Page::Playlist(index)) => Some(index),
            _ => None,
        };
        let view_sheet = cx.entity();
        let sheet_revision = self.sheet_revision;
        let sheet_panel = div()
            .relative()
            .occlude()
            .w_full()
            .max_w(px(520.))
            .max_h(height)
            .mx_auto()
            .flex()
            .flex_col()
            .px_5()
            .pt_3()
            .pb_6()
            .rounded_t_xl()
            .border_t_1()
            .border_color(motion::rgba_f32(palette().outline, 0.52))
            .bg(rgb(theme::mix_color(
                palette().surface,
                palette().glow,
                0.2,
            )))
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .pb_3()
                    .child(
                        div()
                            .w(px(36.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(motion::rgba_f32(palette().outline, 0.72)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .mb_2()
                    .child(
                        div()
                            .size(px(48.))
                            .rounded_md()
                            .flex_none()
                            .overflow_hidden()
                            .child(cover(track, 144)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(title(track.title.clone(), 19.).truncate())
                            .child(caption(track.artist.clone()).truncate()),
                    )
                    .child(
                        control("close-menu", "icons/close.svg", palette().text).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.back();
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .id("track-menu-actions")
                    .overflow_y_scroll()
                    .min_h_0()
                    .children(
                        actions
                            .into_iter()
                            .chain((!track.album.is_empty()).then_some(("album", "Open album", "icons/library.svg")))
                            .chain(queue_index.filter(|&i| i > self.playback.index + 1 && !self.playback.shuffle)
                                .map(|_| ("queueUp", "Move up in queue", "icons/prev.svg")))
                            .chain(queue_index.filter(|&i| i > self.playback.index && i + 1 < self.playback.queue.len() && !self.playback.shuffle)
                                .map(|_| ("queueDown", "Move down in queue", "icons/next.svg")))
                            .chain(queue_index.map(|_| ("removeQueue", "Remove from queue", "icons/trash.svg")))
                            .chain(self.room.active().then_some(("suggest", "Suggest to room", "icons/radio.svg")))
                            .chain(playlist.map(|_| {
                                ("removePlaylist", "Remove from playlist", "icons/trash.svg")
                            }))
                            .map(|(key, name, glyph)| {
                                let track = track.clone();
                                let press_key = motion::hash_tag_str("menu-item:", key);
                                div()
                            .id(key)
                            .relative()
                            .overflow_hidden()
                            .h(px(49.))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_3()
                            .rounded_lg()
                            .px_2()
                            .child(icon(glyph, palette().accent, 20.))
                            .child(name)
                            .child(motion::tactile_layer(
                                press_key,
                                px(10.),
                                palette().accent,
                                0.14,
                            ))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                media::haptic(0);
                                this.back();
                                match key {
                                    "like" => this.like(track.clone(), cx),
                                    "download" => this.download(track.clone(), cx),
                                    "artist" => this.artist(
                                        track.artist_id.clone(),
                                        track.artist.clone(),
                                        cx,
                                    ),
                                    "album" => this.open_track_album(&track, window, cx),
                                    "queueUp" | "queueDown" | "removeQueue" => {
                                        if !this.room.locked(this.device.account)
                                            && let Some(index) = queue_index
                                            && this.playback.queue.get(index).is_some_and(|entry| entry.id == track.id)
                                        {
                                            match key {
                                                "queueUp" => this.move_queue_track(index, index - 1),
                                                "queueDown" => this.move_queue_track(index, index + 1),
                                                _ => this.command("remove", index as u64),
                                            };
                                        }
                                    }
                                    "sendSong" => this.open_share_song(track.clone(), cx),
                                    "suggest" => this.suggest_in_room(track.clone(), cx),
                                    "share" => {
                                        if let Err(error) = media::share(&track.id) {
                                            log::error!(
                                                "Could not open share sheet: {error:#}"
                                            );
                                            this.message =
                                                Some("Could not share this track".into());
                                        }
                                    }
                                    "playlist" => {
                                        this.playlist_seed = Some(track.clone());
                                        this.open(Page::PlaylistPick);
                                    }
                                    "radio" => this.song_radio(track.clone(), cx),
                                    "removePlaylist" => {
                                        if let Some(index) = playlist {
                                            this.remove_playlist_track(index, &track.id, cx);
                                        }
                                    }
                                    _ => this.send_tracks(key, std::slice::from_ref(&track), 0),
                                }
                                cx.notify();
                            }))
                            }),
                    ),
            );

        let drag_progress = Rc::new(Cell::new(0.));
        let panel = sheet_panel.into_any_element();
        let panel = if closing {
            panel
        } else {
            motion::SwipeDismissY::new(
                ("menu-swipe", self.sheet_revision),
                74.,
                0. ..29.,
                self.saved.reduce_motion,
                move |_, cx| {
                    let _ = view_sheet.update(cx, |this, cx| {
                        if this.track_menu.is_some() && this.sheet_revision == sheet_revision {
                            this.track_menu = None;
                            this.update_back();
                            cx.notify();
                        }
                    });
                },
                panel,
            )
            .with_drag_progress(Rc::clone(&drag_progress))
            .into_any_element()
        };
        let travel = (f32::from(height) * 0.13).clamp(50., 94.);
        let panel = motion::offset_down(
            travel * (1. - reveal),
            -travel * reveal_velocity,
            div()
                .w_full()
                .flex()
                .flex_col()
                .opacity(motion::clamp01(reveal * 1.4))
                .child(panel)
                .into_any_element(),
        );

        let backdrop = div()
            .id("close-menu-backdrop")
            .absolute()
            .size_full()
            .top_0()
            .left_0()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let drag = motion::smoothstep(drag_progress.get() * 1.25);
                        let alpha = (144. / 255.) * reveal * (1. - drag);
                        window.paint_quad(fill(bounds, motion::rgba_f32(0, alpha)));
                    },
                )
                .size_full(),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.back();
                cx.notify();
            }));

        div()
            .id("track-menu-overlay")
            .absolute()
            .size_full()
            .top_0()
            .left_0()
            .flex()
            .items_end()
            .child(backdrop)
            .child(panel)
            .when(closing, |overlay| {
                overlay.child(div().absolute().inset_0().occlude())
            })
    }
}

impl Render for Sona {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _trace = gpui::android_trace::Section::begin(c"Sona build UI");
        let (mode, custom, dark) = self.saved.theme_colors().selection();
        let colors = mode.colors(custom, dark);
        if self.chrome_color.is_none() {
            let reduce_motion = self.saved.reduce_motion;
            window.on_next_frame(move |_, _| media::complete_launch(reduce_motion));
        }
        self.theme_motion
            .set_target(colors, self.saved.reduce_motion);
        let colors = self.theme_motion.current(window, self.saved.reduce_motion);
        if self.chrome_color != Some(colors.chrome) {
            media::chrome_color(colors.chrome);
            self.chrome_color = Some(colors.chrome);
        }
        theme::set_palette(colors);
        self.sync_message_timer(cx);

        let page = self.current_page();
        if page != Some(Page::Audio) && self.eq_drag.take().is_some() {
            crate::audio::configure(self.saved.playback);
        }
        let destination = (self.tab, page);
        if let Some((previous, focus)) = self.page_focus.take()
            && previous != destination
            && focus.is_focused(window)
        {
            window.blur(cx);
        }
        self.page_focus = window.focused(cx).map(|focus| (destination, focus));
        let is_home = page.is_none() && self.tab == Tab::Home;
        let is_profile = page.is_none() && self.tab == Tab::Profile;
        let content_opacity = if is_home {
            let now = Instant::now();
            if self
                .home_filter_fade
                .active_at(now, self.saved.reduce_motion)
            {
                window.request_animation_frame();
            }
            self.home_filter_fade
                .value_at(now, self.saved.reduce_motion)
        } else {
            1.
        };
        let full_player = page == Some(Page::NowPlaying);
        #[cfg(target_os = "ios")]
        let safe = {
            let (top,bottom,left,right) = gpui_mobile::safe_area_insets();
            Edges {
                top,
                bottom: bottom.max(gpui_mobile::keyboard_height()),
                left,
                right,
            }
        };
        #[cfg(target_os = "android")]
        let safe = gpui_mobile::android::jni::platform()
            .and_then(|platform| platform.primary_window())
            .map(|window| window.safe_area_insets_logical())
            .unwrap_or_default();
        let viewport = window.viewport_size();
        let available = size(
            viewport.width - px(safe.left + safe.right),
            viewport.height - px(safe.top + safe.bottom),
        );
        let wide_shell = available.width >= px(620.) && available.height >= px(260.);
        let now = Instant::now();
        let menu_reveal = self
            .track_menu_reveal
            .value_at(now, self.saved.reduce_motion);
        let menu_velocity = self
            .track_menu_reveal
            .velocity_at(now, self.saved.reduce_motion);
        if self
            .track_menu_reveal
            .active_at(now, self.saved.reduce_motion)
        {
            window.request_animation_frame();
        } else {
            self.closing_track_menu = None;
        }
        let label: SharedString = match page {
            Some(Page::Mix(index)) => format!("Daily Mix {}", index + 1).into(),
            Some(Page::Station(index)) => self::discovery::STATIONS[index].into(),
            Some(page) => page.title().into(),
            None => match self.tab {
                Tab::Home => "Home",
                Tab::Search => "Search",
                Tab::Library => "Your Library",
                Tab::Profile => "Profile",
            }
            .into(),
        };
        #[cfg(target_os = "ios")]
        crate::ios::page(&label);
        let track_list = matches!(
            page,
            Some(
                Page::Queue
                    | Page::Liked
                    | Page::Downloads
                    | Page::History
                    | Page::Mix(_)
                    | Page::TransitionMix
                    | Page::Station(_)
                    | Page::Playlist(_)
            )
        );
        let scroll_handle = self.pages.last().map_or_else(
            || self.tab_scrolls[self.tab.index() as usize].clone(),
            |entry| entry.scroll.clone(),
        );
        if page.is_none() && self.tab_scroll_follow.is_active() {
            self.tab_scroll_follow
                .step(&scroll_handle, window, self.saved.reduce_motion);
        }
        #[cfg(feature = "benchmark")]
        {
            let scroll_y = if track_list {
                self.pages.last().map_or(px(0.), |entry| {
                    entry.tracks.0.borrow().base_handle.offset().y
                })
            } else {
                scroll_handle.offset().y
            };
            let milli = |offset: Pixels| (f32::from(offset) * 1000.).round() as i64;
            crate::benchmark::observe([
                i64::from(self.tab.index()),
                crate::benchmark::java_hash(page.map_or("", Page::title)),
                milli(scroll_y),
                crate::benchmark::java_hash(self.search.read(cx).value()),
                self.home_filter as i64,
                i64::from(self.track_menu.is_some()),
                i64::from(self.playback.playing),
                self.playback.position as i64,
                self.playback.queue.len() as i64,
                milli(self.home_rails[1].offset().x),
                self.saved.liked.len() as i64,
                i64::from(self.saved.playback.equalizer.enabled),
                i64::from(self.lyric_controls),
                self.playback.index as i64,
            ]);
        }

        if matches!(page, Some(Page::Lyrics | Page::NowPlaying)) {
            self.refresh_playback_artwork(cx);
        }
        let modal_content = if page == Some(Page::Lyrics) {
            Some(self.theater(available, window, cx))
        } else if full_player {
            Some(self.now_playing(available, window, cx))
        } else {
            None
        };
        let modal_shell = modal_content.map(|content| {
            self.navigation
                .wrap(window, self.saved.reduce_motion, content)
        });

        let is_modal = modal_shell.is_some();
        let keyboard_open = gpui_mobile::keyboard_height() > 0.;
        let editing_theme = matches!(page, Some(Page::ThemeColor(_) | Page::SaveTheme));
        let mini = if !is_modal && !keyboard_open && !editing_theme && page != Some(Page::Queue) {
            self.mini_player(cx)
        } else {
            None
        };
        let has_mini = mini.is_some();

        let shell_body = if let Some(modal) = modal_shell {
            modal
        } else {
            let scroll_id = scroll_element_id(self.tab, page);
            let inner = div()
                .when(track_list, |el| {
                    el.flex().flex_col().flex_1().min_h_0().w_full()
                })
                .max_w(px(720.))
                .mx_auto()
                .w_full()
                .when(!is_home && !is_profile, |inner| {
                    inner.px(px(PAGE_GUTTER)).pt_3()
                })
                .pb_4()
                .opacity(content_opacity)
                .child(self.page_content(page, available, cx));

            let scroll_area = if track_list {
                div()
                    .id(scroll_id)
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(inner)
                    .into_any_element()
            } else {
                let scroller = div()
                    .id(scroll_id)
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll_handle)
                    .when(self.tab == Tab::Home && page.is_none(), |scroller| {
                        scroller.restrict_scroll_to_axis()
                    })
                    .child(inner)
                    .into_any_element();
                motion::elastic_scroll(
                    (
                        "elastic",
                        motion::hash_tag_id("elastic:", &scroll_id.into()),
                    ),
                    scroll_handle.clone(),
                    self.saved.reduce_motion,
                    scroller,
                )
            };

            let page_surface = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.header(
                    label.clone(),
                    page.is_some(),
                    (!track_list).then_some(scroll_handle),
                    cx,
                ))
                .child(scroll_area)
                .into_any_element();

            let main = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(self.navigation.wrap(
                            window,
                            self.saved.reduce_motion,
                            page_surface,
                        )),
                )
                .when(
                    !keyboard_open && !editing_theme && (has_mini || !wide_shell),
                    |shell| {
                        shell.child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_none()
                                .w_full()
                                .bg(rgb(palette().chrome))
                                .border_t_1()
                                .border_color(motion::rgba_f32(palette().outline, 0.44))
                                .children(mini)
                                .when(!wide_shell, |footer| footer.child(self.tab_bar(false, cx))),
                        )
                    },
                );
            div()
                .flex()
                .size_full()
                .min_h_0()
                .when(wide_shell && !keyboard_open && !editing_theme, |shell| {
                    shell.child(self.tab_bar(true, cx))
                })
                .child(main)
                .into_any_element()
        };

        let cancel_scroll_to_top = self.tab_scroll_follow.is_active().then(|| cx.entity());
        let toast_bottom = if is_modal || keyboard_open || editing_theme {
            px(24.)
        } else if wide_shell {
            px(if has_mini { 78. } else { 18. })
        } else if has_mini {
            px(130.)
        } else {
            px(70.)
        };

        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(palette().background))
            .font_family(self.saved.font.family())
            .text_color(rgb(palette().text))
            .text_size(px(15.))
            .pt(px(safe.top))
            .pb(px(safe.bottom))
            .pl(px(safe.left))
            .pr(px(safe.right))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |_, _, window, _| {
                                let view = window.current_view();
                                let cancel_scroll_on_touch = cancel_scroll_to_top.clone();
                                window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                                    if phase == DispatchPhase::Capture
                                        && event.source != ScrollSource::TouchMomentum
                                        && matches!(
                                            event.touch_phase,
                                            TouchPhase::Started | TouchPhase::Moved
                                        )
                                    {
                                        if motion::release_all_presses() {
                                            cx.notify(view);
                                        }
                                        if let Some(entity) = &cancel_scroll_to_top {
                                            entity.update(cx, |this, _| {
                                                this.tab_scroll_follow.cancel();
                                            });
                                        }
                                    }
                                });
                                window.on_mouse_event(
                                    move |event: &TouchDragEvent, phase, _, cx| {
                                        if phase != DispatchPhase::Capture {
                                            return;
                                        }
                                        if event.phase == TouchPhase::Started
                                            && let Some(entity) = &cancel_scroll_on_touch
                                        {
                                            entity.update(cx, |this, _| {
                                                this.tab_scroll_follow.cancel()
                                            });
                                        }
                                        if matches!(
                                            event.phase,
                                            TouchPhase::Ended | TouchPhase::Cancelled
                                        ) && motion::release_all_presses()
                                        {
                                            cx.notify(view);
                                        }
                                    },
                                );
                                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                                    if phase == DispatchPhase::Capture
                                        && motion::release_all_presses()
                                    {
                                        cx.notify(view);
                                    }
                                });
                            },
                        )
                        .absolute()
                        .size_0(),
                    )
                    .child(shell_body)
                    .children(self.playback_device_picker(cx))
                    .when_some(self.message.clone(), |root, message| {
                        let toast = div()
                            .bg(rgb(theme::mix_color(
                                palette().surface,
                                palette().glow,
                                0.35,
                            )))
                            .rounded_full()
                            .pl_4()
                            .pr_2()
                            .py_1()
                            .border_1()
                            .border_color(motion::rgba_f32(palette().accent, 0.38))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .size(px(7.))
                                            .rounded_full()
                                            .flex_none()
                                            .bg(rgb(palette().accent)),
                                    )
                                    .child(
                                        caption(message).text_color(rgb(palette().text)).truncate(),
                                    ),
                            )
                            .child(
                                control("dismiss-message", "icons/close.svg", palette().muted)
                                    .size(px(36.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.message = None;
                                        this.last_message_text = None;
                                        this._message_timer = None;
                                        cx.notify();
                                    })),
                            );
                        root.child(
                            div()
                                .absolute()
                                .left_4()
                                .right_4()
                                .bottom(toast_bottom)
                                .child(if self.saved.reduce_motion {
                                    toast.into_any_element()
                                } else {
                                    motion::sheet_enter(
                                        ("toast-anim", self.message_revision),
                                        false,
                                        toast.into_any_element(),
                                    )
                                }),
                        )
                    })
                    .children(
                        self.track_menu
                            .as_ref()
                            .map(|track| {
                                self.menu(
                                    track,
                                    available.height,
                                    menu_reveal,
                                    menu_velocity,
                                    false,
                                    cx,
                                )
                            })
                            .or_else(|| {
                                let track = self.closing_track_menu.as_ref()?;
                                Some(self.menu(
                                    track,
                                    available.height,
                                    menu_reveal,
                                    menu_velocity,
                                    true,
                                    cx,
                                ))
                            }),
                    ),
            )
    }
}

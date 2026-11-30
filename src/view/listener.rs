use super::*;
use crate::library::{Library, Listen, ListenerBanner, unix_time};
use chrono::{DateTime, Datelike, Local, Timelike};
use gpui::{Background, BorderStyle, EntityId, Point, Task, size, transparent_black};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    f32::consts::TAU,
    io::Read,
    path::Path,
    rc::Rc,
    thread,
};
use unicode_segmentation::UnicodeSegmentation;

const DAY: u64 = 86_400;
const HISTORY_PAGE: usize = 8;
const PROFILE_PREVIEW_ROWS: usize = 3;
const ACTIVITY_BUCKETS: usize = 12;
const PROFILE_ROW_ART: f32 = 30.;
const BANNER_CENTER: [f32; 2] = [0.5, 0.5];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Period {
    #[default]
    Week,
    Month,
    All,
}

impl Period {
    fn label(self) -> &'static str {
        match self {
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::All => "All time",
        }
    }

    fn start(self, now: u64) -> u64 {
        match self {
            Self::Week => now.saturating_sub(8 * DAY),
            Self::Month => now.saturating_sub(30 * DAY),
            Self::All => 0,
        }
    }

    fn activity_buckets(self) -> usize {
        match self {
            Self::Week => 7,
            Self::Month => 10,
            Self::All => ACTIVITY_BUCKETS,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ProfileTab {
    #[default]
    Overview,
    Activity,
    Library,
    Insights,
    Collections,
}

impl ProfileTab {
    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Activity => "Activity",
            Self::Library => "Library",
            Self::Insights => "Insights",
            Self::Collections => "Collections",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProfileImage {
    Avatar,
    Banner,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageWork {
    Pick(ProfileImage),
    Collage,
}

#[derive(Clone)]
struct BannerSource {
    bytes: Arc<[u8]>,
    picture: BannerPicture,
    aspect: f32,
}

#[derive(Clone)]
enum BannerPicture {
    Still(Arc<gpui::Image>),
    Gif(Rc<RefCell<GifPlayback>>),
}

type GifFrame = (Arc<RenderImage>, Duration);

#[derive(Default)]
struct GifPlayback {
    first: Option<Arc<RenderImage>>,
    frame: Option<Arc<RenderImage>>,
    until: Option<Instant>,
    frames: Option<async_channel::Receiver<GifFrame>>,
    pending: Option<Task<()>>,
    views: Vec<EntityId>,
    finished: bool,
}

impl GifPlayback {
    fn stop(&mut self, window: &mut Window, keep_first: bool) {
        self.pending = None;
        self.frames = None;
        self.until = None;
        self.views.clear();
        self.finished = false;
        let previous = self.frame.take();
        if keep_first {
            if let Some(first) = &self.first
                && previous.as_ref().is_some_and(|frame| frame.id != first.id)
            {
                window.update_streaming_image(first.id, first, previous.as_deref());
            }
        } else if let Some(frame) = self.first.take() {
            let _ = window.drop_image(frame);
        }
    }

    fn paint(
        player: &Rc<RefCell<Self>>,
        bytes: &Arc<[u8]>,
        bounds: Bounds<Pixels>,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let visible = bounds.intersect(&window.content_mask().bounds);
        if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
            return;
        }
        let mut state = player.borrow_mut();
        if !animate && state.first.is_some()
            && (state.frames.is_some() || state.frame.as_ref().is_some_and(|frame| Some(frame) != state.first.as_ref()))
        {
            state.stop(window, true);
        }
        if let Some(first) = &state.first {
            let frame = if animate { state.frame.as_ref().unwrap_or(first) } else { first };
            let _ = window.paint_streaming_image(bounds, first.id, frame);
        }
        if state.finished || (!animate && state.first.is_some()) {
            return;
        }
        let view = window.current_view();
        if !state.views.contains(&view) {
            state.views.push(view);
        }
        if state.pending.is_some() {
            return;
        }
        let rx = state
            .frames
            .get_or_insert_with(|| {
                let (tx, rx) = async_channel::bounded(2);
                let bytes = bytes.clone();
                let _ = thread::Builder::new()
                    .name("sona-banner".into())
                    .spawn(move || decode_banner_frames(&bytes, tx));
                rx
            })
            .clone();
        let mut wait = state.until.map_or(Duration::ZERO, |until| {
            until.saturating_duration_since(Instant::now())
        });
        let player = Rc::downgrade(player);
        state.pending = Some(window.spawn(cx, async move |cx| {
            let mut minute = unix_time() / 60;
            loop {
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
                let frame = rx.recv().await.ok();
                let next = cx.update(|window, cx| {
                    let player = player.upgrade()?;
                    let mut state = player.borrow_mut();
                    if window.is_minimized() {
                        state.pending = None;
                        state.frames = None;
                        return None;
                    }
                    let Some((frame, delay)) = frame else {
                        state.finished = true;
                        state.pending = None;
                        state.frames = None;
                        return None;
                    };
                    let first_frame = state.first.is_none();
                    let id = state.first.get_or_insert_with(|| frame.clone()).id;
                    let painted = !first_frame
                        && window.update_streaming_image(id, &frame, state.frame.as_deref());
                    state.frame = Some(frame);
                    let current_minute = unix_time() / 60;
                    if !painted || minute != current_minute {
                        for &view in &state.views {
                            cx.notify(view);
                        }
                        minute = current_minute;
                    }
                    if !animate || (!painted && !first_frame) {
                        state.pending = None;
                        state.frames = None;
                        return None;
                    }
                    let now = Instant::now();
                    let frame_start = state.until
                        .filter(|at| now.saturating_duration_since(*at) < delay)
                        .unwrap_or(now);
                    let until = frame_start + delay;
                    state.until = Some(until);
                    Some(until.saturating_duration_since(now))
                });
                let Ok(Some(next)) = next else { break };
                wait = next;
            }
        }));
    }
}

fn decode_banner_frames(bytes: &[u8], tx: async_channel::Sender<GifFrame>) {
    use image::{AnimationDecoder, ImageDecoder};
    loop {
        let Ok(mut decoder) = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)) else {
            return;
        };
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(2048);
        limits.max_image_height = Some(2048);
        limits.max_alloc = Some(48 * 1024 * 1024);
        if decoder.set_limits(limits).is_err() {
            return;
        }
        let mut count = 0;
        for frame in decoder.into_frames() {
            if tx.is_closed() {
                return;
            }
            let Ok(mut frame) = frame else { return };
            let delay = Duration::from(frame.delay()).max(Duration::from_millis(1));
            for pixel in frame.buffer_mut().chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            let frame = Arc::new(RenderImage::new([frame]));
            if tx.send_blocking((frame, delay)).is_err() {
                return;
            }
            count += 1;
        }
        if count < 2 {
            break;
        }
    }
}

#[derive(Clone)]
pub(crate) struct BannerCrop {
    source: BannerSource,
    position: [f32; 2],
    existing: bool,
    drag: Option<(Point<Pixels>, [f32; 2])>,
}

impl BannerCrop {
    fn new(source: BannerSource, position: [f32; 2], existing: bool) -> Self {
        Self {
            source,
            position,
            existing,
            drag: None,
        }
    }
}

enum PickedProfileImage {
    Avatar(Vec<u8>),
    Banner {
        bytes: Vec<u8>,
        format: gpui::ImageFormat,
        dimensions: (u32, u32),
    },
}

impl BannerSource {
    fn new(bytes: Arc<[u8]>, format: gpui::ImageFormat, dimensions: (u32, u32)) -> Self {
        let picture = if format == gpui::ImageFormat::Gif {
            BannerPicture::Gif(Rc::default())
        } else {
            BannerPicture::Still(Arc::new(gpui::Image::from_bytes(format, bytes.to_vec())))
        };
        Self {
            bytes,
            picture,
            aspect: dimensions.0 as f32 / dimensions.1.max(1) as f32,
        }
    }

    fn saved(bytes: Arc<[u8]>) -> Option<Self> {
        let (format, render_format) = if bytes.starts_with(b"GIF8") {
            (image::ImageFormat::Gif, gpui::ImageFormat::Gif)
        } else {
            (image::ImageFormat::Jpeg, gpui::ImageFormat::Jpeg)
        };
        let dimensions = image::ImageReader::with_format(std::io::Cursor::new(&bytes), format)
            .into_dimensions()
            .ok()?;
        Some(Self::new(bytes, render_format, dimensions))
    }

    fn picture(&self, fit: ObjectFit, reduce_motion: bool) -> AnyElement {
        match &self.picture {
            BannerPicture::Still(image) => img(image.clone()).size_full().object_fit(fit).into_any_element(),
            BannerPicture::Gif(player) => {
                let bytes = self.bytes.clone();
                let player = player.clone();
                canvas(|_, _, _| {}, move |bounds, _, window, cx| {
                    GifPlayback::paint(&player, &bytes, bounds, !reduce_motion, window, cx);
                })
                .size_full()
                .into_any_element()
            }
        }
    }
}

impl BannerPicture {
    fn release(self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Still(image) => {
                if let Some(rendered) = image.clone().get_render_image(window, cx) {
                    let _ = window.drop_image(rendered);
                }
                image.remove_asset(cx);
            }
            Self::Gif(player) => player.borrow_mut().stop(window, false),
        }
    }
}

#[derive(Clone, Copy)]
struct ChartHover {
    index: usize,
    anchor: Point<Pixels>,
}

struct GenrePreview {
    selected: String,
    source: Bounds<Pixels>,
    opened: Instant,
    leaving: Option<Instant>,
    source_hovered: bool,
    popout_hovered: bool,
}

impl ProfileImage {
    fn label(self) -> &'static str {
        match self {
            Self::Avatar => "profile picture",
            Self::Banner => "profile banner",
        }
    }
}

#[derive(Default)]
pub(crate) struct ListenerView {
    period: Period,
    tab: ProfileTab,
    transition: Option<Instant>,
    show_time: bool,
    history_page: usize,
    stats: Option<(u64, Rc<Stats>)>,
    stats_work: Option<Task<()>>,
    avatar: Option<Arc<gpui::Image>>,
    banner: Option<BannerSource>,
    retired_images: Vec<BannerPicture>,
    image_work: Option<ImageWork>,
    activity_hover: Option<ChartHover>,
    genre_preview: Option<GenrePreview>,
    genre_requests: HashSet<String>,
}

impl ListenerView {
    pub(super) fn minute_changed(&self) -> bool {
        self.stats_work.is_none()
            && self.stats.as_ref().is_some_and(|(at, _)| unix_time() / 60 != *at / 60)
    }

    pub(crate) fn reset_genre_preview(&mut self) {
        self.genre_preview = None;
    }

    pub(crate) fn invalidate(&mut self) {
        self.stats = None;
        self.stats_work = None;
        self.activity_hover = None;
    }
}

#[derive(Default)]
struct Stats {
    count: usize,
    unique_tracks: usize,
    unique_artists: usize,
    seconds: u64,
    activity_start: u64,
    observed_from: Option<u64>,
    activity: [usize; ACTIVITY_BUCKETS],
    activity_seconds: [usize; ACTIVITY_BUCKETS],
    activity_known_lengths: [usize; ACTIVITY_BUCKETS],
    activity_tracks: [usize; ACTIVITY_BUCKETS],
    activity_artists: [usize; ACTIVITY_BUCKETS],
    activity_top: [Option<TrackHighlight>; ACTIVITY_BUCKETS],
    hours: [[usize; 24]; 7],
    tracks: Vec<(Track, usize)>,
    artists: Vec<(crate::catalog::ArtistCredit, usize)>,
    genres: Vec<(String, GenreTotals)>,
    history: Vec<(Track, u64)>,
}

struct TrackHighlight {
    title: String,
    artist: String,
    echoes: usize,
}

impl TrackHighlight {
    fn new(track: &Track, echoes: usize) -> Self {
        Self {
            title: track.title.clone(),
            artist: track.artist.clone(),
            echoes,
        }
    }
}

#[derive(Default)]
struct GenreTotals {
    echoes: usize,
    tracks: usize,
    artists: HashMap<String, (String, usize)>,
    seconds: u64,
    top_tracks: Vec<(Track, usize)>,
}

fn local_time(timestamp: u64) -> Option<DateTime<Local>> {
    DateTime::from_timestamp(i64::try_from(timestamp).ok()?, 0)
        .map(|time| time.with_timezone(&Local))
}

fn ranking<K: Ord>(counts: HashMap<K, usize>) -> Vec<(K, usize)> {
    let mut rows: Vec<_> = counts.into_iter().collect();
    rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    rows
}

fn collage_candidates(library: &Library, now: u64) -> Vec<Track> {
    let listener = &library.listener;
    let mut counts = HashMap::new();
    for listen in listener
        .listens
        .iter()
        .filter(|listen| listen.played_at <= now)
    {
        if listener.tracks.contains_key(listen.track_id.as_ref()) {
            *counts.entry(listen.track_id.as_ref()).or_default() += 1;
        }
    }
    let ranked_tracks = ranking(counts);
    let mut groups = HashMap::new();
    for &(id, plays) in &ranked_tracks {
        let track = &listener.tracks[id];
        let key = if !track.album_id.is_empty() {
            (0, track.album_id.clone())
        } else if !track.album.is_empty() {
            (
                1,
                format!(
                    "{} · {}",
                    crate::mixes::identity(&track.artist),
                    crate::mixes::identity(&track.album)
                ),
            )
        } else {
            (2, track.id.clone())
        };
        let (_, echoes) = groups.entry(key).or_insert((id, 0usize));
        *echoes += plays;
    }
    let mut albums: Vec<_> = groups.into_values().collect();
    albums.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut seen = HashSet::new();
    albums
        .into_iter()
        .chain(ranked_tracks)
        .filter_map(|(id, _)| {
            let track = &listener.tracks[id];
            let source = if track.thumbnail.is_empty() {
                id
            } else {
                &track.thumbnail
            };
            seen.insert(source).then(|| track.clone())
        })
        .take(12)
        .collect()
}

fn recording_genre<'a>(library: &'a Library, id: &str) -> Option<&'a str> {
    if let Some(Some(genre)) = library.listener.recording_genres.get(id) {
        return Some(genre);
    }
    library
        .taste
        .audience
        .values()
        .filter_map(|source| {
            Some((
                source.day,
                source.tags.get(id)?.iter().find(|tag| !tag.is_empty())?,
            ))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)))
        .map(|(_, tag)| tag.as_str())
}

impl Stats {
    fn build(library: &Library, period: Period, now: u64, history_page: usize) -> Self {
        profile_scope!("listener_stats");
        let listener = &library.listener;
        let mut stats = Self::default();
        let start = period.start(now);
        let mut first_echo = None;
        for item in listener.listens.iter() {
            if item.played_at <= now
                && first_echo.is_none_or(|first| item.played_at < first)
                && listener.tracks.contains_key(item.track_id.as_ref())
            {
                first_echo = Some(item.played_at);
            }
        }
        let activity_start = if period == Period::All {
            first_echo.unwrap_or(now)
        } else {
            start
        };
        let buckets = period.activity_buckets();
        let activity_span = now.saturating_sub(activity_start).max(1);
        let today = local_time(now).map(|time| time.date_naive());
        stats.activity_start = activity_start;
        stats.observed_from = first_echo.map(|first| first.max(start));
        let mut tracks: HashMap<&str, [usize; ACTIVITY_BUCKETS]> = HashMap::new();
        let mut bucket_artists: [HashSet<String>; ACTIVITY_BUCKETS] = Default::default();
        for item in listener.listens.iter().rev() {
            if item.played_at < start || item.played_at > now {
                continue;
            }
            let Some(track) = listener.tracks.get(item.track_id.as_ref()) else {
                continue;
            };
            let local = local_time(item.played_at);
            let offset = item.played_at - activity_start;
            let bucket = if period == Period::Week {
                let days_ago = today.zip(local.as_ref()).map_or(
                    now.saturating_sub(item.played_at) as i64 / DAY as i64,
                    |(today, time)| (today - time.date_naive()).num_days(),
                );
                if !(0..7).contains(&days_ago) {
                    continue;
                }
                6 - days_ago as usize
            } else if item.played_at == now {
                buckets - 1
            } else {
                (offset * buckets as u64 / activity_span) as usize
            };
            stats.count += 1;
            stats.seconds += u64::from(track.duration);
            stats.activity[bucket] += 1;
            stats.activity_seconds[bucket] += track.duration as usize;
            stats.activity_known_lengths[bucket] += usize::from(track.duration > 0);
            if let Some(time) = local {
                stats.hours[time.weekday().num_days_from_monday() as usize]
                    [time.hour() as usize] += 1;
            }
            tracks.entry(item.track_id.as_ref()).or_default()[bucket] += 1;
            if stats.count > history_page * HISTORY_PAGE && stats.history.len() < HISTORY_PAGE {
                stats.history.push((track.clone(), item.played_at));
            }
        }
        stats.unique_tracks = tracks.len();
        let mut albums = HashMap::new();
        for track in listener.tracks.values() {
            if !track.album_id.is_empty()
                && let Some(tag) = recording_genre(library, &track.id)
            {
                albums
                    .entry(track.album_id.as_str())
                    .and_modify(|genre| {
                        if *genre != Some(tag) {
                            *genre = None;
                        }
                    })
                    .or_insert(Some(tag));
            }
        }
        let mut artists: HashMap<String, (crate::catalog::ArtistCredit, usize)> = HashMap::new();
        let mut genres = HashMap::<String, GenreTotals>::new();
        let top_tracks = ranking(
            tracks
                .iter()
                .map(|(&id, counts)| (id, counts.iter().sum()))
                .collect(),
        );
        for &(id, count) in &top_tracks {
            let track = &listener.tracks[id];
            let track_buckets = &tracks[id];
            let mut credited = Vec::new();
            for credit in track.credits_cow().iter() {
                let key = crate::mixes::identity(&credit.name);
                if !key.is_empty() && !credited.contains(&key) {
                    let (artist, echoes) = artists
                        .entry(key.clone())
                        .or_insert_with(|| (credit.clone(), 0));
                    if artist.browse_id.is_empty() && !credit.browse_id.is_empty() {
                        artist.browse_id.clone_from(&credit.browse_id);
                    }
                    *echoes += count;
                    credited.push(key);
                }
            }
            for (bucket, names) in bucket_artists.iter_mut().enumerate().take(buckets) {
                let echoes = track_buckets[bucket];
                if echoes > 0 {
                    stats.activity_tracks[bucket] += 1;
                    names.extend(credited.iter().cloned());
                    let top = &mut stats.activity_top[bucket];
                    if top.as_ref().is_none_or(|top| echoes > top.echoes) {
                        *top = Some(TrackHighlight::new(track, echoes));
                    }
                }
            }
            let artist_genre =
                |key: &String| crate::mixes::artist_genres_for(key, &library.taste).next();
            let genre = recording_genre(library, id)
                .or_else(|| credited.first().and_then(artist_genre))
                .or_else(|| albums.get(track.album_id.as_str()).copied().flatten())
                .or_else(|| credited.iter().skip(1).find_map(artist_genre));
            if let Some(tag) = genre {
                let genre = genres.entry(tag.to_owned()).or_default();
                genre.echoes += count;
                genre.tracks += 1;
                for key in credited {
                    let entry = genre
                        .artists
                        .entry(key.clone())
                        .or_insert_with(|| (artists[&key].0.name.clone(), 0));
                    entry.1 += count;
                }
                genre.seconds += u64::from(track.duration) * count as u64;
                if genre.top_tracks.len() < 5 {
                    genre.top_tracks.push((track.clone(), count));
                }
            }
        }
        stats.unique_artists = artists.len();
        stats.activity_artists = bucket_artists.map(|names| names.len());
        stats.tracks = top_tracks
            .into_iter()
            .take(6)
            .map(|(id, count)| (listener.tracks[id].clone(), count))
            .collect();
        stats.artists = artists.into_values().collect();
        stats
            .artists
            .sort_unstable_by(|(a, a_count), (b, b_count)| {
                b_count.cmp(a_count).then_with(|| a.name.cmp(&b.name))
            });
        stats.artists.truncate(6);
        stats.genres = genres.into_iter().collect();
        stats
            .genres
            .sort_unstable_by(|a, b| b.1.echoes.cmp(&a.1.echoes).then_with(|| a.0.cmp(&b.0)));
        if stats.genres.len() > 5 {
            let mut other = GenreTotals::default();
            for (_, genre) in stats.genres.drain(5..) {
                other.echoes += genre.echoes;
                other.tracks += genre.tracks;
                other.seconds += genre.seconds;
                for (key, (name, echoes)) in genre.artists {
                    other.artists.entry(key).or_insert((name, 0)).1 += echoes;
                }
                other.top_tracks.extend(genre.top_tracks);
            }
            other
                .top_tracks
                .sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));
            other.top_tracks.truncate(5);
            stats.genres.push(("Other genres".to_owned(), other));
        }
        stats
    }
}

fn listener_stats(
    library: &Library,
    period: Period,
    now: u64,
    page: usize,
) -> (Stats, usize) {
    let stats = Stats::build(library, period, now, page);
    let last_page = stats.count.div_ceil(HISTORY_PAGE).saturating_sub(1);
    if page > last_page {
        (Stats::build(library, period, now, last_page), last_page)
    } else {
        (stats, page)
    }
}

fn elapsed_label(seconds: u64) -> String {
    match seconds {
        0..=59 => "Just now".to_owned(),
        60..=3599 => format!("{}m ago", seconds / 60),
        3600..=86399 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / DAY),
    }
}

fn count_label(n: usize) -> String {
    let number = n.to_string();
    let mut displayed = String::with_capacity(number.len() + number.len() / 3);
    for (index, character) in number.chars().enumerate() {
        if index > 0 && (number.len() - index) % 3 == 0 {
            displayed.push(',');
        }
        displayed.push(character);
    }
    displayed
}

fn read_profile_image(path: &Path, kind: ProfileImage) -> anyhow::Result<PickedProfileImage> {
    use anyhow::{Context as _, ensure};
    use image::{AnimationDecoder, ImageDecoder};
    const MAX_BYTES: u64 = 20 * 1024 * 1024;
    let mut input = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut input)?;
    ensure!(
        input.len() as u64 <= MAX_BYTES,
        "Choose an image smaller than 20 MB"
    );
    if kind == ProfileImage::Banner && input.starts_with(b"GIF8") {
        let mut decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&input))?;
        let dimensions @ (width, height) = decoder.dimensions();
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(2048);
        limits.max_image_height = Some(2048);
        limits.max_alloc = Some(48 * 1024 * 1024);
        decoder
            .set_limits(limits)
            .context("Choose a GIF no larger than 2048 × 2048")?;
        let mut pixels = 0;
        for frame in decoder.into_frames() {
            pixels += u64::from(width) * u64::from(height);
            ensure!(
                pixels <= 32_000_000,
                "Choose a GIF with smaller dimensions or fewer frames"
            );
            frame.context("Could not read this GIF")?;
        }
        ensure!(pixels > 0, "This GIF contains no frames");
        return Ok(PickedProfileImage::Banner {
            bytes: input,
            format: gpui::ImageFormat::Gif,
            dimensions,
        });
    }

    let mut decoder = image::ImageReader::new(std::io::Cursor::new(input)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    decoder.limits(limits);
    let mut decoder = decoder
        .into_decoder()
        .context("Could not open this picture")?;
    let orientation = decoder.orientation().ok();
    let mut photo =
        image::DynamicImage::from_decoder(decoder).context("Could not read this picture")?;
    if let Some(orientation) = orientation {
        photo.apply_orientation(orientation);
    }
    let filter = image::imageops::FilterType::Triangle;
    let output = match kind {
        ProfileImage::Avatar => {
            let side = photo.width().min(photo.height());
            photo
                .crop_imm(
                    (photo.width() - side) / 2,
                    (photo.height() - side) / 2,
                    side,
                    side,
                )
                .resize_exact(192, 192, filter)
        }
        ProfileImage::Banner if photo.width().max(photo.height()) > 1920 => {
            photo.resize(1920, 1920, filter)
        }
        ProfileImage::Banner => photo,
    }
    .into_rgb8();
    let dimensions = output.dimensions();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 88).encode_image(&output)?;
    Ok(match kind {
        ProfileImage::Avatar => PickedProfileImage::Avatar(bytes),
        ProfileImage::Banner => PickedProfileImage::Banner {
            bytes,
            format: gpui::ImageFormat::Jpeg,
            dimensions,
        },
    })
}

fn banner_height(profile_width: f32) -> f32 {
    if profile_width < 610. { 134. } else { 155. }
}

fn banner_cover(
    source: &BannerSource,
    aspect: f32,
    position: [f32; 2],
    reduce_motion: bool,
) -> AnyElement {
    let width = (source.aspect / aspect).max(1.);
    let height = (aspect / source.aspect).max(1.);
    div()
        .absolute()
        .w(relative(width))
        .h(relative(height))
        .left(relative((1. - width) * position[0]))
        .top(relative((1. - height) * position[1]))
        .child(source.picture(ObjectFit::Fill, reduce_motion))
        .into_any_element()
}

fn section_heading(
    title: &'static str,
    subtitle: impl Into<SharedString>,
    action: Option<AnyElement>,
) -> Div {
    home::surface()
        .min_w_0()
        .px(px(16.))
        .py(px(14.))
        .flex()
        .flex_col()
        .gap(px(11.))
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(text_px(17.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(text_px(13.))
                                .line_height(px(17.))
                                .text_color(rgb(palette().muted))
                                .child(subtitle.into()),
                        ),
                )
                .children(action),
        )
}

fn section(title: &'static str, subtitle: impl Into<SharedString>) -> Div {
    section_heading(title, subtitle, None)
}

fn profile_inset() -> Div {
    div()
        .rounded(px(8.))
        .border_1()
        .border_color(rgba(accent_rgba(0x19)))
        .bg(rgba((palette().panel << 8) | 0xad))
}

fn empty_message(icon: Icon, title: &'static str, detail: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(11.))
        .child(
            div()
                .size(px(34.))
                .flex_shrink_0()
                .rounded(px(9.))
                .bg(rgba(accent_rgba(0x19)))
                .flex()
                .items_center()
                .justify_center()
                .child(draw_icon(icon, 17., rgb(palette().accent).into())),
        )
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(text_px(14.))
                        .line_height(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(text_px(12.))
                        .line_height(px(16.))
                        .text_color(rgb(palette().muted))
                        .child(detail.into()),
                ),
        )
}

fn empty_panel(icon: Icon, title: &'static str, detail: &'static str) -> Div {
    profile_inset()
        .flex_1()
        .flex()
        .items_center()
        .p(px(12.))
        .child(empty_message(icon, title, detail))
}

fn duration_label(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{} h {} m", seconds / 3600, seconds / 60 % 60)
    } else if seconds >= 60 || seconds == 0 {
        format!("{} m", seconds / 60)
    } else {
        format!("{seconds} s")
    }
}

fn echo_count(count: usize) -> String {
    format!(
        "{} {}",
        count_label(count),
        if count == 1 { "echo" } else { "echoes" }
    )
}

fn chart_readout(
    anchor: Point<Pixels>,
    title: String,
    subtitle: String,
    color: u32,
    values: [(&'static str, String); 4],
    top: Option<&TrackHighlight>,
) -> impl IntoElement {
    let [first, second, third, fourth] = values;
    let stat = |(label, value)| {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette().muted))
                    .child(label),
            )
            .child(
                div()
                    .truncate()
                    .text_size(text_px(17.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(value),
            )
    };
    let row = |left, right| {
        div()
            .flex()
            .gap(px(12.))
            .child(stat(left))
            .child(stat(right))
    };
    let panel = div()
        .w(px(250.))
        .px(px(12.))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(px(9.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgba((color << 8) | 0x54))
        .bg(rgb(palette().modal))
        .shadow_lg()
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .mt(px(5.))
                        .size(px(7.))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(rgb(color)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(text_px(15.))
                                .line_height(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette().muted))
                                .child(subtitle),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(7.))
                .rounded(px(6.))
                .p(px(8.))
                .bg(rgb(palette().panel))
                .child(row(first, second))
                .child(row(third, fourth)),
        )
        .when_some(top, |el, top| {
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .child("Most played"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(top.title.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(rgb(palette().muted))
                            .child(format!("{} · {}", top.artist, echo_count(top.echoes))),
                    ),
            )
        });
    deferred(
        anchored()
            .position(anchor + point(px(13.), px(16.)))
            .child(panel),
    )
    .with_priority(1)
}

fn share_label(count: usize, total: usize) -> String {
    let share = count as f64 * 100. / total.max(1) as f64;
    if count > 0 && share < 0.1 {
        "<0.1%".to_owned()
    } else if (share - share.round()).abs() < 0.05 {
        format!("{share:.0}%")
    } else {
        format!("{share:.1}%")
    }
}

fn activity_interval(period: Period, bucket: usize, start: u64, now: u64) -> String {
    if period == Period::Week {
        return local_time(now).map_or_else(
            || format!("Day {}", bucket + 1),
            |today| {
                (today.date_naive() - chrono::Days::new(6 - bucket as u64))
                    .format("%a, %b %-d")
                    .to_string()
            },
        );
    }
    let buckets = period.activity_buckets() as u64;
    let span = now.saturating_sub(start);
    let from = start + (span * bucket as u64).div_ceil(buckets);
    let until = if bucket + 1 == buckets as usize {
        now
    } else {
        (start + (span * (bucket as u64 + 1)).div_ceil(buckets))
            .saturating_sub(1)
            .max(from)
    };
    match (local_time(from), local_time(until)) {
        (Some(from), Some(until)) if from.date_naive() == until.date_naive() => {
            format!(
                "{} · {}–{}",
                from.format("%b %-d, %Y"),
                from.format("%H:%M:%S"),
                until.format("%H:%M:%S")
            )
        }
        (Some(from), Some(until)) => format!(
            "{} – {}",
            from.format("%b %-d, %Y %H:%M"),
            until.format("%b %-d, %Y %H:%M")
        ),
        _ => format!("Bucket {}", bucket + 1),
    }
}

fn chart_dot(
    window: &mut Window,
    center: Point<Pixels>,
    radius: f32,
    color: impl Into<Background>,
) {
    let radius = px(radius);
    window.paint_quad(gpui::quad(
        Bounds {
            origin: center - point(radius, radius),
            size: size(radius * 2., radius * 2.),
        },
        radius,
        color,
        px(0.),
        transparent_black(),
        BorderStyle::default(),
    ));
}

fn trace_chart(path: &mut gpui::PathBuilder, points: &[Point<Pixels>]) {
    path.move_to(points[0]);
    let slopes: Vec<_> = points
        .windows(2)
        .map(|pair| f32::from(pair[1].y - pair[0].y))
        .collect();
    let tangent = |i| match i {
        0 => slopes[0],
        i if i == points.len() - 1 => slopes[i - 1],
        i => {
            let previous = slopes[i - 1];
            let next = slopes[i];
            if previous * next <= 0. {
                0.
            } else {
                2. * previous * next / (previous + next)
            }
        }
    };
    // Monotone cubic segments preserve peaks and flat runs without overshooting.
    for (i, pair) in points.windows(2).enumerate() {
        let [a, b] = [pair[0], pair[1]];
        let dx = (b.x - a.x) / 3.;
        path.cubic_bezier_to(
            b,
            point(a.x + dx, a.y + gpui::px(tangent(i) / 3.)),
            point(b.x - dx, b.y - gpui::px(tangent(i + 1) / 3.)),
        );
    }
}

fn line_chart(
    values: &[usize],
    ceiling: usize,
    main_chart: bool,
    active: Option<usize>,
) -> impl IntoElement {
    let values = values.to_vec();
    let accent = palette().accent;
    let panel = palette().panel;
    let ink = palette().text;
    let grid_color = palette().border;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let inset_x = px(if main_chart { 5. } else { 4. });
            let inset_y = px(if main_chart { 5. } else { 5. });
            let width = (bounds.size.width - inset_x * 2.).max(px(0.));
            let height = (bounds.size.height - inset_y * 2.).max(px(0.));
            if width <= px(0.) || height <= px(0.) || values.len() < 2 {
                return;
            }
            let origin = bounds.origin + point(inset_x, inset_y);
            let bottom = origin.y + height;
            let points: Vec<_> = values
                .iter()
                .enumerate()
                .map(|(i, &value)| {
                    point(
                        origin.x + width * (i as f32 / (values.len() - 1) as f32),
                        bottom - height * (value as f32 / ceiling.max(1) as f32).clamp(0., 1.),
                    )
                })
                .collect();
            if main_chart {
                for i in 0..=4 {
                    let y = origin.y + height * (i as f32 / 4.);
                    window.paint_quad(gpui::fill(
                        Bounds {
                            origin: point(origin.x, y),
                            size: size(width, gpui::px(1.)),
                        },
                        rgba((grid_color << 8) | if i == 4 { 0xff } else { 0xa8 }),
                    ));
                }
            }
            if values.iter().all(|&value| value == 0) {
                if !main_chart {
                    window.paint_quad(gpui::fill(
                        Bounds {
                            origin: point(origin.x, bottom),
                            size: size(width, gpui::px(1.)),
                        },
                        rgba((accent << 8) | 0x32),
                    ));
                }
                return;
            }

            let mut fill = gpui::PathBuilder::fill();
            trace_chart(&mut fill, &points);
            fill.line_to(point(points.last().unwrap().x, bottom));
            fill.line_to(point(points[0].x, bottom));
            fill.close();
            if let Ok(path) = fill.build() {
                window.paint_path(
                    path,
                    linear_gradient(
                        180.,
                        linear_color_stop(
                            rgba((accent << 8) | if main_chart { 0x59 } else { 0x45 }),
                            0.,
                        ),
                        linear_color_stop(rgba((accent << 8) | 0x07), 1.),
                    ),
                );
            }

            let selected = active.and_then(|index| points.get(index).copied());
            if let Some(point) = selected {
                window.paint_quad(gpui::fill(
                    Bounds {
                        origin: gpui::point(point.x - gpui::px(0.5), origin.y),
                        size: size(gpui::px(1.), height),
                    },
                    linear_gradient(
                        180.,
                        linear_color_stop(rgba((accent << 8) | 0x28), 0.),
                        linear_color_stop(rgba((accent << 8) | 0xba), 0.84),
                    ),
                ));
            }

            let mut line = gpui::PathBuilder::stroke(px(if main_chart { 2.05 } else { 1.85 }));
            trace_chart(&mut line, &points);
            if let Ok(path) = line.build() {
                window.paint_path(
                    path,
                    linear_gradient(
                        90.,
                        linear_color_stop(rgb(theme::mix_color(accent, panel, 0.25)), 0.),
                        linear_color_stop(rgb(accent), 0.78),
                    ),
                );
            }
            if let Some(point) = selected {
                chart_dot(window, point, 8., rgba((accent << 8) | 0x35));
                chart_dot(window, point, 4.8, rgb(panel));
                chart_dot(window, point, 3.1, rgb(ink));
            } else {
                chart_dot(
                    window,
                    *points.last().unwrap(),
                    if main_chart { 2.4 } else { 2.1 },
                    rgb(accent),
                );
            }
        },
    )
    .size_full()
}

fn chart_step(value: usize) -> usize {
    let target = value.div_ceil(4).max(1);
    let scale = 10usize.pow(target.ilog10());
    [1, 2, 3, 5, 10]
        .into_iter()
        .map(|multiple| scale * multiple)
        .find(|&step| step >= target)
        .unwrap_or(target)
}

fn activity_graph(
    stats: &Stats,
    period: Period,
    show_time: bool,
    now: u64,
    toggle: AnyElement,
    cx: &Context<Desk>,
    hovered: Option<ChartHover>,
) -> Div {
    let series = if show_time {
        &stats.activity_seconds
    } else {
        &stats.activity
    };
    let buckets = &series[..period.activity_buckets()];
    let peak = buckets.iter().copied().max().unwrap_or(0);
    if show_time && peak == 0 {
        return section_heading("Echo activity", "Estimated listening time", Some(toggle)).child(
            empty_panel(
                Icon::Clock,
                "No track lengths available",
                "Switch to Echoes to see activity for this period.",
            ),
        );
    }
    let unit = if show_time { 60 } else { 1 };
    let step = chart_step(peak.div_ceil(unit)) * unit;
    let axis_width = if show_time && step >= 900 {
        62.
    } else if show_time {
        38.
    } else {
        30.
    };
    let labels: Vec<_> = match period {
        Period::Week => {
            let today = local_time(now).map(|time| time.date_naive());
            (0..7)
                .map(|day| {
                    today.map_or_else(
                        || (day + 1).to_string(),
                        |date| (date - chrono::Days::new(6 - day)).format("%a").to_string(),
                    )
                })
                .collect()
        }
        Period::Month => ["30 days ago", "20 days ago", "10 days ago", "Now"]
            .map(str::to_owned)
            .into(),
        Period::All => ["First echo", "Now"].map(str::to_owned).into(),
    };
    let active = hovered
        .map(|hover| hover.index)
        .filter(|&index| index < buckets.len());
    section_heading(
        "Echo activity",
        if show_time {
            "Estimated from track lengths"
        } else {
            "Echoes recorded over time"
        },
        Some(toggle),
    )
    .min_h(px(202.))
    .child(
        div()
            .flex()
            .flex_1()
            .gap(px(6.))
            .child(
                div()
                    .w(px(axis_width))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .py(px(1.))
                    .text_right()
                    .text_size(text_px(11.))
                    .text_color(rgb(palette().muted))
                    .children((0..=4).rev().map(|tick| {
                        let value = tick * step;
                        div().line_height(px(15.)).child(if show_time {
                            duration_label(value as u64)
                        } else {
                            count_label(value)
                        })
                    })),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(113.))
                    .child(line_chart(buckets, step * 4, true, active))
                    .when(stats.count > 0, |el| {
                        el.child(div().absolute().inset_0().mx(px(5.)).flex().children(
                            (0..buckets.len()).map(|bucket| {
                                let endpoint = bucket == 0 || bucket + 1 == buckets.len();
                                let width = relative(
                                    if endpoint { 0.5 } else { 1. } / (buckets.len() - 1) as f32,
                                );
                                div()
                                    .id(("profile-activity-bucket", bucket))
                                    .w(width)
                                    .h_full()
                                    .on_hover(cx.listener(move |s, entered: &bool, window, cx| {
                                        let state = &mut s.listener_view.activity_hover;
                                        if *entered {
                                            *state = Some(ChartHover {
                                                index: bucket,
                                                anchor: window.mouse_position(),
                                            });
                                            cx.notify();
                                        } else if state.is_some_and(|hover| hover.index == bucket) {
                                            *state = None;
                                            cx.notify();
                                        }
                                    }))
                            }),
                        ))
                    }),
            ),
    )
    .child(
        div()
            .flex()
            .justify_between()
            .pl(px(axis_width + 7.))
            .pr(px(3.))
            .text_size(text_px(11.))
            .line_height(px(14.))
            .text_color(rgb(palette().muted))
            .children(labels.into_iter().map(|label| div().child(label))),
    )
    .when_some(hovered.zip(active), |el, (hover, index)| {
        let echoes = stats.activity[index];
        let known = stats.activity_known_lengths[index];
        let estimate = if known == 0 && echoes > 0 {
            "—".into()
        } else {
            duration_label(stats.activity_seconds[index] as u64)
        };
        let subtitle = if known < echoes {
            format!(
                "{} of period echoes · {} with known lengths",
                share_label(echoes, stats.count),
                count_label(known)
            )
        } else {
            format!("{} of period echoes", share_label(echoes, stats.count))
        };
        el.child(chart_readout(
            hover.anchor,
            activity_interval(period, index, stats.activity_start, now),
            subtitle,
            palette().accent,
            [
                ("Echoes", count_label(echoes)),
                ("Est. time", estimate),
                ("Tracks", count_label(stats.activity_tracks[index])),
                ("Artists", count_label(stats.activity_artists[index])),
            ],
            stats.activity_top[index].as_ref(),
        ))
    })
}

fn habit_color(echoes: usize, peak: usize) -> gpui::Rgba {
    if echoes == 0 {
        return rgba((palette().text << 8) | 0x12);
    }
    let alpha = 43 + (echoes as f32 / peak as f32).sqrt().mul_add(187., 0.) as u8;
    rgba(accent_rgba(alpha))
}

fn listening_habit(stats: &Stats, period: Period, now: u64) -> Div {
    let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let subtitle = if period == Period::Week {
        "Last 7 days · local time"
    } else {
        "By weekday · local time"
    };
    let peak = stats.hours.iter().flatten().copied().max().unwrap_or(0);
    let Some((first, now)) = stats
        .observed_from
        .and_then(local_time)
        .zip(local_time(now))
        .filter(|_| peak > 0)
    else {
        return section("Listening habit", subtitle).child(empty_panel(
            Icon::Clock,
            "No hourly activity",
            "Listening patterns appear as echoes are recorded.",
        ));
    };

    let first = first.naive_local();
    let now = now.naive_local();
    let today = now.weekday().num_days_from_monday() as usize;
    let first_day = if period == Period::Week {
        (today + 1) % 7
    } else {
        0
    };
    let ordered_days = (0..7).map(|i| (first_day + i) % 7);
    let active_days: Vec<_> = ordered_days
        .clone()
        .filter(|&day| stats.hours[day].iter().any(|&count| count > 0))
        .collect();
    let sparse = active_days.len() <= 2;
    let subtitle = if sparse {
        "Active days · local time"
    } else {
        subtitle
    };

    let mut observed = [[false; 24]; 7];
    for days_ago in 0..if period == Period::Week { 7 } else { 8 } {
        let date = now.date() - chrono::Days::new(days_ago);
        let slots = &mut observed[date.weekday().num_days_from_monday() as usize];
        for (hour, slot) in slots.iter_mut().enumerate() {
            let start = date.and_hms_opt(hour as u32, 0, 0).unwrap();
            let end = start + chrono::TimeDelta::hours(1);
            *slot |= start <= now && end > first;
        }
    }
    let rows: Vec<_> = if sparse {
        active_days
    } else {
        ordered_days
            .filter(|&day| {
                observed[day].iter().any(|&visible| visible)
                    || stats.hours[day].iter().any(|&count| count > 0)
            })
            .collect()
    };
    let peak_slot = rows.iter().rev().find_map(|&day| {
        stats.hours[day]
            .iter()
            .rposition(|&count| count == peak)
            .map(|hour| (day, hour))
    });
    let tied = stats
        .hours
        .iter()
        .flatten()
        .filter(|&&count| count == peak)
        .count()
        > 1;

    let scale = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(3.))
        .pt(px(3.))
        .text_size(text_px(10.))
        .text_color(rgb(palette().muted))
        .child("Low")
        .children([1, 4, 9, 16].map(|count| {
            div()
                .size(px(7.))
                .rounded(px(2.))
                .bg(habit_color(count, 16))
        }))
        .child("High")
        .into_any_element();
    let label_column = || div().w(px(29.)).flex_shrink_0();
    let grid_row = || div().flex().items_center().gap(px(4.));
    let band = || div().flex_1().min_w_0().flex().gap(px(2.));
    section_heading("Listening habit", subtitle, Some(scale)).child(
        profile_inset()
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .px(px(10.))
            .py(px(10.))
            .gap(px(3.))
            .when_some(peak_slot.filter(|_| sparse), |el, (day, hour)| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .mb(px(9.))
                        .pb(px(9.))
                        .border_b_1()
                        .border_color(rgb(palette().border))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(text_px(11.))
                                        .line_height(px(13.))
                                        .text_color(rgb(palette().muted))
                                        .child(if tied {
                                            "One of the peak hours"
                                        } else {
                                            "Peak hour"
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(text_px(17.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("{} · {hour:02}:00", days[day])),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .rounded_full()
                                .px(px(8.))
                                .py(px(4.))
                                .bg(rgba(accent_rgba(0x20)))
                                .text_size(text_px(11.))
                                .text_color(rgb(palette().accent))
                                .child(echo_count(peak)),
                        ),
                )
            })
            .children(rows.into_iter().map(|day| {
                grid_row()
                    .child(
                        label_column()
                            .text_size(text_px(11.))
                            .line_height(px(13.))
                            .text_color(rgb(palette().muted))
                            .child(days[day]),
                    )
                    .children((0..4).map(|group| {
                        band().children((group * 6..group * 6 + 6).map(|hour| {
                            let cell = div()
                                .flex_1()
                                .min_w_0()
                                .h(px(if sparse { 20. } else { 12. }))
                                .rounded(px(2.5));
                            let count = stats.hours[day][hour];
                            if !observed[day][hour] && count == 0 {
                                return cell
                                    .bg(rgba((palette().text << 8) | 0x07))
                                    .into_any_element();
                            }
                            let current = period == Period::Week
                                && day == today
                                && hour == now.hour() as usize;
                            let label = format!(
                                "{} {hour:02}:00 · {}{}",
                                days[day],
                                echo_count(count),
                                if current { " so far" } else { "" }
                            );
                            cell.id(("profile-hour", day * 24 + hour))
                                .bg(habit_color(count, peak))
                                .when(current, |el| {
                                    el.border_1().border_color(rgba(accent_rgba(0x74)))
                                })
                                .hover(|el| el.bg(rgb(palette().accent_hover)))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| settings::SidebarTooltip(label.clone())).into()
                                })
                                .into_any_element()
                        }))
                    }))
            }))
            .child(grid_row().pt(px(4.)).child(label_column()).children(
                ["00:00", "06:00", "12:00", "18:00"].map(|label| {
                    band()
                        .text_size(text_px(11.))
                        .line_height(px(13.))
                        .text_color(rgb(palette().muted))
                        .child(label)
                }),
            )),
    )
}

fn paint_genre_ring(
    window: &mut Window,
    center: Point<Pixels>,
    radius: Pixels,
    width: Pixels,
    start: f32,
    sweep: f32,
    color: impl Into<Background>,
) {
    let polar = |radius: Pixels, a: f32| {
        let (y, x) = (a - TAU / 4.).sin_cos();
        center + point(radius * x, radius * y)
    };
    if sweep >= TAU - 0.0001 {
        let radii = point(radius, radius);
        let mut ring = gpui::PathBuilder::stroke(width);
        ring.move_to(polar(radius, start));
        ring.arc_to(radii, px(0.), false, true, polar(radius, start + TAU / 2.));
        ring.arc_to(radii, px(0.), false, true, polar(radius, start));
        ring.close();
        if let Ok(path) = ring.build() {
            window.paint_path(path, color);
        }
        return;
    }

    let gap = (f32::from(px(3.2) / radius) * 0.5).min(sweep * 0.17);
    let span = sweep - 2. * gap;
    let start = start + gap;
    let end = start + span;
    let round = px(2.7).min(radius * span * 0.22);
    let outer = radius + width * 0.5;
    let inner = radius - width * 0.5;
    let outer_round = round / outer;
    let inner_round = round / inner;
    let mut path = gpui::PathBuilder::fill();
    path.move_to(polar(outer, start + outer_round));
    path.arc_to(
        point(outer, outer),
        px(0.),
        span - outer_round * 2. > TAU / 2.,
        true,
        polar(outer, end - outer_round),
    );
    path.curve_to(polar(outer - round, end), polar(outer, end));
    path.line_to(polar(inner + round, end));
    path.curve_to(polar(inner, end - inner_round), polar(inner, end));
    path.arc_to(
        point(inner, inner),
        px(0.),
        span - inner_round * 2. > TAU / 2.,
        false,
        polar(inner, start + inner_round),
    );
    path.curve_to(polar(inner + round, start), polar(inner, start));
    path.line_to(polar(outer - round, start));
    path.curve_to(polar(outer, start + outer_round), polar(outer, start));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn genre_colors() -> [u32; 6] {
    [
        palette().accent,
        0x8bc9ff,
        0x7bd6c1,
        0xe6ad91,
        0xd39cd1,
        0x8c97b8,
    ]
}

fn genre_share(genre: &GenreTotals, tagged: usize, total: usize) -> String {
    let share = share_label(genre.echoes, tagged);
    if tagged == total {
        format!("{share} of all echoes")
    } else {
        format!(
            "{share} of tagged echoes · {} overall",
            share_label(genre.echoes, total)
        )
    }
}

fn genre_metrics(genre: &GenreTotals) -> [(&'static str, String); 4] {
    [
        ("Echoes", count_label(genre.echoes)),
        (
            "Est. time",
            if genre.seconds == 0 {
                "—".into()
            } else {
                duration_label(genre.seconds)
            },
        ),
        ("Tracks", count_label(genre.tracks)),
        ("Artists", count_label(genre.artists.len())),
    ]
}

fn sector_hit(
    position: Point<Pixels>,
    center: Point<Pixels>,
    radius: Pixels,
    width: Pixels,
    start: f32,
    sweep: f32,
) -> bool {
    let offset = position - center;
    let (x, y) = (f32::from(offset.x), f32::from(offset.y));
    let angle = (y.atan2(x) + TAU / 4.).rem_euclid(TAU);
    (x.hypot(y) - f32::from(radius)).abs() <= f32::from(width * 0.5 + px(4.))
        && (start..start + sweep).contains(&angle)
}

fn genre_visual(
    stats: &Stats,
    diameter: f32,
    total: usize,
    selected: Option<usize>,
    expansion: Option<f32>,
    cx: &Context<Desk>,
) -> Stateful<Div> {
    let expanded = expansion.is_some();
    let colors = genre_colors();
    let mut start = 0.;
    let rings: Rc<[(f32, f32)]> = stats
        .genres
        .iter()
        .map(|(_, genre)| {
            let sweep = TAU * (genre.echoes as f32 / total as f32);
            let arc = (start, sweep);
            start += sweep;
            arc
        })
        .collect();
    let bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    let canvas_bounds = bounds.clone();
    let pick_bounds = bounds.clone();
    let painted_rings = rings.clone();
    let outline = palette().outline;
    let panel = palette().panel;
    let width = if expanded { 17. } else { 12. };
    let radius_ratio = 0.404;
    let artwork = canvas(
        move |bounds, _, _| canvas_bounds.set(Some(bounds)),
        move |bounds, _, window, _| {
            let center = bounds.center();
            let radius = bounds.size.width.min(bounds.size.height) * radius_ratio;
            chart_dot(
                window,
                center,
                f32::from(radius / UI_SCALE) - width * 0.65,
                rgb(panel),
            );
            paint_genre_ring(
                window,
                center,
                radius,
                px(width),
                0.,
                TAU,
                rgba((outline << 8) | 0x68),
            );
            for (i, &(start, sweep)) in painted_rings.iter().enumerate() {
                let color = if selected.is_some_and(|index| index != i) {
                    theme::mix_color(colors[i], panel, if expanded { 0.33 } else { 0.58 })
                } else {
                    colors[i]
                };
                paint_genre_ring(
                    window,
                    center,
                    radius,
                    px(width),
                    start,
                    sweep,
                    linear_gradient(
                        140.,
                        linear_color_stop(
                            rgb(theme::mix_color(
                                color,
                                0xffffff,
                                if selected == Some(i) { 0.16 } else { 0.05 },
                            )),
                            0.,
                        ),
                        linear_color_stop(rgb(theme::mix_color(color, panel, 0.13)), 1.),
                    ),
                );
            }
        },
    )
    .size_full();
    let pick = move |position: Point<Pixels>| {
        let bounds = pick_bounds.get()?;
        let center = bounds.center();
        let radius = bounds.size.width.min(bounds.size.height) * radius_ratio;
        rings.iter().position(|&(start, sweep)| {
            sector_hit(position, center, radius, px(width), start, sweep)
        })
    };
    let legend_bounds = bounds.clone();
    let (center_value, center_caption) = selected.map_or_else(
        || (count_label(total), "Tagged echoes".into()),
        |i| {
            (
                share_label(stats.genres[i].1.echoes, total),
                stats.genres[i].0.clone(),
            )
        },
    );
    let legend = div()
        .flex()
        .flex_col()
        .gap(px(if expanded { 4. } else { 3. }))
        .min_w(px(100.))
        .flex_1()
        .children(stats.genres.iter().enumerate().map(|(i, (name, genre))| {
            let tint = colors[i];
            let bounds = legend_bounds.clone();
            div()
                .id((
                    if expanded {
                        "genre-popout-legend"
                    } else {
                        "profile-genre"
                    },
                    i,
                ))
                .flex()
                .items_center()
                .gap(px(7.))
                .px(px(7.))
                .h(px(if expanded { 26. } else { 23. }))
                .rounded(px(5.))
                .text_size(text_px(if expanded { 13. } else { 12. }))
                .when(selected == Some(i), |el| el.bg(rgba((tint << 8) | 0x1d)))
                .child(
                    div()
                        .w(px(3.))
                        .h(px(12.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rgb(tint)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(name.clone()),
                )
                .child(
                    div()
                        .text_color(rgb(if selected == Some(i) {
                            tint
                        } else {
                            palette().muted
                        }))
                        .child(share_label(genre.echoes, total)),
                )
                .on_hover(cx.listener(move |s, entered: &bool, _, cx| {
                    if *entered {
                        s.preview_profile_genre(i, if expanded { None } else { bounds.get() }, cx);
                    }
                }))
        }));
    let art_size = diameter * expansion.map_or(1., |t| 0.77 + t * 0.23);
    let chart = div()
        .id(if expanded {
            "genre-popout-ring"
        } else {
            "profile-genre-chart"
        })
        .relative()
        .size(px(art_size))
        .flex_shrink_0()
        .on_mouse_move(cx.listener(move |s, event: &gpui::MouseMoveEvent, _, cx| {
            if let Some(index) = pick(event.position).or((!expanded).then(|| selected.unwrap_or(0)))
            {
                s.preview_profile_genre(index, if expanded { None } else { bounds.get() }, cx);
            }
        }))
        .child(artwork)
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(text_px(if expanded {
                            31.
                        } else if selected.is_some() {
                            22.
                        } else {
                            28.
                        }))
                        .line_height(px(if expanded { 36. } else { 29. }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(center_value),
                )
                .child(
                    div()
                        .max_w(relative(0.62))
                        .truncate()
                        .text_size(text_px(if expanded { 13. } else { 11. }))
                        .line_height(px(16.))
                        .text_color(rgb(palette().muted))
                        .child(center_caption),
                ),
        );
    div()
        .id(if expanded {
            "genre-popout-chart"
        } else {
            "profile-genre-target"
        })
        .flex()
        .flex_1()
        .flex_wrap()
        .items_center()
        .gap(px(if expanded { 12. } else { 10. }))
        .when(!expanded, |el| {
            el.on_hover(cx.listener(|s, entered: &bool, _, cx| {
                s.keep_genre_preview(false, *entered, cx);
            }))
        })
        .child(
            div()
                .size(px(diameter))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(chart),
        )
        .child(legend)
}

fn genre_graph(stats: &Stats, narrow: bool, selected: Option<usize>, cx: &Context<Desk>) -> Div {
    let total: usize = stats.genres.iter().map(|(_, genre)| genre.echoes).sum();
    let description = if stats.count == total || total == 0 {
        "Share of echoes by genre".to_owned()
    } else {
        format!(
            "{} of {} echoes have genre data",
            count_label(total),
            count_label(stats.count)
        )
    };
    if total == 0 {
        return section("Genre spread", description).child(empty_panel(
            Icon::Grid,
            "No genre data yet",
            "Tracks with known genres will appear here.",
        ));
    }
    section("Genre spread", description)
        .min_h(px(202.))
        .child(genre_visual(
            stats,
            if narrow { 112. } else { 132. },
            total,
            selected,
            None,
            cx,
        ))
}

fn metric(
    icon: Icon,
    label: &'static str,
    value: String,
    values: &[usize],
    bars: bool,
    show_chart: bool,
) -> Stateful<Div> {
    let peak = values.iter().copied().max().unwrap_or(0).max(1);
    home::surface()
        .id(label)
        .flex_1()
        .min_w_0()
        .h(px(65.))
        .px(px(14.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .size(px(36.))
                .flex_shrink_0()
                .rounded(px(8.))
                .border_1()
                .border_color(rgba(accent_rgba(0x22)))
                .bg(rgba(accent_rgba(0x18)))
                .flex()
                .items_center()
                .justify_center()
                .child(draw_icon(icon, 19., rgb(palette().accent).into())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(text_px(22.))
                        .line_height(px(25.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(text_px(13.))
                        .text_color(rgb(palette().muted))
                        .child(label),
                ),
        )
        .when(show_chart && values.iter().any(|&value| value > 0), |el| {
            el.child(
                div()
                    .w(relative(0.29))
                    .h(px(30.))
                    .when(bars, |el| {
                        el.flex().items_end().gap(px(2.)).pb(px(4.)).children(
                            values.iter().enumerate().map(|(i, &value)| {
                                let current = i + 1 == values.len() && value > 0;
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .rounded(px(2.))
                                    .h(px(2. + 21. * value as f32 / peak as f32))
                                    .bg(linear_gradient(
                                        180.,
                                        linear_color_stop(
                                            rgba(accent_rgba(if current {
                                                0xf4
                                            } else if value == 0 {
                                                0x36
                                            } else {
                                                0xaa
                                            })),
                                            0.,
                                        ),
                                        linear_color_stop(
                                            rgba(accent_rgba(if value == 0 { 0x28 } else { 0x53 })),
                                            1.,
                                        ),
                                    ))
                            }),
                        )
                    })
                    .when(!bars, |el| el.child(line_chart(values, peak, false, None))),
            )
        })
}

fn rank_bar(count: usize, max: usize) -> Div {
    div()
        .w_full()
        .h(px(2.))
        .rounded_full()
        .bg(rgba(accent_rgba(0x18)))
        .child(
            div()
                .h_full()
                .w(relative(count as f32 / max.max(1) as f32))
                .rounded_full()
                .bg(rgba(accent_rgba(0xb0))),
        )
}

fn profile_list_row(kind: &'static str, index: usize) -> Stateful<Div> {
    profile_inset()
        .id((kind, index))
        .h(px(44.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(9.))
        .cursor_pointer()
        .hover(|el| {
            el.bg(rgb(palette().hover))
                .border_color(rgba(accent_rgba(0x3d)))
        })
}

fn profile_list_position(index: usize) -> Div {
    div()
        .w(px(17.))
        .flex_shrink_0()
        .text_xs()
        .text_center()
        .text_color(rgb(palette().muted))
        .child((index + 1).to_string())
}

fn profile_list_title(title: impl Into<SharedString>, subtitle: Option<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .truncate()
                .text_sm()
                .line_height(px(17.))
                .font_weight(FontWeight::MEDIUM)
                .child(title.into()),
        )
        .when_some(subtitle, |el, subtitle| {
            el.child(
                div()
                    .truncate()
                    .text_xs()
                    .line_height(px(15.))
                    .text_color(rgb(palette().muted))
                    .child(subtitle),
            )
        })
}

fn profile_list_meta(value: String, progress: Option<(usize, usize)>) -> Div {
    div()
        .flex()
        .flex_col()
        .items_end()
        .flex_shrink_0()
        .gap(px(4.))
        .text_xs()
        .line_height(px(15.))
        .text_color(rgb(palette().muted))
        .child(value)
        .when_some(progress, |el, (count, max)| {
            el.w(relative(0.19)).child(rank_bar(count, max))
        })
}

fn profile_icon_button(
    id: &'static str,
    kind: Icon,
    label: &'static str,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    icon_btn(id, kind, 15., palette().text, click)
        .flex_shrink_0()
        .rounded(px(6.))
        .size(px(31.))
        .border_1()
        .border_color(rgba(0xffffff2d))
        .bg(rgba(0xffffff0d))
        .tooltip(move |_, cx| cx.new(|_| settings::SidebarTooltip(label.into())).into())
}

impl Desk {
    fn preview_profile_genre(
        &mut self,
        index: usize,
        source: Option<Bounds<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let Some((name, _)) = self
            .listener_view
            .stats
            .as_ref()
            .and_then(|(_, stats)| stats.genres.get(index))
        else {
            return;
        };
        if let Some(preview) = &mut self.listener_view.genre_preview {
            if source.is_some() {
                preview.source_hovered = true;
            } else {
                preview.popout_hovered = true;
            }
            let was_leaving = preview.leaving.take().is_some();
            let changed = preview.selected != *name || was_leaving;
            preview.selected.clone_from(name);
            if changed {
                cx.notify();
            }
        } else if let Some(source) = source {
            self.listener_view.genre_preview = Some(GenrePreview {
                selected: name.clone(),
                source,
                opened: Instant::now(),
                leaving: None,
                source_hovered: true,
                popout_hovered: false,
            });
            self.listener_view.activity_hover = None;
            cx.notify();
        }
    }

    fn keep_genre_preview(&mut self, popout: bool, inside: bool, cx: &mut Context<Self>) {
        let Some(preview) = &mut self.listener_view.genre_preview else {
            return;
        };
        if popout {
            preview.popout_hovered = inside;
        } else {
            preview.source_hovered = inside;
        }
        if preview.source_hovered || preview.popout_hovered {
            if preview.leaving.take().is_some() {
                cx.notify();
            }
        } else if preview.leaving.is_none() {
            preview.leaving = Some(Instant::now());
            cx.notify();
        }
    }

    pub(crate) fn dismiss_profile_genre(&mut self) -> bool {
        self.listener_view.genre_preview.take().is_some()
    }

    pub(super) fn render_genre_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let preview = self.listener_view.genre_preview.as_ref()?;
        let stats = Rc::clone(&self.listener_view.stats.as_ref()?.1);
        let Some(selected) = stats
            .genres
            .iter()
            .position(|(name, _)| *name == preview.selected)
        else {
            self.listener_view.reset_genre_preview();
            return None;
        };
        let reduced = self.library.data.lyrics.reduce_motion;
        let opening = if reduced {
            1.
        } else {
            (preview.opened.elapsed().as_secs_f32() / 0.19).min(1.)
        };
        let leaving = preview.leaving.map(|at| at.elapsed().as_secs_f32());
        if leaving.is_some_and(|elapsed| elapsed >= 0.26) {
            self.listener_view.genre_preview = None;
            window.request_animation_frame();
            return None;
        }
        if opening < 1. || leaving.is_some() {
            window.request_animation_frame();
            self.raf_requested = true;
        }
        let reveal = 1. - (1. - opening).powi(3);
        let fade = if reduced {
            1.
        } else {
            1. - leaving.map_or(0., |elapsed| ((elapsed - 0.17) / 0.09).clamp(0., 1.))
        };
        let viewport = window.viewport_size();
        let width = px(452.).min(viewport.width - px(28.));
        let source = preview.source;
        let on_right = source.right() + px(8.) + width < viewport.width;
        let anchor = point(
            if on_right {
                source.right() + px(9.)
            } else {
                source.left() - px(9.)
            },
            source.center().y - px(158.),
        );
        let chart_diameter = if width < px(380.) { 164. } else { 204. };
        let (name, genre) = &stats.genres[selected];
        let tagged = stats.genres.iter().map(|(_, genre)| genre.echoes).sum();
        let tint = genre_colors()[selected];
        let summary = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(7.))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(rgb(tint)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(text_px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .child(genre_share(genre, tagged, stats.count)),
                    ),
            )
            .child(div().flex().gap(px(6.)).children(genre_metrics(genre).map(
                |(label, value)| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .rounded(px(6.))
                        .bg(rgb(palette().panel))
                        .px(px(7.))
                        .py(px(6.))
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(rgb(palette().muted))
                                .child(label),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(value),
                        )
                },
            )));

        let mut songs = div().flex().flex_col();
        let peak = genre.top_tracks.first().map_or(1, |(_, count)| *count);
        for (i, (track, count)) in genre.top_tracks.iter().enumerate() {
            songs = songs.child(self.listener_track_row(
                i,
                Some((*count, peak)),
                track,
                echo_count(*count),
                false,
                window,
                cx,
            ));
        }
        let top_artists = ranking(genre.artists.values().cloned().collect());
        let artists = div().flex().flex_wrap().gap(px(5.)).children(
            top_artists
                .into_iter()
                .take(3)
                .enumerate()
                .map(|(i, (name, count))| {
                    let artist = name.clone();
                    div()
                        .id(("genre-popout-artist", i))
                        .rounded(px(5.))
                        .px(px(7.))
                        .py(px(4.))
                        .bg(rgb(palette().panel))
                        .text_xs()
                        .cursor_pointer()
                        .hover(|el| el.bg(rgb(palette().hover)))
                        .child(format!("{name} · {count}"))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.open_artist(artist.clone(), None, None, cx)
                        }))
                }),
        );
        let title = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(5.))
            .child(
                div()
                    .text_size(text_px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Genre breakdown"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette().muted))
                    .child(self.listener_view.period.label()),
            );
        let panel = div()
            .id("genre-popout")
            .w(width)
            .max_h(viewport.height - px(118.))
            .occlude()
            .overflow_y_scroll()
            .rounded(px(12.))
            .border_1()
            .border_color(rgba((tint << 8) | 0x52))
            .bg(rgb(palette().modal))
            .shadow_2xl()
            .opacity(reveal * fade)
            .on_hover(
                cx.listener(|s, entered: &bool, _, cx| s.keep_genre_preview(true, *entered, cx)),
            )
            .child(
                div()
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(title)
                    .child(genre_visual(
                        &stats,
                        chart_diameter,
                        tagged,
                        Some(selected),
                        Some(reveal),
                        cx,
                    ))
                    .child(summary)
                    .child(
                        div()
                            .border_t_1()
                            .border_color(rgb(palette().border))
                            .pt(px(8.))
                            .child(
                                div()
                                    .text_size(text_px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Top songs"),
                            )
                            .child(songs),
                    )
                    .child(
                        div()
                            .border_t_1()
                            .border_color(rgb(palette().border))
                            .pt(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(text_px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Top artists"),
                            )
                            .child(artists),
                    ),
            );
        Some(
            deferred(
                anchored()
                    .anchor(if on_right {
                        gpui::Corner::TopLeft
                    } else {
                        gpui::Corner::TopRight
                    })
                    .position(anchor)
                    .offset(point(
                        px((if on_right { -21. } else { 21. }) * (1. - reveal)),
                        px(0.),
                    ))
                    .snap_to_window_with_margin(gpui::Edges::all(px(12.)))
                    .child(panel),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn ranked_artist_avatar(
        &mut self,
        artist: &crate::catalog::ArtistCredit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Div, Option<String>, Option<String>) {
        let followed = self.library.data.followed_artists.iter().find(|entry| {
            (!artist.browse_id.is_empty() && entry.browse_id == artist.browse_id)
                || entry.name.eq_ignore_ascii_case(&artist.name)
        });
        let browse_id = (!artist.browse_id.is_empty())
            .then(|| artist.browse_id.clone())
            .or_else(|| {
                followed
                    .filter(|entry| !entry.browse_id.is_empty())
                    .map(|entry| entry.browse_id.clone())
            });
        let thumbnail = followed
            .filter(|entry| !entry.thumbnail.is_empty())
            .map(|entry| entry.thumbnail.clone());
        let key = crate::key_hash(artist.name.trim());
        let cached = self.artists.get(&key).and_then(|entry| {
            entry
                .profile
                .as_ref()
                .map(|profile| &profile.avatar)
                .filter(|url| !url.is_empty())
                .or_else(|| (!entry.fallback_avatar.is_empty()).then_some(&entry.fallback_avatar))
        });
        let avatar_url = cached.cloned().or(thumbnail);
        if avatar_url.is_none() {
            self.preload_artist(artist.name.clone(), browse_id.clone(), None);
        }
        let image = avatar_url
            .as_deref()
            .and_then(|url| self.covers.get_url(url, window, cx));
        let tile = div()
            .size(px(PROFILE_ROW_ART))
            .flex_shrink_0()
            .rounded_full()
            .overflow_hidden()
            .bg(rgb(palette().active))
            .flex()
            .items_center()
            .justify_center()
            .map(|el| match image {
                Some(image) => el.child(
                    img(image)
                        .size_full()
                        .rounded_full()
                        .object_fit(ObjectFit::Cover),
                ),
                None => el.child(draw_icon(Icon::Person, 14., rgb(palette().muted).into())),
            });
        (tile, browse_id, avatar_url)
    }

    fn profile_avatar(&mut self, icon_size: f32, icon_color: u32) -> AnyElement {
        let bytes = &self.library.data.listener.avatar;
        if bytes.is_empty() {
            return draw_icon(Icon::Person, icon_size, rgb(icon_color).into()).into_any_element();
        }
        let avatar = self.listener_view.avatar.get_or_insert_with(|| {
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Jpeg,
                bytes.bytes().to_vec(),
            ))
        });
        img(avatar.clone())
            .size_full()
            .rounded_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element()
    }

    pub(super) fn profile_button(&mut self, cx: &Context<Self>) -> Stateful<Div> {
        let active = self.page == Page::Profile;
        div()
            .id("top-profile")
            .size(px(34.))
            .p(px(2.))
            .rounded_full()
            .border_1()
            .border_color(if active {
                rgba(accent_rgba(0xa0))
            } else {
                rgb(palette().outline).into()
            })
            .bg(rgb(palette().elevated))
            .overflow_hidden()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .cursor_pointer()
            .hover(|el| {
                el.bg(rgb(palette().active))
                    .border_color(rgba(accent_rgba(0xa0)))
            })
            .tooltip(|_, cx| {
                cx.new(|_| settings::SidebarTooltip("Profile".into()))
                    .into()
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.profile_avatar(
                17.,
                if active {
                    palette().accent
                } else {
                    palette().muted
                },
            ))
            .on_click(cx.listener(|s, _, _, cx| {
                s.navigate(Page::Profile);
                cx.notify();
            }))
    }

    pub(crate) fn record_listen(&mut self, track: Track) {
        let played_at = unix_time();
        let genre_artist = track.credit_names().next().map(str::to_owned);
        let id = track.id.clone();
        if self
            .edit(move |library| {
                let listener = Arc::make_mut(&mut library.listener);
                if listener.tracks.get(&id) != Some(&track) {
                    listener.tracks.insert(id.clone(), track);
                }
                listener.listens.push(Listen {
                    track_id: id.into(),
                    played_at,
                });
                Ok(())
            })
            .is_some()
        {
            self.listener_view.invalidate();
        }
        if let Some(artist) = genre_artist {
            self.queue_listener_genre(artist);
        }
    }

    fn queue_listener_genre(&mut self, artist: String) {
        let key = crate::mixes::identity(&artist);
        if !key.is_empty()
            && !self.library.data.taste.genres.contains_key(&key)
            && !self.mix_discovery.genre_requests.contains(&key)
            && crate::mixes::artist_genres_for(&key, &self.library.data.taste)
                .next()
                .is_none()
            && self
                .mix_jobs
                .try_send(crate::mixes::MixJob::Genre(artist))
                .is_ok()
        {
            self.mix_discovery.genre_requests.insert(key);
        }
    }

    pub(crate) fn backfill_listener_genres(&mut self) {
        let library = &self.library.data;
        let start = self.listener_view.period.start(unix_time());
        let mut seen_tracks = HashSet::new();
        let tracks: Vec<_> = library
            .listener
            .listens
            .iter()
            .rev()
            .filter(|echo| echo.played_at >= start)
            .filter_map(|echo| library.listener.tracks.get(echo.track_id.as_ref()))
            .filter(|track| seen_tracks.insert(track.id.as_str()))
            .take(24)
            .filter(|track| recording_genre(library, &track.id).is_none())
            .collect();
        let mut seen_artists = HashSet::new();
        let artists: Vec<_> = tracks
            .iter()
            .flat_map(|track| track.credit_names())
            .filter(|name| {
                let key = crate::mixes::identity(name);
                !key.is_empty()
                    && !library.taste.genres.contains_key(&key)
                    && !self.mix_discovery.genre_requests.contains(&key)
                    && crate::mixes::artist_genres_for(&key, &library.taste)
                        .next()
                        .is_none()
                    && seen_artists.insert(key)
            })
            .take(8)
            .map(str::to_owned)
            .collect();
        let recordings: Vec<_> = tracks
            .iter()
            .filter(|track| {
                !library.listener.recording_genres.contains_key(&track.id)
                    && !self.listener_view.genre_requests.contains(&track.id)
            })
            .filter_map(|track| {
                let artist = track.credit_names().next()?;
                let known_empty = library
                    .taste
                    .genres
                    .get(&crate::mixes::identity(artist))
                    .is_some_and(Vec::is_empty);
                (known_empty && !track.title.trim().is_empty())
                    .then(|| (track.id.clone(), track.title.clone(), artist.to_owned()))
            })
            .take(3usize.saturating_sub(self.listener_view.genre_requests.len()))
            .collect();
        for (id, title, artist) in recordings {
            if self
                .mix_jobs
                .try_send(crate::mixes::MixJob::RecordingGenre {
                    id: id.clone(),
                    title,
                    artist,
                })
                .is_ok()
            {
                self.listener_view.genre_requests.insert(id);
            }
        }
        for artist in artists {
            self.queue_listener_genre(artist);
        }
    }

    pub(crate) fn receive_listener_genre(
        &mut self,
        id: String,
        result: anyhow::Result<Option<String>>,
    ) {
        self.listener_view.genre_requests.remove(&id);
        if let Ok(genre) = result {
            self.edit(|library| {
                Arc::make_mut(&mut library.listener)
                    .recording_genres
                    .insert(id, genre);
                Ok(())
            });
            self.listener_view.invalidate();
        }
    }

    pub(crate) fn save_listener_name(&mut self) {
        let Some(input) = self.listener_name.take() else {
            return;
        };
        let username = input
            .value
            .trim()
            .graphemes(true)
            .take(40)
            .collect::<String>();
        self.edit(move |library| {
            Arc::make_mut(&mut library.listener).username = username;
            Ok(())
        });
    }

    pub(super) fn remove_listener_avatar(&mut self) {
        if self.listener_view.image_work.is_some() {
            return;
        }
        if self
            .edit(|library| {
                Arc::make_mut(&mut library.listener).avatar = Default::default();
                Ok(())
            })
            .is_some()
        {
            self.clear_profile_avatar();
        }
    }

    fn clear_profile_avatar(&mut self) {
        if let Some(avatar) = self.listener_view.avatar.take() {
            self.listener_view.retired_images.push(BannerPicture::Still(avatar));
        }
    }

    fn clear_profile_banner(&mut self) {
        if let Some(source) = self.listener_view.banner.take() {
            self.listener_view.retired_images.push(source.picture);
        }
    }

    pub(super) fn update_profile_media(&mut self, window: &mut Window, cx: &mut App) {
        for picture in self.listener_view.retired_images.drain(..) {
            picture.release(window, cx);
        }
        if self.page != Page::Profile
            && let Some(BannerSource { picture: BannerPicture::Gif(player), .. }) = &self.listener_view.banner
        {
            player.borrow_mut().stop(window, false);
        }
    }

    pub(super) fn select_listener_banner(&mut self, style: ListenerBanner) {
        if self.listener_view.image_work.is_none()
            && self
                .edit(|library| {
                    Arc::make_mut(&mut library.listener).banner_style = Some(style);
                    Ok(())
                })
                .is_some()
        {
            self.clear_profile_banner();
        }
    }

    pub(super) fn create_listener_collage(&mut self, cx: &mut Context<Self>) {
        if self.listener_view.image_work.is_some() {
            return;
        }
        let candidates = collage_candidates(&self.library.data, unix_time());
        if candidates.len() < 2 {
            self.add_notification(
                "Listen to tracks with at least two different covers to create an amalgamation."
                    .into(),
            );
            return;
        }
        self.listener_view.image_work = Some(ImageWork::Collage);
        cx.spawn(async move |weak, cx| {
            let executor = cx.background_executor();
            let covers: Vec<_> = candidates
                .into_iter()
                .map(|track| executor.spawn(async move { art::load_track_cover(&track).await }))
                .collect();
            let mut images = Vec::with_capacity(covers.len());
            for cover in covers {
                if let Some(cover) = cover.await {
                    images.push(cover);
                }
            }
            let result = executor
                .spawn(async move { art::listening_collage(&images) })
                .await;
            let _ = weak.update(cx, move |s, cx| {
                s.listener_view.image_work = None;
                match result {
                    Ok(bytes) => {
                        if s.edit(|library| {
                            let listener = Arc::make_mut(&mut library.listener);
                            listener.banner_collage = bytes.into();
                            listener.banner_style = Some(ListenerBanner::Collage);
                            Ok(())
                        })
                        .is_some()
                        {
                            s.clear_profile_banner();
                        }
                    }
                    Err(error) => {
                        s.add_notification(format!("Could not create the amalgamation. {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn choose_listener_image(&mut self, kind: ProfileImage, cx: &mut Context<Self>) {
        if self.listener_view.image_work.is_some() {
            return;
        }
        self.listener_view.image_work = Some(ImageWork::Pick(kind));
        let reply = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(format!("Choose a {}", kind.label()).into()),
        });
        cx.spawn(async move |weak, cx| {
            let selected = match reply.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next().map(Ok),
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(error)) => Some(Err(error)),
            };
            let photo = match selected {
                Some(Ok(path)) => Some(
                    cx.background_executor()
                        .spawn(async move { read_profile_image(&path, kind) })
                        .await,
                ),
                Some(Err(error)) => Some(Err(error)),
                None => None,
            };
            let _ = weak.update(cx, move |s, cx| {
                s.listener_view.image_work = None;
                match photo {
                    Some(Ok(PickedProfileImage::Avatar(bytes))) => {
                        if s.edit(|library| {
                            Arc::make_mut(&mut library.listener).avatar = bytes.into();
                            Ok(())
                        })
                        .is_some()
                        {
                            s.clear_profile_avatar();
                        }
                    }
                    Some(Ok(PickedProfileImage::Banner { bytes, format, dimensions })) => {
                        if s.page == Page::Profile && s.dialog.is_none() {
                            let source = BannerSource::new(bytes.into(), format, dimensions);
                            s.feedback.clear();
                            s.dialog = Some(Dialog::ProfileBannerCrop(BannerCrop::new(
                                source,
                                BANNER_CENTER,
                                false,
                            )));
                        }
                    }
                    Some(Err(error)) => {
                        s.add_notification(format!("Could not set {}: {error:#}", kind.label()));
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn profile_banner(&mut self) -> BannerSource {
        const DEFAULT: &[u8] = include_bytes!("../../assets/profile-banner.jpg");
        let listener = &self.library.data.listener;
        self.listener_view
            .banner
            .get_or_insert_with(|| {
                let bytes = match listener.active_banner() {
                    ListenerBanner::Default => DEFAULT.into(),
                    ListenerBanner::Uploaded => listener.banner.bytes(),
                    ListenerBanner::Collage => listener.banner_collage.bytes(),
                };
                BannerSource::saved(bytes)
                    .unwrap_or_else(|| BannerSource::saved(DEFAULT.into()).unwrap())
            })
            .clone()
    }

    pub(super) fn reposition_listener_banner(&mut self) {
        if self.listener_view.image_work.is_none()
            && self.library.data.listener.active_banner() == ListenerBanner::Uploaded
        {
            let position = self
                .library
                .data
                .listener
                .banner_position
                .unwrap_or(BANNER_CENTER);
            let source = self.profile_banner();
            self.feedback.clear();
            self.dialog = Some(Dialog::ProfileBannerCrop(BannerCrop::new(
                source, position, true,
            )));
        }
    }

    pub(crate) fn cancel_listener_banner_crop(&mut self) {
        if let Some(Dialog::ProfileBannerCrop(crop)) = self.dialog.take()
            && !crop.existing
        {
            self.listener_view.retired_images.push(crop.source.picture);
        }
        self.feedback.clear();
    }

    pub(crate) fn save_listener_banner_crop(&mut self) {
        let Some(Dialog::ProfileBannerCrop(crop)) = self.dialog.as_ref().cloned() else {
            return;
        };
        if self
            .edit(|library| {
                let listener = Arc::make_mut(&mut library.listener);
                if !crop.existing {
                    listener.banner = crop.source.bytes.clone().into();
                }
                listener.banner_position = Some(crop.position);
                listener.banner_style = Some(ListenerBanner::Uploaded);
                Ok(())
            })
            .is_some()
        {
            if !crop.existing {
                self.clear_profile_banner();
                self.listener_view.banner = Some(crop.source);
            }
            self.dialog = None;
        }
    }

    pub(super) fn render_banner_crop(
        &self,
        crop: BannerCrop,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let profile_width =
            (f32::from(viewport.width) / UI_SCALE - self.sidebar_width(window)).max(1.);
        let aspect = profile_width / banner_height(profile_width);
        let editor_width = (viewport.width - px(64.)).min(px(720.));
        let editor_height = (viewport.height - px(185.)).clamp(px(95.), px(320.));
        let photo_width = editor_width.min(editor_height * crop.source.aspect);
        let photo_height = photo_width / crop.source.aspect;
        let frame = size(
            photo_width.min(photo_height * aspect),
            photo_height.min(photo_width / aspect),
        );
        let overflow = [photo_width - frame.width, photo_height - frame.height];
        let offset = point(
            overflow[0] * crop.position[0],
            overflow[1] * crop.position[1],
        );
        let movable = overflow.iter().any(|&length| length > px(1.));
        let photo_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let measure = photo_bounds.clone();
        let shade = || div().absolute().bg(rgba(0x06060bb3));
        let caption = if movable {
            "Drag the frame to choose what appears in your profile."
        } else {
            "This image already fits the profile banner."
        };
        let reduce_motion = self.library.data.lyrics.reduce_motion;
        let preview = div()
            .id("profile-banner-crop-photo")
            .relative()
            .w(photo_width)
            .h(photo_height)
            .overflow_hidden()
            .child(crop.source.picture(ObjectFit::Contain, reduce_motion))
            .child(
                canvas(
                    move |bounds, _, _| measure.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(shade().left_0().right_0().top_0().h(offset.y))
            .child(
                shade()
                    .left_0()
                    .right_0()
                    .top(offset.y + frame.height)
                    .bottom_0(),
            )
            .child(shade().top_0().bottom_0().left_0().w(offset.x))
            .child(
                shade()
                    .top_0()
                    .bottom_0()
                    .left(offset.x + frame.width)
                    .right_0(),
            )
            .child(
                div()
                    .absolute()
                    .left(offset.x)
                    .top(offset.y)
                    .w(frame.width)
                    .h(frame.height)
                    .border_2()
                    .border_color(rgb(palette().accent)),
            )
            .when(movable, |mut el| {
                el.style().mouse_cursor = Some(if crop.drag.is_some() {
                    gpui::CursorStyle::ClosedHand
                } else {
                    gpui::CursorStyle::OpenHand
                });
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                        if let Some(Dialog::ProfileBannerCrop(current)) = &mut s.dialog
                            && let Some(photo_bounds) = photo_bounds.get()
                        {
                            let target = event.position - photo_bounds.origin;
                            let selected = Bounds {
                                origin: offset,
                                size: frame,
                            };
                            if !selected.contains(&target) {
                                let centered =
                                    [target.x - frame.width * 0.5, target.y - frame.height * 0.5];
                                for (axis, position) in current.position.iter_mut().enumerate() {
                                    if overflow[axis] > px(1.) {
                                        *position = (centered[axis] / overflow[axis]).clamp(0., 1.);
                                    }
                                }
                            }
                            current.drag = Some((event.position, current.position));
                            cx.notify();
                        }
                    }),
                )
            });
        let release =
            |s: &mut Self, _: &gpui::MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
                if let Some(Dialog::ProfileBannerCrop(crop)) = &mut s.dialog
                    && crop.drag.take().is_some()
                {
                    cx.notify();
                }
            };
        let control = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px(px(12.))
                .py(px(7.))
                .rounded(px(6.))
                .text_sm()
                .cursor_pointer()
                .when(!primary, |el| el.hover(|el| el.bg(rgb(palette().hover))))
                .when(primary, |el| {
                    el.bg(rgb(palette().accent))
                        .text_color(rgb(palette().on_accent))
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(|el| el.bg(rgb(palette().accent_hover)))
                })
                .child(label)
        };
        div()
            .id("profile-banner-crop")
            .w(editor_width + px(36.))
            .max_w_full()
            .p(px(18.))
            .rounded(px(12.))
            .border_1()
            .border_color(rgb(palette().outline))
            .bg(rgb(palette().modal))
            .shadow_2xl()
            .flex()
            .flex_col()
            .gap(px(12.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_move(cx.listener(move |s, event: &gpui::MouseMoveEvent, _, cx| {
                if let Some(Dialog::ProfileBannerCrop(crop)) = &mut s.dialog
                    && let Some((origin, initial)) = crop.drag
                    && event.dragging()
                {
                    let delta = event.position - origin;
                    for (axis, distance) in [delta.x, delta.y].into_iter().enumerate() {
                        if overflow[axis] > px(1.) {
                            crop.position[axis] =
                                (initial[axis] + distance / overflow[axis]).clamp(0., 1.);
                        }
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(release))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Position profile background"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette().muted))
                            .child(caption),
                    ),
            )
            .child(
                div()
                    .h(editor_height)
                    .rounded(px(7.))
                    .bg(rgb(palette().panel))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(preview),
            )
            .when(!self.feedback.is_empty(), |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xff8e88))
                        .child(self.feedback.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().when(movable, |el| {
                        el.child(control("profile-banner-center", "Center", false).on_click(
                            cx.listener(|s, _, _, cx| {
                                if let Some(Dialog::ProfileBannerCrop(crop)) = &mut s.dialog {
                                    crop.position = BANNER_CENTER;
                                    cx.notify();
                                }
                            }),
                        ))
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(control("profile-banner-cancel", "Cancel", false).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.cancel_listener_banner_crop();
                                    cx.notify();
                                }),
                            ))
                            .child(
                                control("profile-banner-save", "Save background", true).on_click(
                                    cx.listener(|s, _, _, cx| {
                                        s.save_listener_banner_crop();
                                        cx.notify();
                                    }),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn listener_track_row(
        &mut self,
        index: usize,
        rank: Option<(usize, usize)>,
        track: &Track,
        right: String,
        show_bar: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cover = self.covers.get(track, window, cx);
        let kind = if rank.is_some() {
            "profile-top-track"
        } else {
            "profile-history-track"
        };
        let track_to_play = track.clone();
        profile_list_row(kind, index)
            .on_click(cx.listener(move |s, _, _, cx| {
                s.play(track_to_play.clone());
                cx.notify();
            }))
            .when(rank.is_some(), |el| el.child(profile_list_position(index)))
            .child(
                div()
                    .flex_shrink_0()
                    .child(cover_tile(cover, PROFILE_ROW_ART, 6.)),
            )
            .child(profile_list_title(
                track.title.clone(),
                Some(track.artist.clone().into()),
            ))
            .child(profile_list_meta(right, rank.filter(|_| show_bar)))
            .when(rank.is_none(), |el| {
                el.child(
                    div()
                        .size(px(25.))
                        .flex_shrink_0()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(rgb(palette().border))
                        .bg(rgb(palette().panel))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(draw_icon(Icon::Play, 11., rgb(palette().text).into())),
                )
            })
            .into_any_element()
    }

    fn switch_profile_tab(&mut self, tab: ProfileTab) {
        if self.listener_view.tab != tab {
            self.listener_view.tab = tab;
            self.listener_view.transition =
                (!self.library.data.lyrics.reduce_motion).then(Instant::now);
            self.listener_view.activity_hover = None;
            self.listener_view.reset_genre_preview();
            if self.listener_view.history_page != 0 {
                self.listener_view.history_page = 0;
                self.listener_view.invalidate();
            }
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
    }

    fn set_profile_period(&mut self, period: Period) {
        if self.listener_view.period != period {
            self.listener_view.period = period;
            self.listener_view.history_page = 0;
            self.listener_view.invalidate();
            self.listener_view.reset_genre_preview();
            self.listener_view.transition =
                (!self.library.data.lyrics.reduce_motion).then(Instant::now);
            self.backfill_listener_genres();
        }
    }

    fn profile_heading(&mut self, width: f32, inset: f32, cx: &mut Context<Self>) -> Div {
        let stacked = width < 820.;
        let narrow = width < 610.;
        let has_avatar = !self.library.data.listener.avatar.is_empty();
        let choosing = self.listener_view.image_work == Some(ImageWork::Pick(ProfileImage::Avatar));
        let avatar = div()
            .id("profile-avatar")
            .group("profile-avatar")
            .size(px(if narrow { 75. } else { 100. }))
            .p(px(3.))
            .rounded_full()
            .flex_shrink_0()
            .border_1()
            .border_color(rgba(accent_rgba(0x75)))
            .bg(rgb(palette().panel))
            .shadow_md()
            .cursor_pointer()
            .hover(|el| el.border_color(rgb(palette().accent)))
            .tooltip(move |_, cx| {
                let label = if choosing {
                    "Choosing an image…"
                } else {
                    "Change profile picture"
                };
                cx.new(|_| settings::SidebarTooltip(label.into())).into()
            })
            .on_click(cx.listener(|s, _, _, cx| {
                s.choose_listener_image(ProfileImage::Avatar, cx);
                cx.notify();
            }))
            .when(has_avatar, |el| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|s, event: &gpui::MouseDownEvent, _, cx| {
                        s.dialog = Some(Dialog::ProfileAvatar(event.position));
                        cx.notify();
                    }),
                )
            })
            .child(
                div()
                    .relative()
                    .size_full()
                    .rounded_full()
                    .overflow_hidden()
                    .bg(rgb(palette().active))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.profile_avatar(34., palette().accent))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgba(0x00000080))
                            .opacity(0.)
                            .group_hover("profile-avatar", |el| el.opacity(1.))
                            .child(draw_icon(Icon::Edit, 19., rgb(0xffffff).into())),
                    ),
            );
        let username = self.library.data.listener.username.clone();
        let name = if let Some(input) = &self.listener_name {
            div()
                .min_w_0()
                .w(px(230.))
                .max_w_full()
                .px_2()
                .py_1p5()
                .rounded(px(6.))
                .bg(rgb(palette().panel))
                .border_1()
                .border_color(rgb(palette().accent))
                .child(input_display(input, true, "Username"))
                .into_any_element()
        } else {
            div()
                .id("profile-name")
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(9.))
                .cursor_pointer()
                .hover(|el| el.text_color(rgb(palette().accent)))
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Edit profile name".into()))
                        .into()
                })
                .child(
                    div()
                        .truncate()
                        .text_size(text_px(if narrow { 29. } else { 40. }))
                        .line_height(px(if narrow { 37. } else { 49. }))
                        .font_weight(FontWeight::BOLD)
                        .child(if username.is_empty() {
                            "Profile".to_owned()
                        } else {
                            username.clone()
                        }),
                )
                .child(div().flex_shrink_0().child(draw_icon(
                    Icon::Edit,
                    13.,
                    rgb(palette().muted).into(),
                )))
                .on_click(cx.listener(move |s, _, window, cx| {
                    let mut input = Input::default();
                    input.set(username.clone(), true);
                    s.listener_name = Some(input);
                    window.focus(&s.focus);
                    cx.notify();
                }))
                .into_any_element()
        };
        let editing = self.listener_name.is_some();
        let save_name = profile_icon_button(
            "profile-save-name",
            Icon::Check,
            "Save profile name",
            cx.listener(|s, _, _, cx| {
                s.save_listener_name();
                cx.notify();
            }),
        );
        let cancel_name = profile_icon_button(
            "profile-cancel-name",
            Icon::Close,
            "Cancel name edit",
            cx.listener(|s, _, _, cx| {
                s.listener_name = None;
                cx.notify();
            }),
        );
        let identity = div()
            .flex()
            .items_center()
            .min_w_0()
            .pr(px(114.))
            .gap(px(if narrow { 13. } else { 21. }))
            .child(avatar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(name)
                            .when(editing, |el| el.child(save_name).child(cancel_name)),
                    )
                    .when(editing, |el| {
                        el.child(
                            div()
                                .text_size(text_px(13.))
                                .text_color(rgb(palette().muted))
                                .child("Enter to save · Esc to cancel"),
                        )
                    }),
            );
        let tab = self.listener_view.tab;
        let tabs = div()
            .flex()
            .min_w_0()
            .flex_wrap()
            .gap(px(if narrow { 2. } else { 5. }))
            .children(
                [
                    ProfileTab::Overview,
                    ProfileTab::Activity,
                    ProfileTab::Library,
                    ProfileTab::Insights,
                    ProfileTab::Collections,
                ]
                .into_iter()
                .map(|choice| {
                    let active = tab == choice;
                    div()
                        .id(("profile-tab", choice as usize))
                        .h(px(32.))
                        .px(px(if narrow { 7. } else { 15. }))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(transparent_black())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(text_px(if narrow { 13. } else { 14. }))
                        .cursor_pointer()
                        .text_color(rgb(if active {
                            palette().text
                        } else {
                            palette().muted
                        }))
                        .when(active, |el| {
                            el.font_weight(FontWeight::SEMIBOLD)
                                .border_color(rgba(accent_rgba(0x45)))
                                .bg(rgba(accent_rgba(0x23)))
                        })
                        .when(!active, |el| {
                            el.hover(|el| {
                                el.text_color(rgb(palette().text)).bg(rgb(palette().hover))
                            })
                        })
                        .child(choice.label())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.switch_profile_tab(choice);
                            cx.notify();
                        }))
                }),
            );
        let period = self.listener_view.period;
        let filters = div()
            .flex()
            .flex_shrink_0()
            .gap(px(3.))
            .p(px(3.))
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(palette().border))
            .bg(rgb(palette().panel))
            .children(
                [Period::Week, Period::Month, Period::All]
                    .into_iter()
                    .map(|choice| {
                        let selected = choice == period;
                        div()
                            .id(("profile-period", choice as usize))
                            .px(px(12.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(text_px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if selected {
                                palette().on_accent
                            } else {
                                palette().text
                            }))
                            .when(selected, |el| el.bg(rgb(palette().accent)))
                            .when(!selected, |el| el.hover(|el| el.bg(rgb(palette().hover))))
                            .child(choice.label())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.set_profile_period(choice);
                                cx.notify();
                            }))
                    }),
            );
        let banner_style = self.library.data.listener.active_banner();
        let banner = self.profile_banner();
        let banner_art = if banner_style == ListenerBanner::Uploaded {
            banner_cover(
                &banner,
                width / banner_height(width),
                self.library
                    .data
                    .listener
                    .banner_position
                    .unwrap_or(BANNER_CENTER),
                self.library.data.lyrics.reduce_motion,
            )
        } else {
            banner.picture(
                if banner_style == ListenerBanner::Collage {
                    ObjectFit::Fill
                } else {
                    ObjectFit::Cover
                },
                self.library.data.lyrics.reduce_motion,
            )
        };
        let panel = palette().panel;
        let working = self.listener_view.image_work;
        let banner_button = div()
            .id("profile-banner-options")
            .absolute()
            .right(px(inset))
            .top(px(if narrow { 14. } else { 17. }))
            .h(px(31.))
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgba(0xffffff3a))
            .bg(rgba(0x111119e6))
            .flex()
            .items_center()
            .gap(px(6.))
            .font_weight(FontWeight::MEDIUM)
            .text_size(text_px(13.))
            .child(draw_icon(Icon::Edit, 13., rgb(palette().text).into()))
            .child(match working {
                Some(ImageWork::Collage) => "Creating…",
                Some(ImageWork::Pick(ProfileImage::Banner)) => "Choosing…",
                _ => "Background",
            })
            .when(working.is_none(), |el| {
                el.cursor_pointer().hover(|el| el.bg(rgb(palette().hover)))
            })
            .on_click(cx.listener(move |s, event: &ClickEvent, window, cx| {
                if s.listener_view.image_work.is_none() {
                    let below = point(
                        window.viewport_size().width - px(inset),
                        event.position().y + px(20.),
                    );
                    s.dialog = Some(Dialog::ProfileBanner(below));
                    cx.notify();
                }
            }));
        div()
            .relative()
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_0()
                    .h(px(banner_height(width)))
                    .overflow_hidden()
                    .bg(linear_gradient(
                        105.,
                        linear_color_stop(rgb(panel), 0.2),
                        linear_color_stop(rgb(palette().home_glow), 1.),
                    ))
                    .child(banner_art)
                    .child(div().absolute().inset_0().bg(linear_gradient(
                        90.,
                        linear_color_stop(rgba((panel << 8) | 0xf0), 0.14),
                        linear_color_stop(rgba((panel << 8) | 0x0c), 0.82),
                    )))
                    .child(div().absolute().inset_0().bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba((panel << 8) | 0x04), 0.47),
                        linear_color_stop(rgb(panel), 1.),
                    ))),
            )
            .child(
                div()
                    .relative()
                    .px(px(inset))
                    .pt(px(if narrow { 17. } else { 22. }))
                    .child(identity)
                    .child(
                        home::surface()
                            .mt(px(if narrow { 12. } else { 16. }))
                            .p(px(5.))
                            .flex()
                            .justify_between()
                            .gap(px(6.))
                            .when(stacked, |el| el.flex_col().items_start())
                            .when(!stacked, |el| el.items_center())
                            .child(tabs)
                            .when(tab != ProfileTab::Collections, |el| el.child(filters)),
                    ),
            )
            .child(banner_button)
    }

    fn profile_more(&self, tab: ProfileTab, id: &'static str, cx: &Context<Self>) -> AnyElement {
        div()
            .id(id)
            .pt(px(2.))
            .flex()
            .items_center()
            .gap(px(3.))
            .flex_shrink_0()
            .cursor_pointer()
            .text_size(text_px(12.))
            .text_color(rgb(palette().muted))
            .hover(|el| el.text_color(rgb(palette().accent)))
            .child("See more")
            .child(draw_icon(Icon::Forward, 9., rgb(palette().muted).into()))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.switch_profile_tab(tab);
                cx.notify();
            }))
            .into_any_element()
    }

    fn profile_shortcuts(
        &mut self,
        tab: ProfileTab,
        compact: bool,
        wide: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut cards = Vec::new();
        if tab == ProfileTab::Library {
            cards.push(self.shortcut(
                "profile-liked",
                "Liked Songs",
                format!(
                    "{} saved tracks",
                    count_label(self.library.data.liked.len())
                ),
                Icon::Heart(false),
                Page::Liked,
                compact,
                cx,
            ));
            cards.push(self.shortcut(
                "profile-albums",
                "Albums",
                "Browse your saved albums",
                Icon::Library,
                Page::Albums,
                compact,
                cx,
            ));
            cards.push(self.shortcut(
                "profile-artists",
                "Artists",
                "Browse your followed artists",
                Icon::Person,
                Page::Artists,
                compact,
                cx,
            ));
        } else {
            cards.push(self.shortcut(
                "profile-mixes",
                "Mixes",
                "Explore your mixes",
                Icon::Radio,
                Page::Mixes,
                compact,
                cx,
            ));
            cards.push(self.shortcut(
                "profile-playlists",
                "Playlists",
                if self.library.data.playlists.len() == 1 {
                    "1 playlist".to_owned()
                } else {
                    format!(
                        "{} playlists",
                        count_label(self.library.data.playlists.len())
                    )
                },
                Icon::Note,
                Page::Playlists,
                compact,
                cx,
            ));
            for playlist in &self.library.data.playlists {
                let covers = playlist
                    .tracks
                    .iter()
                    .take(4)
                    .map(|track| self.covers.get(track, window, cx))
                    .collect();
                cards.push(
                    home::surface()
                        .h(px(74.))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .child(self.sidebar_playlist(
                            ("profile-playlist", playlist.id),
                            playlist.name.clone(),
                            format!("{} tracks", count_label(playlist.tracks.len())).into(),
                            playlist_mosaic(covers, 44., 6.),
                            Page::Playlist(playlist.id),
                            1.,
                            false,
                            cx,
                        ))
                        .into_any_element(),
                );
            }
        }
        home::shelf(
            cards,
            if wide {
                3
            } else if compact {
                1
            } else {
                2
            },
            12.,
        )
    }

    fn profile_empty(&self, has_history: bool, cx: &Context<Self>) -> Div {
        let (title, detail, action) = if has_history {
            (
                "No echoes in this period",
                "Choose a wider date range to see your listening history.".to_owned(),
                "View all time",
            )
        } else {
            (
                "Your listening starts here",
                format!(
                    "Play a track for at least {} seconds to record your first echo and start building your listening stats.",
                    crate::player::MIN_LISTEN_SECONDS
                ),
                "Browse music",
            )
        };
        home::surface()
            .border_color(rgba(accent_rgba(0x2e)))
            .bg(linear_gradient(
                120.,
                linear_color_stop(
                    rgb(theme::mix_color(palette().card[0], palette().accent, 0.10)),
                    0.,
                ),
                linear_color_stop(rgb(palette().card[1]), 0.83),
            ))
            .min_h(px(98.))
            .px(px(20.))
            .py(px(20.))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                empty_message(Icon::Radio, title, detail)
                    .min_w_0()
                    .max_w(px(520.)),
            )
            .child(
                div()
                    .id("profile-empty-action")
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .flex_shrink_0()
                    .px(px(12.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .bg(rgb(palette().accent))
                    .text_color(rgb(palette().on_accent))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(text_px(13.))
                    .cursor_pointer()
                    .hover(|el| el.bg(rgb(palette().accent_hover)))
                    .child(action)
                    .child(draw_icon(
                        Icon::Forward,
                        10.,
                        rgb(palette().on_accent).into(),
                    ))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if has_history {
                            s.set_profile_period(Period::All);
                        } else {
                            s.navigate(Page::Browse);
                        }
                        cx.notify();
                    })),
            )
    }

    pub(super) fn render_listener(
        &mut self,
        compact: bool,
        side_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let now = unix_time();
        let period = self.listener_view.period;
        let width = f32::from(window.viewport_size().width) / UI_SCALE - side_width;
        let wide = width >= 1120.;
        let paired = width >= 665.;
        let inset = if width < 660. {
            14.
        } else if wide {
            30.
        } else {
            21.
        };
        let tab = self.listener_view.tab;
        let overview = tab == ProfileTab::Overview;
        let heading = self.profile_heading(width, inset, cx);
        let dashboard = div().flex().flex_col().child(heading);
        let mut body = div()
            .relative()
            .px(px(inset))
            .pt(px(14.))
            .pb(px(16.))
            .flex()
            .flex_col()
            .gap(px(13.));
        if let Some(started) = self.listener_view.transition {
            let t = started.elapsed().as_secs_f32() / 0.18;
            if t < 1. && !self.library.data.lyrics.reduce_motion {
                window.request_animation_frame();
                self.raf_requested = true;
                let remaining = (1. - t).powi(3);
                body = body.top(px(5. * remaining)).opacity(1. - 0.32 * remaining);
            } else {
                self.listener_view.transition = None;
            }
        }
        if tab == ProfileTab::Collections {
            return dashboard
                .child(body.child(self.profile_shortcuts(tab, compact, wide, window, cx)));
        }
        let stale = self.listener_view.stats.as_ref().is_none_or(|(at, _)| now / 60 != *at / 60);
        if stale && self.listener_view.stats_work.is_none() {
            let page = self.listener_view.history_page;
            if self.library.data.listener.listens.len() > 4096 {
                let library = self.library.data.clone();
                self.listener_view.stats_work = Some(cx.spawn(async move |weak, cx| {
                    let (stats, page) = cx.background_executor()
                        .spawn(async move { listener_stats(&library, period, now, page) })
                        .await;
                    let _ = weak.update(cx, |desk, cx| {
                        desk.listener_view.history_page = page;
                        desk.listener_view.stats = Some((now, Rc::new(stats)));
                        desk.listener_view.stats_work = None;
                        cx.notify();
                    });
                }));
            } else {
                let (stats, page) = listener_stats(&self.library.data, period, now, page);
                self.listener_view.history_page = page;
                self.listener_view.stats = Some((now, Rc::new(stats)));
            }
        }
        let Some((_, stats)) = &self.listener_view.stats else {
            return dashboard.child(body.child(empty_panel(
                Icon::Clock,
                "Loading listening stats…",
                "Reading your echo history.",
            )));
        };
        let stats = Rc::clone(stats);
        if stats.count == 0 {
            if tab == ProfileTab::Library {
                body = body.child(self.profile_shortcuts(tab, compact, wide, window, cx));
            }
            return dashboard
                .child(body.child(self.profile_empty(stats.observed_from.is_some(), cx)));
        }
        let bucket_count = period.activity_buckets();
        let pair = |left: AnyElement, right: AnyElement| {
            div()
                .flex()
                .gap(px(12.))
                .when(!paired, |el| el.flex_col())
                .child(div().flex_1().min_w_0().flex().child(left))
                .child(div().flex_1().min_w_0().flex().child(right))
        };
        if overview {
            let show_chart = width >= 1040. || (width >= 480. && !paired);
            let listen_time = if stats.seconds == 0 && stats.count > 0 {
                "—".to_owned()
            } else {
                duration_label(stats.seconds)
            };
            let metric_data = [
                (
                    Icon::Radio,
                    "Echoes",
                    count_label(stats.count),
                    &stats.activity,
                    true,
                ),
                (
                    Icon::Note,
                    "Unique tracks",
                    count_label(stats.unique_tracks),
                    &stats.activity_tracks,
                    false,
                ),
                (
                    Icon::Person,
                    "Unique artists",
                    count_label(stats.unique_artists),
                    &stats.activity_artists,
                    false,
                ),
                (
                    Icon::Clock,
                    "Listening time",
                    listen_time,
                    &stats.activity_seconds,
                    false,
                ),
            ];
            let mut cards = metric_data
                .into_iter()
                .map(|(icon, label, value, values, bars)| {
                    metric(
                        icon,
                        label,
                        value,
                        &values[..bucket_count],
                        bars,
                        show_chart,
                    )
                    .when(label == "Listening time", |el| {
                        el.tooltip(|_, cx| {
                            cx.new(|_| {
                                settings::SidebarTooltip(
                                    "Estimated from known track lengths".into(),
                                )
                            })
                            .into()
                        })
                    })
                });
            for _ in 0..if paired { 1 } else { 2 } {
                let mut row = div().flex().gap(px(12.));
                for card in cards.by_ref().take(if paired { 4 } else { 2 }) {
                    row = row.child(card);
                }
                body = body.child(row);
            }
        }
        let show_time = self.listener_view.show_time;
        let toggle =
            || {
                div()
                    .flex()
                    .flex_shrink_0()
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(palette().border))
                    .children([(false, "Echoes"), (true, "Time")].into_iter().map(
                        |(time, label)| {
                            div()
                                .id(("profile-graph-mode", usize::from(time)))
                                .px(px(9.))
                                .py(px(4.))
                                .rounded(px(5.))
                                .cursor_pointer()
                                .text_size(text_px(11.))
                                .text_color(rgb(if time == show_time {
                                    palette().text
                                } else {
                                    palette().muted
                                }))
                                .when(time == show_time, |el| el.bg(rgba(accent_rgba(0x34))))
                                .hover(|el| el.bg(rgba(accent_rgba(0x42))))
                                .child(label)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.listener_view.show_time = time;
                                    s.listener_view.activity_hover = None;
                                    cx.notify();
                                }))
                        },
                    ))
                    .into_any_element()
            };
        if overview || tab == ProfileTab::Insights {
            let activity = activity_graph(
                &stats,
                period,
                show_time,
                now,
                toggle(),
                cx,
                self.listener_view.activity_hover,
            );
            let selected_genre = self
                .listener_view
                .genre_preview
                .as_ref()
                .and_then(|preview| {
                    stats
                        .genres
                        .iter()
                        .position(|(name, _)| *name == preview.selected)
                });
            let genres = genre_graph(&stats, width < 1260. && wide, selected_genre, cx);
            let habit = listening_habit(&stats, period, now);
            body = if wide && overview {
                body.child(
                    div()
                        .flex()
                        .gap(px(12.))
                        .child(activity.w(relative(0.42)))
                        .child(habit.flex_1())
                        .child(genres.flex_1()),
                )
            } else if paired {
                body.child(activity).child(pair(
                    habit.flex_1().into_any_element(),
                    genres.flex_1().into_any_element(),
                ))
            } else {
                body.child(habit).child(activity).child(genres)
            };
        } else if tab == ProfileTab::Activity {
            body = body.child(activity_graph(
                &stats,
                period,
                show_time,
                now,
                toggle(),
                cx,
                self.listener_view.activity_hover,
            ));
        } else {
            body = body.child(self.profile_shortcuts(tab, compact, wide, window, cx));
        }
        if overview || matches!(tab, ProfileTab::Library | ProfileTab::Insights) {
            let row_limit = if overview { PROFILE_PREVIEW_ROWS } else { 6 };
            let peak = stats.tracks.first().map_or(1, |row| row.1);
            let mut track_rows = div().flex().flex_col().gap(px(4.));
            for (i, (track, count)) in stats.tracks.iter().take(row_limit).enumerate() {
                track_rows = track_rows.child(self.listener_track_row(
                    i,
                    Some((*count, peak)),
                    track,
                    count_label(*count),
                    width >= 540.,
                    window,
                    cx,
                ));
            }
            let tracks = section_heading(
                "Top tracks",
                "Echoes per song",
                (overview && stats.tracks.len() > row_limit)
                    .then(|| self.profile_more(ProfileTab::Library, "profile-more-tracks", cx)),
            )
            .flex_1()
            .child(track_rows);
            let peak = stats.artists.first().map_or(1, |row| row.1);
            let row_limit = if overview { PROFILE_PREVIEW_ROWS } else { 6 };
            let artists = section_heading(
                "Top artists",
                "Includes credited collaborators",
                (overview && stats.artists.len() > row_limit)
                    .then(|| self.profile_more(ProfileTab::Insights, "profile-more-artists", cx)),
            )
            .flex_1()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(stats.artists.iter().take(row_limit).enumerate().map(
                        |(i, (artist, count))| {
                            let name = artist.name.clone();
                            let (photo, browse_id, avatar_url) =
                                self.ranked_artist_avatar(artist, window, cx);
                            profile_list_row("profile-top-artist", i)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.open_artist(
                                        name.clone(),
                                        browse_id.clone(),
                                        avatar_url.clone(),
                                        cx,
                                    );
                                }))
                                .child(profile_list_position(i))
                                .child(photo)
                                .child(profile_list_title(artist.name.clone(), None))
                                .child(profile_list_meta(
                                    count_label(*count),
                                    (width >= 540.).then_some((*count, peak)),
                                ))
                        },
                    ))
                    .when(stats.artists.is_empty(), |el| {
                        el.child(empty_panel(
                            Icon::Person,
                            "No credited artists",
                            "Echoes with artist credits will appear here.",
                        ))
                    }),
            );
            if overview && wide {
                let history = self.profile_history(&stats, overview, now, window, cx);
                return dashboard.child(
                    body.child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(tracks)
                            .child(artists)
                            .child(history.flex_1()),
                    ),
                );
            }
            body = body.child(pair(tracks.into_any_element(), artists.into_any_element()));
        }
        if overview || tab == ProfileTab::Activity {
            body = body.child(self.profile_history(&stats, overview, now, window, cx));
        }
        dashboard.child(body)
    }

    fn profile_history(
        &mut self,
        stats: &Stats,
        overview: bool,
        now: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut rows = div().flex().flex_col().gap(px(4.));
        for (index, (track, at)) in stats
            .history
            .iter()
            .take(if overview {
                PROFILE_PREVIEW_ROWS
            } else {
                HISTORY_PAGE
            })
            .enumerate()
        {
            rows = rows.child(self.listener_track_row(
                index,
                None,
                track,
                elapsed_label(now.saturating_sub(*at)),
                false,
                window,
                cx,
            ));
        }
        let mut history = section_heading(
            "Echo history",
            "Most recent first",
            (overview && stats.count > PROFILE_PREVIEW_ROWS)
                .then(|| self.profile_more(ProfileTab::Activity, "profile-more-history", cx)),
        )
        .child(rows);
        let history_pages = stats.count.div_ceil(HISTORY_PAGE);
        if !overview && history_pages > 1 {
            let page = self.listener_view.history_page;
            let step = |id, icon, enabled: bool, older| {
                icon_btn(
                    id,
                    icon,
                    15.,
                    palette().muted,
                    cx.listener(move |s, _, _, cx| {
                        if enabled {
                            s.listener_view.history_page = if older { page + 1 } else { page - 1 };
                            s.listener_view.invalidate();
                            cx.notify();
                        }
                    }),
                )
                .when(!enabled, |el| el.opacity(0.35).cursor_default())
                .tooltip(move |_, cx| {
                    cx.new(|_| {
                        settings::SidebarTooltip(
                            if older {
                                "Older echoes"
                            } else {
                                "Newer echoes"
                            }
                            .into(),
                        )
                    })
                    .into()
                })
            };
            history = history.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(rgb(palette().border))
                    .pt_2()
                    .child(step("profile-newer", Icon::Back, page > 0, false))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .child(format!("{} of {}", page + 1, history_pages)),
                    )
                    .child(step(
                        "profile-older",
                        Icon::Forward,
                        page + 1 < history_pages,
                        true,
                    )),
            );
        }
        history
    }
}

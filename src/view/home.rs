use super::*;
use crate::{catalog::ArtistRelease, library::Library};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    sync::LazyLock,
    time::Instant,
};

const HOME_REFLOW_SECS: f32 = motion::TILE_REFLOW_DURATION.as_secs_f32();
const HOME_EXIT_SECS: f32 = 0.20;
const LIBRARY_CARD_HEIGHT: f32 = 74.;
const LIBRARY_CARD_GAP: f32 = 16.;

fn home_gradient() -> gpui::Background {
    linear_gradient(
        165.,
        linear_color_stop(rgb(palette().home_glow), 0.),
        linear_color_stop(rgb(palette().panel), 1.),
    )
}

fn paint_home_wave(
    bounds: Bounds<Pixels>,
    animated: bool,
    frame_pending: &Rc<Cell<bool>>,
    view: gpui::EntityId,
    window: &mut Window,
    cx: &mut App,
) {
    static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);
    let color = palette().home_line;
    let visible = bounds.intersect(&window.content_mask().bounds);
    if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
        return;
    }
    let elapsed = if animated {
        if !frame_pending.replace(true) {
            let delay =
                Duration::from_millis(if window.is_window_active() { 40 } else { 125 });
            let pending = Rc::downgrade(frame_pending);
            let timer = cx.background_executor().timer(delay);
            window
                .spawn(cx, async move |cx| {
                    timer.await;
                    if let Some(pending) = pending.upgrade() {
                        pending.set(false);
                        let _ = cx.update(|_, cx| cx.notify(view));
                    }
                })
                .detach();
        }
        CLOCK.elapsed().as_secs_f64()
    } else {
        0.
    };
    let drift = |period: f64, offset: f32| {
        ((elapsed % period / period) as f32 * std::f32::consts::TAU + offset).sin()
    };
    let at = |x: f32, y: f32| {
        bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
    };
    let glow = 0.94 + 0.12 * drift(67., 0.7);
    let tinted = |alpha: f32| rgba((color << 8) | (alpha * glow).round() as u32);

    let crest_x = 0.52 + 0.29 * drift(83., 0.72);
    let crest_y = 0.48 + 0.24 * drift(57., 0.6);
    let ridge_left = drift(71., -0.9);
    let ridge_right = drift(97., 1.5);
    let ridge = |width| {
        let mut path = gpui::PathBuilder::stroke(px(width));
        path.move_to(at(-0.12, 0.62 + 0.38 * ridge_left));
        path.cubic_bezier_to(
            at(crest_x, crest_y),
            at(0.04, 0.88 - 0.50 * ridge_right),
            at(crest_x - 0.18, crest_y),
        );
        path.cubic_bezier_to(
            at(1.12, 0.55 - 0.41 * ridge_right),
            at(crest_x + 0.22, crest_y),
            at(0.93, 0.84 + 0.41 * ridge_left),
        );
        path.build()
    };
    for (width, alpha) in [(60., 3.), (28., 5.), (8., 8.), (1.3, 25.)] {
        if let Ok(path) = ridge(width) {
            window.paint_path(path, tinted(alpha));
        }
    }

    let center_x = 0.5 + 0.31 * drift(53., -0.8) + 0.08 * drift(89., 0.3);
    let center_y = 0.5 + 0.23 * drift(43., -0.95) + 0.09 * drift(73., 1.4);
    let tilt = 0.48 * drift(61., 1.85);
    let left_bend = 0.53 * drift(47., -0.5);
    let right_bend = 0.53 * drift(79., 0.5);
    let tangent = 0.28 * drift(59., 1.2);
    let strand = |width| {
        let mut path = gpui::PathBuilder::stroke(px(width));
        path.move_to(at(-0.13, 0.58 + tilt + left_bend * 0.45));
        path.cubic_bezier_to(
            at(center_x, center_y),
            at((center_x - 0.34).max(-0.07), center_y + left_bend),
            at(center_x - 0.15, center_y + tangent),
        );
        path.cubic_bezier_to(
            at(1.13, 0.46 - tilt + right_bend * 0.45),
            at(center_x + 0.15, center_y - tangent),
            at((center_x + 0.34).min(1.07), center_y + right_bend),
        );
        path.build()
    };
    for (width, alpha) in [(44., 3.), (20., 6.), (6., 12.), (1.1, 96.)] {
        if let Ok(path) = strand(width) {
            window.paint_path(path, tinted(alpha));
        }
    }
}

#[derive(Default)]
pub(crate) struct LibraryIndex {
    artists: Option<Rc<[ArtistEntry]>>,
    albums: Option<Rc<[Track]>>,
}

impl LibraryIndex {
    pub(crate) fn invalidate_artists(&mut self) {
        self.artists = None;
    }
}

struct ArtistEntry {
    name: String,
    browse_id: Option<String>,
    avatar_url: String,
    cover_track: Option<Track>,
    followed: bool,
}

fn saved_tracks(library: &Library) -> impl Iterator<Item = &Track> {
    library.liked.iter().chain(
        library
            .playlists
            .iter()
            .flat_map(|playlist| &playlist.tracks),
    )
}

fn index_artists(library: &Library) -> Rc<[ArtistEntry]> {
    let mut entries = BTreeMap::new();
    for followed in &library.followed_artists {
        let key = followed.name.trim().to_ascii_lowercase();
        if !key.is_empty() {
            entries.insert(
                key,
                ArtistEntry {
                    name: followed.name.clone(),
                    browse_id: (!followed.browse_id.is_empty()).then(|| followed.browse_id.clone()),
                    avatar_url: followed.thumbnail.clone(),
                    cover_track: None,
                    followed: true,
                },
            );
        }
    }
    for track in saved_tracks(library).chain(&library.recent) {
        for credit in track.credits_cow().iter() {
            let key = crate::mixes::identity(&credit.name);
            let entry = entries.entry(key).or_insert_with(|| ArtistEntry {
                name: credit.name.clone(),
                browse_id: None,
                avatar_url: String::new(),
                cover_track: None,
                followed: false,
            });
            if entry.browse_id.is_none() && !credit.browse_id.is_empty() {
                entry.browse_id = Some(credit.browse_id.clone());
            }
            if entry.cover_track.is_none() {
                entry.cover_track = Some(track.clone());
            }
        }
    }
    entries.into_values().collect()
}

fn index_albums(library: &Library) -> Rc<[Track]> {
    let mut groups = BTreeMap::new();
    for track in saved_tracks(library).filter(|track| !track.album.is_empty()) {
        groups
            .entry((
                crate::mixes::identity(&track.album),
                crate::mixes::identity(&track.artist),
            ))
            .or_insert(track);
    }
    groups.into_values().cloned().collect()
}

#[derive(Clone)]
pub(super) enum HomeTileKind {
    LikedShortcut {
        subtitle: String,
    },
    PlaylistShortcut(crate::library::Playlist),
    NightDriveShortcut,
    DownloadsShortcut,
    QuickTrack {
        page: Page,
        index: usize,
        track: Track,
    },
    Collection {
        slot: usize,
    },
    ArtTrack {
        page: Page,
        index: usize,
        track: Track,
    },
    KeepListening {
        title: String,
        artist: ArtistCredit,
        release: Option<ArtistRelease>,
        track: Track,
    },
}

#[derive(Clone)]
struct TileSlot {
    key: String,
    x: f32,
    y: f32,
    w: f32,
    art: f32,
    kind: HomeTileKind,
}

struct ShelfTransition {
    started: Instant,
    from_shelf_h: f32,
    from_tiles: HashMap<String, TileSlot>,
    exiting: Vec<TileSlot>,
}

struct ShelfMotion {
    columns: usize,
    last_art: f32,
    last_tile_w: f32,
    last_shelf_h: f32,
    measured_h: Rc<Cell<f32>>,
    measured_for_art: f32,
    tiles: Vec<TileSlot>,
    transition: Option<ShelfTransition>,
}

impl ShelfMotion {
    fn new() -> Self {
        Self {
            columns: 0,
            last_art: 0.,
            last_tile_w: 0.,
            last_shelf_h: 0.,
            measured_h: Rc::new(Cell::new(0.)),
            measured_for_art: 0.,
            tiles: Vec::new(),
            transition: None,
        }
    }

    fn current_poses(&self, now: Instant) -> (f32, HashMap<String, TileSlot>) {
        if let Some(tr) = &self.transition {
            let t = (now.duration_since(tr.started).as_secs_f32() / HOME_REFLOW_SECS).clamp(0., 1.);
            let ease = motion::ease_out(t);
            let h = tr.from_shelf_h + (self.last_shelf_h - tr.from_shelf_h) * ease;
            let mut map = HashMap::with_capacity(self.tiles.len());
            for tile in &self.tiles {
                let interpolated = if let Some(prev) = tr.from_tiles.get(&tile.key) {
                    TileSlot {
                        key: tile.key.clone(),
                        x: prev.x + (tile.x - prev.x) * ease,
                        y: prev.y + (tile.y - prev.y) * ease,
                        w: prev.w + (tile.w - prev.w) * ease,
                        art: prev.art + (tile.art - prev.art) * ease,
                        kind: tile.kind.clone(),
                    }
                } else {
                    tile.clone()
                };
                map.insert(tile.key.clone(), interpolated);
            }
            (h, map)
        } else {
            let mut map = HashMap::with_capacity(self.tiles.len());
            for tile in &self.tiles {
                map.insert(tile.key.clone(), tile.clone());
            }
            (self.last_shelf_h, map)
        }
    }
}

#[derive(Default)]
pub(crate) struct HomeMotion {
    shelves: HashMap<&'static str, ShelfMotion>,
    wave_frame_pending: Rc<Cell<bool>>,
    wave_bounds: Rc<Cell<Option<(Bounds<Pixels>, Bounds<Pixels>)>>>,
}

impl HomeMotion {
    pub(crate) fn reset(&mut self) {
        self.shelves.clear();
        self.wave_frame_pending = Rc::default();
        self.wave_bounds = Rc::default();
    }
}

pub(super) const STATION_NAMES: [&str; 3] = ["Night Drive Radio", "Your Radio", "Discovery Radio"];
const CARD_HEIGHT: f32 = 74.;
pub(super) const CARD_GAP: f32 = 16.;
const QUICK_GAP: f32 = 12.;
const QUICK_ART: f32 = 49.;
pub(super) const ART_PADDING: f32 = 9.;

pub(super) fn song_count(count: usize) -> String {
    format!("{count} {}", if count == 1 { "song" } else { "songs" })
}

pub(super) fn labeled_tile(title: impl Into<SharedString>, subtitle: impl IntoElement) -> Div {
    tile_labels(title, subtitle, None).flex_1().min_w_0().w_0()
}

pub(super) fn tile_labels(
    title: impl Into<SharedString>,
    subtitle: impl IntoElement,
    width: Option<Pixels>,
) -> Div {
    let line = || {
        div()
            .map(|el| match width {
                Some(width) => el.w(width),
                None => el.w_full(),
            })
            .truncate()
    };
    div()
        .flex()
        .flex_col()
        .child(
            line()
                .text_size(text_px(16.))
                .line_height(text_px(22.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(
            line()
                .text_size(text_px(14.))
                .line_height(text_px(19.))
                .text_color(rgb(palette().muted))
                .child(subtitle),
        )
}

pub(super) fn surface() -> Div {
    div()
        .rounded(px(11.))
        .border_1()
        .border_color(rgb(palette().border))
        .bg(linear_gradient(
            128.,
            linear_color_stop(rgb(palette().card[0]), 0.),
            linear_color_stop(rgb(palette().card[1]), 1.),
        ))
}

pub(super) fn inset_surface() -> Div {
    div()
        .rounded(px(8.))
        .border_1()
        .border_color(rgba(accent_rgba(0x19)))
        .bg(rgba((palette().panel << 8) | 0xad))
}

pub(super) fn section_tab(
    id: impl Into<ElementId>,
    label: &'static str,
    active: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(32.))
        .px(px(12.))
        .rounded(px(7.))
        .border_1()
        .border_color(rgba(0x00000000))
        .flex()
        .items_center()
        .justify_center()
        .text_size(text_px(14.))
        .text_color(rgb(if active {
            palette().text
        } else {
            palette().muted
        }))
        .cursor_pointer()
        .when(active, |el| {
            el.font_weight(FontWeight::SEMIBOLD)
                .border_color(rgba(accent_rgba(0x45)))
                .bg(rgba(accent_rgba(0x23)))
        })
        .when(!active, |el| {
            el.hover(|el| el.text_color(rgb(palette().text)).bg(rgb(palette().hover)))
        })
        .child(label)
        .on_click(click)
}

pub(super) fn shelf(rows: impl IntoIterator<Item = AnyElement>, columns: usize, gap: f32) -> Div {
    let mut grid = div().flex().flex_col().gap(px(gap));
    let mut row = div().flex().gap(px(gap));
    let mut count = 0;
    for item in rows {
        row = row.child(div().flex_1().min_w_0().child(item));
        count += 1;
        if count == columns {
            grid = grid.child(row);
            row = div().flex().gap(px(gap));
            count = 0;
        }
    }
    if count > 0 {
        for _ in count..columns {
            row = row.child(div().flex_1().min_w_0());
        }
        grid = grid.child(row);
    }
    grid
}

pub(super) fn artwork_image(source: impl Into<gpui::ImageSource>, height: f32, radius: f32) -> Div {
    div()
        .w_full()
        .h(px(height))
        .rounded(px(radius))
        .overflow_hidden()
        .child(
            img(source)
                .size_full()
                .rounded(px(radius))
                .object_fit(ObjectFit::Cover),
        )
}

pub(super) fn cover_artwork(
    cover: Option<art::CoverArt>,
    height: f32,
    radius: f32,
    placeholder: impl FnOnce() -> Div,
) -> Div {
    cover_layers(
        div()
            .w_full()
            .h(px(height))
            .rounded(px(radius))
            .overflow_hidden(),
        cover,
        radius,
        placeholder,
    )
}

pub(super) fn emblem(height: f32, icon: Icon, light: u32, dark: u32) -> Div {
    div()
        .w_full()
        .h(px(height))
        .rounded(px(7.))
        .bg(linear_gradient(
            135.,
            linear_color_stop(rgb(light), 0.),
            linear_color_stop(rgb(dark), 1.),
        ))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(height * 0.64))
                .rounded_full()
                .border_1()
                .border_color(rgba(0xffffff25))
                .bg(rgba(0xffffff09))
                .flex()
                .items_center()
                .justify_center()
                .child(draw_icon(icon, height * 0.42, rgb(palette().accent).into())),
        )
}

fn quick_tile(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    subtitle: impl IntoElement,
    cover: Div,
    icon: impl IntoElement,
) -> Stateful<Div> {
    surface()
        .id(id)
        .p(px(6.))
        .pr(px(11.))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette().active)))
        .child(cover.w(px(QUICK_ART)).flex_shrink_0())
        .child(labeled_tile(title, subtitle))
        .child(icon)
}

pub(super) fn artwork_tile(
    id: impl Into<ElementId>,
    group: impl Into<SharedString>,
    title: impl Into<SharedString>,
    subtitle: impl IntoElement,
    cover: Div,
    art_size: f32,
) -> Stateful<Div> {
    surface()
        .id(id)
        .group(group)
        .p(px(ART_PADDING))
        .flex()
        .flex_col()
        .gap(px(7.))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette().hover)))
        .child(cover)
        .child(tile_labels(title, subtitle, Some(px(art_size))))
}

pub(super) fn home_play_badge(
    icon: impl IntoElement,
    group: impl Into<SharedString>,
    visible: bool,
) -> Div {
    div()
        .absolute()
        .bottom(px(7.))
        .right(px(7.))
        .size(even_px(34.))
        .rounded(px(10.))
        .bg(rgb(palette().accent))
        .shadow_md()
        .flex()
        .items_center()
        .justify_center()
        .when(!visible, |el| {
            el.opacity(0.).group_hover(group, |s| s.opacity(1.))
        })
        .child(icon)
}

impl Desk {
    pub(super) fn mix_cover(
        &mut self,
        index: usize,
        size: f32,
        radius: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let tracks = &self.mixes[index].tracks;
        mix_mosaic(tracks, Some(index), size, radius, &mut self.covers, window, cx)
    }

    pub(super) fn transition_cover(
        &mut self,
        size: f32,
        radius: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        mix_mosaic(&self.transition_mix, None, size, radius, &mut self.covers, window, cx)
    }
}

fn mix_mosaic(
    tracks: &[Track],
    daily_index: Option<usize>,
    size: f32,
    radius: f32,
    cover_cache: &mut art::Covers,
    window: &mut Window,
    cx: &mut Context<Desk>,
) -> Div {
    let mut seen_artists = HashSet::new();
    let mut seen_albums = HashSet::new();
    let mut seen_tracks = HashSet::new();
    let mut covers = Vec::with_capacity(4);
    let mut pending = 0;

    for track in tracks {
        let key = track
            .credits_cow()
            .first()
            .map_or_else(|| track.id.clone(), |a| crate::mixes::identity(&a.name));
        if !seen_artists.insert(key) {
            continue;
        }
        match cover_cache.lookup(track, window, cx) {
            Some(Some(image)) => {
                seen_tracks.insert(track.id.clone());
                if !track.album.is_empty() {
                    seen_albums.insert(crate::mixes::identity(&track.album));
                }
                covers.push(Some(image));
            }
            Some(None) => {}
            None => pending += 1,
        }
        if covers.len() + pending == 4 {
            break;
        }
    }
    if covers.len() < 4 && pending == 0 {
        for track in tracks {
            if seen_tracks.contains(&track.id) {
                continue;
            }
            let album_key = if track.album.is_empty() {
                track.id.clone()
            } else {
                crate::mixes::identity(&track.album)
            };
            if !seen_albums.insert(album_key) {
                continue;
            }
            match cover_cache.lookup(track, window, cx) {
                Some(Some(image)) => {
                    seen_tracks.insert(track.id.clone());
                    covers.push(Some(image));
                }
                Some(None) => {}
                None => pending += 1,
            }
            if covers.len() + pending == 4 {
                break;
            }
        }
    }
    if covers.len() < 4 && pending == 0 {
        for track in tracks {
            if seen_tracks.contains(&track.id) {
                continue;
            }
            match cover_cache.lookup(track, window, cx) {
                Some(Some(image)) => {
                    seen_tracks.insert(track.id.clone());
                    covers.push(Some(image));
                }
                Some(None) => {}
                None => pending += 1,
            }
            if covers.len() + pending == 4 {
                break;
            }
        }
    }
    let art = playlist_mosaic(covers, size, radius);
    if let Some(index) = daily_index.filter(|_| size >= 90.) {
        art.relative().child(
            div()
                .absolute()
                .top(px(7.))
                .left(px(7.))
                .h(px(22.))
                .px(px(7.))
                .rounded(px(6.))
                .bg(rgba((palette().shell << 8) | 0xcc))
                .border_1()
                .border_color(rgba(0xffffff1c))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(palette().accent))
                .child(format!("MIX {}", index + 1)),
        )
    } else {
        art
    }
}

impl Desk {
    pub(super) fn mix_description(&self, index: usize) -> String {
        let mix = &self.mixes[index];
        let mut description = Vec::new();
        if let Some(genre) = &mix.genre {
            let mut letters = genre.chars();
            if genre.eq_ignore_ascii_case("r&b") {
                description.push("R&B".into());
            } else if let Some(first) = letters.next() {
                description.push(first.to_uppercase().to_string() + letters.as_str());
            }
        }
        if let Some(tempo) = mix.tempo {
            description.push(format!("~{tempo} BPM"));
        }
        if description.is_empty() {
            description.push("From your listening".into());
        }
        description.join(" · ")
    }

    pub(super) fn station_cover(
        &mut self,
        index: usize,
        size: f32,
        radius: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let art = if index == 0 {
            div()
                .size(px(size))
                .rounded(px(radius))
                .overflow_hidden()
                .flex_shrink_0()
                .child(
                    img(art::NIGHT_DRIVE.clone())
                        .size_full()
                        .rounded(px(radius))
                        .object_fit(ObjectFit::Cover),
                )
        } else {
            let (station, cover_cache) = (&self.stations[index], &mut self.covers);
            let mut seen_albums = HashSet::new();
            let mut loaded = Vec::with_capacity(4);
            let mut fallback = Vec::new();
            let mut pending = 0;

            for track in station {
                match cover_cache.lookup(track, window, cx) {
                    Some(Some(image)) => {
                        let album_key = if track.album.is_empty() { &track.id } else { &track.album };
                        if seen_albums.insert(album_key.to_lowercase()) {
                            loaded.push(Some(image));
                        } else if fallback.len() < 4 {
                            fallback.push(Some(image));
                        }
                    }
                    Some(None) => {}
                    None => pending += 1,
                }
                if loaded.len() + pending == 4 {
                    break;
                }
            }
            loaded.extend(fallback.into_iter().take(4 - loaded.len()));

            if loaded.len() >= 4 {
                playlist_mosaic(loaded, size, radius)
            } else {
                cover_artwork(loaded.into_iter().next().flatten(), size, radius, || {
                    let (light, dark) = if index == 1 {
                        (palette().outline, palette().elevated)
                    } else {
                        (
                            mix_color(palette().elevated, palette().home_line, 0.35),
                            palette().home_glow,
                        )
                    };
                    emblem(size, Icon::Radio, light, dark)
                })
                .w(px(size))
                .flex_shrink_0()
            }
        };
        if size >= 90. {
            art.relative().child(
                div()
                    .absolute()
                    .top(px(7.))
                    .left(px(7.))
                    .size(px(24.))
                    .rounded(px(7.))
                    .bg(rgba((palette().shell << 8) | 0xcc))
                    .border_1()
                    .border_color(rgba(0xffffff1a))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(draw_icon(Icon::Radio, 14., rgb(palette().accent).into())),
            )
        } else {
            art
        }
    }

    fn home_heading(
        &self,
        title: &'static str,
        id: &'static str,
        more: (&'static str, Page),
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .min_w_0()
                    .text_size(text_px(25.))
                    .line_height(text_px(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().heading))
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .id(id)
                    .h(px(32.))
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .px(px(7.))
                    .text_size(text_px(14.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().hover)))
                    .child(more.0)
                    .child(draw_icon(Icon::Forward, 16., rgb(palette().muted).into()))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.navigate(more.1);
                        cx.notify();
                    })),
            )
    }

    fn home_section(
        &self,
        title: &'static str,
        id: &'static str,
        action: (&'static str, Page),
        cards: Div,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(self.home_heading(title, id, action, cx))
            .child(cards)
    }

    fn home_header(&self, cx: &mut Context<Self>) -> Div {
        let label = if self.state.can_pause() {
            "Pause"
        } else if self.state.track.is_none() && self.size_of(Page::Queue) > 0 {
            "Play queue"
        } else if self.state.track.is_some() || !self.library.data.recent.is_empty() {
            "Resume"
        } else {
            "Play"
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(text_px(34.))
                    .line_height(text_px(42.))
                    .font_weight(FontWeight::BOLD)
                    .child("Home"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        keyboard_control(div().id("home-resume"))
                            .h(px(37.))
                            .min_w(px(87.))
                            .px(px(12.))
                            .rounded(px(8.))
                            .bg(rgb(palette().accent))
                            .hover(|s| s.bg(rgb(palette().accent_hover)))
                            .focus_visible(|s| s.border_color(rgb(palette().on_accent)))
                            .text_color(rgb(palette().on_accent))
                            .text_size(text_px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.))
                            .cursor_pointer()
                            .child(playback_glyph(
                                self.state.can_pause(),
                                17.,
                                rgb(palette().on_accent).into(),
                            ))
                            .child(
                                div()
                                    .relative()
                                    .child(div().invisible().child("Play queue"))
                                    .child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(motion::reveal(
                                                ("home-resume-label", crate::key_hash(label)),
                                                label,
                                                self.library.data.lyrics.reduce_motion,
                                            )),
                                    ),
                            )
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.resume_home();
                                cx.notify();
                            })),
                    )
                    .child(apply_shuffle_badge(
                        icon_btn(
                            "home-shuffle",
                            Icon::Shuffle,
                            23.,
                            if self.shuffle.is_active() {
                                palette().accent
                            } else {
                                palette().text
                            },
                            cx.listener(|s, _, _, cx| {
                                s.toggle_shuffle();
                                cx.notify();
                            }),
                        ),
                        self.shuffle,
                    )),
            )
    }

    fn home_tracks<'a>(&'a self, pages: &'a [Page]) -> impl Iterator<Item = (Page, usize, &'a Track)> + 'a {
        let mut seen = HashSet::new();
        pages
            .iter()
            .copied()
            .flat_map(|page| {
                self.list(page)
                    .iter()
                    .enumerate()
                    .map(move |(index, track)| (page, index, track))
            })
            .filter(move |(_, _, track)| seen.insert(track.id.as_str()))
    }

    fn home_shortcut(
        &self,
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
        cover: Div,
        page: Page,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        quick_tile(
            id,
            title,
            subtitle.into(),
            cover,
            draw_icon(Icon::Forward, 17., rgb(palette().muted).into()),
        )
            .on_click(cx.listener(move |s, _, _, cx| {
                s.navigate(page);
                cx.notify();
            }))
            .into_any_element()
    }

    fn quick_access(
        &mut self,
        width: f32,
        columns: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let liked_subtitle = if self.library.data.liked.is_empty() {
            "Save your favorites".into()
        } else {
            song_count(self.library.data.liked.len())
        };
        let mut cards = vec![(
            "shortcut-liked".to_owned(),
            HomeTileKind::LikedShortcut {
                subtitle: liked_subtitle,
            },
        )];

        let playlists = self
            .library
            .data
            .playlists
            .iter()
            .filter(|p| p.favorite)
            .chain(self.library.data.playlists.iter().filter(|p| !p.favorite))
            .take(3);
        for playlist in playlists {
            cards.push((
                format!("shortcut-pl:{}", playlist.id),
                HomeTileKind::PlaylistShortcut(playlist.clone()),
            ));
        }

        cards.push((
            "shortcut-night-drive".to_owned(),
            HomeTileKind::NightDriveShortcut,
        ));

        if !self.offline_tracks.is_empty() {
            cards.push((
                "shortcut-downloads".to_owned(),
                HomeTileKind::DownloadsShortcut,
            ));
        }

        let limit: usize = if columns == 2 { 6 } else { 8 };
        let sources = [Page::Recent, Page::Liked, Page::Home, Page::Featured];
        for (page, index, track) in self.home_tracks(&sources).take(limit.saturating_sub(cards.len())) {
            cards.push((
                format!("quick:{}", track.id),
                HomeTileKind::QuickTrack { page, index, track: track.clone() },
            ));
        }
        self.animated_shelf(
            "home-quick",
            cards,
            columns,
            width,
            QUICK_GAP,
            QUICK_ART,
            true,
            window,
            cx,
        )
    }

    pub(super) fn shortcut(
        &self,
        id: &'static str,
        title: &'static str,
        subtitle: impl Into<SharedString>,
        icon: Icon,
        page: Page,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        surface()
            .id(id)
            .h(px(CARD_HEIGHT))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(14.))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette().hover)))
            .child(
                div()
                    .w(px(if compact { 28. } else { 38. }))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(draw_icon(icon, 27., rgb(palette().accent).into())),
            )
            .child(labeled_tile(title, subtitle.into()))
            .child(draw_icon(Icon::Forward, 16., rgb(palette().muted).into()))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.navigate(page);
                cx.notify();
            }))
            .into_any_element()
    }

    fn home_track(
        &mut self,
        page: Page,
        index: usize,
        track: Track,
        art_size: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.is_current_track(&track.id);
        let playing = current && self.state.can_pause();
        let height = art_size.unwrap_or(QUICK_ART);
        let cover = cover_artwork(self.covers.get(&track, window, cx), height, 7., || {
            emblem(height, Icon::Note, palette().outline, palette().elevated)
        });
        let menu_track = track.clone();
        let menu_id = track.id.clone();
        let group: SharedString = format!("home-track-{}", track.id).into();
        let artists = Self::artist_links("home-track-artists", &track.credits_cow(), cx);
        let card = if art_size.is_some() {
            artwork_tile(
                (ElementId::from("home-track"), track.id.clone()),
                group.clone(),
                track.title.clone(),
                artists,
                cover
                    .relative()
                    .child(home_play_badge(
                        playback_glyph(playing, 18., rgb(palette().on_accent).into()),
                        group,
                        current,
                    )),
                height,
            )
        } else {
            quick_tile(
                (ElementId::from("quick-track"), track.id.clone()),
                track.title.clone(),
                artists,
                cover,
                playback_glyph(playing, 17., rgb(palette().muted).into()),
            )
        };
        card.when(current, |el| el.border_color(rgba(accent_rgba(0x66))))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    s.dialog = Some(Dialog::Track(
                        menu_track.clone(),
                        Some((page, index)),
                        event.position,
                    ));
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |s, _, _, cx| {
                s.play_track_row(page, index, &menu_id);
                cx.notify();
            }))
            .into_any_element()
    }

    fn home_collections(
        &mut self,
        width: f32,
        columns: usize,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let specs = (0..6)
            .map(|slot| (format!("col:{slot}"), HomeTileKind::Collection { slot }))
            .collect();
        self.animated_shelf(
            "home-collections",
            specs,
            columns,
            width,
            CARD_GAP,
            size,
            false,
            window,
            cx,
        )
    }

    fn render_collection_tile(
        &mut self,
        slot: usize,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let index = slot % 3;
        let (page, title, subtitle, art) = if slot < 3 {
            (
                Page::Mix(index),
                format!("Daily Mix {}", index + 1),
                self.mix_description(index),
                self.mix_cover(index, size, 7., window, cx),
            )
        } else {
            let subtitles = [
                "Synthwave & electronic",
                "From your listening",
                "Explore new music",
            ];
            (
                Page::Station(index),
                STATION_NAMES[index].into(),
                subtitles[index].into(),
                self.station_cover(index, size, 7., window, cx),
            )
        };
        let active = self.context == page && self.state.track.is_some();
        let playing = self.context == page && self.state.can_pause();
        let group: SharedString = format!("home-collection-{slot}").into();
        let play = home_play_badge(
            playback_glyph(playing, 18., rgb(palette().on_accent).into()),
            group.clone(),
            active,
        )
            .id(("home-collection-play", slot))
            .hover(|s| s.bg(rgb(palette().accent_hover)))
            .on_click(cx.listener(move |s, _, _, cx| {
                cx.stop_propagation();
                s.play_collection(page);
                cx.notify();
            }));
        artwork_tile(
            ("home-collection", slot),
            group,
            title,
            subtitle,
            art.relative().child(play),
            size,
        )
        .when(active, |el| el.border_color(rgb(palette().home_line)))
        .on_click(cx.listener(move |s, _, _, cx| {
            s.navigate(page);
            cx.notify();
        }))
        .into_any_element()
    }

    fn render_home_tile(
        &mut self,
        kind: HomeTileKind,
        art_size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match kind {
            HomeTileKind::LikedShortcut { subtitle } => self.home_shortcut(
                "shortcut-liked",
                "Liked Songs",
                subtitle,
                liked_badge(QUICK_ART, 7.),
                Page::Liked,
                cx,
            ),
            HomeTileKind::PlaylistShortcut(playlist) => {
                let art = playlist_artwork(&playlist, QUICK_ART, 7., &mut self.covers, window, cx);
                self.home_shortcut(
                    ("shortcut-playlist", playlist.id),
                    playlist.name,
                    song_count(playlist.tracks.len()),
                    art,
                    Page::Playlist(playlist.id),
                    cx,
                )
            }
            HomeTileKind::NightDriveShortcut => self.home_shortcut(
                "shortcut-night-drive",
                "Night Drive",
                song_count(self.featured.len()),
                artwork_image(art::NIGHT_DRIVE.clone(), QUICK_ART, 7.),
                Page::Featured,
                cx,
            ),
            HomeTileKind::DownloadsShortcut => self.home_shortcut(
                "shortcut-downloads",
                "Downloads",
                song_count(self.offline_tracks.len()),
                emblem(
                    QUICK_ART,
                    Icon::Download,
                    palette().outline,
                    palette().elevated,
                ),
                Page::Downloads,
                cx,
            ),
            HomeTileKind::QuickTrack { page, index, track } => {
                self.home_track(page, index, track, None, window, cx)
            }
            HomeTileKind::Collection { slot } => {
                self.render_collection_tile(slot, art_size, window, cx)
            }
            HomeTileKind::ArtTrack { page, index, track } => {
                self.home_track(page, index, track, Some(art_size), window, cx)
            }
            HomeTileKind::KeepListening {
                title,
                artist,
                release,
                track,
            } => {
                let key = release.as_ref().map_or_else(
                    || format!("artist:{}", crate::mixes::identity(&artist.name)),
                    |release| format!("album:{}", release.browse_id),
                );
                let avatar = self
                    .artists
                    .values()
                    .filter_map(|entry| entry.profile.as_ref())
                    .find(|profile| {
                        (!artist.browse_id.is_empty() && artist.browse_id == profile.browse_id)
                            || profile.name.eq_ignore_ascii_case(&artist.name)
                    })
                    .map(|profile| profile.avatar.clone());
                let cover = if let Some(release) = &release {
                    self.covers
                        .get_url(&release.thumbnail, window, cx)
                        .or_else(|| self.covers.get(&track, window, cx))
                } else {
                    avatar
                        .as_deref()
                        .and_then(|url| self.covers.get_url(url, window, cx))
                };
                let icon = if release.is_some() {
                    Icon::Library
                } else {
                    Icon::Person
                };
                let radius = if release.is_some() { 7. } else { art_size * 0.5 };
                let image = cover_artwork(cover, art_size, radius, || {
                    emblem(art_size, icon, palette().outline, palette().elevated)
                        .rounded(px(radius))
                });
                let label = if release.is_some() {
                    Self::artist_links("continue-album-artists", &track.credits_cow(), cx)
                } else {
                    div().child("Artist").into_any_element()
                };
                let hover = artist.clone();
                let hover_release = release.clone();
                artwork_tile(
                    SharedString::from(key.clone()),
                    SharedString::from(key),
                    title,
                    label,
                    image,
                    art_size,
                )
                .on_hover(cx.listener(move |s, entered, _, _| {
                    if *entered {
                        if let Some(release) = &hover_release {
                            s.preload_album(release.clone(), hover.name.clone());
                        } else {
                            let id = (!hover.browse_id.is_empty()).then(|| hover.browse_id.clone());
                            s.preload_artist(hover.name.clone(), id, None);
                        }
                    }
                }))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(release) = &release {
                        s.open_album(release.clone(), artist.name.clone(), cx);
                    } else {
                        let id = (!artist.browse_id.is_empty()).then(|| artist.browse_id.clone());
                        s.open_artist(artist.name.clone(), id, None, cx);
                    }
                }))
                .into_any_element()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn animated_shelf(
        &mut self,
        shelf_id: &'static str,
        specs: Vec<(String, HomeTileKind)>,
        columns: usize,
        avail_width: f32,
        gap: f32,
        target_art: f32,
        is_quick: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        struct DrawTile {
            x: f32,
            y: f32,
            w: f32,
            art: f32,
            alpha: f32,
            exiting: bool,
            kind: HomeTileKind,
        }

        let columns = columns.max(1);
        let tile_w =
            ((avail_width - gap * columns.saturating_sub(1) as f32) / columns as f32).max(96.);
        let row_count = specs.len().div_ceil(columns).max(1);
        let now = Instant::now();
        let reduced = self.library.data.lyrics.reduce_motion;

        let (animating, shelf_h, draw_tiles, measured_cell, static_kinds) = {
            let motion = self
                .home_motion
                .shelves
                .entry(shelf_id)
                .or_insert_with(ShelfMotion::new);
            if reduced {
                motion.transition = None;
            }
            let measured = motion.measured_h.get();
            let row_h = if is_quick {
                if measured > 20. {
                    measured
                } else {
                    QUICK_ART + 14.
                }
            } else if measured > 20. && motion.measured_for_art > 10. {
                let extra = (measured - motion.measured_for_art).clamp(52., 84.);
                target_art + extra
            } else {
                target_art + 68.
            };
            let target_h =
                (row_count as f32 * row_h + row_count.saturating_sub(1) as f32 * gap).max(row_h);
            let keys_same = motion.tiles.len() == specs.len()
                && motion
                    .tiles
                    .iter()
                    .zip(&specs)
                    .all(|(a, (key, _))| a.key == *key);
            if motion.transition.is_none()
                && !motion.tiles.is_empty()
                && motion.columns == columns
                && keys_same
                && (motion.last_art - target_art).abs() < 0.01
                && (motion.last_tile_w - tile_w).abs() < 0.01
                && (motion.last_shelf_h - target_h).abs() < 0.01
            {
                motion.measured_for_art = target_art;
                (
                    false,
                    target_h,
                    Vec::new(),
                    motion.measured_h.clone(),
                    specs.into_iter().map(|(_, kind)| kind).collect::<Vec<_>>(),
                )
            } else {
                let target_slots: Vec<TileSlot> = specs
                    .into_iter()
                    .enumerate()
                    .map(|(i, (key, kind))| {
                        let col = i % columns;
                        let row = i / columns;
                        TileSlot {
                            key,
                            x: col as f32 * (tile_w + gap),
                            y: row as f32 * (row_h + gap),
                            w: tile_w,
                            art: target_art,
                            kind,
                        }
                    })
                    .collect();

                if !reduced && !motion.tiles.is_empty() && (motion.columns != columns || !keys_same)
                {
                    let (from_h, from_map) = motion.current_poses(now);
                    let new_keys: HashSet<&str> =
                        target_slots.iter().map(|t| t.key.as_str()).collect();
                    let mut exiting = Vec::new();
                    for (key, slot) in &from_map {
                        if !new_keys.contains(key.as_str()) {
                            exiting.push(slot.clone());
                        }
                    }
                    motion.transition = Some(ShelfTransition {
                        started: now,
                        from_shelf_h: from_h.max(row_h),
                        from_tiles: from_map,
                        exiting,
                    });
                }

                motion.columns = columns;
                motion.last_art = target_art;
                motion.last_tile_w = tile_w;
                motion.last_shelf_h = target_h;
                motion.tiles = target_slots.clone();
                if motion.transition.is_none() {
                    motion.measured_for_art = target_art;
                }

                let mut anim = None;
                if let Some(tr) = &motion.transition {
                    let elapsed = now.duration_since(tr.started).as_secs_f32();
                    if elapsed < HOME_REFLOW_SECS {
                        let t = (elapsed / HOME_REFLOW_SECS).clamp(0., 1.);
                        let ease = super::motion::ease_out(t);
                        let cur_h = tr.from_shelf_h + (target_h - tr.from_shelf_h) * ease;
                        let mut list = Vec::with_capacity(tr.exiting.len() + target_slots.len());
                        if elapsed < HOME_EXIT_SECS {
                            let exit_t = (elapsed / HOME_EXIT_SECS).clamp(0., 1.);
                            let fade = (1. - exit_t).powi(2);
                            for ex in &tr.exiting {
                                list.push(DrawTile {
                                    x: ex.x,
                                    y: ex.y + exit_t * 6.,
                                    w: ex.w,
                                    art: ex.art,
                                    alpha: fade,
                                    exiting: true,
                                    kind: ex.kind.clone(),
                                });
                            }
                        }
                        for slot in &target_slots {
                            if let Some(prev) = tr.from_tiles.get(&slot.key) {
                                list.push(DrawTile {
                                    x: prev.x + (slot.x - prev.x) * ease,
                                    y: prev.y + (slot.y - prev.y) * ease,
                                    w: prev.w + (slot.w - prev.w) * ease,
                                    art: prev.art + (slot.art - prev.art) * ease,
                                    alpha: 1.,
                                    exiting: false,
                                    kind: slot.kind.clone(),
                                });
                            } else {
                                let enter_t = ((t - 0.10) / 0.90).clamp(0., 1.);
                                let enter_ease = super::motion::ease_out(enter_t);
                                list.push(DrawTile {
                                    x: slot.x,
                                    y: slot.y + (1. - enter_ease) * 10.,
                                    w: slot.w,
                                    art: slot.art,
                                    alpha: enter_ease,
                                    exiting: false,
                                    kind: slot.kind.clone(),
                                });
                            }
                        }
                        anim = Some((cur_h, list));
                    } else {
                        motion.transition = None;
                    }
                }

                let cell = motion.measured_h.clone();
                match anim {
                    Some((h, list)) => (true, h, list, cell, Vec::new()),
                    None => (
                        false,
                        target_h,
                        Vec::new(),
                        cell,
                        target_slots.into_iter().map(|slot| slot.kind).collect(),
                    ),
                }
            }
        };

        if animating {
            window.request_animation_frame();
            let mut layer = div().relative().w_full().h(px(shelf_h)).overflow_hidden();
            for item in draw_tiles {
                let card = self.render_home_tile(item.kind, item.art, window, cx);
                layer = layer.child(
                    div()
                        .absolute()
                        .left(px(item.x))
                        .top(px(item.y))
                        .w(px(item.w))
                        .when(item.alpha < 0.999, |el| el.opacity(item.alpha))
                        .child(motion::pointer_events(card, !item.exiting)),
                );
            }
            return layer;
        }

        let elements = static_kinds
            .into_iter()
            .map(|kind| self.render_home_tile(kind, target_art, window, cx))
            .collect::<Vec<_>>();
        let mut grid = shelf(elements, columns, gap);
        grid = grid.on_children_prepainted(move |children, _, _| {
            if let Some(first_row) = children.first() {
                let h = f32::from(first_row.size.height) / UI_SCALE;
                if h > 20. {
                    measured_cell.set(h);
                }
            }
        });
        grid
    }

    fn play_collection(&mut self, page: Page) {
        if self.context == page && self.state.track.is_some() {
            self.toggle();
        } else {
            self.play_from(page, 0);
        }
    }

    fn home_track_shelf(
        &mut self,
        shelf_id: &'static str,
        width: f32,
        tracks: Vec<(Page, usize, Track)>,
        columns: usize,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let specs = tracks
            .into_iter()
            .map(|(page, index, track)| {
                (
                    format!("track:{}", track.id),
                    HomeTileKind::ArtTrack { page, index, track },
                )
            })
            .collect();
        self.animated_shelf(
            shelf_id, specs, columns, width, CARD_GAP, size, false, window, cx,
        )
    }

    fn mix_cards(
        &mut self,
        compact: bool,
        stations: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut cards = Vec::with_capacity(4);
        let count = if stations { 3 } else { 4 };
        for index in 0..count {
            let (page, title, subtitle, art) = if stations {
                let subtitles = [
                    "Synthwave and electronic",
                    "Music from your listening",
                    "Explore something different",
                ];
                (
                    Page::Station(index),
                    STATION_NAMES[index].into(),
                    subtitles[index].to_owned(),
                    self.station_cover(index, 58., 7., window, cx),
                )
            } else if index == 3 {
                (
                    Page::TransitionMix,
                    self.page_title(Page::TransitionMix),
                    if self.transition_mix.is_empty() {
                        "Like or play two songs to start".into()
                    } else {
                        "Familiar songs in a fresh order".into()
                    },
                    self.transition_cover(58., 7., window, cx),
                )
            } else {
                (
                    Page::Mix(index),
                    format!("Daily Mix {}", index + 1),
                    self.mix_description(index),
                    self.mix_cover(index, 58., 7., window, cx),
                )
            };
            let playing = self.context == page && self.state.can_pause();
            cards.push(
                keyboard_control(surface().id(("daily-mix", index)))
                    .relative()
                    .h(px(CARD_HEIGHT))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().hover)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.navigate(page);
                        cx.notify();
                    }))
                    .child(art)
                    .child(labeled_tile(title, subtitle))
                    .when(self.size_of(page) > 0, |card| {
                        let play = div()
                            .id(("play-daily-mix", index))
                            .size(px(35.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgb(palette().outline))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(rgb(palette().active)))
                            .child(playback_glyph(
                                playing,
                                17.,
                                rgb(palette().text).into(),
                            ))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                cx.stop_propagation();
                                s.play_collection(page);
                                cx.notify();
                            }));
                        card.child(keyboard_control(play))
                    })
                    .into_any_element(),
            );
        }
        let columns = if compact { 1 } else if stations { 3 } else { 2 };
        shelf(cards, columns, CARD_GAP)
    }

    fn home_listening_shelves(
        &mut self,
        width: f32,
        columns: usize,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut shelves = div().flex().flex_col().gap(px(22.));
        let displayed_ids: Vec<String> = if self.library.data.recent.is_empty() {
            let starters: Vec<_> = self.home_tracks(&[Page::Home, Page::Featured])
                .take(columns)
                .map(|(page, index, track)| (page, index, track.clone()))
                .collect();
            let ids: Vec<String> = starters.iter().map(|(_, _, t)| t.id.clone()).collect();
            if !starters.is_empty() {
                let cards =
                    self.home_track_shelf("home-start", width, starters, columns, size, window, cx);
                shelves = shelves.child(self.home_section(
                    "Start Listening",
                    "explore-all",
                    ("Browse music", Page::Browse),
                    cards,
                    cx,
                ));
            }
            ids
        } else {
            let ids: Vec<String> = self
                .library
                .data
                .recent
                .iter()
                .take(columns)
                .map(|t| t.id.clone())
                .collect();
            let cards = self.keep_listening(width, columns, size, window, cx);
            shelves = shelves.when_some(cards, |shelves, cards| {
                shelves.child(self.home_section(
                    "Keep Listening",
                    "recent-all",
                    ("Listening history", Page::Recent),
                    cards,
                    cx,
                ))
            });
            ids
        };

        let featured: Vec<_> = self
            .home_tracks(&[Page::Featured])
            .filter(|(_, _, track)| !displayed_ids.iter().any(|shown_id| shown_id == &track.id))
            .take(columns)
            .map(|(page, index, track)| (page, index, track.clone()))
            .collect();
        if featured.is_empty() {
            shelves
        } else {
            let cards = self.home_track_shelf(
                "home-night-drive",
                width,
                featured,
                columns,
                size,
                window,
                cx,
            );
            shelves.child(self.home_section(
                "From Night Drive",
                "featured-all",
                ("View playlist", Page::Featured),
                cards,
                cx,
            ))
        }
    }

    fn keep_listening(
        &mut self,
        width: f32,
        columns: usize,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let mut seen = HashSet::new();
        let mut specs = Vec::with_capacity(columns);
        let recent_len = self.library.data.recent.len();
        for i in 0..recent_len {
            let track = &self.library.data.recent[i];
            let Some(artist) = track.credits_cow().first().cloned() else {
                continue;
            };
            let release = self.album_for_track(track);
            let key = release.as_ref().map_or_else(
                || format!("artist:{}", crate::mixes::identity(&artist.name)),
                |release| format!("album:{}", release.browse_id),
            );
            if !seen.insert(key.clone()) {
                continue;
            }
            let title = release
                .as_ref()
                .map_or_else(|| artist.name.clone(), |release| release.title.clone());
            specs.push((
                key,
                HomeTileKind::KeepListening {
                    title,
                    artist,
                    release,
                    track: track.clone(),
                },
            ));
            if specs.len() == columns {
                break;
            }
        }
        (!specs.is_empty()).then(|| {
            self.animated_shelf(
                "home-keep",
                specs,
                columns,
                width,
                CARD_GAP,
                size,
                false,
                window,
                cx,
            )
        })
    }

    pub(super) fn home_backdrop(&self) -> impl IntoElement + use<> {
        let geometry = self.home_motion.wave_bounds.clone();
        let pending = self.home_motion.wave_frame_pending.clone();
        let clock = self.playback_clock.entity_id();
        let animated = !self.library.data.lyrics.reduce_motion
            && (!self.benchmark || self.benchmark_foreground);
        canvas(|_, _, _| {}, move |_, _, window, cx| {
            if let Some((bounds, mask)) = geometry.get() {
                window.with_content_mask(Some(gpui::ContentMask { bounds: mask }), |window| {
                    window.paint_quad(gpui::fill(bounds, home_gradient()));
                    paint_home_wave(bounds, animated, &pending, clock, window, cx);
                });
            }
        })
        .absolute().inset_0().size_full()
    }

    pub(super) fn render_home(
        &mut self,
        narrow: bool,
        side_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        profile_scope!("render_home");
        let inset = if narrow { 15. } else { 24. };
        let width = f32::from(window.viewport_size().width) / UI_SCALE - side_width - inset * 2.;
        let quick_columns = if width >= 880. { 4 } else { 2 };
        let collection_columns = if width >= 1040. { 6 } else { 3 };
        let track_columns = ((width / 205.) as usize).clamp(3, 8);
        let card_size = |columns: usize| {
            let cell = (width + CARD_GAP) / columns as f32 - CARD_GAP;
            // Surface borders are one logical pixel on each side.
            (cell - ART_PADDING * 2. - 2. / UI_SCALE).max(96.)
        };
        let quick_access = self.quick_access(width, quick_columns, window, cx);
        let collections = self.home_collections(
            width,
            collection_columns,
            card_size(collection_columns),
            window,
            cx,
        );
        let listening =
            self.home_listening_shelves(width, track_columns, card_size(track_columns), window, cx);
        let geometry = self.home_motion.wave_bounds.clone();
        let sections = div()
            .px(px(inset))
            .pt(px(10.))
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(self.home_section(
                "Mixes & Radio",
                "mixes-all",
                ("All mixes", Page::Mixes),
                collections,
                cx,
            ))
            .child(listening);

        div()
            .flex()
            .flex_col()
            .pb(px(22.))
            .child(
                div()
                    .relative()
                    .overflow_hidden()
                    .px(px(inset))
                    .pt(px(14.))
                    .pb(px(17.))
                    .child(
                        canvas(
                            move |bounds, window, _| {
                                geometry.set(Some((bounds, window.content_mask().bounds)));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(self.home_header(cx))
                            .child(quick_access),
                    ),
            )
            .child(sections)
            .into_any_element()
    }

    fn library_shelf(
        &mut self,
        count: usize,
        columns: usize,
        cx: &mut Context<Self>,
        mut card: impl FnMut(&mut Self, usize, &mut Context<Self>) -> AnyElement,
    ) -> Div {
        if count <= 32 {
            return shelf((0..count).map(|i| card(self, i, cx)), columns, LIBRARY_CARD_GAP);
        }

        let row_count = count.div_ceil(columns);
        let stride = px(LIBRARY_CARD_HEIGHT + LIBRARY_CARD_GAP);
        let gap = px(LIBRARY_CARD_GAP);
        let (mut grid, rows) = self.windowed_rows(row_count, stride, gap, 0, cx);
        if !rows.is_empty() {
            let range = rows.start * columns..(rows.end * columns).min(count);
            grid = grid.child(shelf(range.map(|i| card(self, i, cx)), columns, LIBRARY_CARD_GAP));
        }
        let remaining = stride * (row_count - rows.end);
        let trailing = if rows.is_empty() { remaining - gap } else { remaining };
        if trailing > px(0.) {
            grid = grid.child(div().h(trailing).flex_shrink_0());
        }
        grid
    }

    pub(super) fn render_library_index(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        profile_scope!("render_library_index");
        let mut body = div().px_6().pb_6().flex().flex_col().gap_5().child(
            div()
                .text_size(px(32.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().heading))
                .child(self.page_title(self.page)),
        );
        match self.page {
            Page::Browse | Page::Playlists => {
                let mut cards = vec![self.shortcut(
                    "index-featured",
                    "Night Drive",
                    song_count(self.featured.len()),
                    Icon::Note,
                    Page::Featured,
                    compact,
                    cx,
                )];
                if self.page == Page::Playlists {
                    cards.insert(
                        0,
                        self.shortcut(
                            "index-liked",
                            "Liked Songs",
                            song_count(self.library.data.liked.len()),
                            Icon::Heart(false),
                            Page::Liked,
                            compact,
                            cx,
                        ),
                    );
                    for playlist in &self.library.data.playlists {
                        let art = playlist_artwork(playlist, 44., 6., &mut self.covers, window, cx);
                        cards.push(
                            surface()
                                .child(self.sidebar_playlist(
                                    ("playlist-index", playlist.id),
                                    playlist.name.clone(),
                                    song_count(playlist.tracks.len()),
                                    art,
                                    Page::Playlist(playlist.id),
                                    1.0,
                                    false,
                                    cx,
                                ))
                                .into_any_element(),
                        );
                    }
                    let creating = matches!(
                        self.dialog,
                        Some(Dialog::PlaylistEditor(PlaylistEditor::New(_), _))
                    );
                    let importing = matches!(
                        self.dialog,
                        Some(Dialog::PlaylistEditor(PlaylistEditor::Import(_), _))
                    );
                    body = body.child(
                        div().flex().child(
                            surface()
                                .flex()
                                .flex_wrap()
                                .gap_1()
                                .p_1()
                                .child(section_tab(
                                    "index-create-playlist",
                                    "New playlist",
                                    creating,
                                    cx.listener(|s, event: &ClickEvent, window, cx| {
                                        if !matches!(
                                            s.dialog,
                                            Some(Dialog::PlaylistEditor(PlaylistEditor::New(_), _))
                                        ) {
                                            s.focus.focus(window);
                                            s.open_playlist_editor(
                                                PlaylistEditor::New(None),
                                                event.position(),
                                            );
                                            cx.notify();
                                        }
                                    }),
                                ))
                                .child(section_tab(
                                    "index-import-playlist",
                                    "Import playlist",
                                    importing,
                                    cx.listener(|s, event: &ClickEvent, window, cx| {
                                        if !matches!(
                                            s.dialog,
                                            Some(Dialog::PlaylistEditor(
                                                PlaylistEditor::Import(_),
                                                _
                                            ))
                                        ) {
                                            s.focus.focus(window);
                                            s.open_playlist_editor(
                                                PlaylistEditor::Import(PlaylistImport::Link),
                                                event.position(),
                                            );
                                            cx.notify();
                                        }
                                    }),
                                )),
                        ),
                    );
                } else {
                    cards.push(self.shortcut(
                        "index-recent",
                        "Recently Played",
                        "Your listening history",
                        Icon::Clock,
                        Page::Recent,
                        compact,
                        cx,
                    ));
                    cards.push(self.shortcut(
                        "index-liked-browse",
                        "Liked Songs",
                        song_count(self.library.data.liked.len()),
                        Icon::Heart(false),
                        Page::Liked,
                        compact,
                        cx,
                    ));
                    cards.push(self.shortcut(
                        "index-downloads",
                        "Downloads",
                        if self.offline_tracks.is_empty() {
                            "Offline listening".into()
                        } else {
                            song_count(self.offline_tracks.len())
                        },
                        Icon::Download,
                        Page::Downloads,
                        compact,
                        cx,
                    ));
                }
                body = body.child(shelf(cards, if compact { 1 } else { 2 }, 16.));
                if self.page == Page::Browse {
                    body = body
                        .child(self.home_heading(
                            "Your Mixes",
                            "browse-mixes",
                            ("All mixes", Page::Mixes),
                            cx,
                        ))
                        .child(self.mix_cards(compact, false, window, cx));
                }
            }
            Page::Radio | Page::Mixes => {
                body = body.child(self.mix_cards(compact, self.page == Page::Radio, window, cx))
            }
            Page::Artists => {
                let entries = Rc::clone(
                    self.library_index
                        .artists
                        .get_or_insert_with(|| index_artists(&self.library.data)),
                );
                if entries.is_empty() {
                    body =
                        body.child(surface().p_6().text_color(rgb(palette().muted)).child(
                            "Follow artists, like songs, or play music to find artists here.",
                        ));
                } else {
                    let columns = if compact { 1 } else { 3 };
                    let cards = self.library_shelf(entries.len(), columns, cx, |desk, index, cx| {
                            let item = &entries[index];
                            let img_src = desk
                                .covers
                                .get_url(&item.avatar_url, window, cx)
                                .or_else(|| {
                                    item.cover_track
                                        .as_ref()
                                        .and_then(|t| desk.covers.get(t, window, cx))
                                });
                            let avatar = cover_layers(
                                div()
                                    .size(px(52.))
                                    .rounded_full()
                                    .bg(rgb(palette().active))
                                    .overflow_hidden()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center(),
                                img_src,
                                26.,
                                || {
                                    draw_icon(
                                        Icon::Person,
                                        22.,
                                        rgb(palette().dim).into(),
                                    )
                                },
                            );
                            let subtitle = if item.followed {
                                "Following · Artist"
                            } else {
                                "Artist"
                            };
                            let open_name = item.name.clone();
                            let open_id = item.browse_id.clone();
                            let open_avatar =
                                (!item.avatar_url.is_empty()).then(|| item.avatar_url.clone());
                            let hover_name = open_name.clone();
                            let hover_id = open_id.clone();
                            let hover_avatar = open_avatar.clone();
                            surface()
                                .id(("library-artist", index))
                                .h(px(LIBRARY_CARD_HEIGHT))
                                .px_3()
                                .flex()
                                .items_center()
                                .gap_4()
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(palette().hover)))
                                .child(avatar)
                                .child(labeled_tile(item.name.clone(), subtitle))
                                .child(draw_icon(Icon::Forward, 14., rgb(palette().muted).into()))
                                .on_hover(cx.listener(move |s, hovered: &bool, _, _| {
                                    if *hovered {
                                        s.preload_artist(
                                            hover_name.clone(),
                                            hover_id.clone(),
                                            hover_avatar.clone(),
                                        );
                                    }
                                }))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.open_artist(
                                        open_name.clone(),
                                        open_id.clone(),
                                        open_avatar.clone(),
                                        cx,
                                    );
                                }))
                                .into_any_element()
                        });
                    body = body.child(cards);
                }
            }
            Page::Albums => {
                let groups = Rc::clone(
                    self.library_index
                        .albums
                        .get_or_insert_with(|| index_albums(&self.library.data)),
                );
                if groups.is_empty() {
                    body = body.child(
                        surface()
                            .p_6()
                            .text_color(rgb(palette().muted))
                            .child("Like songs or add them to a playlist to find them here."),
                    );
                } else {
                    let columns = if compact { 1 } else { 3 };
                    let cards = self.library_shelf(groups.len(), columns, cx, |desk, index, cx| {
                        let track = &groups[index];
                        let name = track.album.clone();
                        let query = format!("{} {name}", track.artist);
                        let release = desk.album_for_track(track);
                        let artist = track.artist.clone();
                        let subtitle =
                            Self::artist_links("album-index-artists", &track.credits_cow(), cx);
                        surface()
                            .id(("library-group", index))
                            .h(px(LIBRARY_CARD_HEIGHT))
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_4()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(palette().hover)))
                            .child(cover_tile(desk.covers.get(track, window, cx), 52., 7.))
                            .child(labeled_tile(name, subtitle))
                            .child(draw_icon(Icon::Forward, 14., rgb(palette().muted).into()))
                            .on_click(cx.listener(move |s, _, window, cx| {
                                if let Some(release) = &release {
                                    s.open_album(release.clone(), artist.clone(), cx);
                                } else {
                                    s.search_for(query.clone(), window, cx);
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    });
                    body = body.child(cards);
                }
            }
            _ => unreachable!(),
        }
        body.into_any_element()
    }

    pub(super) fn render_download_status(&mut self, window: &Window) -> Div {
        let reduced = self.library.data.lyrics.reduce_motion;
        let mounted = self.download_motion.statuses.is_some();
        let statuses = self.download_motion.statuses.get_or_insert_default();
        for track in &self.pending_downloads {
            if !statuses.iter().any(|status| status.track.id == track.id) {
                statuses.push(DownloadStatusRow {
                    track: track.clone(),
                    visibility: Tween::new(f32::from(!mounted)),
                });
            }
        }
        let mut visible = Vec::with_capacity(statuses.len());
        let mut bottom_spacing = 0_f32;
        let height = px(56.);
        let gap = px(8.);
        statuses.retain_mut(|status| {
            let track = &status.track;
            let active = self
                .pending_downloads
                .iter()
                .any(|pending| pending.id == track.id);
            let target = f32::from(active);
            let duration = if active { 0.18 } else { motion::VALUE_DURATION };
            let amount = status.visibility.update(target, duration, reduced);
            if amount != target {
                window.request_animation_frame();
            } else if !active {
                return false;
            }
            bottom_spacing = bottom_spacing.max(amount);
            visible.push(
                div()
                    .id(("download-status", crate::key_hash(&track.id)))
                    .relative()
                    .h((height + gap) * amount)
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(
                        surface()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(height)
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(draw_icon(Icon::Download, 16., rgb(palette().accent).into()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(format!("Downloading {}…", track.title)),
                            ),
                    )
                    .into_any_element(),
            );
            true
        });
        div()
            .mx_6()
            .flex()
            .flex_col()
            .children(visible)
            .child(div().h(gap * bottom_spacing).flex_shrink_0())
    }
}

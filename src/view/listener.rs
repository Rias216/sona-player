use super::*;
use crate::library::{Library, Listen, unix_time};
use std::{
    collections::{HashMap, HashSet},
    f32::consts::TAU,
    io::Read,
    path::Path,
    rc::Rc,
};
use unicode_segmentation::UnicodeSegmentation;

const DAY: u64 = 86_400;
const HISTORY_PAGE: usize = 8;
const ACTIVITY_BUCKETS: usize = 12;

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
            Self::Week => now.saturating_sub(7 * DAY),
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

    fn activity_start_label(self) -> &'static str {
        match self {
            Self::Week => "7 days ago",
            Self::Month => "30 days ago",
            Self::All => "First echo",
        }
    }
}

#[derive(Default)]
pub(crate) struct ListenerView {
    period: Period,
    history_page: usize,
    stats: Option<(u64, Rc<Stats>)>,
    avatar: Option<Arc<gpui::Image>>,
    choosing_avatar: bool,
    genre_requests: HashSet<String>,
}

impl ListenerView {
    pub(crate) fn invalidate(&mut self) {
        self.stats = None;
    }
}

#[derive(Default)]
struct Stats {
    count: usize,
    unique_tracks: usize,
    unique_artists: usize,
    activity: [usize; ACTIVITY_BUCKETS],
    tracks: Vec<(Track, usize)>,
    artists: Vec<(String, usize)>,
    genres: Vec<(String, usize)>,
    history: Vec<(Track, u64)>,
}

fn ranking<K: Ord>(counts: HashMap<K, usize>) -> Vec<(K, usize)> {
    let mut rows: Vec<_> = counts.into_iter().collect();
    rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    rows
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
        let listener = &library.listener;
        let mut stats = Self::default();
        let start = period.start(now);
        let activity_start = if period == Period::All {
            listener
                .listens
                .iter()
                .filter(|item| {
                    item.played_at <= now && listener.tracks.contains_key(&item.track_id)
                })
                .map(|item| item.played_at)
                .min()
                .unwrap_or(now)
        } else {
            start
        };
        let buckets = period.activity_buckets();
        let activity_span = now.saturating_sub(activity_start).max(1);
        let mut tracks = HashMap::new();
        for item in listener.listens.iter().rev() {
            if item.played_at < start || item.played_at > now {
                continue;
            }
            let Some(track) = listener.tracks.get(&item.track_id) else {
                continue;
            };
            stats.count += 1;
            let offset = item.played_at - activity_start;
            let bucket = if item.played_at == now {
                buckets - 1
            } else {
                (offset * buckets as u64 / activity_span) as usize
            };
            stats.activity[bucket] += 1;
            *tracks.entry(item.track_id.as_str()).or_default() += 1;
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
        let mut artists: HashMap<String, (String, usize)> = HashMap::new();
        let mut genres = HashMap::new();
        let top_tracks = ranking(tracks);
        for &(id, count) in &top_tracks {
            let track = &listener.tracks[id];
            let mut credited = Vec::new();
            for name in track.credit_names() {
                let key = crate::mixes::identity(name);
                if !key.is_empty() && !credited.contains(&key) {
                    artists
                        .entry(key.clone())
                        .or_insert_with(|| (name.to_owned(), 0))
                        .1 += count;
                    credited.push(key);
                }
            }
            let artist_genre =
                |key: &String| crate::mixes::artist_genres_for(key, &library.taste).next();
            let genre = recording_genre(library, id)
                .or_else(|| credited.first().and_then(artist_genre))
                .or_else(|| albums.get(track.album_id.as_str()).copied().flatten())
                .or_else(|| credited.iter().skip(1).find_map(artist_genre));
            if let Some(tag) = genre {
                *genres.entry(tag.to_owned()).or_default() += count;
            }
        }
        stats.unique_artists = artists.len();
        stats.tracks = top_tracks
            .into_iter()
            .take(6)
            .map(|(id, count)| (listener.tracks[id].clone(), count))
            .collect();
        stats.artists = ranking(artists.into_values().collect())
            .into_iter()
            .take(6)
            .collect();
        stats.genres = ranking(genres);
        if stats.genres.len() > 5 {
            let other = stats.genres.drain(5..).map(|(_, count)| count).sum();
            stats.genres.push(("Other genres".to_owned(), other));
        }
        stats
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

fn normalized_avatar(path: &Path) -> anyhow::Result<Vec<u8>> {
    use anyhow::{Context as _, ensure};
    use image::ImageDecoder;
    const MAX_BYTES: u64 = 20 * 1024 * 1024;
    let mut input = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut input)?;
    ensure!(
        input.len() as u64 <= MAX_BYTES,
        "Choose an image smaller than 20 MB"
    );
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
    let cropped = photo
        .resize_to_fill(192, 192, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 88).encode_image(&cropped)?;
    Ok(bytes)
}

fn section(title: &'static str, subtitle: impl Into<SharedString>) -> Div {
    home::surface()
        .min_w_0()
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(text_px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(palette().muted))
                        .child(subtitle.into()),
                ),
        )
}

fn activity_graph(stats: &Stats, period: Period) -> Div {
    let buckets = &stats.activity[..period.activity_buckets()];
    let peak = buckets.iter().copied().max().unwrap_or(0);
    section("Echo activity", "Echoes recorded over this period").child(
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .relative()
                    .h(px(104.))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .flex_col()
                            .justify_between()
                            .children(
                                (0..4).map(|_| div().w_full().h(px(1.)).bg(rgb(palette().border))),
                            ),
                    )
                    .child(if peak == 0 {
                        div()
                            .relative()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .px_3()
                                    .py_1p5()
                                    .rounded_full()
                                    .bg(rgb(palette().panel))
                                    .text_xs()
                                    .text_color(rgb(palette().muted))
                                    .child("No echoes in this period yet"),
                            )
                    } else {
                        div()
                            .relative()
                            .size_full()
                            .px(px(5.))
                            .flex()
                            .items_end()
                            .justify_around()
                            .gap(px(4.))
                            .children(buckets.iter().map(|&count| {
                                let h = if count == 0 {
                                    2.
                                } else {
                                    4. + 79. * count as f32 / peak as f32
                                };
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .max_w(px(32.))
                                    .when(count == peak, |bar| {
                                        bar.child(
                                            div()
                                                .text_center()
                                                .text_xs()
                                                .text_color(rgb(palette().muted))
                                                .child(count_label(count)),
                                        )
                                    })
                                    .child(div().h(px(h)).rounded(px(4.)).bg(linear_gradient(
                                        180.,
                                        linear_color_stop(
                                            rgba(accent_rgba(if count == 0 { 0x2b } else { 0xec })),
                                            0.,
                                        ),
                                        linear_color_stop(rgba(accent_rgba(0x31)), 1.),
                                    )))
                            }))
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_xs()
                    .text_color(rgb(palette().muted))
                    .child(if period == Period::All && peak == 0 {
                        "All time"
                    } else {
                        period.activity_start_label()
                    })
                    .child("Now"),
            ),
    )
}

fn genre_graph(stats: &Stats) -> Div {
    let total: usize = stats.genres.iter().map(|(_, count)| count).sum();
    let missing = stats.count - total;
    let description = if missing == 0 {
        "Share of echoes by genre".to_owned()
    } else {
        format!(
            "Genre data for {} of {} echoes",
            count_label(total),
            count_label(stats.count)
        )
    };
    if total == 0 {
        return section("Genre spread", description).child(
            div()
                .text_sm()
                .text_color(rgb(palette().muted))
                .child("Genre information appears here as it becomes available."),
        );
    }
    let colors = [
        palette().accent,
        0x6bd9b3,
        0xffb879,
        0x85baff,
        0xf299c5,
        0xd7ce85,
    ];
    let distribution: Vec<_> = stats
        .genres
        .iter()
        .enumerate()
        .map(|(i, (name, count))| (name.clone(), *count, colors[i % colors.len()]))
        .collect();
    let rings: Vec<_> = distribution
        .iter()
        .map(|(_, count, color)| (*count, *color))
        .collect();
    let outline = palette().outline;
    let artwork = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let center = bounds.center();
            let radius = bounds.size.width.min(bounds.size.height) * 0.40;
            let stroke = px(11.);
            let mut arc = |start: f32, sweep: f32, color| {
                let mut path = gpui::PathBuilder::stroke(stroke);
                let steps = ((sweep / TAU) * 100.).ceil().max(2.) as usize;
                for step in 0..=steps {
                    let a = start + sweep * step as f32 / steps as f32;
                    let point = center + point(radius * a.cos(), radius * a.sin());
                    if step == 0 {
                        path.move_to(point);
                    } else {
                        path.line_to(point);
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(color));
                }
            };
            arc(0., TAU, outline);
            let mut angle = -TAU / 4.;
            for &(count, color) in &rings {
                let sweep = TAU * (count as f32 / total.max(1) as f32);
                let gap = if rings.len() == 1 {
                    0.
                } else {
                    0.080_f32.min(sweep * 0.40)
                };
                arc(angle + gap * 0.5, sweep - gap, color);
                angle += sweep;
            }
        },
    )
    .size_full();
    let legend = div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .min_w(px(115.))
        .flex_1()
        .children(distribution.into_iter().map(|(name, count, color)| {
            let percent = count as f32 * 100. / total.max(1) as f32;
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(2.))
                .text_xs()
                .child(
                    div()
                        .size(px(8.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rgb(color)),
                )
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(
                    div()
                        .text_color(rgb(palette().muted))
                        .child(format!("{percent:.0}%")),
                )
        }));
    section("Genre spread", description).child(
        div()
            .flex()
            .flex_1()
            .flex_wrap()
            .items_center()
            .gap(px(18.))
            .child(
                div()
                    .relative()
                    .size(px(120.))
                    .flex_shrink_0()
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
                                    .text_size(text_px(23.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(count_label(total)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette().muted))
                                    .child(if total == 1 { "echo" } else { "echoes" }),
                            ),
                    ),
            )
            .child(legend),
    )
}

fn metric(icon: Icon, label: &'static str, value: usize) -> Div {
    home::surface()
        .flex_1()
        .min_w(px(120.))
        .px(px(14.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(11.))
        .child(
            div()
                .size(px(31.))
                .flex_shrink_0()
                .rounded(px(8.))
                .bg(rgba(accent_rgba(0x20)))
                .flex()
                .items_center()
                .justify_center()
                .child(draw_icon(icon, 15., rgb(palette().accent).into())),
        )
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(text_px(22.))
                        .font_weight(FontWeight::BOLD)
                        .child(count_label(value)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(palette().muted))
                        .child(label),
                ),
        )
}

impl Desk {
    fn profile_avatar(&mut self, icon_size: f32, icon_color: u32) -> AnyElement {
        let bytes = &self.library.data.listener.avatar;
        if bytes.is_empty() {
            return draw_icon(Icon::Person, icon_size, rgb(icon_color).into()).into_any_element();
        }
        let avatar = self.listener_view.avatar.get_or_insert_with(|| {
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Jpeg,
                bytes.clone(),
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
                library.listener.tracks.insert(id.clone(), track);
                library.listener.listens.push(Listen {
                    track_id: id,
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
            .filter_map(|echo| library.listener.tracks.get(&echo.track_id))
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
                library.listener.recording_genres.insert(id, genre);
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
            library.listener.username = username;
            Ok(())
        });
    }

    pub(super) fn clear_listener_photo(&mut self) {
        if self
            .edit(|library| {
                library.listener.avatar.clear();
                Ok(())
            })
            .is_some()
        {
            self.listener_view.avatar = None;
        }
    }

    fn choose_listener_photo(&mut self, cx: &mut Context<Self>) {
        if self.listener_view.choosing_avatar {
            return;
        }
        self.listener_view.choosing_avatar = true;
        let reply = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a profile picture".into()),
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
                        .spawn(async move { normalized_avatar(&path) })
                        .await,
                ),
                Some(Err(error)) => Some(Err(error)),
                None => None,
            };
            let _ = weak.update(cx, move |s, cx| {
                s.listener_view.choosing_avatar = false;
                match photo {
                    Some(Ok(bytes)) => {
                        if s.edit(|library| {
                            library.listener.avatar = bytes;
                            Ok(())
                        })
                        .is_some()
                        {
                            s.listener_view.avatar = None;
                        }
                    }
                    Some(Err(error)) => {
                        s.add_notification(format!("Could not set profile picture: {error:#}"))
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn listener_track_row(
        &mut self,
        index: usize,
        rank: Option<usize>,
        track: &Track,
        right: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cover = self.covers.get(track, window, cx);
        let row = div()
            .px(px(9.))
            .py(px(4.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(8.))
            .when_some(rank, |row, rank| {
                row.child(
                    div()
                        .w(px(18.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(palette().dim))
                        .child(format!("{rank:02}")),
                )
            })
            .child(cover_tile(cover, 30., 6.))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(track.title.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .truncate()
                            .child(track.artist.clone()),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(palette().muted))
                    .flex_shrink_0()
                    .child(right),
            );
        let track = track.clone();
        let kind = if rank.is_some() {
            "profile-top-track"
        } else {
            "profile-history-track"
        };
        row.id((kind, index))
            .cursor_pointer()
            .hover(|el| el.bg(rgb(palette().hover)))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.play(track.clone());
                cx.notify();
            }))
            .into_any_element()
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
        let mode_width = f32::from(window.viewport_size().width) / UI_SCALE - side_width;
        let side_by_side = mode_width >= 750.;
        if self
            .listener_view
            .stats
            .as_ref()
            .is_none_or(|(at, _)| now / 60 != *at / 60)
        {
            let mut stats = Stats::build(
                &self.library.data,
                period,
                now,
                self.listener_view.history_page,
            );
            if stats.history.is_empty() && self.listener_view.history_page > 0 {
                self.listener_view.history_page =
                    stats.count.div_ceil(HISTORY_PAGE).saturating_sub(1);
                stats = Stats::build(
                    &self.library.data,
                    period,
                    now,
                    self.listener_view.history_page,
                );
            }
            self.listener_view.stats = Some((now, Rc::new(stats)));
        }
        let stats = Rc::clone(&self.listener_view.stats.as_ref().unwrap().1);
        let has_avatar = !self.library.data.listener.avatar.is_empty();
        let choosing = self.listener_view.choosing_avatar;
        let avatar = div()
            .id("profile-avatar")
            .group("profile-avatar")
            .size(px(if compact { 60. } else { 74. }))
            .p(px(3.))
            .rounded_full()
            .flex_shrink_0()
            .border_1()
            .border_color(rgba(accent_rgba(0x48)))
            .bg(rgba(accent_rgba(0x13)))
            .cursor_pointer()
            .hover(|el| el.border_color(rgb(palette().accent)))
            .tooltip(move |_, cx| {
                let label = if choosing {
                    "Choosing a picture…"
                } else if has_avatar {
                    "Click to change picture. Right-click for options."
                } else {
                    "Add profile picture"
                };
                cx.new(|_| settings::SidebarTooltip(label.into())).into()
            })
            .on_click(cx.listener(|s, _, _, cx| {
                s.choose_listener_photo(cx);
                cx.notify();
            }))
            .when(has_avatar, |el| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|s, event: &gpui::MouseDownEvent, _, cx| {
                        s.dialog = Some(Dialog::ProfilePhoto(event.position));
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
                    .child(self.profile_avatar(28., palette().accent))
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
                .w(px(235.))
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
                .group("profile-name")
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .cursor_pointer()
                .hover(|el| el.text_color(rgb(palette().accent)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(text_px(if compact { 26. } else { 32. }))
                        .font_weight(FontWeight::BOLD)
                        .child(if username.is_empty() {
                            "Profile".to_owned()
                        } else {
                            username.clone()
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .opacity(0.)
                        .group_hover("profile-name", |el| el.opacity(1.))
                        .child(draw_icon(Icon::Edit, 14., rgb(palette().accent).into())),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Edit profile name".into()))
                        .into()
                })
                .on_click(cx.listener(move |s, _, window, cx| {
                    let mut input = Input::default();
                    input.set(username.clone(), true);
                    s.listener_name = Some(input);
                    window.focus(&s.focus);
                    cx.notify();
                }))
                .into_any_element()
        };
        let identity = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(13.))
            .child(avatar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .min_w_0()
                    .gap(px(2.))
                    .child(name)
                    .when(self.listener_name.is_some(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette().muted))
                                .child("Enter to save · Esc to cancel"),
                        )
                    }),
            );
        let filters = div()
            .flex()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette().border))
            .bg(rgb(palette().panel))
            .children(
                [Period::Week, Period::Month, Period::All]
                    .into_iter()
                    .enumerate()
                    .map(|(index, choice)| {
                        let selected = period == choice;
                        div()
                            .id(("profile-period", index))
                            .px(px(12.))
                            .py(px(6.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_xs()
                            .text_color(rgb(if selected {
                                palette().accent
                            } else {
                                palette().muted
                            }))
                            .when(selected, |el| el.bg(rgba(accent_rgba(0x22))))
                            .hover(|el| el.bg(rgba(accent_rgba(0x30))))
                            .child(choice.label())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.listener_view.period != choice {
                                    s.listener_view.period = choice;
                                    s.listener_view.history_page = 0;
                                    s.listener_view.invalidate();
                                    s.backfill_listener_genres();
                                    cx.notify();
                                }
                            }))
                    }),
            );
        let heading = home::surface()
            .p(px(13.))
            .bg(linear_gradient(
                112.,
                linear_color_stop(
                    rgb(theme::mix_color(palette().card[0], palette().accent, 0.12)),
                    0.,
                ),
                linear_color_stop(rgb(palette().card[0]), 0.70),
            ))
            .border_color(rgba(accent_rgba(0x28)))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(identity.flex_1().min_w(px(212.)))
            .child(filters);
        let metrics = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(metric(Icon::Clock, "Echoes", stats.count))
            .child(metric(Icon::Note, "Unique tracks", stats.unique_tracks))
            .child(metric(Icon::Person, "Unique artists", stats.unique_artists));
        let dashboard = div()
            .px(px(if compact { 14. } else { 22. }))
            .pb_6()
            .pt(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(heading)
            .child(metrics);
        if stats.count == 0 {
            return dashboard.child(section(
                "No echoes in this period",
                format!(
                    "An echo is recorded after {} seconds of playback.",
                    crate::player::MIN_LISTEN_SECONDS
                ),
            ));
        }
        let mut track_rows = div().flex().flex_col().gap(px(2.));
        for (i, (track, count)) in stats.tracks.iter().enumerate() {
            track_rows = track_rows.child(self.listener_track_row(
                i,
                Some(i + 1),
                track,
                count_label(*count),
                window,
                cx,
            ));
        }
        let max = stats.artists.first().map_or(1, |row| row.1);
        let artist_rows = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(
                stats
                    .artists
                    .iter()
                    .enumerate()
                    .map(|(i, (artist, count))| {
                        let name = artist.clone();
                        div()
                            .id(("profile-top-artist", i))
                            .h(px(38.))
                            .px(px(9.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .cursor_pointer()
                            .hover(|el| el.bg(rgb(palette().hover)))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.open_artist(name.clone(), None, None, cx);
                            }))
                            .child(
                                div()
                                    .w(px(18.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(rgb(palette().dim))
                                    .child(format!("{:02}", i + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .child(artist.clone()),
                                    )
                                    .child(
                                        div()
                                            .h(px(3.))
                                            .rounded_full()
                                            .bg(rgb(palette().active))
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(*count as f32 / max as f32))
                                                    .rounded_full()
                                                    .bg(rgba(accent_rgba(0xa8))),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette().muted))
                                    .child(count_label(*count)),
                            )
                    }),
            )
            .when(stats.artists.is_empty(), |rows| {
                rows.child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette().muted))
                        .child("No artists in this period yet."),
                )
            });
        let mut history_rows = div().flex().flex_col().gap(px(2.));
        for (index, (track, at)) in stats.history.iter().enumerate() {
            history_rows = history_rows.child(
                div()
                    .when(index % 2 == 0, |el| {
                        el.rounded(px(8.)).bg(rgb(palette().panel))
                    })
                    .child(self.listener_track_row(
                        index,
                        None,
                        track,
                        elapsed_label(now.saturating_sub(*at)),
                        window,
                        cx,
                    )),
            );
        }
        let mut history = section("Echo history", "Most recent first").child(history_rows);
        let history_pages = stats.count.div_ceil(HISTORY_PAGE);
        if history_pages > 1 {
            let page = self.listener_view.history_page;
            let step = |id, icon, enabled: bool, older| {
                let mut button = icon_btn(
                    id,
                    icon,
                    15.,
                    palette().muted,
                    cx.listener(move |s, _, _, cx| {
                        if enabled {
                            if older {
                                s.listener_view.history_page += 1;
                            } else {
                                s.listener_view.history_page -= 1;
                            }
                            s.listener_view.invalidate();
                            cx.notify();
                        }
                    }),
                );
                if !enabled {
                    button = button.opacity(0.35).cursor_default();
                }
                button.tooltip(move |_, cx| {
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
        let split = |left: Div, right: Div| {
            div()
                .flex()
                .gap(px(10.))
                .when(!side_by_side, |el| el.flex_col())
                .child(left.flex_1())
                .child(right.flex_1())
        };
        let three_up = mode_width >= 1100.;
        dashboard
            .child(split(activity_graph(&stats, period), genre_graph(&stats)))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .when(three_up, |el| el.items_start())
                    .when(!three_up, |el| el.flex_col())
                    .child(
                        split(
                            section("Top tracks", "Echoes per song").child(track_rows),
                            section("Top artists", "Includes credited collaborators")
                                .child(artist_rows),
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(history.when(three_up, |el| el.w(relative(0.35)))),
            )
    }
}

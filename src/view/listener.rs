use super::*;
use crate::library::{Library, Listen, unix_time};
use std::{collections::HashMap, f32::consts::TAU, io::Read, path::Path, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;

const DAY: u64 = 86_400;
const HISTORY_PAGE: usize = 12;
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
    more: usize,
    stats: Option<(u64, Rc<Stats>)>,
    avatar: Option<Arc<gpui::Image>>,
    choosing_avatar: bool,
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

fn genre<'a>(library: &'a Library, track: &Track, artist: &str) -> Option<&'a str> {
    library
        .taste
        .audience
        .values()
        .filter_map(|source| Some((source.day, source.tags.get(&track.id)?.first()?)))
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)))
        .map(|(_, tag)| tag.as_str())
        .or_else(|| crate::mixes::artist_genres_for(artist, &library.taste).next())
}

impl Stats {
    fn build(library: &Library, period: Period, now: u64, limit: usize) -> Self {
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
        let mut artists: HashMap<String, (String, usize)> = HashMap::new();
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
            let mut credited = Vec::new();
            for name in track.credit_names() {
                let key = crate::mixes::identity(name);
                if !key.is_empty() && !credited.contains(&key) {
                    credited.push(key.clone());
                    artists.entry(key).or_insert_with(|| (name.to_owned(), 0)).1 += 1;
                }
            }
            if stats.history.len() < limit {
                stats.history.push((track.clone(), item.played_at));
            }
        }
        stats.unique_tracks = tracks.len();
        stats.unique_artists = artists.len();
        let mut genres = HashMap::new();
        let mut unknown = 0;
        let top_tracks = ranking(tracks);
        for &(id, count) in &top_tracks {
            let track = &listener.tracks[id];
            let artist = track
                .credit_names()
                .next()
                .map(crate::mixes::identity)
                .unwrap_or_default();
            if let Some(tag) = genre(library, track, &artist) {
                *genres.entry(tag.to_owned()).or_default() += count;
            } else {
                unknown += count;
            }
        }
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
        if unknown > 0 {
            stats.genres.push(("Unclassified".to_owned(), unknown));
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
        .p(px(18.))
        .flex()
        .flex_col()
        .gap(px(14.))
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
                    .h(px(132.))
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
                                    4. + 107. * count as f32 / peak as f32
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
    let total = stats.count;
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
        .map(|(i, (name, count))| {
            let color = if name == "Unclassified" {
                palette().dim
            } else {
                colors[i % colors.len()]
            };
            (name.clone(), *count, color)
        })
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
    section("Genre spread", "Share of echoes by primary genre").child(
        div()
            .flex()
            .flex_1()
            .flex_wrap()
            .items_center()
            .gap(px(18.))
            .child(
                div()
                    .relative()
                    .size(px(144.))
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
            .child(if total == 0 {
                div()
                    .flex_1()
                    .min_w(px(115.))
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child("Genres appear as you listen.")
            } else {
                legend
            }),
    )
}

fn metric(icon: Icon, label: &'static str, value: usize) -> Div {
    home::surface()
        .flex_1()
        .min_w(px(120.))
        .px(px(14.))
        .py(px(12.))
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
            let key = crate::mixes::identity(&artist);
            if !key.is_empty()
                && !self.library.data.taste.genres.contains_key(&key)
                && !self.mix_discovery.genre_requests.contains(&key)
                && self
                    .mix_jobs
                    .try_send(crate::mixes::MixJob::Genre(artist))
                    .is_ok()
            {
                self.mix_discovery.genre_requests.insert(key);
            }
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
        rank: Option<usize>,
        track: &Track,
        right: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cover = self.covers.get(track, window, cx);
        let row = div()
            .px(px(9.))
            .py(px(5.))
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
            .child(cover_tile(cover, 34., 6.))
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
        if let Some(rank) = rank {
            let track = track.clone();
            row.id(("profile-top-track", rank))
                .cursor_pointer()
                .hover(|el| el.bg(rgb(palette().hover)))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.play(track.clone());
                    cx.notify();
                }))
                .into_any_element()
        } else {
            row.into_any_element()
        }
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
        let limit = HISTORY_PAGE + self.listener_view.more;
        let mode_width = f32::from(window.viewport_size().width) / UI_SCALE - side_width;
        let side_by_side = mode_width >= 750.;
        if self
            .listener_view
            .stats
            .as_ref()
            .is_none_or(|(at, _)| now / 60 != *at / 60)
        {
            self.listener_view.stats = Some((
                now,
                Rc::new(Stats::build(&self.library.data, period, now, limit)),
            ));
        }
        let stats = Rc::clone(&self.listener_view.stats.as_ref().unwrap().1);
        let has_avatar = !self.library.data.listener.avatar.is_empty();
        let avatar = div()
            .size(px(if compact { 72. } else { 98. }))
            .p(px(4.))
            .rounded_full()
            .flex_shrink_0()
            .border_1()
            .border_color(rgba(accent_rgba(0x60)))
            .bg(rgba(accent_rgba(0x15)))
            .child(
                div()
                    .size_full()
                    .rounded_full()
                    .overflow_hidden()
                    .bg(rgb(palette().active))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.profile_avatar(34., palette().accent)),
            );
        let username = self.library.data.listener.username.clone();
        let displayed = if username.is_empty() {
            "Profile".to_owned()
        } else {
            username.clone()
        };
        let name = if let Some(input) = &self.listener_name {
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .child(
                    div()
                        .w(px(208.))
                        .max_w_full()
                        .px_2()
                        .py_2()
                        .rounded(px(6.))
                        .bg(rgb(palette().panel))
                        .border_1()
                        .border_color(rgb(palette().accent))
                        .child(input_display(input, true, "Username")),
                )
                .child(pill_btn(
                    "profile-name-save",
                    "Save",
                    true,
                    cx.listener(|s, _, _, cx| {
                        s.save_listener_name();
                        cx.notify();
                    }),
                ))
                .child(pill_btn(
                    "profile-name-cancel",
                    "Cancel",
                    false,
                    cx.listener(|s, _, _, cx| {
                        s.listener_name = None;
                        cx.notify();
                    }),
                ))
        } else {
            div()
                .min_w_0()
                .truncate()
                .text_size(text_px(if compact { 28. } else { 38. }))
                .font_weight(FontWeight::BOLD)
                .child(displayed)
        };
        let named = !username.is_empty();
        let heading = home::surface()
            .p(px(if compact { 16. } else { 25. }))
            .bg(linear_gradient(
                112.,
                linear_color_stop(rgb(palette().home_glow), 0.),
                linear_color_stop(rgb(palette().card[0]), 0.52),
            ))
            .border_color(rgba(accent_rgba(0x34)))
            .flex()
            .items_center()
            .gap(px(if compact { 13. } else { 20. }))
            .child(avatar)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .when(named, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette().muted))
                                .child("Profile"),
                        )
                    })
                    .child(name)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .when(self.listener_name.is_none(), |el| {
                                el.child(pill_btn(
                                    "profile-name-edit",
                                    "Edit name",
                                    false,
                                    cx.listener(move |s, _, window, cx| {
                                        let mut input = Input::default();
                                        input.set(username.clone(), true);
                                        s.listener_name = Some(input);
                                        window.focus(&s.focus);
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(pill_btn(
                                "profile-picture",
                                if self.listener_view.choosing_avatar {
                                    "Choosing…"
                                } else if has_avatar {
                                    "Change picture"
                                } else {
                                    "Add picture"
                                },
                                false,
                                cx.listener(|s, _, _, cx| {
                                    s.choose_listener_photo(cx);
                                    cx.notify();
                                }),
                            ))
                            .when(has_avatar, |el| {
                                el.child(pill_btn(
                                    "profile-picture-remove",
                                    "Remove picture",
                                    false,
                                    cx.listener(|s, _, _, cx| {
                                        if s.edit(|library| {
                                            library.listener.avatar.clear();
                                            Ok(())
                                        })
                                        .is_some()
                                        {
                                            s.listener_view.avatar = None;
                                        }
                                        cx.notify();
                                    }),
                                ))
                            }),
                    ),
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
                                    s.listener_view.more = 0;
                                    s.listener_view.invalidate();
                                    cx.notify();
                                }
                            }))
                    }),
            );
        let mut track_rows = div().flex().flex_col().gap(px(2.));
        for (i, (track, count)) in stats.tracks.iter().enumerate() {
            track_rows = track_rows.child(self.listener_track_row(
                Some(i + 1),
                track,
                count_label(*count),
                window,
                cx,
            ));
        }
        if stats.tracks.is_empty() {
            track_rows = track_rows.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child("No tracks in this period yet."),
            );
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
                        div()
                            .h(px(44.))
                            .px(px(9.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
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
                        None,
                        track,
                        elapsed_label(now.saturating_sub(*at)),
                        window,
                        cx,
                    )),
            );
        }
        let mut history = section(
            "Echo history",
            format!(
                "An echo is logged after {} seconds of playback.",
                crate::player::MIN_LISTEN_SECONDS
            ),
        )
        .child(history_rows);
        if stats.history.is_empty() {
            history = history.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child("No echoes in this period yet."),
            );
        } else if stats.count > stats.history.len() {
            history = history.child(div().child(pill_btn(
                "profile-more-echoes",
                "Show more",
                false,
                cx.listener(|s, _, _, cx| {
                    s.listener_view.more += HISTORY_PAGE;
                    s.listener_view.invalidate();
                    cx.notify();
                }),
            )));
        }
        let metrics = div()
            .flex()
            .flex_wrap()
            .gap(px(12.))
            .child(metric(Icon::Clock, "Echoes", stats.count))
            .child(metric(Icon::Note, "Unique tracks", stats.unique_tracks))
            .child(metric(Icon::Person, "Unique artists", stats.unique_artists));
        let split = |left: Div, right: Div| {
            div()
                .flex()
                .gap(px(12.))
                .when(!side_by_side, |el| el.flex_col())
                .child(left.flex_1())
                .child(right.flex_1())
        };
        div()
            .px(px(if compact { 14. } else { 24. }))
            .pb_6()
            .pt(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(heading)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt(px(4.))
                    .child(
                        div()
                            .text_size(text_px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Listening stats"),
                    )
                    .child(filters),
            )
            .child(metrics)
            .child(split(activity_graph(&stats, period), genre_graph(&stats)))
            .child(split(
                section("Top tracks", "Ranked by echoes").child(track_rows),
                section("Top artists", "Includes credited collaborators").child(artist_rows),
            ))
            .child(history)
    }
}

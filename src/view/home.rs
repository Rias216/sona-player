use super::*;
use std::collections::{BTreeMap, HashSet};

pub(super) const STATION_NAMES: [&str; 3] = ["Night Drive Radio", "Your Radio", "Discovery Radio"];
const CARD_HEIGHT: f32 = 74.;
pub(super) const CARD_GAP: f32 = 16.;
const QUICK_GAP: f32 = 12.;
const QUICK_ART: f32 = 49.;
pub(super) const ART_PADDING: f32 = 9.;

pub(super) fn song_count(count: usize) -> String {
    format!("{count} {}", if count == 1 { "song" } else { "songs" })
}

pub(super) fn labeled_tile(
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
) -> Div {
    tile_labels(title, subtitle, None).flex_1().min_w_0().w_0()
}

pub(super) fn tile_labels(
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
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
                .text_color(rgb(TEXT_MUTED))
                .child(subtitle.into()),
        )
}

pub(super) fn surface() -> Div {
    div()
        .rounded(px(11.))
        .border_1()
        .border_color(rgb(BORDER_PANEL))
        .bg(linear_gradient(
            128.,
            linear_color_stop(rgb(0x171720), 0.),
            linear_color_stop(rgb(0x14141c), 1.),
        ))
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
                .child(draw_icon(icon, height * 0.42, rgb(ACCENT).into())),
        )
}

fn quick_tile(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    cover: Div,
    icon: Icon,
) -> Stateful<Div> {
    surface()
        .id(id)
        .p(px(6.))
        .pr(px(11.))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(BG_ACTIVE)))
        .child(cover.w(px(QUICK_ART)).flex_shrink_0())
        .child(labeled_tile(title, subtitle))
        .child(draw_icon(icon, 17., rgb(TEXT_MUTED).into()))
}

pub(super) fn artwork_tile(
    id: impl Into<ElementId>,
    group: impl Into<SharedString>,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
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
        .hover(|s| s.bg(rgb(BG_HOVER)))
        .child(cover)
        .child(tile_labels(title, subtitle, Some(px(art_size))))
}

pub(super) fn home_play_badge(icon: Icon, group: impl Into<SharedString>, visible: bool) -> Div {
    div()
        .absolute()
        .bottom(px(7.))
        .right(px(7.))
        .size(px(34.))
        .rounded(px(10.))
        .bg(rgb(ACCENT))
        .shadow_md()
        .flex()
        .items_center()
        .justify_center()
        .when(!visible, |el| {
            el.opacity(0.).group_hover(group, |s| s.opacity(1.))
        })
        .child(draw_icon(icon, 18., rgb(0x15111d).into()))
}

impl Desk {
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
            let station = self.stations[index].clone();
            let mut seen_albums = HashSet::new();
            let mut loaded = Vec::new();
            let mut fallback = Vec::new();

            for track in &station {
                let cover = self.covers.get(track, window, cx);
                let album_key = if track.album.is_empty() {
                    track.id.to_lowercase()
                } else {
                    track.album.to_lowercase()
                };
                if let Some(image) = cover {
                    if seen_albums.insert(album_key) {
                        loaded.push(Some(image));
                        if loaded.len() == 4 {
                            break;
                        }
                    } else if fallback.len() < 4 {
                        fallback.push(Some(image));
                    }
                }
            }
            while loaded.len() < 4 && !fallback.is_empty() {
                loaded.push(fallback.remove(0));
            }

            if loaded.len() >= 4 {
                playlist_mosaic(loaded, size, radius)
            } else if let Some(first) = loaded.into_iter().next().flatten() {
                div()
                    .size(px(size))
                    .rounded(px(radius))
                    .overflow_hidden()
                    .flex_shrink_0()
                    .child(
                        img(first)
                            .size_full()
                            .rounded(px(radius))
                            .object_fit(ObjectFit::Cover),
                    )
            } else {
                let (light, dark) = if index == 1 {
                    (0x48576d, 0x222d43)
                } else {
                    (0x633f65, 0x302239)
                };
                emblem(size, Icon::Radio, light, dark).w(px(size))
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
                    .bg(rgba(0x0e0e15cc))
                    .border_1()
                    .border_color(rgba(0xffffff1a))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(draw_icon(Icon::Radio, 14., rgb(ACCENT).into())),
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
                    .text_color(rgb(TEXT_HEADING))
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
                    .hover(|s| s.bg(rgb(BG_HOVER)))
                    .child(more.0)
                    .child(draw_icon(Icon::Forward, 16., rgb(TEXT_MUTED).into()))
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
        let (label, icon) = if self.state.playing {
            ("Pause", Icon::Pause)
        } else if self.state.track.is_some() || !self.library.data.recent.is_empty() {
            ("Resume", Icon::Play)
        } else {
            ("Play", Icon::Play)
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
                        div()
                            .id("home-resume")
                            .h(px(37.))
                            .min_w(px(87.))
                            .px(px(12.))
                            .rounded(px(8.))
                            .bg(rgb(ACCENT))
                            .hover(|s| s.bg(rgb(ACCENT_HOVER)))
                            .text_color(rgb(0x15111d))
                            .text_size(text_px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.))
                            .cursor_pointer()
                            .child(draw_icon(icon, 17., rgb(0x15111d).into()))
                            .child(label)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.resume_home();
                                cx.notify();
                            })),
                    )
                    .child(icon_btn(
                        "home-shuffle",
                        Icon::Shuffle,
                        23.,
                        if self.shuffle { ACCENT } else { TEXT },
                        cx.listener(|s, _, _, cx| {
                            s.toggle_shuffle();
                            cx.notify();
                        }),
                    )),
            )
    }

    fn home_tracks(&self, pages: &[Page], limit: usize) -> Vec<(Page, usize, Track)> {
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
            .filter(|(_, _, track)| seen.insert(track.id.as_str()))
            .take(limit)
            .map(|(page, index, track)| (page, index, track.clone()))
            .collect()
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
        quick_tile(id, title, subtitle, cover, Icon::Forward)
            .on_click(cx.listener(move |s, _, _, cx| {
                s.navigate(page);
                cx.notify();
            }))
            .into_any_element()
    }

    fn quick_access(&mut self, columns: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let liked_subtitle = if self.library.data.liked.is_empty() {
            "Save your favorites".into()
        } else {
            song_count(self.library.data.liked.len())
        };
        let mut cards = vec![self.home_shortcut(
            "shortcut-liked",
            "Liked Songs",
            liked_subtitle,
            liked_badge(QUICK_ART, 7.),
            Page::Liked,
            cx,
        )];

        let playlists = &self.library.data.playlists;
        for playlist in playlists
            .iter()
            .filter(|p| p.favorite)
            .chain(playlists.iter().filter(|p| !p.favorite))
            .take(3)
        {
            let covers = playlist
                .tracks
                .iter()
                .take(4)
                .map(|track| self.covers.get(track, window, cx))
                .collect();
            cards.push(self.home_shortcut(
                ("shortcut-playlist", playlist.id),
                playlist.name.clone(),
                song_count(playlist.tracks.len()),
                playlist_mosaic(covers, QUICK_ART, 7.),
                Page::Playlist(playlist.id),
                cx,
            ));
        }

        cards.push(self.home_shortcut(
            "shortcut-night-drive",
            "Night Drive",
            song_count(self.featured.len()),
            artwork_image(art::NIGHT_DRIVE.clone(), QUICK_ART, 7.),
            Page::Featured,
            cx,
        ));

        if !self.offline_tracks.is_empty() {
            cards.push(self.home_shortcut(
                "shortcut-downloads",
                "Downloads",
                song_count(self.offline_tracks.len()),
                emblem(QUICK_ART, Icon::Download, 0x30485e, 0x263148),
                Page::Downloads,
                cx,
            ));
        }

        let limit: usize = if columns == 2 { 6 } else { 8 };
        let sources = [Page::Recent, Page::Liked, Page::Home, Page::Featured];
        for (page, index, track) in self.home_tracks(&sources, limit.saturating_sub(cards.len())) {
            cards.push(self.home_track(page, index, track, None, window, cx));
        }
        shelf(cards, columns, QUICK_GAP)
    }

    fn shortcut(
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
            .hover(|s| s.bg(rgb(BG_HOVER)))
            .child(
                div()
                    .w(px(if compact { 28. } else { 38. }))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(draw_icon(icon, 27., rgb(ACCENT).into())),
            )
            .child(labeled_tile(title, subtitle))
            .child(draw_icon(Icon::Forward, 16., rgb(TEXT_MUTED).into()))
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
        let current = self
            .state
            .track
            .as_ref()
            .is_some_and(|active| active.id == track.id);
        let icon = if current && self.state.playing {
            Icon::Pause
        } else {
            Icon::Play
        };
        let height = art_size.unwrap_or(QUICK_ART);
        let cover = match self.covers.get(&track, window, cx) {
            Some(image) => artwork_image(image, height, 7.),
            None => emblem(height, Icon::Note, 0x393045, 0x201b2a),
        };
        let menu_track = track.clone();
        let menu_id = track.id.clone();
        let group: SharedString = format!("home-track-{}", track.id).into();
        let card = if art_size.is_some() {
            artwork_tile(
                (ElementId::from("home-track"), track.id),
                group.clone(),
                track.title,
                track.artist,
                cover
                    .relative()
                    .child(home_play_badge(icon, group, current)),
                height,
            )
        } else {
            quick_tile(
                (ElementId::from("quick-track"), track.id),
                track.title,
                track.artist,
                cover,
                icon,
            )
        };
        card.when(current, |el| el.border_color(rgb(0x6d5e99)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, _, _, cx| {
                    s.dialog = Some(Dialog::Track(menu_track.clone(), index));
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |s, _, _, cx| {
                if s.state
                    .track
                    .as_ref()
                    .is_some_and(|active| active.id == menu_id)
                {
                    s.toggle();
                } else {
                    s.play_from(page, index);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn home_collections(
        &mut self,
        columns: usize,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut cards = Vec::with_capacity(6);
        for slot in 0..6 {
            let index = slot % 3;
            let (page, title, subtitle, art) = if slot < 3 {
                let mut artists = HashSet::new();
                let subtitle = self.mixes[index]
                    .iter()
                    .map(|track| track.artist.as_str())
                    .filter(|artist| !artist.is_empty() && artists.insert(artist.to_lowercase()))
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" · ");
                let subtitle = if subtitle.is_empty() {
                    "Based on your listening".into()
                } else {
                    subtitle
                };
                (
                    Page::Mix(index),
                    format!("Daily Mix {}", index + 1),
                    subtitle,
                    artwork_image(art::MIX_ART[index].clone(), size, 7.),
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
            let playing = self.context == page && self.state.playing;
            let icon = if playing { Icon::Pause } else { Icon::Play };
            let group: SharedString = format!("home-collection-{slot}").into();
            let play = home_play_badge(icon, group.clone(), active)
                .id(("home-collection-play", slot))
                .hover(|s| s.bg(rgb(ACCENT_HOVER)))
                .on_click(cx.listener(move |s, _, _, cx| {
                    cx.stop_propagation();
                    s.play_collection(page);
                    cx.notify();
                }));
            cards.push(
                artwork_tile(
                    ("home-collection", slot),
                    group,
                    title,
                    subtitle,
                    art.relative().child(play),
                    size,
                )
                .when(active, |el| el.border_color(rgb(0x6d5e99)))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.navigate(page);
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        shelf(cards, columns, CARD_GAP)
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
        tracks: Vec<(Page, usize, Track)>,
        columns: usize,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        shelf(
            tracks.into_iter().map(|(page, index, track)| {
                self.home_track(page, index, track, Some(size), window, cx)
            }),
            columns,
            CARD_GAP,
        )
    }

    fn mix_cards(
        &mut self,
        compact: bool,
        stations: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut cards = Vec::with_capacity(3);
        for index in 0..3 {
            let (page, title, subtitle, art) = if stations {
                let subtitles = [
                    "Synthwave and electronic",
                    "Music from your listening",
                    "Explore something different",
                ];
                (
                    Page::Station(index),
                    STATION_NAMES[index].into(),
                    subtitles[index],
                    self.station_cover(index, 58., 7., window, cx),
                )
            } else {
                (
                    Page::Mix(index),
                    format!("Daily Mix {}", index + 1),
                    "Based on your listening",
                    div()
                        .w(px(76.))
                        .h(px(58.))
                        .flex_shrink_0()
                        .rounded(px(7.))
                        .overflow_hidden()
                        .child(
                            img(art::MIX_ART[index].clone())
                                .size_full()
                                .rounded(px(7.))
                                .object_fit(ObjectFit::Cover),
                        ),
                )
            };
            let playing = self.context == page && self.state.playing;
            cards.push(
                surface()
                    .id(("daily-mix", index))
                    .relative()
                    .h(px(CARD_HEIGHT))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(BG_HOVER)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.navigate(page);
                        cx.notify();
                    }))
                    .child(art)
                    .child(labeled_tile(title, subtitle))
                    .child(
                        div()
                            .id(("play-daily-mix", index))
                            .size(px(35.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgb(0x343440))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(rgb(0x4a455e)))
                            .child(draw_icon(
                                if playing { Icon::Pause } else { Icon::Play },
                                17.,
                                rgb(TEXT).into(),
                            ))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                cx.stop_propagation();
                                s.play_collection(page);
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        shelf(cards, if compact { 1 } else { 3 }, CARD_GAP)
    }

    fn home_listening_shelves(
        &mut self,
        columns: usize,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut shelves = div().flex().flex_col().gap(px(22.));
        let recent = self.home_tracks(&[Page::Recent], columns);
        let displayed: Vec<Track> = if recent.is_empty() {
            let starters = self.home_tracks(&[Page::Home, Page::Featured], columns);
            let tracks: Vec<_> = starters.iter().map(|(_, _, t)| t.clone()).collect();
            if !starters.is_empty() {
                let cards = self.home_track_shelf(starters, columns, size, window, cx);
                shelves = shelves.child(self.home_section(
                    "Start Listening",
                    "explore-all",
                    ("Browse music", Page::Browse),
                    cards,
                    cx,
                ));
            }
            tracks
        } else {
            let tracks: Vec<_> = recent.iter().map(|(_, _, t)| t.clone()).collect();
            let cards = self.home_track_shelf(recent, columns, size, window, cx);
            shelves = shelves.child(self.home_section(
                "Keep Listening",
                "recent-all",
                ("Listening history", Page::Recent),
                cards,
                cx,
            ));
            tracks
        };

        let featured: Vec<_> = self
            .home_tracks(&[Page::Featured], usize::MAX)
            .into_iter()
            .filter(|(_, _, track)| !displayed.iter().any(|shown| shown.id == track.id))
            .take(columns)
            .collect();
        if featured.is_empty() {
            shelves
        } else {
            let cards = self.home_track_shelf(featured, columns, size, window, cx);
            shelves.child(self.home_section(
                "From Night Drive",
                "featured-all",
                ("View playlist", Page::Featured),
                cards,
                cx,
            ))
        }
    }

    pub(super) fn render_home(
        &mut self,
        narrow: bool,
        side_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let inset = if narrow { 15. } else { 24. };
        let width = f32::from(window.viewport_size().width) / UI_SCALE - side_width - inset * 2.;
        let quick_columns = if width >= 880. { 4 } else { 2 };
        let collection_columns = if width >= 1560. {
            8
        } else if width >= 1040. {
            6
        } else {
            3
        };
        let track_columns = ((width / 205.) as usize).clamp(3, 8);
        let card_size = |columns: usize| {
            ((width + CARD_GAP) / columns as f32 - CARD_GAP - ART_PADDING * 2. - 2.)
                .max(96.)
                .round()
        };
        let quick_access = self.quick_access(quick_columns, window, cx);
        let collections = self.home_collections(
            collection_columns,
            card_size(collection_columns),
            window,
            cx,
        );
        let listening =
            self.home_listening_shelves(track_columns, card_size(track_columns), window, cx);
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
                    .px(px(inset))
                    .pt(px(14.))
                    .pb(px(17.))
                    .bg(linear_gradient(
                        165.,
                        linear_color_stop(rgb(0x262038), 0.),
                        linear_color_stop(rgb(BG_PANEL), 1.),
                    ))
                    .child(
                        img(art::HOME_WAVE.clone())
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Fill)
                            .opacity(0.46),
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

    pub(super) fn render_library_index(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut body = div().px_6().pb_6().flex().flex_col().gap_5().child(
            div()
                .text_size(px(32.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT_HEADING))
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
                        let covers = playlist
                            .tracks
                            .iter()
                            .take(4)
                            .map(|t| self.covers.get(t, window, cx))
                            .collect();
                        cards.push(
                            surface()
                                .child(self.sidebar_playlist(
                                    ("playlist-index", playlist.id),
                                    playlist.name.clone(),
                                    song_count(playlist.tracks.len()),
                                    playlist_mosaic(covers, 44., 6.),
                                    Page::Playlist(playlist.id),
                                    cx,
                                ))
                                .into_any_element(),
                        );
                    }
                    body = body.child(div().flex().child(pill_btn(
                        "index-create-playlist",
                        "New playlist",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.name_dialog(None, None);
                            cx.notify();
                        }),
                    )));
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
                struct ArtistEntry {
                    name: String,
                    browse_id: Option<String>,
                    avatar_url: String,
                    cover_track: Option<Track>,
                    followed: bool,
                }
                let mut entries: BTreeMap<String, ArtistEntry> = BTreeMap::new();
                for followed in &self.library.data.followed_artists {
                    let key = followed.name.trim().to_ascii_lowercase();
                    if !key.is_empty() {
                        entries.insert(
                            key,
                            ArtistEntry {
                                name: followed.name.clone(),
                                browse_id: (!followed.browse_id.is_empty())
                                    .then(|| followed.browse_id.clone()),
                                avatar_url: followed.thumbnail.clone(),
                                cover_track: None,
                                followed: true,
                            },
                        );
                    }
                }
                for track in self
                    .library
                    .data
                    .liked
                    .iter()
                    .chain(
                        self.library
                            .data
                            .playlists
                            .iter()
                            .flat_map(|playlist| &playlist.tracks),
                    )
                    .chain(&self.library.data.recent)
                {
                    let name = track.artist.trim();
                    if name.is_empty() {
                        continue;
                    }
                    let key = name.to_ascii_lowercase();
                    let entry = entries.entry(key).or_insert_with(|| ArtistEntry {
                        name: name.to_owned(),
                        browse_id: (!track.artist_id.is_empty()).then(|| track.artist_id.clone()),
                        avatar_url: String::new(),
                        cover_track: Some(track.clone()),
                        followed: false,
                    });
                    if entry.browse_id.is_none() && !track.artist_id.is_empty() {
                        entry.browse_id = Some(track.artist_id.clone());
                    }
                    if entry.cover_track.is_none() {
                        entry.cover_track = Some(track.clone());
                    }
                }

                if entries.is_empty() {
                    body =
                        body.child(surface().p_6().text_color(rgb(TEXT_MUTED)).child(
                            "Follow artists, like songs, or play music to find artists here.",
                        ));
                } else {
                    let cards: Vec<_> = entries
                        .into_values()
                        .enumerate()
                        .map(|(index, item)| {
                            let img_src = self
                                .covers
                                .get_url(&item.avatar_url, window, cx)
                                .or_else(|| {
                                    item.cover_track
                                        .as_ref()
                                        .and_then(|t| self.covers.get(t, window, cx))
                                });
                            let avatar = div()
                                .size(px(52.))
                                .rounded_full()
                                .bg(rgb(BG_ACTIVE))
                                .overflow_hidden()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .map(|el| match img_src {
                                    Some(c) => el.child(
                                        img(c)
                                            .size_full()
                                            .rounded_full()
                                            .object_fit(ObjectFit::Cover),
                                    ),
                                    None => {
                                        el.child(draw_icon(Icon::Person, 22., rgb(TEXT_DIM).into()))
                                    }
                                });
                            let subtitle = if item.followed {
                                "Following · Artist"
                            } else {
                                "Artist"
                            };
                            let open_name = item.name.clone();
                            let open_id = item.browse_id.clone();
                            let open_avatar =
                                (!item.avatar_url.is_empty()).then(|| item.avatar_url);
                            let hover_name = open_name.clone();
                            let hover_id = open_id.clone();
                            let hover_avatar = open_avatar.clone();
                            surface()
                                .id(("library-artist", index))
                                .h(px(74.))
                                .px_3()
                                .flex()
                                .items_center()
                                .gap_4()
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(BG_HOVER)))
                                .child(avatar)
                                .child(labeled_tile(item.name, subtitle))
                                .child(draw_icon(Icon::Forward, 14., rgb(TEXT_MUTED).into()))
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
                        })
                        .collect();
                    body = body.child(shelf(cards, if compact { 1 } else { 3 }, 16.));
                }
            }
            Page::Albums => {
                let mut groups: BTreeMap<&str, &Track> = BTreeMap::new();
                for track in self.library.data.liked.iter().chain(
                    self.library
                        .data
                        .playlists
                        .iter()
                        .flat_map(|playlist| &playlist.tracks),
                ) {
                    let label = &track.album;
                    if !label.is_empty() {
                        groups.entry(label).or_insert(track);
                    }
                }
                if groups.is_empty() {
                    body = body.child(
                        surface()
                            .p_6()
                            .text_color(rgb(TEXT_MUTED))
                            .child("Like songs or add them to a playlist to find them here."),
                    );
                } else {
                    let cards = groups
                        .into_iter()
                        .enumerate()
                        .map(|(index, (name, track))| {
                            let query = format!("{} {name}", track.artist);
                            let subtitle = track.artist.clone();
                            surface()
                                .id(("library-group", index))
                                .h(px(74.))
                                .px_3()
                                .flex()
                                .items_center()
                                .gap_4()
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(BG_HOVER)))
                                .child(cover_tile(self.covers.get(track, window, cx), 52., 7.))
                                .child(labeled_tile(name.to_owned(), subtitle))
                                .child(draw_icon(Icon::Forward, 14., rgb(TEXT_MUTED).into()))
                                .on_click(cx.listener(move |s, _, window, cx| {
                                    s.search_for(query.clone(), window, cx);
                                    cx.notify();
                                }))
                                .into_any_element()
                        });
                    body = body.child(shelf(cards, if compact { 1 } else { 3 }, 16.));
                }
            }
            _ => unreachable!(),
        }
        body.into_any_element()
    }

    pub(super) fn render_download_status(&self) -> Div {
        div()
            .mx_6()
            .flex()
            .flex_col()
            .gap_2()
            .when(!self.pending_downloads.is_empty(), |el| el.mb_4())
            .children(self.pending_downloads.iter().map(|track| {
                surface()
                    .p_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(draw_icon(Icon::Download, 16., rgb(ACCENT).into()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(format!("Downloading {}...", track.title)),
                    )
            }))
    }
}

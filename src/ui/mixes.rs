use super::home::{CARD_GAP, CARD_HEIGHT, cover_artwork, emblem, shelf, surface};
use super::*;

pub(super) const STATION_NAMES: [&str; 3] = ["Night Drive Radio", "Your Radio", "Discovery Radio"];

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
        mix_mosaic(
            tracks,
            Some(index),
            size,
            radius,
            &mut self.covers,
            window,
            cx,
        )
    }

    pub(super) fn transition_cover(
        &mut self,
        size: f32,
        radius: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        mix_mosaic(
            &self.transition_mix,
            None,
            size,
            radius,
            &mut self.covers,
            window,
            cx,
        )
    }
}

fn mix_mosaic(
    tracks: &[Track],
    daily_index: Option<usize>,
    size: f32,
    radius: f32,
    cover_cache: &mut artwork::Covers,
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
                    img(artwork::NIGHT_DRIVE.clone())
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
                        let album_key = if track.album.is_empty() {
                            &track.id
                        } else {
                            &track.album
                        };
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

    pub(super) fn mix_cards(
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
                            .child(playback_glyph(playing, 17., rgb(palette().text).into()))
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
        let columns = if compact {
            1
        } else if stations {
            3
        } else {
            2
        };
        shelf(cards, columns, CARD_GAP)
    }
}

use super::home::{
    ART_PADDING, CARD_GAP, artwork_image, artwork_tile, home_play_badge, shelf, song_count,
    surface, tile_labels,
};
use super::*;
use crate::catalog::{ArtistRelease, RelatedArtist, TrackData};

impl Desk {
    fn artist_hero_action_bar(
        &self,
        page: Page,
        name: String,
        browse_id: String,
        avatar_url: String,
        count: usize,
        is_playing: bool,
        is_loaded: bool,
        following: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let play_circle = div()
            .id("artist-play")
            .size(even_px(50.))
            .rounded_full()
            .bg(rgb(if count > 0 { palette().accent } else { 0x2e2e2e }))
            .flex()
            .items_center()
            .justify_center()
            .when(count > 0, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().accent_hover)))
                    .when(!is_loaded, |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, _, _| s.warm_for_click(0)),
                        )
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if is_loaded {
                            s.toggle();
                        } else {
                            s.play_index(0);
                        }
                        cx.notify();
                    }))
            })
            .child(draw_icon(
                if is_playing { Icon::Pause } else { Icon::Play },
                21.,
                rgb(palette().on_accent).into(),
            ));

        let shuffle_btn = div()
            .id("artist-shuffle")
            .h(px(36.))
            .px(px(15.))
            .rounded_full()
            .border_1()
            .border_color(rgb(if self.shuffle.is_active() && is_loaded {
                palette().accent
            } else {
                palette().border
            }))
            .bg(rgb(palette().pill))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(text_px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(if self.shuffle.is_active() && is_loaded {
                palette().accent
            } else {
                palette().text
            }))
            .when(count > 0, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().active)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.shuffle_play(page);
                        cx.notify();
                    }))
            })
            .child(draw_icon(
                Icon::Shuffle,
                16.,
                rgb(if self.shuffle.is_active() && is_loaded {
                    palette().accent
                } else {
                    palette().text
                })
                .into(),
            ))
            .child("Shuffle");

        let follow_btn = div()
            .id("artist-follow")
            .h(px(36.))
            .px(px(16.))
            .rounded_full()
            .border_1()
            .border_color(rgb(if following { palette().accent } else { palette().outline }))
            .bg(rgb(if following { palette().active } else { palette().pill }))
            .flex()
            .items_center()
            .justify_center()
            .text_size(text_px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(if following { palette().accent } else { palette().text }))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette().hover)))
            .child(if following { "Following" } else { "Follow" })
            .on_click(cx.listener(move |s, _, _, cx| {
                s.toggle_follow_artist(name.clone(), browse_id.clone(), avatar_url.clone());
                cx.notify();
            }));

        div()
            .px_6()
            .pt_4()
            .pb_2()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(play_circle)
            .child(shuffle_btn)
            .child(follow_btn)
    }

    fn render_artist_release_card(
        &mut self,
        slot: usize,
        release: ArtistRelease,
        artist_name: String,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cover = match self.covers.get_url(&release.thumbnail, window, cx) {
            Some(image) => artwork_image(image, size, 7.),
            None => super::home::emblem(size, Icon::Note, palette().outline, palette().elevated),
        };
        let group: SharedString = format!("artist-rel-{slot}").into();
        let album_page = Page::Album(crate::key_hash(&release.browse_id));
        let active = self.context == album_page && self.state.track.is_some();
        let badge = home_play_badge(Icon::Play, group.clone(), active);
        let subtitle = if release.subtitle.is_empty() {
            "Release".into()
        } else {
            release.subtitle.clone()
        };
        let hover_release = release.clone();
        let hover_artist = artist_name.clone();
        artwork_tile(
            ("artist-release", slot),
            group,
            release.title.clone(),
            subtitle,
            cover.relative().child(badge),
            size,
        )
        .on_hover(cx.listener(move |s, hovered: &bool, _, _| {
            if *hovered {
                s.preload_album(hover_release.clone(), hover_artist.clone());
            }
        }))
        .on_click(cx.listener(move |s, _, _, cx| {
            s.open_album(release.clone(), artist_name.clone(), cx);
        }))
        .into_any_element()
    }

    fn render_related_artist_card(
        &mut self,
        slot: usize,
        artist: RelatedArtist,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cover = self.covers.get_url(&artist.thumbnail, window, cx);
        let avatar = div()
            .size(px(size))
            .rounded_full()
            .bg(rgb(palette().active))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .map(|el| match cover {
                Some(image) => el.child(
                    img(image)
                        .size_full()
                        .rounded_full()
                        .object_fit(ObjectFit::Cover),
                ),
                None => el.child(draw_icon(Icon::Person, size * 0.42, rgb(palette().muted).into())),
            });
        let subtitle = if artist.subtitle.is_empty() {
            "Artist".into()
        } else {
            artist.subtitle.clone()
        };
        let hover_artist = artist.clone();
        surface()
            .id(("related-artist", slot))
            .p(px(ART_PADDING))
            .flex()
            .flex_col()
            .gap(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette().hover)))
            .child(avatar)
            .child(tile_labels(artist.name.clone(), subtitle, Some(px(size))))
            .on_hover(cx.listener(move |s, hovered: &bool, _, _| {
                if *hovered {
                    s.preload_artist(
                        hover_artist.name.clone(),
                        Some(hover_artist.browse_id.clone()),
                        Some(hover_artist.thumbnail.clone()),
                    );
                }
            }))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.open_artist(
                    artist.name.clone(),
                    Some(artist.browse_id.clone()),
                    Some(artist.thumbnail.clone()),
                    cx,
                );
            }))
            .into_any_element()
    }

    pub(super) fn render_artist(
        &mut self,
        key: u64,
        compact: bool,
        side_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        profile_scope!("render_artist");
        let width = f32::from(window.viewport_size().width) / UI_SCALE - side_width - 48.;
        let columns = ((width / 205.) as usize).clamp(3, 8);
        let card_size = ((width + CARD_GAP) / columns as f32 - CARD_GAP - ART_PADDING * 2. - 2.)
            .max(96.)
            .round();

        let (
            name,
            browse_id,
            banner_url,
            avatar_url,
            listeners,
            loading,
            error,
            track_count,
            show_all_popular,
            popular_tracks,
            discog_info,
            discography_changed,
            related,
            bio,
            bio_stats,
        ) = {
            let Some(state) = self.artists.get(&key) else {
                return div()
                    .px_6()
                    .py_8()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child("Select an artist to view their profile.")
                    .into_any_element();
            };

            let profile = state.profile.as_ref();
            let name = profile
                .map(|p| &p.name)
                .filter(|n| !n.is_empty())
                .unwrap_or(&state.name)
                .clone();
            let browse_id = profile
                .map(|p| p.browse_id.clone())
                .or_else(|| state.browse_id.clone())
                .unwrap_or_default();
            let banner_url = profile.map(|p| p.banner.clone()).unwrap_or_default();
            let avatar_url = profile
                .map(|p| &p.avatar)
                .filter(|u| !u.is_empty())
                .unwrap_or(&state.fallback_avatar)
                .clone();
            let listeners = profile
                .map(|p| p.listeners.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let max_shown = if state.show_all_popular {
                state.tracks.len().min(25)
            } else {
                5
            };
            let popular_tracks: Vec<Track> = state.tracks.iter().take(max_shown).cloned().collect();
            let discog_info = profile.and_then(|p| {
                let has_albums = !p.albums.is_empty();
                let has_singles = !p.singles.is_empty();
                (has_albums || has_singles).then(|| {
                    let tab = if state.discography_tab == 1 && has_singles {
                        1
                    } else if has_albums {
                        0
                    } else {
                        1
                    };
                    let releases: Vec<_> = if tab == 0 { &p.albums } else { &p.singles }
                        .iter()
                        .take(columns * 2)
                        .cloned()
                        .collect();
                    (has_albums, has_singles, tab, releases)
                })
            });
            let related: Vec<_> = profile
                .map(|p| p.related.iter().take(columns).cloned().collect())
                .unwrap_or_default();
            let bio = profile.map(|p| p.bio.clone()).unwrap_or_default();
            let bio_stats = profile.map(|p| p.bio_stats.clone()).unwrap_or_default();
            (
                name,
                browse_id,
                banner_url,
                avatar_url,
                listeners,
                state.loading,
                profile.is_none().then(|| state.error.clone()).flatten(),
                state.tracks.len(),
                state.show_all_popular,
                popular_tracks,
                discog_info,
                state.discography_changed,
                related,
                bio,
                bio_stats,
            )
        };
        let cover_hint = if avatar_url.is_empty() {
            banner_url.clone()
        } else {
            avatar_url.clone()
        };
        let banner_img = self.covers.get_url(&banner_url, window, cx);
        let avatar_img = self.covers.get_url(&avatar_url, window, cx);

        let mut meta_parts = Vec::new();
        if let Some(listeners) = listeners {
            meta_parts.push(listeners);
        }
        if track_count > 0 {
            meta_parts.push(format!("{track_count} popular songs"));
        }
        if loading {
            meta_parts.push("Loading profile…".to_owned());
        }
        let subtitle = if meta_parts.is_empty() {
            "Artist".to_owned()
        } else {
            meta_parts.join(" · ")
        };

        let hero = div()
            .relative()
            .mx_6()
            .h(px(if compact { 188. } else { 232. }))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(palette().border))
            .overflow_hidden()
            .bg(linear_gradient(
                145.,
                linear_color_stop(rgb(palette().home_glow), 0.),
                linear_color_stop(rgb(palette().shell), 1.),
            ))
            .when_some(banner_img.clone(), |el, image| {
                el.child(
                    img(image)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
            })
            .child(div().absolute().inset_0().bg(linear_gradient(
                180.,
                linear_color_stop(rgba((palette().panel << 8) | 0x38), 0.),
                linear_color_stop(rgba((palette().panel << 8) | 0xeb), 1.),
            )))
            .child(
                div()
                    .relative()
                    .size_full()
                    .px_6()
                    .pb_5()
                    .flex()
                    .items_end()
                    .gap_5()
                    .when(banner_img.is_none(), |el| {
                        el.child(
                            div()
                                .size(px(if compact { 92. } else { 116. }))
                                .rounded_full()
                                .bg(rgb(palette().active))
                                .border_1()
                                .border_color(rgba(0xffffff22))
                                .overflow_hidden()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .map(|box_el| match avatar_img {
                                    Some(image) => box_el.child(
                                        img(image)
                                            .size_full()
                                            .rounded_full()
                                            .object_fit(ObjectFit::Cover),
                                    ),
                                    None => box_el.child(draw_icon(
                                        Icon::Person,
                                        44.,
                                        rgb(palette().accent).into(),
                                    )),
                                }),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().size(px(7.)).rounded_full().bg(rgb(palette().accent)))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(palette().accent))
                                            .child("ARTIST"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(text_px(if compact { 28. } else { 42. }))
                                    .line_height(text_px(if compact { 34. } else { 48. }))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(palette().text))
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette().muted))
                                    .truncate()
                                    .child(subtitle),
                            ),
                    ),
            );

        let page = Page::Artist(key);
        let is_playing = self.state.playing && self.context == page;
        let is_loaded = self.state.track.is_some() && self.context == page;
        let following = self.is_following_artist(&name, &browse_id);
        let actions = self.artist_hero_action_bar(
            page,
            name.clone(),
            browse_id,
            cover_hint,
            track_count,
            is_playing,
            is_loaded,
            following,
            cx,
        );

        let mut body = div().flex().flex_col().pb_6().child(hero).child(actions);

        if let Some(error) = error {
            body = body.child(
                surface()
                    .mx_6()
                    .mt_2()
                    .px_4()
                    .py_3()
                    .text_xs()
                    .text_color(rgb(palette().muted))
                    .child(format!(
                        "Could not load full YouTube Music profile ({error}). Showing available tracks."
                    )),
            );
        }

        // Popular songs
        body = body.child(
            div()
                .px_6()
                .pt_3()
                .pb_2()
                .text_size(text_px(21.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().heading))
                .child("Popular"),
        );

        if popular_tracks.is_empty() {
            body = body.child(
                surface()
                    .mx_6()
                    .p_5()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child(if loading {
                        "Loading popular songs…"
                    } else {
                        "No songs found for this artist."
                    }),
            );
        } else {
            for (i, track) in popular_tracks.into_iter().enumerate() {
                body = body.child(self.render_track_row(i, track, compact, window, cx));
            }
            if track_count > 5 {
                let expanded = show_all_popular;
                body = body.child(
                    div().px_6().pt_2().flex().child(
                        div()
                            .id("artist-popular-toggle")
                            .px_3()
                            .py_1()
                            .rounded(px(6.))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette().muted))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(palette().hover)).text_color(rgb(palette().text)))
                            .child(if expanded { "Show less" } else { "See more" })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(entry) = s.artists.get_mut(&key) {
                                    entry.show_all_popular = !entry.show_all_popular;
                                    cx.notify();
                                }
                            })),
                    ),
                );
            }
        }

        if let Some((has_albums, has_singles, tab, releases)) = discog_info {
                let mut tabs = div().flex().items_center().gap_2();
                if has_albums {
                    tabs = tabs.child(pill_btn(
                        "discog-albums",
                        "Albums",
                        tab == 0,
                        cx.listener(move |s, _, _, cx| {
                            if let Some(entry) = s.artists.get_mut(&key)
                                && entry.discography_tab != 0
                            {
                                entry.discography_tab = 0;
                                entry.discography_changed = Some((std::time::Instant::now(), -1));
                                cx.notify();
                            }
                        }),
                    ));
                }
                if has_singles {
                    tabs = tabs.child(pill_btn(
                        "discog-singles",
                        "Singles & EPs",
                        tab == 1,
                        cx.listener(move |s, _, _, cx| {
                            if let Some(entry) = s.artists.get_mut(&key)
                                && entry.discography_tab != 1
                            {
                                entry.discography_tab = 1;
                                entry.discography_changed = Some((std::time::Instant::now(), 1));
                                cx.notify();
                            }
                        }),
                    ));
                }
                let cards: Vec<_> = releases
                    .into_iter()
                    .enumerate()
                    .map(|(slot, release)| {
                        self.render_artist_release_card(
                            slot,
                            release,
                            name.clone(),
                            card_size,
                            window,
                            cx,
                        )
                    })
                    .collect();

                let mut discog_shelf = div().relative().child(shelf(cards, columns, CARD_GAP));
                if let Some((started, dir)) = discography_changed {
                    let elapsed = started.elapsed().as_secs_f32();
                    const TAB_ANIM_SECS: f32 = 0.20;
                    if elapsed < TAB_ANIM_SECS && !self.library.data.lyrics.reduce_motion {
                        window.request_animation_frame();
                        self.raf_requested = true;
                        let t = (elapsed / TAB_ANIM_SECS).clamp(0., 1.);
                        let ease = 1. - (1. - t).powi(3);
                        discog_shelf = discog_shelf
                            .opacity(0.25 + 0.75 * ease)
                            .left(px((1. - ease) * (dir as f32) * 14.));
                    } else if let Some(entry) = self.artists.get_mut(&key) {
                        entry.discography_changed = None;
                    }
                }

                body = body.child(
                    div()
                        .px_6()
                        .pt_6()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(text_px(21.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette().heading))
                                        .child("Discography"),
                                )
                                .child(tabs),
                        )
                        .child(discog_shelf),
                );
        }

        if !related.is_empty() {
                let cards: Vec<_> = related
                    .into_iter()
                    .enumerate()
                    .map(|(slot, rel)| {
                        self.render_related_artist_card(slot, rel, card_size, window, cx)
                    })
                    .collect();
                body = body.child(
                    div()
                        .px_6()
                        .pt_6()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .text_size(text_px(21.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette().heading))
                                .child("Fans might also like"),
                        )
                        .child(shelf(cards, columns, CARD_GAP)),
                );
        }

        if !bio.is_empty() {
                body = body.child(
                    surface()
                        .mx_6()
                        .mt_6()
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(text_px(18.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette().heading))
                                        .child("About"),
                                )
                                .when(!bio_stats.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(palette().muted))
                                            .child(bio_stats),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_sm()
                                .line_height(text_px(21.))
                                .text_color(rgb(palette().muted))
                                .child(bio),
                        ),
                );
        }

        body.into_any_element()
    }

    pub(super) fn render_album(
        &mut self,
        key: u64,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        profile_scope!("render_album");
        let (cover_url, title, subtitle, loading, error, count, artist_links_el, artist_empty) = {
            let Some(state) = self.albums.get(&key) else {
                return div()
                    .px_6()
                    .py_8()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child("Album unavailable.")
                    .into_any_element();
            };
            let artist_links_el = if !state.artist_credits.is_empty() {
                (!state.artist_credits.is_empty())
                    .then(|| Self::artist_links("album-artists", &state.artist_credits, cx))
            } else if !state.artist.is_empty() {
                let credits = TrackData {
                    artist: state.artist.clone(),
                    ..Default::default()
                }
                .credits();
                (!credits.is_empty()).then(|| Self::artist_links("album-artists", &credits, cx))
            } else {
                None
            };
            (
                state.cover.clone(),
                state.title.clone(),
                state.subtitle.clone(),
                state.loading,
                state.error.clone(),
                state.tracks.len(),
                artist_links_el,
                state.artist.is_empty(),
            )
        };

        let art_sz = if compact { 128. } else { 172. };
        let cover_img = self.covers.get_url(&cover_url, window, cx);
        let art_el = cover_tile(cover_img, art_sz, 8.).shadow_2xl();
        let page = Page::Album(key);
        let is_playing = self.state.playing && self.context == page;
        let is_loaded = self.state.track.is_some() && self.context == page;

        let mut meta = Vec::new();
        if !subtitle.is_empty() {
            meta.push(subtitle);
        }
        if count > 0 {
            meta.push(song_count(count));
        } else if loading {
            meta.push("Loading tracks…".into());
        }
        let meta_line = meta.join(" · ");

        let hero = div()
            .mx_6()
            .mb_4()
            .pt_4()
            .rounded(px(13.))
            .border_1()
            .border_color(rgb(palette().border))
            .bg(linear_gradient(
                125.,
                linear_color_stop(rgb(palette().home_glow), 0.),
                linear_color_stop(rgb(palette().elevated), 1.),
            ))
            .flex()
            .flex_col()
            .child(
                div()
                    .px_6()
                    .pt_2()
                    .pb_5()
                    .flex()
                    .items_end()
                    .gap_5()
                    .child(art_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(palette().text))
                                    .child("ALBUM"),
                            )
                            .child(
                                div()
                                    .text_size(px(if compact { 26. } else { 38. }))
                                    .line_height(px(if compact { 32. } else { 44. }))
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when_some(artist_links_el, |el, links| {
                                        el.child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(palette().text))
                                                .child(links),
                                        )
                                    })
                                    .when(!meta_line.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_sm()
                                                .text_color(rgb(palette().muted))
                                                .truncate()
                                                .child(if artist_empty {
                                                    meta_line
                                                } else {
                                                    format!("· {meta_line}")
                                                }),
                                        )
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .px_6()
                    .py_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id("album-play")
                            .size(px(50.))
                            .rounded_full()
                            .bg(rgb(if count > 0 { palette().accent } else { 0x2e2e2e }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(count > 0, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(rgb(palette().accent_hover)))
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if is_loaded {
                                            s.toggle();
                                        } else {
                                            s.play_index(0);
                                        }
                                        cx.notify();
                                    }))
                            })
                            .child(draw_icon(
                                if is_playing { Icon::Pause } else { Icon::Play },
                                21.,
                                rgb(palette().on_accent).into(),
                            )),
                    )
                    .child(
                        div()
                            .id("album-shuffle")
                            .h(px(36.))
                            .px(px(15.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(palette().border))
                            .bg(rgb(palette().pill))
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(text_px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(count > 0, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(rgb(palette().active)))
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.shuffle_play(page);
                                        cx.notify();
                                    }))
                            })
                            .child(draw_icon(Icon::Shuffle, 16., rgb(palette().text).into()))
                            .child("Shuffle"),
                    ),
            );

        let mut body = div().flex().flex_col().pb_6().child(hero);
        if count == 0 {
            body = body.child(
                surface()
                    .mx_6()
                    .p_6()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child(if let Some(error) = error {
                        format!("Could not load album tracks ({error}).")
                    } else if loading {
                        "Loading album tracks…".into()
                    } else {
                        "No tracks found for this album.".into()
                    }),
            );
        } else {
            body = body.child(self.render_table_header(compact));
            body = body.child(self.render_collection_rows(0..count, compact, window, cx));
        }
        body.into_any_element()
    }
}

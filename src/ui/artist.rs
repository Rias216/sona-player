use super::home::{
    ART_PADDING, CARD_GAP, artwork_tile, cover_artwork, shelf, song_count, surface, tile_labels,
};
use super::*;
use crate::library::catalog::{ArtistRelease, RelatedArtist, TrackData};

pub(super) fn artwork_banner(image: Option<artwork::CoverArt>) -> Div {
    let colors = palette();
    div()
        .relative()
        .rounded(px(14.))
        .border_1()
        .border_color(rgb(colors.border))
        .overflow_hidden()
        .bg(linear_gradient(
            145.,
            linear_color_stop(rgb(colors.home_glow), 0.),
            linear_color_stop(rgb(colors.shell), 1.),
        ))
        .when_some(image, |el, image| {
            el.child(
                image
                    .into_img()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
        })
        .child(div().absolute().inset_0().bg(linear_gradient(
            180.,
            linear_color_stop(rgba((colors.panel << 8) | 0x38), 0.),
            linear_color_stop(rgba((colors.panel << 8) | 0xeb), 1.),
        )))
}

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
        let play_circle =
            self.collection_play_button("artist-play", 50., count, is_playing, is_loaded, cx);

        let shuffled = self.shuffle.is_active() && is_loaded;
        let shuffle_btn = div()
            .id("artist-shuffle")
            .h(px(36.))
            .px(px(15.))
            .rounded_full()
            .border_1()
            .bg(rgb(palette().pill))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(text_px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(if shuffled {
                palette().accent
            } else {
                palette().text
            }))
            .when(count > 0, |el| {
                keyboard_control(el)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().active)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.shuffle_play(page);
                        cx.notify();
                    }))
            })
            .when(count == 0, |el| el.opacity(0.45))
            .border_color(rgb(if shuffled {
                palette().accent
            } else {
                palette().border
            }))
            .child(draw_icon(
                Icon::Shuffle,
                16.,
                rgb(if shuffled {
                    palette().accent
                } else {
                    palette().text
                })
                .into(),
            ))
            .child("Shuffle");

        let follow_btn = keyboard_control(div().id("artist-follow"))
            .h(px(36.))
            .px(px(16.))
            .rounded_full()
            .border_1()
            .border_color(rgb(if following {
                palette().accent
            } else {
                palette().outline
            }))
            .bg(rgb(if following {
                palette().active
            } else {
                palette().pill
            }))
            .flex()
            .items_center()
            .justify_center()
            .text_size(text_px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(if following {
                palette().accent
            } else {
                palette().text
            }))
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
        release: ArtistRelease,
        artist_name: String,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cover = cover_artwork(
            self.covers.get_url(&release.thumbnail, window, cx),
            size,
            7.,
            || super::home::emblem(size, Icon::Note, palette().outline, palette().elevated),
        );
        let identity = if release.browse_id.is_empty() {
            &release.title
        } else {
            &release.browse_id
        };
        let group: SharedString = format!("artist-rel-{identity}").into();
        let album_page = Page::Album(crate::core::app::key_hash(&release.browse_id));
        let active = self.context == album_page && self.state.track.is_some();
        let subtitle = if release.subtitle.is_empty() {
            "Release".into()
        } else {
            release.subtitle.clone()
        };
        let hover_release = release.clone();
        let hover_artist = artist_name.clone();
        artwork_tile(
            group.clone(),
            group,
            release.title.clone(),
            subtitle,
            cover,
            size,
        )
        .when(active, |card| card.border_color(rgb(palette().home_line)))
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
        let avatar = cover_layers(
            div()
                .size(px(size))
                .rounded_full()
                .bg(rgb(palette().active))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center(),
            cover,
            size * 0.5,
            || draw_icon(Icon::Person, size * 0.42, rgb(palette().muted).into()),
        );
        let subtitle = if artist.subtitle.is_empty() {
            "Artist".into()
        } else {
            artist.subtitle.clone()
        };
        let hover_artist = artist.clone();
        keyboard_control(surface().id(("related-artist", slot)))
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
        let reduced = self.library.data.lyrics.reduce_motion;
        let width = f32::from(window.viewport_size().width) / UI_SCALE - side_width - 48.;
        let columns = ((width / 205.) as usize).clamp(3, 8);
        let release_batch = (columns * 2).max(12);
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
            error_layout,
            track_count,
            show_all_popular,
            popular_amount,
            popular_tracks,
            discog_info,
            discography_changed,
            profile_arrived,
            related,
            bio,
            bio_stats,
        ) = {
            let Some(state) = self.artists.get_mut(&key) else {
                return div()
                    .px_6()
                    .py_8()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child("Select an artist to view their profile.")
                    .into_any_element();
            };

            if reduced
                || state
                    .profile_arrived
                    .as_ref()
                    .is_some_and(|(started, _)| started.elapsed() >= motion::SEQUENCE_DURATION)
            {
                state.profile_arrived = None;
            }

            let profile = state.profile.as_ref();
            let show_error = profile.is_none() && state.error.is_some();
            if show_error {
                state.shown_error.clone_from(&state.error);
            }
            let error_amount = state.error_motion.update(show_error, reduced, window);
            if error_amount.is_none() {
                state.shown_error = None;
            }
            let error_layout = state.shown_error.clone().zip(error_amount);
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
            let popular_amount = state.popular_motion.update(
                state.show_all_popular && state.tracks.len() > 5,
                reduced,
                window,
            );
            let max_shown = if popular_amount.is_some() {
                state.tracks.len().min(25)
            } else {
                5
            };
            let popular_tracks: Vec<Track> = state.tracks.iter().take(max_shown).cloned().collect();
            let discog_info = profile
                .zip(state.discography())
                .map(|(p, (tab, releases))| {
                    let limit = release_batch * (state.discography_extra_batches + 1);
                    let has_more = releases.len() > limit;
                    let visible: Vec<_> = releases.iter().take(limit).cloned().collect();
                    (
                        !p.albums.is_empty(),
                        !p.singles.is_empty(),
                        tab,
                        visible,
                        has_more,
                    )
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
                error_layout,
                state.tracks.len(),
                state.show_all_popular,
                popular_amount,
                popular_tracks,
                discog_info,
                state.discography_changed,
                state.profile_arrived.clone(),
                related,
                bio,
                bio_stats,
            )
        };
        let profile_reveal = profile_arrived.as_ref().map(|(started, _)| *started);
        let previous_tracks = profile_arrived
            .as_ref()
            .map_or(&[][..], |(_, tracks)| tracks.as_ref());
        let remaining_movement = profile_reveal.map_or(0., |started| {
            let t =
                (started.elapsed().as_secs_f32() / motion::SECTION_DURATION.as_secs_f32()).min(1.);
            1. - motion::ease_out(t)
        });
        let mut sections = motion::SectionSequence::new(profile_reveal);
        let cover_hint = if avatar_url.is_empty() {
            banner_url.clone()
        } else {
            avatar_url.clone()
        };
        let banner_img = self.covers.get_url(&banner_url, window, cx);
        let avatar_amount = 1. - banner_img.as_ref().map_or(0., |banner| banner.visibility);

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

        let hero = artwork_banner(banner_img)
            .mx_6()
            .h(px(if compact { 188. } else { 232. }))
            .child(
                div()
                    .relative()
                    .size_full()
                    .px_6()
                    .pb_5()
                    .flex()
                    .items_end()
                    .when(avatar_amount > 0., |el| {
                        let size = if compact { 92. } else { 116. };
                        let avatar_img = self.covers.get_url(&avatar_url, window, cx);
                        el.child(
                            div()
                                .w(px(size + 20.) * avatar_amount)
                                .flex_shrink_0()
                                .flex()
                                .overflow_hidden()
                                .opacity(avatar_amount)
                                .child(cover_layers(
                                    div()
                                        .size(px(size))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(rgb(palette().active))
                                        .border_1()
                                        .border_color(rgba(0xffffff22))
                                        .overflow_hidden()
                                        .flex()
                                        .items_center()
                                        .justify_center(),
                                    avatar_img,
                                    size * 0.5,
                                    || draw_icon(Icon::Person, 44., rgb(palette().accent).into()),
                                )),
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
                                    .child(
                                        div().size(px(7.)).rounded_full().bg(rgb(palette().accent)),
                                    )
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
                            .child(motion::reveal_at(
                                profile_reveal,
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette().muted))
                                    .truncate()
                                    .child(subtitle),
                            )),
                    ),
            );

        let page = Page::Artist(key);
        let is_playing = self.state.can_pause() && self.context == page;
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

        if let Some((_, amount)) = error_layout {
            let retry_available = self.artists[&key].error.is_some() && !loading;
            let notice = div().pt_2().child(
                surface()
                    .mx_6()
                    .px_4()
                    .py_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().text_xs().text_color(rgb(palette().muted)).child(
                        if track_count > 0 {
                            "Couldn’t load the full artist profile. Available songs are listed below."
                        } else {
                            "Couldn’t load this artist profile."
                        },
                    ))
                    .when(retry_available, |el| {
                        el.child(keyboard_control(pill_btn("retry-artist", "Retry", false, cx.listener(move |s, _, _, cx| {
                            if let Some(artist) = s.artists.get(&key) {
                                s.prepare_artist(artist.name.clone(), artist.browse_id.clone(), None, true);
                                cx.notify();
                            }
                        }))).flex_shrink_0())
                    }),
            );
            body = body.child(self.artists[&key].error_motion.render(
                "artist-error",
                notice,
                amount,
                retry_available,
                reduced,
            ));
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
                sections.next(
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
                ),
            );
        } else {
            let extra_height = px(TRACK_ROW_HEIGHT) * popular_tracks.len().saturating_sub(5);
            let mut extra_tracks = div().flex().flex_col();
            let mut matched = [false; 25];
            for (i, track) in popular_tracks.into_iter().enumerate() {
                let previous = previous_tracks.iter().enumerate().position(|(j, before)| {
                    (i < 5) == (j < 5) && !matched[j] && before.id == track.id
                });
                let row = self.render_track_row(i, track, compact, window, cx);
                let row = if let Some(previous) = previous {
                    matched[previous] = true;
                    let offset = (previous as f32 - i as f32) * remaining_movement;
                    if offset != 0. {
                        window.request_animation_frame();
                        div()
                            .relative()
                            .top(px(TRACK_ROW_HEIGHT * offset))
                            .child(row)
                            .into_any_element()
                    } else {
                        row
                    }
                } else {
                    sections.next(row)
                };
                if i < 5 {
                    body = body.child(row);
                } else {
                    extra_tracks = extra_tracks.child(row);
                }
            }
            if let Some(amount) = popular_amount {
                body = body.child(
                    div()
                        .id("artist-extra-tracks")
                        .relative()
                        .h(extra_height * amount)
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(motion::pointer_events(
                            extra_tracks
                                .absolute()
                                .left_0()
                                .right_0()
                                .top_0()
                                .h(extra_height)
                                .opacity(amount),
                            show_all_popular,
                        )),
                );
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

        if let Some((has_albums, has_singles, tab, releases, has_more)) = discog_info {
            let mut tabs = div().flex().items_center().gap_2();
            if has_albums {
                tabs = tabs.child(pill_btn(
                    "discog-albums",
                    "Albums",
                    tab == 0,
                    cx.listener(move |s, _, _, cx| {
                        if tab != 0
                            && let Some(entry) = s.artists.get_mut(&key)
                            && entry.discography_tab != 0
                        {
                            entry.discography_tab = 0;
                            entry.discography_extra_batches = 0;
                            entry.discography_changed = Some(std::time::Instant::now());
                            entry.discography_motion = Default::default();
                            s.warm_discography(key, 0);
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
                        if tab != 1
                            && let Some(entry) = s.artists.get_mut(&key)
                            && entry.discography_tab != 1
                        {
                            entry.discography_tab = 1;
                            entry.discography_extra_batches = 0;
                            entry.discography_changed = Some(std::time::Instant::now());
                            entry.discography_motion = Default::default();
                            s.warm_discography(key, 0);
                            cx.notify();
                        }
                    }),
                ));
            }
            let tabs = if has_albums && has_singles {
                motion::tab_rail(
                    tabs,
                    "discography-tab-marker",
                    tab,
                    rgb(palette().accent).into(),
                )
            } else {
                tabs
            };
            let mut started = discography_changed;
            let reveal = motion::active_reveal(&mut started, motion::SEQUENCE_DURATION, reduced);
            if let Some(entry) = self.artists.get_mut(&key) {
                entry.discography_changed = started;
            }
            let mut sequence = motion::SectionSequence::new(reveal);
            let visible_count = releases.len();
            let tiles = releases
                .into_iter()
                .map(|release| (release.browse_id.clone(), release))
                .collect();
            let discog_shelf = self.reflow_shelf(
                |desk| {
                    &mut desk
                        .artists
                        .get_mut(&key)
                        .expect("current artist")
                        .discography_motion
                },
                tiles,
                columns,
                width,
                CARD_GAP,
                card_size,
                false,
                window,
                cx,
                |desk, release, size, window, cx| {
                    sequence.next(desk.render_artist_release_card(
                        release,
                        name.clone(),
                        size,
                        window,
                        cx,
                    ))
                },
            );
            if has_more && let Some((_, releases)) = self.artists[&key].discography() {
                for release in releases.iter().skip(visible_count).take(release_batch) {
                    self.covers.preload_url(&release.thumbnail, window, cx);
                }
            }
            let more = pill_btn(
                "discog-show-more",
                if tab == 0 {
                    "Show more albums"
                } else {
                    "Show more singles & EPs"
                },
                false,
                cx.listener(move |s, _, _, cx| {
                    if let Some(entry) = s.artists.get_mut(&key) {
                        entry.discography_extra_batches += 1;
                        s.warm_discography(key, visible_count);
                        cx.notify();
                    }
                }),
            )
            .on_hover(cx.listener(move |s, entered, _, _| {
                if has_more && *entered {
                    s.warm_discography(key, visible_count);
                }
            }))
            .when(has_more, keyboard_control);
            let footer = motion::animate_values(
                ("discog-more-reveal", key),
                [f32::from(has_more)],
                motion::TILE_REFLOW_DURATION.as_secs_f32(),
                reduced,
                move |[amount]| {
                    div()
                        .h(px(48.) * amount)
                        .flex_shrink_0()
                        .overflow_hidden()
                        .when(amount > 0., |el| {
                            el.child(
                                div()
                                    .pt(px(12.))
                                    .flex()
                                    .justify_center()
                                    .opacity(amount)
                                    .child(motion::pointer_events(more, has_more)),
                            )
                        })
                        .into_any_element()
                },
            );

            body = body.child(
                sections.next(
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
                        .child(div().child(discog_shelf).child(footer)),
                ),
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
                sections.next(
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
                ),
            );
        }

        if !bio.is_empty() {
            body = body.child(
                sections.next(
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
        let reduced = self.library.data.lyrics.reduce_motion;
        let (
            cover_url,
            title,
            subtitle,
            loading,
            error,
            count,
            artist_links_el,
            artist_empty,
            reveal,
        ) = {
            let Some(state) = self.albums.get_mut(&key) else {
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
                motion::active_reveal(
                    &mut state.details_arrived,
                    motion::SEQUENCE_DURATION,
                    reduced,
                ),
            )
        };

        let art_sz = if compact { 128. } else { 172. };
        let cover_img = self.covers.get_url(&cover_url, window, cx);
        let art_el = cover_tile(cover_img, art_sz, 8.).shadow_2xl();
        let page = Page::Album(key);
        let is_playing = self.state.can_pause() && self.context == page;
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
                            .child(motion::reveal_at(
                                reveal,
                                div()
                                    .flex()
                                    .h(px(24.))
                                    .line_height(px(24.))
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
                            )),
                    ),
            )
            .child(
                div()
                    .px_6()
                    .py_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(self.collection_play_button(
                        "album-play",
                        50.,
                        count,
                        is_playing,
                        is_loaded,
                        cx,
                    ))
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
                                keyboard_control(el)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(palette().active)))
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.shuffle_play(page);
                                        cx.notify();
                                    }))
                            })
                            .when(count == 0, |el| el.opacity(0.45))
                            .child(draw_icon(Icon::Shuffle, 16., rgb(palette().text).into()))
                            .child("Shuffle"),
                    ),
            );

        let body = div().flex().flex_col().pb_6().child(hero);
        let mut tracks = div().flex().flex_col();
        if count == 0 {
            tracks = tracks.child(motion::reveal_at(
                reveal,
                surface()
                    .mx_6()
                    .p_6()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().child(if error.is_some() {
                        "Couldn’t load album tracks."
                    } else if loading {
                        "Loading album tracks…"
                    } else {
                        "No tracks found for this album."
                    }))
                    .when(error.is_some(), |el| {
                        el.child(
                            keyboard_control(pill_btn(
                                "retry-album",
                                "Retry",
                                false,
                                cx.listener(move |s, _, _, cx| {
                                    if let Some(album) = s.albums.get(&key) {
                                        let release = ArtistRelease {
                                            browse_id: album.browse_id.clone(),
                                            title: album.title.clone(),
                                            subtitle: album.subtitle.clone(),
                                            thumbnail: album.cover.clone(),
                                        };
                                        s.prepare_album(release, album.artist.clone(), true);
                                        cx.notify();
                                    }
                                }),
                            ))
                            .flex_shrink_0(),
                        )
                    }),
            ));
        } else {
            tracks = tracks.child(motion::reveal_at(reveal, self.render_table_header(compact)));
            tracks =
                tracks.child(self.render_collection_rows(0..count, compact, reveal, window, cx));
        }
        body.child(tracks).into_any_element()
    }
}

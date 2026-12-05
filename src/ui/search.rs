use super::*;

pub(super) fn search_spinner(sz: f32, angle: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let center = bounds.center();
            let radius = bounds.size.width.min(bounds.size.height) * 0.5 - gpui::px(2.);
            if radius <= gpui::px(1.) {
                return;
            }
            let stroke_w = gpui::px(1.8);
            let mut track = gpui::PathBuilder::stroke(stroke_w);
            const TRACK_STEPS: usize = 24;
            for i in 0..=TRACK_STEPS {
                let theta = (i as f32 / TRACK_STEPS as f32) * std::f32::consts::TAU;
                let pt = point(
                    center.x + radius * theta.cos(),
                    center.y + radius * theta.sin(),
                );
                if i == 0 {
                    track.move_to(pt);
                } else {
                    track.line_to(pt);
                }
            }
            if let Ok(path) = track.build() {
                window.paint_path(path, rgba(accent_rgba(0x24)));
            }

            let mut arc = gpui::PathBuilder::stroke(stroke_w);
            const ARC_STEPS: usize = 18;
            const ARC_SPAN: f32 = std::f32::consts::TAU * 0.68;
            for i in 0..=ARC_STEPS {
                let theta = angle + (i as f32 / ARC_STEPS as f32) * ARC_SPAN;
                let pt = point(
                    center.x + radius * theta.cos(),
                    center.y + radius * theta.sin(),
                );
                if i == 0 {
                    arc.move_to(pt);
                } else {
                    arc.line_to(pt);
                }
            }
            if let Ok(path) = arc.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(even_px(sz))
    .flex_shrink_0()
}

impl Desk {
    fn search_media_row(
        id: impl Into<ElementId>,
        title: String,
        subtitle: impl Into<SharedString>,
        cover: Option<artwork::CoverArt>,
        cover_radius: f32,
        selected: bool,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(52.))
            .flex_shrink_0()
            .px(px(10.))
            .rounded(px(9.))
            .border_1()
            .border_color(rgba(if selected {
                accent_rgba(0x38)
            } else {
                0x00000000
            }))
            .flex()
            .gap_3()
            .items_center()
            .cursor_pointer()
            .when(selected, |el| el.bg(rgb(palette().active)))
            .hover(|s| s.bg(rgb(palette().hover)))
            .child(cover_tile(cover, 36., cover_radius))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if selected {
                                palette().accent
                            } else {
                                palette().text
                            }))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .truncate()
                            .child(subtitle.into()),
                    ),
            )
            .child(draw_icon(
                Icon::Forward,
                13.,
                rgb(if selected {
                    palette().accent
                } else {
                    palette().dim
                })
                .into(),
            ))
    }

    fn search_artist_row(
        &mut self,
        artist: &RelatedArtist,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let cover = self.covers.get_url(&artist.thumbnail, window, cx);
        let hover = artist.clone();
        let click = artist.clone();
        Self::search_media_row(
            SharedString::from(format!("search-artist-{}", artist.browse_id)),
            artist.name.clone(),
            "Artist",
            cover,
            18.,
            selected,
        )
        .on_hover(cx.listener(move |s, entered, _, _| {
            if *entered {
                s.preload_artist(
                    hover.name.clone(),
                    Some(hover.browse_id.clone()),
                    Some(hover.thumbnail.clone()),
                );
            }
        }))
        .on_click(cx.listener(move |s, _, _, cx| {
            if s.editing_search || s.page == Page::Search {
                s.record_search_entry(SearchHistoryEntry {
                    query: s.search_query.clone(),
                    track: None,
                    artist: Some(RelatedArtist {
                        subtitle: String::new(),
                        ..click.clone()
                    }),
                });
            }
            s.open_artist(
                click.name.clone(),
                Some(click.browse_id.clone()),
                Some(click.thumbnail.clone()),
                cx,
            );
        }))
    }

    fn search_album_row(
        &mut self,
        hit: AlbumHit,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let release = &hit.release;
        let cover = self.covers.get_url(&release.thumbnail, window, cx);
        let subtitle = if !release.subtitle.is_empty() {
            release.subtitle.clone()
        } else if !hit.artist.is_empty() {
            hit.artist.clone()
        } else {
            "Album".to_owned()
        };
        let hover = hit.clone();
        Self::search_media_row(
            SharedString::from(format!("search-album-{}", release.browse_id)),
            release.title.clone(),
            subtitle,
            cover,
            6.,
            selected,
        )
        .on_hover(cx.listener(move |s, entered, _, _| {
            if *entered {
                s.preload_album(hover.release.clone(), hover.artist.clone());
            }
        }))
        .on_click(cx.listener(move |s, _, _, cx| s.open_search_album(hit.clone(), cx)))
    }

    pub(super) fn search_spinner_angle(&mut self, window: &Window) -> Option<f32> {
        if !self.search_pending {
            return None;
        }
        let started = self.search_pending_since.get_or_insert_with(Instant::now);
        if self.library.data.lyrics.reduce_motion {
            Some(0.35)
        } else {
            window.request_animation_frame();
            Some(started.elapsed().as_secs_f32() * std::f32::consts::TAU * 1.45)
        }
    }

    pub(super) fn render_search_dropdown(
        &mut self,
        compact: bool,
        size: motion::PopupSize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let interactive = self.editing_search;
        let drop_w = if compact { 320. } else { 496. };
        let side_outset = if compact { -30. } else { -38. };
        let popup = div()
            .id("search-dropdown")
            .absolute()
            .top(px(45.))
            .left(px(side_outset))
            .w(px(drop_w))
            .max_w(window.viewport_size().width - px(24.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(palette().outline))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(palette().elevated), 0.),
                linear_color_stop(rgb(palette().chrome), 1.),
            ))
            .shadow_2xl()
            .overflow_hidden()
            .when(interactive, |el| {
                el.occlude()
                    .on_mouse_down_out(cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                        if !s
                            .search_bounds
                            .get()
                            .is_some_and(|bounds| bounds.contains(&e.position))
                        {
                            s.close_search();
                            cx.notify();
                        }
                    }))
            });
        let body = div().flex().flex_col();
        if self.found.is_empty() && self.found_artists.is_empty() && self.found_albums.is_empty() {
            let state = if self.search_query.is_empty() {
                0usize
            } else if self.search_pending {
                1
            } else if self.search_failed {
                2
            } else {
                3
            };
            let body = body.child(motion::reveal(
                ("search-dropdown-state", state),
                self.render_search_empty(true, window, cx),
                self.library.data.lyrics.reduce_motion,
            ));
            return self.search_motion.frame(popup, body, size);
        }

        let results_reveal = motion::active_reveal(
            &mut self.search_results_at,
            motion::SECTION_DURATION,
            self.library.data.lyrics.reduce_motion,
        );

        let section_label = |title: &'static str| {
            div()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(3.))
                .text_size(text_px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().dim))
                .child(title)
        };

        let max_height = (window.viewport_size().height - px(140.)).clamp(px(120.), px(360.));
        let mut results = div()
            .id("search-dropdown-results")
            .track_scroll(&self.search_scroll)
            .relative()
            .flex_shrink_0()
            .max_h(max_height)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(6.))
            .py(px(6.));
        let (artist_count, album_count, found_len) = self.dropdown_result_counts();
        if artist_count > 0 {
            results = results.child(section_label("ARTISTS"));
            for index in 0..artist_count {
                let artist = self.found_artists[index].clone();
                results = results.child(self.search_artist_row(
                    &artist,
                    self.search_selection == Some(index),
                    window,
                    cx,
                ));
            }
        }
        if album_count > 0 {
            results = results.child(section_label("ALBUMS"));
            for index in 0..album_count {
                results = results.child(self.search_album_row(
                    self.found_albums[index].clone(),
                    self.search_selection == Some(artist_count + index),
                    window,
                    cx,
                ));
            }
        }
        if found_len > 0 {
            if artist_count + album_count > 0 {
                results = results.child(section_label("SONGS"));
            }
            let current_id = self.state.track.as_ref().map(|t| t.id.clone());
            for index in 0..found_len {
                let track = self.found[index].clone();
                let cover = self.covers.get(&track, window, cx);
                let id = track.id.clone();
                let title = track.title.clone();
                let artist_links =
                    Self::artist_links("search-option-artists", &track.credits_cow(), cx);
                let menu_track = track.clone();
                let selected = self.search_selection == Some(index + artist_count + album_count);
                let is_current = current_id.as_deref() == Some(id.as_str());
                let is_playing = is_current && self.state.can_pause();
                let dur = (track.duration > 0).then(|| timestamp(track.duration as f64));
                let suggestion = crate::social::SharedTrack::new(&track);
                let row_group: SharedString = format!("dd-song-{index}").into();

                results = results.child(
                    div()
                        .id(SharedString::from(format!("search-option-{id}")))
                        .group(row_group.clone())
                        .flex()
                        .items_center()
                        .gap_3()
                        .px(px(10.))
                        .h(px(54.))
                        .flex_shrink_0()
                        .rounded(px(9.))
                        .border_1()
                        .border_color(rgba(if selected {
                            accent_rgba(0x38)
                        } else if is_current {
                            accent_rgba(0x18)
                        } else {
                            0x00000000
                        }))
                        .when(selected, |el| el.bg(rgb(palette().active)))
                        .when(!selected && is_current, |el| el.bg(rgba(accent_rgba(0x0c))))
                        .hover(|s| s.bg(rgb(palette().hover)))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                s.close_search();
                                s.dialog = Some(Dialog::Track(
                                    menu_track.clone(),
                                    Some((Page::Search, index)),
                                    event.position,
                                ));
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, _, _, _| {
                                let _ = s.player.send(Message::PrimeOutput);
                                s.warm_track(track.clone());
                            }),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.play_search_track(&id);
                            cx.notify();
                        }))
                        .child(cover_tile(cover, 38., 6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(if is_current || selected {
                                            palette().accent
                                        } else {
                                            palette().text
                                        }))
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().muted))
                                        .child(artist_links),
                                ),
                        )
                        .when(
                            self.room_accepts_suggestions() && suggestion.video.is_some(),
                            |el| {
                                el.child(pill_btn(
                                    ("suggest-result", index),
                                    "Suggest",
                                    false,
                                    cx.listener(move |s, _, _, cx| {
                                        cx.stop_propagation();
                                        s.suggest_to_room(suggestion.clone(), cx);
                                    }),
                                ))
                            },
                        )
                        .when_some(dur, |el, dur| {
                            el.child(
                                div()
                                    .text_size(text_px(11.5))
                                    .text_color(rgb(palette().dim))
                                    .flex_shrink_0()
                                    .child(dur),
                            )
                        })
                        .child(
                            div()
                                .id("search-result-play-badge")
                                .size(even_px(26.))
                                .rounded_full()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(rgba(if selected || is_playing {
                                    accent_rgba(0x24)
                                } else {
                                    0xffffff12
                                }))
                                .when(!selected && !is_playing, |el| {
                                    el.opacity(0.).group_hover(row_group, |s| s.opacity(1.))
                                })
                                .child(playback_glyph(
                                    is_playing,
                                    11.,
                                    rgb(if selected || is_current {
                                        palette().accent
                                    } else {
                                        palette().text
                                    })
                                    .into(),
                                )),
                        ),
                );
            }
        }
        let header_status = if self.search_pending {
            "Searching…".to_owned()
        } else if !self.notice.is_empty() {
            self.notice.clone()
        } else {
            "Top results".to_owned()
        };
        let spinner_angle = self.search_spinner_angle(window);
        let body = body
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(9.))
                    .border_b_1()
                    .border_color(rgba(0xffffff10))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(match spinner_angle {
                                Some(angle) => {
                                    search_spinner(13., angle, rgb(palette().accent).into())
                                        .into_any_element()
                                }
                                None => div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(rgb(palette().outline))
                                    .into_any_element(),
                            })
                            .child(
                                div()
                                    .text_size(text_px(12.))
                                    .text_color(rgb(if self.search_pending {
                                        palette().accent
                                    } else {
                                        palette().muted
                                    }))
                                    .child(header_status),
                            ),
                    )
                    .child(
                        div()
                            .id("all-search-results")
                            .px(px(10.))
                            .py(px(4.))
                            .rounded_full()
                            .bg(rgba(accent_rgba(0x16)))
                            .border_1()
                            .border_color(rgba(accent_rgba(0x2b)))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_size(text_px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette().accent))
                            .hover(|s| {
                                s.bg(rgba(accent_rgba(0x28)))
                                    .border_color(rgba(accent_rgba(0x44)))
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.submit(cx);
                                cx.notify();
                            }))
                            .child("See all")
                            .child(draw_icon(Icon::Forward, 11., rgb(palette().accent).into())),
                    ),
            )
            .child(motion::reveal_at(results_reveal, results))
            .when(!compact, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .mt(gpui::auto())
                        .px(px(14.))
                        .py(px(7.))
                        .border_t_1()
                        .border_color(rgba(0xffffff0c))
                        .bg(rgba((palette().panel << 8) | 0x55))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(text_px(11.))
                        .text_color(rgb(palette().dim))
                        .child("↑↓ Navigate  ·  ↵ Open selected result")
                        .child("Esc Close"),
                )
            });
        self.search_motion.frame(popup, body, size)
    }

    pub(super) fn render_search_results(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let artist_count = self.found_artists.len().min(8);
        let mut artist_cards = Vec::with_capacity(artist_count);
        for index in 0..artist_count {
            let artist = self.found_artists[index].clone();
            artist_cards.push(
                self.search_artist_row(&artist, false, window, cx)
                    .bg(rgb(palette().elevated))
                    .border_1()
                    .border_color(rgb(palette().border))
                    .into_any_element(),
            );
        }
        let album_count = self.found_albums.len();
        let album_cards = (0..album_count)
            .map(|index| {
                let hit = self.found_albums[index].clone();
                keyboard_control(self.search_album_row(hit, false, window, cx))
                    .bg(rgb(palette().elevated))
                    .border_color(rgb(palette().border))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let cards_section = |id, title, cards| {
            div()
                .id(id)
                .px_6()
                .pt_3()
                .flex()
                .flex_col()
                .child(
                    div()
                        .pb_1()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .child(title),
                )
                .child(home::shelf(cards, if compact { 2 } else { 3 }, 6.))
        };
        let has_cards = artist_count + album_count > 0;
        let cards = div()
            .when(album_count > 0, |el| {
                el.child(cards_section("search-album-list", "Albums", album_cards))
            })
            .when(artist_count > 0, |el| {
                el.child(cards_section("search-artist-list", "Artists", artist_cards))
            });
        let Some(first) = self.found.first().cloned() else {
            if has_cards {
                return cards.into_any_element();
            }
            return self.render_search_empty(false, window, cx);
        };
        let lead_cover = self.covers.get(&first, window, cx);
        let first_id = first.id.clone();
        let play_id = first_id.clone();
        let is_playing = self.state.can_pause()
            && self
                .state
                .track
                .as_ref()
                .is_some_and(|track| track.id == first.id);
        let menu_track = first.clone();
        let right_click_track = first.clone();

        let first_card = div()
            .id(SharedString::from(format!("search-best-{}", first.id)))
            .mx_6()
            .p_3()
            .rounded(px(9.))
            .border_1()
            .border_color(rgba(accent_rgba(0x25)))
            .bg(linear_gradient(
                112.,
                linear_color_stop(rgb(palette().home_glow), 0.),
                linear_color_stop(rgb(palette().elevated), 1.),
            ))
            .flex()
            .items_center()
            .gap_2()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    s.dialog = Some(Dialog::Track(
                        right_click_track.clone(),
                        Some((Page::Search, 0)),
                        event.position,
                    ));
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("search-best-song")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_4()
                    .cursor_pointer()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.play_search_track(&first_id);
                        cx.notify();
                    }))
                    .child(cover_tile(lead_cover, if compact { 74. } else { 100. }, 6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(if compact { 17. } else { 23. }))
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(first.title.clone()),
                            )
                            .child(div().text_sm().text_color(rgb(palette().muted)).child(
                                Self::artist_links("search-best-artists", &first.credits_cow(), cx),
                            ))
                            .when(!first.album.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().muted))
                                        .truncate()
                                        .child(first.album.clone()),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .id("search-best-play")
                    .size(even_px(if compact { 35. } else { 42. }))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(palette().accent))
                    .hover(|s| s.bg(rgb(palette().accent_hover)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.play_search_track(&play_id);
                        cx.notify();
                    }))
                    .child(playback_glyph(is_playing, 17., rgb(palette().panel).into())),
            )
            .child(
                keyboard_control(icon_btn(
                    "search-best-more",
                    Icon::Dots,
                    16.,
                    palette().muted,
                    cx.listener(move |s, event: &ClickEvent, _, cx| {
                        if s.page == Page::Search
                            && s.found
                                .first()
                                .is_some_and(|track| track.id == menu_track.id)
                        {
                            s.dialog = Some(Dialog::Track(
                                menu_track.clone(),
                                Some((Page::Search, 0)),
                                event.position(),
                            ));
                            cx.notify();
                        }
                    }),
                ))
                .tooltip(control_tooltip("More options")),
            );

        let mut results = div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_4()
            .child(
                div()
                    .px_6()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(
                        if self.search_pending {
                            "Results"
                        } else {
                            "Best match"
                        },
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().muted))
                            .child(self.notice.clone()),
                    ),
            )
            .child(first_card)
            .when(has_cards, |el| el.child(cards));

        let found_len = self.found.len();
        if found_len > 1 {
            let mut songs = div().flex().flex_col().child(
                div()
                    .px_6()
                    .pt_3()
                    .pb_1()
                    .text_base()
                    .font_weight(FontWeight::BOLD)
                    .child("More songs"),
            );
            songs =
                songs.child(self.render_collection_rows(1..found_len, compact, None, window, cx));
            results = results.child(songs);
        }
        results.into_any_element()
    }

    fn render_search_empty(
        &mut self,
        dropdown: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.search_query.is_empty() {
            let spinner_angle = self.search_spinner_angle(window);
            return div()
                .px(if dropdown { px(16.) } else { px(24.) })
                .py(if dropdown { px(16.) } else { px(24.) })
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .size(even_px(30.))
                        .rounded(px(8.))
                        .bg(rgb(palette().hover))
                        .border_1()
                        .border_color(rgba(accent_rgba(0x22)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(match spinner_angle {
                            Some(angle) => search_spinner(15., angle, rgb(palette().accent).into())
                                .into_any_element(),
                            None => draw_icon(Icon::Search, 14., rgb(palette().muted).into())
                                .into_any_element(),
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(rgb(if self.search_pending {
                            palette().accent
                        } else {
                            palette().muted
                        }))
                        .child(if self.search_pending || self.search_failed {
                            self.notice.clone()
                        } else {
                            "No results. Try a different song or artist.".into()
                        }),
                )
                .when(self.search_failed, |el| {
                    el.child(
                        pill_btn(
                            "retry-search",
                            "Retry",
                            false,
                            cx.listener(|s, _, _, cx| {
                                s.update_search(true, cx);
                                cx.notify();
                            }),
                        )
                        .when(!dropdown, keyboard_control)
                        .flex_shrink_0(),
                    )
                })
                .into_any_element();
        }
        let has_history = !self.library.data.search_history.is_empty();
        let mut list = div()
            .id(if dropdown {
                "search-suggestions"
            } else {
                "search-history"
            })
            .flex()
            .flex_col()
            .gap(px(if dropdown { 2. } else { 4. }))
            .when(dropdown, |el| {
                el.track_scroll(&self.search_scroll)
                    .max_h((window.viewport_size().height - px(180.)).clamp(px(120.), px(360.)))
                    .overflow_y_scroll()
            });
        let limit = if dropdown { SEARCH_HISTORY_LIMIT } else { 12 };
        let entries: Vec<_> = (0..limit)
            .map_while(|index| self.search_suggestion(index))
            .collect();
        for (i, entry) in entries.into_iter().enumerate() {
            let row_group: SharedString =
                format!("{}-hist-{i}", if dropdown { "dd" } else { "pg" }).into();
            let (leading, primary, secondary, dur_label) = if let Some(track) = &entry.track {
                let cover = self.covers.get(track, window, cx);
                let dur = (track.duration > 0).then(|| timestamp(track.duration as f64));
                let sub = if track.artist.is_empty() {
                    "Song".to_owned()
                } else {
                    format!("Song · {}", track.artist)
                };
                (
                    cover_tile(cover, if dropdown { 34. } else { 38. }, 6.).into_any_element(),
                    track.title.clone(),
                    Some(sub),
                    dur,
                )
            } else if let Some(artist) = &entry.artist {
                let cover = self.covers.get_url(&artist.thumbnail, window, cx);
                (
                    cover_tile(cover, if dropdown { 34. } else { 38. }, 19.).into_any_element(),
                    artist.name.clone(),
                    Some("Artist".to_owned()),
                    None,
                )
            } else {
                (
                    div()
                        .size(even_px(if dropdown { 30. } else { 34. }))
                        .rounded(px(8.))
                        .bg(rgb(if has_history {
                            palette().active
                        } else {
                            palette().hover
                        }))
                        .border_1()
                        .border_color(rgba(0xffffff0e))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(draw_icon(
                            if has_history { Icon::Clock } else { Icon::Note },
                            13.,
                            rgb(palette().muted).into(),
                        ))
                        .into_any_element(),
                    entry.query.clone(),
                    has_history.then(|| "Search".to_owned()),
                    None,
                )
            };
            let is_rich = entry.track.is_some() || entry.artist.is_some();
            let room_menu_track = if dropdown && self.room_accepts_suggestions() {
                entry.track.clone()
            } else {
                None
            };
            let selected = dropdown && self.search_selection == Some(i);
            let row_h = if is_rich {
                if dropdown { 50. } else { 54. }
            } else if dropdown {
                40.
            } else {
                46.
            };
            list = list.child(
                div()
                    .id((
                        if dropdown {
                            "dd-search-history"
                        } else {
                            "pg-search-history"
                        },
                        i,
                    ))
                    .when(!dropdown, keyboard_control)
                    .group(row_group.clone())
                    .h(px(row_h))
                    .flex_shrink_0()
                    .px(px(10.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(rgba(0x00000000))
                    .when(selected, |el| {
                        el.bg(rgb(palette().active))
                            .border_color(rgba(accent_rgba(0x38)))
                    })
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(rgb(palette().hover))
                            .border_color(rgba(accent_rgba(0x18)))
                    })
                    .when_some(room_menu_track, |el, track| {
                        el.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                s.close_search();
                                s.dialog = Some(Dialog::Track(track.clone(), None, event.position));
                                cx.notify();
                            }),
                        )
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.open_search_suggestion(i, dropdown, cx);
                        cx.notify();
                    }))
                    .child(leading)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(if is_rich {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(rgb(palette().text))
                                    .truncate()
                                    .child(primary),
                            )
                            .when_some(secondary, |el, sub| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().dim))
                                        .truncate()
                                        .child(sub),
                                )
                            }),
                    )
                    .when_some(dur_label, |el, dur| {
                        el.child(
                            div()
                                .text_size(text_px(11.5))
                                .text_color(rgb(palette().dim))
                                .flex_shrink_0()
                                .child(dur),
                        )
                    })
                    .when(has_history, |el| {
                        el.child(
                            div()
                                .id((
                                    if dropdown {
                                        "dd-remove-history"
                                    } else {
                                        "pg-remove-history"
                                    },
                                    i,
                                ))
                                .size(even_px(24.))
                                .rounded_full()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.)
                                .group_hover(row_group, |s| s.opacity(1.))
                                .hover(|s| s.bg(rgba(0xffffff14)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    cx.stop_propagation();
                                    s.remove_search_history(i);
                                    cx.notify();
                                }))
                                .child(draw_icon(Icon::Close, 11., rgb(palette().muted).into())),
                        )
                    })
                    .child(draw_icon(Icon::Forward, 12., rgb(palette().dim).into())),
            );
        }

        let header = div()
            .px(px(if dropdown { 10. } else { 4. }))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(text_px(if dropdown { 11. } else { 12. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().dim))
                    .child(if has_history {
                        "RECENT SEARCHES"
                    } else {
                        "TRY SEARCHING"
                    }),
            )
            .when(has_history, |el| {
                el.child(
                    div()
                        .id(if dropdown {
                            "dd-clear-history"
                        } else {
                            "pg-clear-history"
                        })
                        .px(px(8.))
                        .py(px(3.))
                        .rounded_full()
                        .text_size(text_px(11.5))
                        .text_color(rgb(palette().dim))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(0xffffff0e)).text_color(rgb(palette().accent)))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.clear_search_history();
                            cx.notify();
                        }))
                        .child("Clear"),
                )
            });

        if dropdown {
            return div()
                .px(px(6.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(header)
                .child(list)
                .into_any_element();
        }

        div()
            .px(px(24.))
            .py(px(20.))
            .max_w(px(620.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(palette().text))
                            .child("Find a song or artist"),
                    )
                    .child(div().text_xs().text_color(rgb(palette().muted)).child(
                        if has_history {
                            "Pick up where you left off or type in the search bar above."
                        } else {
                            "Your recent searches will appear here."
                        },
                    )),
            )
            .child(header)
            .child(list)
            .into_any_element()
    }
}

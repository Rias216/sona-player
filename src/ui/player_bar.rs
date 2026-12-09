use super::*;

const PROGRESS_PIXEL_STEP: f32 = 0.5;

pub(crate) struct ProgressDisplay {
    track: String,
    fraction: f32,
    target: f32,
    updated: Instant,
}

impl Desk {
    fn device_seek_width(&self, window: &Window) -> f32 {
        self.seek_bar
            .get()
            .map_or(640., |bounds| f32::from(bounds.size.width))
            * window.scale_factor()
    }

    fn transport_redraw_delay(&self, smooth_width: Option<f32>) -> Duration {
        let elapsed = self.elapsed();
        let duration = self.state.duration;
        let mut delay = if elapsed.is_finite() {
            1. - elapsed.rem_euclid(1.)
        } else {
            1.
        };
        if self.library.data.playback.show_remaining && duration > elapsed {
            delay = delay.min((duration - elapsed).rem_euclid(1.));
        }
        if let Some(width) = smooth_width {
            if self.drag_seek.is_none() && elapsed < duration {
                delay = delay.min(duration * f64::from(PROGRESS_PIXEL_STEP) / f64::from(width));
            }
            Duration::from_secs_f64(delay.clamp(0.016, 1.))
        } else {
            Duration::from_secs_f64(delay.clamp(0.12, 1.))
        }
    }

    pub(super) fn schedule_playback_tick(
        pending: &mut Option<(Instant, Task<()>)>,
        delay: Duration,
        target: fn(&mut Self) -> (&mut Option<(Instant, Task<()>)>, gpui::EntityId),
        cx: &mut Context<Self>,
    ) {
        let deadline = Instant::now() + delay;
        if pending
            .as_ref()
            .is_some_and(|(at, _)| *at <= deadline + Duration::from_millis(10))
        {
            return;
        }
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            let _ = weak.update(cx, |desk, cx| {
                let (pending, entity) = target(desk);
                pending.take();
                App::notify(cx, entity);
            });
        });
        *pending = Some((deadline, task));
    }

    pub(super) fn render_player_bar(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let track = self
            .state
            .track
            .clone()
            .or_else(|| self.library.data.recent.first().cloned());
        let cover = track.as_ref().and_then(|t| self.covers.get(t, window, cx));
        let track_motion_key = track
            .as_ref()
            .map_or(0, |track| crate::core::app::key_hash(&track.id));
        let reduced = self.library.data.lyrics.reduce_motion;
        let liked = track.as_ref().is_some_and(|t| self.is_liked(&t.id));
        let show_status =
            self.state.track.is_some() && !self.state.playing && self.state.status != "Paused";
        let title_text = track
            .as_ref()
            .map_or_else(|| "Nothing playing".into(), |track| track.title.clone());
        let album = track.as_ref().and_then(|track| {
            self.album_for_track(track)
                .map(|release| (release, track.artist.clone()))
        });
        let title = div()
            .id("bar-track-title")
            .w_full()
            .text_size(text_px(14.5))
            .line_height(text_px(20.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(palette().text))
            .truncate()
            .child(title_text)
            .when_some(album, |el, (release, artist)| {
                el.tab_index(0)
                    .cursor_pointer()
                    .hover(|style| style.text_color(rgb(palette().accent)).underline())
                    .focus_visible(|style| style.text_color(rgb(palette().accent)).underline())
                    .tooltip(control_tooltip("Go to album"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.open_album(release.clone(), artist.clone(), cx);
                    }))
            });
        let subtitle = match track
            .as_ref()
            .filter(|track| !show_status && !track.artist.is_empty())
        {
            Some(track) => motion::reveal(
                ("transport-artist", track_motion_key),
                Self::artist_links("bar-artists", &track.credits_cow(), cx),
                reduced,
            ),
            None => motion::reveal(
                (
                    "transport-status",
                    crate::core::app::key_hash(&self.state.status),
                ),
                div().truncate().child(self.state.status.clone()),
                reduced,
            ),
        };

        let bar_cover = cover_tile(cover, 48., 8.)
            .id("bar-cover")
            .border_1()
            .border_color(rgba(0xffffff18))
            .shadow_md()
            .when(self.state.track.is_some(), |el| {
                keyboard_control(el)
                    .border_color(rgba(0xffffff18))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.88).border_color(rgba(accent_rgba(0x55))))
                    .tooltip(|_, cx| {
                        cx.new(|_| settings::SidebarTooltip("Lyrics theater".into()))
                            .into()
                    })
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.toggle_lyrics();
                        cx.notify();
                    }))
            });
        let left = div()
            .flex_1()
            .w_0()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.))
            .when_some(track.clone(), |el, menu_track| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                        s.close_search();
                        s.dialog = Some(Dialog::Track(menu_track.clone(), None, event.position));
                        cx.notify();
                    }),
                )
            })
            .child(motion::reveal(
                ("transport-artwork", track_motion_key),
                bar_cover,
                reduced,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .w_0()
                    .max_w(px(230.))
                    .pr_1()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(motion::reveal(
                        ("transport-track-title", track_motion_key),
                        title,
                        reduced,
                    ))
                    .child(
                        div()
                            .w_full()
                            .text_size(text_px(12.5))
                            .line_height(text_px(17.))
                            .text_color(rgb(palette().muted))
                            .child(subtitle),
                    ),
            )
            .when_some(track.clone().filter(|_| compact), |el, track| {
                el.child(
                    bar_icon_btn(
                        "bar-track-more",
                        Icon::Dots,
                        16.,
                        30.,
                        palette().muted,
                        false,
                        cx.listener(move |s, event: &ClickEvent, _, cx| {
                            s.close_search();
                            s.dialog = Some(Dialog::Track(track.clone(), None, event.position()));
                            cx.notify();
                        }),
                    )
                    .flex_shrink_0()
                    .tooltip(control_tooltip("More options")),
                )
            })
            .when_some(track.clone().filter(|_| !compact), |el, t| {
                let t_add = t.clone();
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .flex_shrink_0()
                        .child(
                            bar_icon_btn(
                                "bar-like",
                                Icon::Heart(liked),
                                17.,
                                30.,
                                if liked {
                                    palette().accent
                                } else {
                                    palette().muted
                                },
                                liked,
                                cx.listener(move |s, _, _, cx| {
                                    s.like(t.clone());
                                    cx.notify();
                                }),
                            )
                            .tooltip(move |_, cx| {
                                cx.new(|_| {
                                    settings::SidebarTooltip(
                                        if liked {
                                            "Remove from Liked Songs"
                                        } else {
                                            "Save to Liked Songs"
                                        }
                                        .into(),
                                    )
                                })
                                .into()
                            }),
                        )
                        .child(
                            bar_icon_btn(
                                "bar-add",
                                Icon::Plus,
                                17.,
                                30.,
                                palette().muted,
                                false,
                                cx.listener(move |s, event: &ClickEvent, _, cx| {
                                    s.dialog = Some(Dialog::AddTo(t_add.clone(), event.position()));
                                    cx.notify();
                                }),
                            )
                            .tooltip(|_, cx| {
                                cx.new(|_| settings::SidebarTooltip("Add to playlist".into()))
                                    .into()
                            }),
                        ),
                )
            });

        let duration = if self.state.track.is_some() {
            self.state.duration.max(0.)
        } else {
            track.as_ref().map_or(0., |track| f64::from(track.duration))
        };
        let shown_pos = self.drag_seek.unwrap_or_else(|| {
            if self.state.track.is_some() {
                self.elapsed()
            } else {
                track
                    .as_ref()
                    .map_or(0., |track| self.saved_position(&track.id).min(duration))
            }
        });
        let target_progress = if duration > 0. {
            (shown_pos / duration).clamp(0., 1.) as f32
        } else {
            0.
        };
        let now = Instant::now();
        let track_key = track.as_ref().map_or("", |t| t.id.as_str());
        let device_width = self.device_seek_width(window).max(1.);
        let motion = self.drag_seek.is_none() && !self.library.data.lyrics.reduce_motion;
        if self
            .progress_display
            .as_ref()
            .is_none_or(|previous| previous.track != track_key)
        {
            self.progress_display = Some(ProgressDisplay {
                track: track_key.to_owned(),
                fraction: target_progress,
                target: target_progress,
                updated: now,
            });
        }
        let previous = self.progress_display.as_mut().unwrap();
        let dt = now.duration_since(previous.updated);
        let tolerance = PROGRESS_PIXEL_STEP / device_width;
        let advance = target_progress - previous.target;
        let clock_advance = if self.state.playing && duration > 0. {
            (dt.as_secs_f64() / duration) as f32
        } else {
            0.
        };
        // Continue easing large clock corrections even if playback pauses during a seek.
        let correcting = motion
            && ((previous.fraction - previous.target).abs() > tolerance
                || (advance.abs() > tolerance && (advance - clock_advance).abs() > tolerance));
        let delta = target_progress - previous.fraction;
        let progress = if correcting && delta.abs() > tolerance {
            let blend = 1. - (-dt.as_secs_f32().min(0.1) * 18.).exp();
            previous.fraction + delta * blend
        } else {
            target_progress
        };
        previous.fraction = progress;
        previous.target = target_progress;
        previous.updated = now;
        if correcting && progress != target_progress {
            self.transport_tick.take();
            window.request_animation_frame();
        } else if self.state.playing && !window.is_minimized() {
            let smooth = window.is_window_active();
            let delay = self.transport_redraw_delay(smooth.then_some(device_width));
            Self::schedule_playback_tick(
                &mut self.transport_tick,
                delay,
                |desk| (&mut desk.transport_tick, desk.panes.transport.entity_id()),
                cx,
            );
        } else {
            self.transport_tick.take();
        }

        let session_locked = self.social.playback_locked();
        let play_label = if self.state.can_pause() {
            "Pause (Space)"
        } else if self.state.track.is_none() && self.size_of(Page::Queue) > 0 {
            "Play queue (Space)"
        } else {
            "Play (Space)"
        };
        let controls = div()
            .flex()
            .items_center()
            .gap(px(if compact { 6. } else { 10. }))
            .child(apply_shuffle_badge(
                bar_icon_btn(
                    "ctl-shuffle",
                    Icon::Shuffle,
                    17.,
                    32.,
                    if self.shuffle.is_active() {
                        palette().accent
                    } else {
                        palette().muted
                    },
                    self.shuffle.is_active(),
                    cx.listener(|s, _, _, cx| {
                        s.toggle_shuffle();
                        cx.notify();
                    }),
                ),
                self.shuffle,
            ))
            .when(!session_locked, |el| {
                el.child(
                    bar_icon_btn(
                        "ctl-prev",
                        Icon::Prev,
                        18.,
                        32.,
                        palette().text,
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.previous();
                            cx.notify();
                        }),
                    )
                    .tooltip(|_, cx| {
                        cx.new(|_| settings::SidebarTooltip("Previous (Ctrl+←)".into()))
                            .into()
                    }),
                )
            })
            .when(!session_locked, |el| {
                el.child(
                    keyboard_control(div().id("ctl-play"))
                        .size(even_px(36.))
                        .mx(px(2.))
                        .rounded_full()
                        .bg(linear_gradient(
                            135.,
                            linear_color_stop(rgb(palette().accent_hover), 0.),
                            linear_color_stop(rgb(palette().accent), 1.),
                        ))
                        .shadow_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(palette().accent_hover)))
                        .active(|s| s.bg(rgb(palette().accent)).shadow_sm())
                        .focus_visible(|s| s.border_color(rgb(palette().on_accent)))
                        .tooltip(move |_, cx| {
                            cx.new(|_| settings::SidebarTooltip(play_label.into()))
                                .into()
                        })
                        .child(playback_glyph(
                            self.state.can_pause(),
                            18.,
                            rgb(palette().on_accent).into(),
                        ))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.toggle();
                            cx.notify();
                        })),
                )
            })
            .when(!session_locked, |el| {
                el.child(
                    bar_icon_btn(
                        "ctl-next",
                        Icon::Next,
                        18.,
                        32.,
                        palette().text,
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.next(false);
                            cx.notify();
                        }),
                    )
                    .tooltip(|_, cx| {
                        cx.new(|_| settings::SidebarTooltip("Next (Ctrl+→)".into()))
                            .into()
                    }),
                )
            })
            .when(session_locked, |el| {
                el.child(
                    keyboard_control(div().id("ctl-session"))
                        .h(px(36.))
                        .px(px(10.))
                        .rounded(px(7.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .whitespace_nowrap()
                        .text_size(text_px(12.))
                        .text_color(rgb(palette().accent))
                        .hover(|el| el.bg(rgb(palette().hover)))
                        .cursor_pointer()
                        .child(draw_icon(Icon::Radio, 14., rgb(palette().accent).into()))
                        .child("Session playback")
                        .tooltip(control_tooltip(
                            "The DJ controls playback. Open the session.",
                        ))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.open_listening_room();
                            cx.notify();
                        })),
                )
            })
            .child(
                bar_icon_btn(
                    "ctl-repeat",
                    Icon::Repeat,
                    17.,
                    32.,
                    if self.repeat != crate::library::Repeat::Off {
                        palette().accent
                    } else {
                        palette().muted
                    },
                    self.repeat != crate::library::Repeat::Off,
                    cx.listener(|s, _, _, cx| {
                        s.cycle_repeat();
                        cx.notify();
                    }),
                )
                .when(self.repeat == crate::library::Repeat::One, |el| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(2.))
                            .bottom(px(2.))
                            .size(px(12.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(rgb(palette().accent))
                            .text_size(px(8.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(palette().shell))
                            .child("1"),
                    )
                })
                .tooltip({
                    let repeat = self.repeat;
                    move |_, cx| {
                        let label = match repeat {
                            crate::library::Repeat::Off => "Repeat: Off",
                            crate::library::Repeat::All => "Repeat: Collection",
                            crate::library::Repeat::One => "Repeat: Song",
                        };
                        cx.new(|_| settings::SidebarTooltip(label.into())).into()
                    }
                }),
            );

        let seeking = matches!(self.drag, Some(Drag::Seek));
        let seek_hover = self.seek_hover_motion.clone();
        let seek_enabled = self.state.track.is_some()
            && duration > 0.
            && !session_locked
            && !self.social.waiting_for_song();
        let seek_focused =
            seek_enabled && window.keyboard_focus_visible() && self.seek_focus.is_focused(window);
        let preview_ratio = seek_enabled
            .then(|| {
                self.drag_seek
                    .map(|target| target / duration)
                    .or(self.seek_preview)
            })
            .flatten()
            .filter(|_| self.dialog.is_none());
        let seek_entity = cx.entity();
        let seek_bar = div()
            .flex_1()
            .on_children_prepainted(move |bounds, _, cx| {
                if let Some(b) = bounds.first().copied() {
                    seek_entity.update(cx, |s, _| {
                        s.seek_bar.set(Some(b));
                    });
                }
            })
            .child(
                div()
                    .id("seek-hit")
                    .relative()
                    .w_full()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .when(seek_enabled, |el| {
                        el.track_focus(&self.seek_focus)
                            .cursor_pointer()
                            .on_key_down(cx.listener(
                                |s, event: &gpui::KeyDownEvent, window, cx| {
                                    if let Some(target) = slider_key(
                                        &event.keystroke,
                                        s.elapsed(),
                                        s.state.duration,
                                        5.,
                                    ) {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                        s.seek_to(target);
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_mouse_move(cx.listener(|s, e: &gpui::MouseMoveEvent, _, cx| {
                                if s.drag.is_none()
                                    && let Some(bounds) = s.seek_bar.get()
                                {
                                    let ratio = ratio_for_x(bounds, e.position.x);
                                    if s.seek_preview.is_none_or(|previous| {
                                        ((ratio - previous).abs()
                                            * f64::from(f32::from(bounds.size.width)))
                                            >= 1.
                                    }) {
                                        s.seek_preview = Some(ratio);
                                        App::notify(cx, s.panes.transport.entity_id());
                                    }
                                }
                            }))
                            .on_hover(cx.listener(|s, hovered: &bool, _, cx| {
                                if !hovered && s.seek_preview.take().is_some() {
                                    App::notify(cx, s.panes.transport.entity_id());
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                                    if s.state.track.is_some()
                                        && s.state.duration > 0.
                                        && let Some(b) = s.seek_bar.get()
                                    {
                                        let target =
                                            ratio_for_x(b, e.position.x) * s.state.duration;
                                        s.drag = Some(Drag::Seek);
                                        s.drag_seek = Some(target);
                                        cx.notify();
                                    }
                                }),
                            )
                    })
                    .child(
                        gpui::canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                let hovered = seek_enabled
                                    && (seeking || bounds.contains(&window.mouse_position()));
                                let target = f32::from(hovered || seek_focused);
                                let hover = seek_hover.borrow_mut().update(
                                    target,
                                    0.12,
                                    !window.interactive_style_animations_enabled(),
                                );
                                if hover != target {
                                    window.request_animation_frame();
                                }
                                let bar_h = px(4. + hover);
                                let track_y = bounds.center().y - bar_h * 0.5;
                                let track_bounds = Bounds::new(
                                    point(bounds.origin.x, track_y),
                                    gpui::size(bounds.size.width, bar_h),
                                );
                                let track_r = bar_h * 0.5;
                                window.paint_quad(gpui::quad(
                                    track_bounds,
                                    gpui::Corners::all(track_r),
                                    rgba(0xffffff22),
                                    gpui::Edges::all(gpui::px(0.)),
                                    gpui::transparent_black(),
                                    gpui::BorderStyle::default(),
                                ));
                                let fill_w = (bounds.size.width * progress).max(gpui::px(0.));
                                if fill_w > gpui::px(0.25) {
                                    let fill_bounds =
                                        Bounds::new(track_bounds.origin, gpui::size(fill_w, bar_h));
                                    window.paint_quad(gpui::quad(
                                        fill_bounds,
                                        gpui::Corners::all(track_r),
                                        rgb(mix_color(
                                            palette().accent,
                                            palette().accent_hover,
                                            hover,
                                        )),
                                        gpui::Edges::all(gpui::px(0.)),
                                        gpui::transparent_black(),
                                        gpui::BorderStyle::default(),
                                    ));
                                }
                                if let Some(ratio) = preview_ratio.filter(|_| !seeking) {
                                    let offset = bounds.size.width * ratio as f32;
                                    if (offset - fill_w).abs() > px(5.) {
                                        window.paint_quad(gpui::quad(
                                            Bounds::new(
                                                point(
                                                    bounds.origin.x + offset - gpui::px(0.5),
                                                    track_y - px(2.),
                                                ),
                                                gpui::size(gpui::px(1.), bar_h + px(4.)),
                                            ),
                                            gpui::Corners::all(gpui::px(0.5)),
                                            Hsla::from(rgb(palette().text)).opacity(0.66),
                                            gpui::Edges::all(gpui::px(0.)),
                                            gpui::transparent_black(),
                                            gpui::BorderStyle::default(),
                                        ));
                                    }
                                }
                                if hover > 0. {
                                    let thumb_sz = px(8. + 3. * hover);
                                    let thumb_x = bounds.origin.x + fill_w - thumb_sz * 0.5;
                                    let thumb_y = bounds.center().y - thumb_sz * 0.5;
                                    window.paint_quad(gpui::quad(
                                        Bounds::new(
                                            point(thumb_x, thumb_y),
                                            gpui::size(thumb_sz, thumb_sz),
                                        ),
                                        gpui::Corners::all(thumb_sz * 0.5),
                                        Hsla::from(rgb(palette().text)).opacity(hover),
                                        gpui::Edges::all(gpui::px(1.)),
                                        Hsla::from(rgba(0x00000038)).opacity(hover),
                                        gpui::BorderStyle::default(),
                                    ));
                                }
                            },
                        )
                        .w_full()
                        .h(px(16.)),
                    )
                    .when_some(preview_ratio, |el, ratio| {
                        let width = self.seek_bar.get().map_or(px(0.), |b| b.size.width);
                        let half = px(29.);
                        let center = (width * ratio as f32).clamp(half, (width - half).max(half));
                        el.child(
                            div()
                                .absolute()
                                .top(px(-66.))
                                .left(center - half)
                                .w(half * 2.)
                                .h(px(22.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(palette().outline))
                                .bg(rgb(palette().modal))
                                .shadow_sm()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(text_px(11.5))
                                .text_color(rgb(palette().text))
                                .child(timestamp(duration * ratio)),
                        )
                    }),
            );

        let time_label = || {
            div()
                .w(px(if duration >= 3600. { 58. } else { 42. }))
                .flex_shrink_0()
                .text_size(text_px(11.5))
                .line_height(text_px(16.))
                .text_color(rgb(palette().dim))
        };
        let show_remaining = self.library.data.playback.show_remaining;
        let end_time = if track.is_some() && duration <= 0. {
            "—".into()
        } else if show_remaining && duration > 0. {
            format!("-{}", timestamp((duration - shown_pos).max(0.)))
        } else {
            timestamp(duration)
        };
        let center = div()
            .w(relative(if compact { 0.44 } else { 0.42 }))
            .max_w(px(640.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .child(controls)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(time_label().text_right().child(timestamp(shown_pos)))
                    .child(seek_bar)
                    .child(
                        time_label()
                            .id("bar-duration-toggle")
                            .when(duration > 0., |el| {
                                keyboard_control(el)
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(rgb(palette().text)))
                                    .tooltip(control_tooltip(if show_remaining {
                                        "Show total time"
                                    } else {
                                        "Show remaining time"
                                    }))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.edit(|library| {
                                            library.playback.show_remaining =
                                                !library.playback.show_remaining;
                                            Ok(())
                                        });
                                        cx.notify();
                                    }))
                            })
                            .child(motion::reveal(
                                ("duration-mode", usize::from(show_remaining)),
                                div().child(end_time),
                                self.library.data.lyrics.reduce_motion,
                            )),
                    ),
            );

        let dragging_vol = matches!(self.drag, Some(Drag::Volume { .. }));
        let volume_focused =
            window.keyboard_focus_visible() && self.volume_focus.is_focused(window);
        let vol_entity = cx.entity();
        let volume = self.volume.clamp(0., 1.) as f32;
        let vol_ratio = self
            .volume_motion
            .get_or_insert_with(|| Tween::new(volume))
            .update(
                volume,
                0.16,
                dragging_vol || self.library.data.lyrics.reduce_motion,
            );
        if vol_ratio != volume {
            window.request_animation_frame();
        }
        let vol_bar = div()
            .w(px(if compact { 60. } else { 104. }))
            .min_w(px(44.))
            .on_children_prepainted(move |bounds, _, cx| {
                if let Some(b) = bounds.first().copied() {
                    vol_entity.update(cx, |s, _| {
                        s.vol_bar.set(Some(b));
                    });
                }
            })
            .child(
                div()
                    .id("vol-hit")
                    .track_focus(&self.volume_focus)
                    .group("vol")
                    .w_full()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(compact, |el| {
                        el.tooltip(move |_, cx| {
                            cx.new(|_| {
                                settings::SidebarTooltip(format!("Volume · {:.0}%", volume * 100.))
                            })
                            .into()
                        })
                    })
                    .on_key_down(cx.listener(|s, event: &gpui::KeyDownEvent, window, cx| {
                        if let Some(volume) = slider_key(&event.keystroke, s.volume, 1., 0.05) {
                            window.prevent_default();
                            cx.stop_propagation();
                            if volume != s.volume {
                                s.change_volume(volume);
                                s.save_playback_preferences();
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &gpui::MouseDownEvent, _, cx| {
                            if let Some(b) = s.vol_bar.get() {
                                s.drag = Some(Drag::Volume {
                                    initial: s.volume,
                                    audible: s.audible_volume,
                                });
                                s.change_volume(ratio_for_x(b, e.position.x));
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .id("volume-track")
                            .w_full()
                            .h(px(if dragging_vol { 5. } else { 4. }))
                            .rounded_full()
                            .bg(rgba(0xffffff22))
                            .child(
                                div()
                                    .id("volume-fill")
                                    .relative()
                                    .h_full()
                                    .w(relative(vol_ratio))
                                    .rounded_full()
                                    .bg(rgb(palette().accent))
                                    .group_hover("vol", |s| s.bg(rgb(palette().accent_hover)))
                                    .child(
                                        div()
                                            .id("volume-thumb")
                                            .absolute()
                                            .right(px(-5.))
                                            .top(px(-2.5))
                                            .size(px(10.))
                                            .rounded_full()
                                            .bg(rgb(palette().text))
                                            .border_1()
                                            .border_color(rgba(0x00000030))
                                            .shadow_sm()
                                            .opacity(f32::from(dragging_vol || volume_focused))
                                            .group_hover("vol", |s| s.opacity(1.)),
                                    ),
                            ),
                    ),
            );

        let right = div()
            .flex_1()
            .w_0()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(4.))
            .child(
                bar_icon_btn(
                    "bar-lyrics",
                    Icon::Lyrics,
                    17.,
                    32.,
                    if self.page == Page::Lyrics {
                        palette().accent
                    } else {
                        palette().muted
                    },
                    self.page == Page::Lyrics,
                    cx.listener(|s, _, _, cx| {
                        s.toggle_lyrics();
                        cx.notify();
                    }),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Lyrics theater (Ctrl+Shift+L)".into()))
                        .into()
                }),
            )
            .child(
                bar_icon_btn(
                    "bar-queue",
                    Icon::Queue,
                    17.,
                    32.,
                    if self.page == Page::Queue {
                        palette().accent
                    } else {
                        palette().muted
                    },
                    self.page == Page::Queue,
                    cx.listener(|s, _, _, cx| {
                        s.toggle_panel(Page::Queue);
                        cx.notify();
                    }),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| settings::SidebarTooltip("Queue (Ctrl+Shift+Q)".into()))
                        .into()
                }),
            )
            .child(div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(rgba(0xffffff14)))
            .child(
                bar_icon_btn(
                    "bar-mute",
                    Icon::Speaker(self.volume <= 0.),
                    17.,
                    32.,
                    if self.volume <= 0. {
                        palette().dim
                    } else {
                        palette().muted
                    },
                    false,
                    cx.listener(|s, _, _, cx| {
                        let target = if s.volume > 0. { 0. } else { s.audible_volume };
                        s.change_volume(target);
                        s.save_playback_preferences();
                        cx.notify();
                    }),
                )
                .tooltip({
                    let muted = self.volume <= 0.;
                    move |_, cx| {
                        cx.new(|_| {
                            settings::SidebarTooltip(
                                if muted {
                                    "Unmute (Ctrl+M)"
                                } else {
                                    "Mute (Ctrl+M)"
                                }
                                .into(),
                            )
                        })
                        .into()
                    }
                }),
            )
            .when(self.social.room.is_some(), |el| {
                el.child(
                    bar_icon_btn(
                        "bar-listen-together",
                        Icon::Person,
                        17.,
                        32.,
                        palette().accent,
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.open_listening_room();
                            cx.notify();
                        }),
                    )
                    .tooltip(control_tooltip("Listen Together session")),
                )
            })
            .child(vol_bar)
            .when(!compact, |el| {
                el.child(
                    div()
                        .w(px(34.))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(text_px(11.5))
                        .text_color(rgb(if dragging_vol {
                            palette().text
                        } else {
                            palette().dim
                        }))
                        .child(format!("{:.0}%", self.volume * 100.)),
                )
            });

        div()
            .w_full()
            .h(px(78.))
            .flex_shrink_0()
            .px(px(if compact { 14. } else { 24. }))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(palette().chrome), 0.),
                linear_color_stop(rgb(palette().shell), 1.),
            ))
            .border_t_1()
            .border_color(rgba(0xffffff14))
            .flex()
            .items_center()
            .gap(px(if compact { 12. } else { 20. }))
            .child(left)
            .child(center)
            .child(right)
            .into_any_element()
    }
}

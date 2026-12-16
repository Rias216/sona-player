use super::*;

#[derive(Default)]
pub(crate) struct QueueMotion {
    rows: [motion::RowReflow<Track>; 2],
    keys: [Vec<u64>; 2],
    pub(super) drag: Option<QueueDrag>,
    pub(super) cancelled_press: bool,
    headings: [MeasuredReveal; 2],
    tools: Reveal,
    can_shuffle: bool,
    now_playing: MeasuredReveal,
    current: Option<Track>,
    upcoming_label: String,
    endless_label: bool,
}

pub(super) struct QueueDrag {
    source: (usize, usize),
    target: (usize, usize),
    pub(super) id: String,
    pub(super) pointer: motion::DragPointer,
    grab_offset: Pixels,
    section_tops: [Pixels; 2],
    counts: [usize; 2],
    top: Pixels,
}

impl QueueDrag {
    pub(super) fn source_index(&self) -> usize {
        self.source.0 * self.counts[0] + self.source.1
    }

    fn locate(&mut self, scroll: &gpui::ScrollHandle) {
        let height = px(TRACK_ROW_HEIGHT);
        let viewport_top = -scroll.offset().y;
        let viewport_end = viewport_top + (scroll.bounds().size.height - height).max(px(0.));
        let y = self.pointer.position.y - scroll.bounds().top() + viewport_top;
        let first = usize::from(self.counts[0] == 0);
        let last = usize::from(self.counts[1] > 0);
        let end = (self.section_tops[last] + height * (self.counts[last] - 1))
            .max(self.section_tops[first]);
        self.top = (y - self.grab_offset)
            .clamp(self.section_tops[first], end)
            .clamp(viewport_top, viewport_end);
        let center = self.top + height * 0.5;
        // Use the original section boundaries as the lists resize around the dragged row.
        let boundary =
            (self.section_tops[0] + height * self.counts[0] + self.section_tops[1]) * 0.5;
        let section = if first == last {
            first
        } else {
            usize::from(center >= boundary)
        };
        let origin = self.destination_top(section);
        let index = ((center - origin) / height).floor().max(0.) as usize;
        self.target = (section, index.min(self.counts[section] - 1));
    }

    fn destination_top(&self, section: usize) -> Pixels {
        self.section_tops[section]
            - px(TRACK_ROW_HEIGHT) * usize::from(self.source.0 == 0 && section == 1)
    }

    fn position(&self, section: usize, index: usize, section_top: Pixels) -> (Pixels, bool) {
        if self.source == (section, index) {
            return (self.top - section_top, true);
        }
        let index = index - usize::from(self.source.0 == section && index > self.source.1);
        let index = index + usize::from(self.target.0 == section && index >= self.target.1);
        (px(TRACK_ROW_HEIGHT) * index, false)
    }
}

impl Desk {
    pub(super) fn start_queue_drag(&mut self, index: usize, position: Point<Pixels>) {
        self.queue_motion.cancelled_press = false;
        let counts = [self.queue.len(), self.upcoming.len()];
        let section = usize::from(index >= counts[0]);
        let row = index - section * counts[0];
        let Some(track) = self.track_at(Page::Queue, index) else {
            return;
        };
        let Some(top) = self.track_rows_top[section] else {
            return;
        };
        let row_top = self.queue_motion.rows[section]
            .row_top(row)
            .unwrap_or_else(|| px(TRACK_ROW_HEIGHT) * row);
        let top = top + row_top;
        self.queue_motion.drag = Some(QueueDrag {
            source: (section, row),
            target: (section, row),
            id: track.id.clone(),
            pointer: motion::DragPointer::new(position),
            grab_offset: position.y - self.scroll.bounds().top() - self.scroll.offset().y - top,
            section_tops: self.track_rows_top.map(|top| top.unwrap_or_default()),
            counts,
            top,
        });
    }

    pub(crate) fn cancel_queue_drag(&mut self) -> bool {
        if self.queue_motion.drag.take().is_some() {
            self.queue_motion.cancelled_press = true;
            true
        } else {
            false
        }
    }

    pub(super) fn finish_queue_drag(&mut self, position: Point<Pixels>) -> bool {
        self.queue_motion.cancelled_press = false;
        let Some(mut drag) = self.queue_motion.drag.take() else {
            return false;
        };
        if !drag.pointer.active {
            return false;
        }
        if self.scroll.bounds().contains(&position) && self.queue_drag_is_valid(&drag) {
            drag.pointer.position = position;
            drag.locate(&self.scroll);
            let to = drag.target.0 * drag.counts[0] + drag.target.1;
            if let Some(target) = self.track_at(Page::Queue, to) {
                let target_id = target.id.clone();
                self.move_queue_track(drag.source_index(), &drag.id, to, &target_id);
                if drag.source.0 != drag.target.0 {
                    self.queue_motion.rows = Default::default();
                    let (section, index) = drag.target;
                    let top = drag.top - drag.destination_top(section);
                    self.queue_motion.rows[section].arrive_at(index, top);
                }
            }
        }
        true
    }

    fn queue_drag_is_valid(&self, drag: &QueueDrag) -> bool {
        drag.counts == [self.queue.len(), self.upcoming.len()]
            && self
                .track_at(Page::Queue, drag.source_index())
                .is_some_and(|track| track.id == drag.id)
    }

    fn update_queue_drag(&mut self, window: &Window) {
        if self
            .queue_motion
            .drag
            .as_ref()
            .is_some_and(|drag| !self.queue_drag_is_valid(drag))
        {
            self.cancel_queue_drag();
        }
        let Some(drag) = self
            .queue_motion
            .drag
            .as_mut()
            .filter(|drag| drag.pointer.active)
        else {
            return;
        };
        drag.pointer.scroll_at_edge(&self.scroll, window);
        drag.locate(&self.scroll);
    }

    pub(super) fn render_queue_body(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.update_queue_drag(window);
        let reduced = self.library.data.lyrics.reduce_motion;
        let queued = self.size_of(Page::Queue);
        if queued > 0 {
            self.queue_motion.can_shuffle = self.queue.len() > 1 || self.upcoming.len() > 1;
        }
        let tools = self.queue_motion.tools.update(queued > 0, reduced, window);
        let mut body = div().flex().flex_col().pb_6();

        body = body.child(
            div()
                .px_6()
                .pt_2()
                .pb_4()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(32.))
                        .line_height(px(40.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette().heading))
                        .child("Queue"),
                )
                .when_some(tools, |el, amount| {
                    el.child(motion::pointer_events(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .opacity(amount)
                            .when(self.queue_motion.can_shuffle, |el| {
                                el.child(
                                    action_button(
                                        "shuffle-queue",
                                        "Shuffle",
                                        Some(Icon::Shuffle),
                                        ButtonTone::Secondary,
                                        cx.listener(|s, _, _, cx| {
                                            fastrand::shuffle(&mut s.queue);
                                            fastrand::shuffle(&mut s.upcoming);
                                            s.sync_preload();
                                            s.show_action_notice("Queue shuffled", cx);
                                            cx.notify();
                                        }),
                                    )
                                    .when(queued > 0, keyboard_control),
                                )
                            })
                            .child(
                                action_button(
                                    "clear-queue",
                                    "Clear queue",
                                    Some(Icon::Trash),
                                    ButtonTone::Secondary,
                                    cx.listener(|s, _, _, cx| {
                                        s.dialog = Some(Dialog::Confirm(Confirmation::ClearQueue));
                                        cx.notify();
                                    }),
                                )
                                .when(queued > 0, keyboard_control),
                            ),
                        queued > 0 && amount > 0.,
                    ))
                }),
        );

        let playing = self.state.track.is_some();
        if let Some(track) = self.state.track.clone() {
            self.queue_motion.current = Some(track);
        }
        let playing_amount = self
            .queue_motion
            .now_playing
            .update(playing, reduced, window);
        if let Some((current, amount)) = self.queue_motion.current.clone().zip(playing_amount) {
            let menu_track = current.clone();
            let cover = self.covers.get(&current, window, cx);
            let current_artists =
                Self::artist_links("queue-current-artists", &current.credits_cow(), cx);
            let key = crate::core::app::key_hash(&current.id);
            let now_playing = div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_6()
                        .pb_2()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(palette().muted))
                        .child("Now playing"),
                )
                .child(motion::reveal(
                    ("queue-current-track", key),
                    div()
                        .id("queue-current")
                        .mx_4()
                        .mb_4()
                        .p_2()
                        .rounded_md()
                        .bg(rgb(palette().elevated))
                        .flex()
                        .items_center()
                        .gap_3()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                s.dialog =
                                    Some(Dialog::Track(menu_track.clone(), None, event.position));
                                cx.notify();
                            }),
                        )
                        .child(cover_tile(cover, 44., 4.))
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
                                        .text_color(rgb(palette().accent))
                                        .truncate()
                                        .child(current.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(palette().muted))
                                        .child(current_artists),
                                ),
                        ),
                    reduced,
                ));
            body = body.child(self.queue_motion.now_playing.render(
                "queue-now-playing",
                now_playing,
                amount,
                playing,
                reduced,
            ));
        } else {
            self.queue_motion.current = None;
        }

        if !self.upcoming.is_empty() {
            let from_title = self.page_title(self.context);
            self.queue_motion.endless_label = self.shuffle == ShuffleMode::Endless;
            self.queue_motion.upcoming_label = if self.queue_motion.endless_label {
                "Endless Shuffle · Adapting to your session".to_owned()
            } else {
                format!("Next from: {from_title}")
            };
        }
        let manual = self.render_queue_section(0, compact, reduced, window, cx);
        let upcoming = self.render_queue_section(1, compact, reduced, window, cx);
        let empty = manual.is_none() && upcoming.is_none();
        body = body.children(manual).children(upcoming);

        if empty {
            body = body.child(motion::reveal(
                "queue-empty-message",
                div()
                    .px_6()
                    .py_8()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(div().text_sm().text_color(rgb(palette().muted)).child(
                        if playing_amount.is_some() {
                            "Nothing up next. Add songs from any song’s menu."
                        } else {
                            "Nothing queued yet. Play a playlist or add songs from Search."
                        },
                    ))
                    .child(self.find_music_button(cx)),
                reduced,
            ));
        }

        body.into_any_element()
    }

    fn render_queue_section(
        &mut self,
        section: usize,
        compact: bool,
        reduced: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let upcoming = section == 1;
        let dirty = if upcoming {
            self.upcoming.take_dirty()
        } else {
            self.queue.take_dirty()
        };
        let source = if upcoming {
            &self.upcoming
        } else {
            &self.queue
        };
        let open = !source.is_empty();
        let offset = if upcoming { self.queue.len() } else { 0 };
        let height = px(TRACK_ROW_HEIGHT);
        let scroll = self.scroll.clone();
        let range = visible_track_rows(
            usize::MAX,
            self.track_rows_top[section].unwrap_or_default(),
            height,
            &scroll,
        );
        let keys = &mut self.queue_motion.keys[section];
        let changed = dirty || keys.len() != source.len();
        if changed {
            keys.clear();
            let mut occurrences = HashMap::with_capacity(source.len());
            keys.extend(source.iter().map(|track| {
                let occurrence = occurrences.entry(track.id.as_str()).or_insert(0_usize);
                let key = std::hash::BuildHasher::hash_one(
                    &std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(),
                    (track.id.as_str(), *occurrence),
                );
                *occurrence += 1;
                key
            }));
        }
        let drag = self
            .queue_motion
            .drag
            .as_ref()
            .filter(|drag| drag.pointer.active);
        let section_top = self.track_rows_top[section].unwrap_or_default();
        let position = |index| {
            drag.map_or((height * index, false), |drag| {
                drag.position(section, index, section_top)
            })
        };
        let arrangement = drag.map(|drag| motion::RowArrangement {
            count: source.len() - usize::from(drag.source.0 == section)
                + usize::from(drag.target.0 == section),
            position: &position,
        });
        let rows = &mut self.queue_motion.rows[section];
        let layout = if !changed
            && arrangement.is_none()
            && let Some(layout) = rows.settled_rows(source, keys, height, range.clone())
        {
            layout
        } else {
            rows.arrange(
                keys.iter().copied().zip(source.iter().cloned()),
                &motion::RowGeometry {
                    height,
                    gap: px(0.),
                    duration: motion::REORDER_DURATION,
                },
                Some(height * range.start..height * range.end),
                reduced,
                window,
                arrangement,
            )
        };
        let heading = &mut self.queue_motion.headings[section];
        let amount = heading.update(open, reduced, window);
        if amount.is_none() && layout.extent() <= px(0.) {
            return None;
        }
        let heading_label = if upcoming {
            self.queue_motion.upcoming_label.clone()
        } else {
            "Next in queue".into()
        };
        let heading = amount.map(|amount| {
            heading.render(
                if upcoming {
                    "queue-upcoming-heading"
                } else {
                    "queue-manual-heading"
                },
                div()
                    .px_6()
                    .when(upcoming, |el| el.pt_3())
                    .pb_2()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(if upcoming && self.queue_motion.endless_label {
                        palette().accent
                    } else {
                        palette().muted
                    }))
                    .child(heading_label),
                amount,
                false,
                reduced,
            )
        });
        let rows = layout
            .render(|_, index, track| {
                self.render_track_row(offset + index, track, compact, window, cx)
            })
            .id(if upcoming {
                "queue-upcoming-rows"
            } else {
                "queue-manual-rows"
            });
        let desk = cx.entity();
        let list = div()
            .on_children_prepainted(move |bounds, window, cx| {
                if let Some(bounds) = bounds.first() {
                    let top = bounds.top() - scroll.bounds().top() - scroll.offset().y;
                    desk.update(cx, |desk, _| desk.track_rows_top[section] = Some(top));
                    if visible_track_rows(usize::MAX, top, height, &scroll) != range {
                        window.request_animation_frame();
                    }
                }
            })
            .child(rows);
        Some(div().flex().flex_col().children(heading).child(list))
    }
}

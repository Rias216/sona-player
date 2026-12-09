use super::{Page, Sona, caption, control, emblem, icon, motion, palette, pill, surface, title};
use crate::{
    history::{self, Overview},
    library::OverviewPanel,
    media,
};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use std::{f32::consts::TAU, sync::Arc};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ProfileLayout {
    order: Vec<OverviewPanel>,
    compact: Vec<OverviewPanel>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ProfileTab {
    #[default]
    Overview,
    Activity,
    Library,
    Insights,
}

impl ProfileTab {
    const ALL: [Self; 4] = [
        Self::Overview,
        Self::Activity,
        Self::Library,
        Self::Insights,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Activity => "Activity",
            Self::Library => "Library",
            Self::Insights => "Insights",
        }
    }
}

pub(super) struct Profile {
    overview: Overview,
    genres: Vec<(String, u64)>,
    tab: ProfileTab,
    days: Option<u64>,
    loaded_days: Option<Option<u64>>,
    request: u64,
    activity_time: bool,
    activity_point: Option<usize>,
    habit_point: Option<(usize, usize)>,
    genre_point: Option<usize>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            overview: Overview::default(),
            genres: Vec::new(),
            tab: ProfileTab::Overview,
            days: Some(7),
            loaded_days: None,
            request: 0,
            activity_time: false,
            activity_point: None,
            habit_point: None,
            genre_point: None,
        }
    }
}

fn listening_duration(milliseconds: u64) -> String {
    let minutes = milliseconds / 60_000;
    if minutes >= 60 {
        format!("{}h {}m", minutes / 60, minutes % 60)
    } else if minutes > 0 || milliseconds == 0 {
        format!("{minutes} min")
    } else {
        format!("{} sec", (milliseconds / 1_000).max(1))
    }
}

fn activity_chart(values: Vec<f32>, active: Option<usize>) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            if !bounds.intersects(&window.content_mask().bounds) {
                return;
            }
            let colors = palette();
            let origin = bounds.origin + point(px(4.), px(4.));
            let width = (bounds.size.width - px(8.)).max(px(0.));
            let height = (bounds.size.height - px(8.)).max(px(0.));
            let bottom = origin.y + height;
            let points: Vec<_> = values
                .iter()
                .enumerate()
                .map(|(index, &value)| {
                    let fraction = (index as f32 + 0.5) / values.len() as f32;
                    point(origin.x + width * fraction, bottom - height * value)
                })
                .collect();
            for step in 0..=4 {
                let y = origin.y + height * (step as f32 * 0.25);
                window.paint_quad(fill(
                    Bounds::new(point(origin.x, y), size(width, px(1.))),
                    super::motion::rgba_f32(colors.outline, if step == 4 { 0.85 } else { 0.40 }),
                ));
            }
            let [Some(first), Some(last)] = [points.first(), points.last()] else {
                return;
            };
            let trace = |path: &mut PathBuilder| {
                path.move_to(point(origin.x, first.y));
                path.line_to(*first);
                for pair in points.windows(2) {
                    let [from, to] = [pair[0], pair[1]];
                    let x = (from.x + to.x) * 0.5;
                    path.cubic_bezier_to(to, point(x, from.y), point(x, to.y));
                }
                path.line_to(point(origin.x + width, last.y));
            };
            let mut area = PathBuilder::fill();
            trace(&mut area);
            area.line_to(point(origin.x + width, bottom));
            area.line_to(point(origin.x, bottom));
            area.close();
            if let Ok(area) = area.build() {
                window.paint_path(
                    area,
                    linear_gradient(
                        180.,
                        linear_color_stop(super::motion::rgba_f32(colors.accent, 0.32), 0.),
                        linear_color_stop(super::motion::rgba_f32(colors.accent, 0.035), 1.),
                    ),
                );
            }
            let mut line = PathBuilder::stroke(px(1.8));
            trace(&mut line);
            if let Ok(line) = line.build() {
                window.paint_path(line, rgb(colors.accent));
            }
            if let Some(selected) = active.and_then(|index| points.get(index)) {
                window.paint_quad(fill(
                    Bounds::new(point(selected.x, origin.y), size(px(1.), height)),
                    super::motion::rgba_f32(colors.accent, 0.48),
                ));
                window.paint_quad(quad(
                    Bounds::centered_at(*selected, size(px(8.), px(8.))),
                    Corners::all(px(4.)),
                    rgb(colors.accent),
                    Edges::all(px(1.)),
                    rgb(colors.surface),
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .inset_0()
}

impl Sona {
    fn profile_activity(&self, compact: bool, cx: &Context<Self>) -> Div {
        let overview = &self.profile.overview;
        let show_time = self.profile.activity_time;
        let samples: Vec<_> = overview
            .activity
            .iter()
            .map(|bucket| {
                if show_time {
                    bucket.elapsed_ms
                } else {
                    bucket.plays
                }
            })
            .collect();
        let peak = samples.iter().copied().max().unwrap_or_default();
        let scale = if overview.activity_interval > 1 {
            format!("{}-day intervals", overview.activity_interval)
        } else {
            "Daily totals".into()
        };
        let active = self.profile.activity_point;
        let selected = active.and_then(|index| samples.get(index)).map(|&value| {
            if show_time {
                listening_duration(value)
            } else {
                format!("{value} echoes")
            }
        });
        let top_label = if show_time {
            listening_duration(peak)
        } else {
            peak.to_string()
        };
        surface()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .child(title("Echo activity", 18.))
                            .child(caption(selected.unwrap_or(scale)).text_size(px(12.))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .children([(false, "Echoes"), (true, "Time")].map(|(time, label)| {
                                super::choice_chip(label, show_time == time)
                                    .text_size(px(12.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.profile.activity_time = time;
                                        crate::media::haptic(0);
                                        cx.notify();
                                    }))
                            })),
                    ),
            )
            .when(peak == 0, |panel| {
                panel.child(caption("No listening activity in this period").py_3())
            })
            .when(peak > 0, |panel| {
                panel
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(if compact { 74. } else { 120. }))
                            .child(
                                div()
                                    .flex_none()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .justify_between()
                                    .child(caption(top_label).text_size(px(11.)))
                                    .child(caption("0").text_size(px(11.))),
                            )
                            .child(
                                div()
                                    .relative()
                                    .h_full()
                                    .flex()
                                    .flex_1()
                                    .px_1()
                                    .child(activity_chart(
                                        samples
                                            .iter()
                                            .map(|&value| value as f32 / peak as f32)
                                            .collect(),
                                        active,
                                    ))
                                    .children((0..samples.len()).map(|index| {
                                        div()
                                            .id(("activity-point", index))
                                            .flex_1()
                                            .h_full()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.profile.activity_point =
                                                    (active != Some(index)).then_some(index);
                                                crate::media::haptic(0);
                                                cx.notify();
                                            }))
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(caption("Earlier"))
                            .child(caption("Today")),
                    )
            })
    }

    pub(super) fn refresh_profile(&mut self, cx: &mut Context<Self>) {
        let Some(directory) = self.directory.clone() else {
            return;
        };
        self.profile.request += 1;
        let request = self.profile.request;
        let days = self.profile.days;
        let remote = self.saved.device.as_ref().map_or_else(Vec::new, |device| {
            device.history.values().cloned().collect()
        });
        let recent = self.saved.recent.clone();
        let liked = self.saved.liked.clone();
        let taste = self.saved.taste.clone();
        let task = cx.background_spawn(async move {
            let [mut overview] = history::synced_overviews(
                &directory,
                remote.iter().map(std::sync::Arc::as_ref),
                [days],
            );
            let transitions = history::transition_mix(
                &directory,
                &remote,
                crate::ranking::Inputs {
                    recent: &recent,
                    liked: &liked,
                    taste: &taste,
                },
            );
            let mut genres = std::collections::HashMap::new();
            for (track, count) in &overview.top_tracks {
                let credits = track.credits_cow();
                let name = credits
                    .first()
                    .map_or(track.artist.as_str(), |credit| credit.name.as_str());
                let artist = crate::ranking::identity(name);
                if let Some(tag) = crate::ranking::artist_genres_for(&artist, &taste).next() {
                    *genres.entry(tag.to_owned()).or_insert(0_u64) += u64::from(*count);
                }
            }
            overview.top_tracks.truncate(10);
            let mut genres: Vec<_> = genres.into_iter().collect();
            genres.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            if genres.len() > 6 {
                let other = genres.drain(5..).map(|(_, count)| count).sum();
                genres.push(("Other genres".into(), other));
            }
            (overview, transitions, genres)
        });
        cx.spawn(async move |entity, cx| {
            let (overview, transitions, genres) = task.await;
            let _ = entity.update(cx, |this, cx| {
                if this.profile.request != request {
                    return;
                }
                let mut recent = overview.recent.clone();
                for track in &this.saved.recent {
                    if recent.len() >= 100 {
                        break;
                    }
                    if recent.iter().all(|candidate| candidate.id != track.id) {
                        recent.push(track.clone());
                    }
                }
                this.saved.recent = recent;
                this.refresh_home_artist(cx);
                this.profile.overview = overview;
                this.profile.loaded_days = Some(days);
                this.profile.genre_point = this.profile.genre_point.filter(|&index| {
                    this.profile.genres.get(index).map(|(label, _)| label)
                        == genres.get(index).map(|(label, _)| label)
                });
                this.profile.genres = genres;
                this.discovery.transitions = transitions;
                this.rebuild_discovery();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn save_listener_name(&mut self, cx: &mut Context<Self>) {
        if self.current_page() != Some(Page::ProfileEdit) {
            return;
        }
        self.saved.listener_name = self
            .listener_name
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(48)
            .collect();
        if let Some(device) = &mut self.saved.device {
            device.settings.name_at =
                crate::device_sync::now().max(device.settings.name_at.saturating_add(1));
        }
        self.save(cx);
        gpui_mobile::hide_keyboard();
        self.back();
        cx.notify();
    }

    pub(super) fn profile_editor(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(caption("Display name"))
            .child(self.listener_name.clone())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        pill("choose-avatar", "Choose avatar", "icons/person.svg", false)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_profile_art(1, cx))),
                    )
                    .child(
                        pill(
                            "choose-banner",
                            "Choose background",
                            "icons/edit.svg",
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.choose_profile_art(2, cx))),
                    ),
            )
            .when(self.saved.local_art.is_some(), |row| {
                row.child(
                    pill(
                        "reset-profile-art",
                        "Restore profile artwork",
                        "icons/repeat.svg",
                        false,
                    )
                    .self_start()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.saved.local_art = None;
                        this.update_device_art();
                        this.save(cx);
                        cx.notify();
                    })),
                )
            })
            .child(
                pill("save-listener", "Save", "icons/check.svg", true)
                    .self_start()
                    .on_click(cx.listener(|this, _, _, cx| this.save_listener_name(cx))),
            )
            .into_any_element()
    }

    fn choose_profile_art(&mut self, purpose: i32, cx: &mut Context<Self>) {
        self.image_request = self.image_request.wrapping_add(1);
        if crate::media::pick_image(purpose, self.image_request).is_err() {
            self.message = Some("Could not open Android’s image picker".into());
            cx.notify();
        }
    }

    pub(super) fn receive_profile_art(
        &mut self,
        purpose: i32,
        request: u64,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        if self.current_page() != Some(Page::ProfileEdit) || !matches!(purpose, 1 | 2) {
            return;
        }
        let work = cx.background_spawn(async move {
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            let image = crate::social::prepare_share_attachment(&bytes)?;
            Ok::<_, anyhow::Error>(STANDARD.encode(image.bytes()))
        });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |this, cx| {
                if this.image_request != request || this.current_page() != Some(Page::ProfileEdit) {
                    return;
                }
                match result {
                    Ok(image) => {
                        let art = this.saved.local_art.get_or_insert_with(Default::default);
                        if purpose == 1 {
                            art.avatar = image;
                        } else {
                            art.banner = image;
                            art.position = [5000; 2];
                        }
                        this.update_device_art();
                        this.save(cx);
                        this.message = Some("Profile artwork saved".into());
                    }
                    Err(error) => this.message = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn profile_banner(&self, cx: &Context<Self>) -> Div {
        let ink = palette().background;
        div()
            .relative()
            .w_full()
            .h(px(178.))
            .overflow_hidden()
            .child(
                div().absolute().size_full().child(
                    self.device_banner()
                        .map(IntoElement::into_any_element)
                        .unwrap_or_else(|| {
                            img("profile-banner.jpg")
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .into_any_element()
                        }),
                ),
            )
            .child(div().absolute().size_full().bg(linear_gradient(
                180.,
                linear_color_stop(motion::rgba_f32(ink, 0.10), 0.16),
                linear_color_stop(rgb(ink), 1.),
            )))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(36.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgb(ink), 0.),
                        linear_color_stop(motion::rgba_f32(ink, 0.), 1.),
                    )),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .items_end()
                    .gap_3()
                    .px(px(super::PAGE_GUTTER))
                    .pb_2()
                    .child(
                        div()
                            .size(px(62.))
                            .flex_none()
                            .rounded_full()
                            .border_1()
                            .border_color(rgba(0xffffff50))
                            .bg(rgb(palette().glow))
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .child(self.device_avatar().map_or_else(
                                || {
                                    svg()
                                        .path("sona-logo.svg")
                                        .w(px(49.))
                                        .h(px(34.))
                                        .text_color(rgb(palette().accent))
                                        .into_any_element()
                                },
                                IntoElement::into_any_element,
                            )),
                    )
                    .child(
                        title(
                            if self.saved.listener_name.is_empty() {
                                "Your profile".to_owned()
                            } else {
                                self.saved.listener_name.clone()
                            },
                            30.,
                        )
                        .min_w_0()
                        .flex_1()
                        .line_height(px(37.))
                        .pb_2()
                        .text_color(rgb(0xfffaff))
                        .truncate(),
                    )
                    .child(
                        control("edit-profile", "icons/edit.svg", 0xfffaff)
                            .bg(rgba(0x151219d8))
                            .border_1()
                            .border_color(rgba(0xffffff2d))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let name = this.saved.listener_name.clone();
                                this.listener_name
                                    .update(cx, |field, cx| field.set_value(name, cx));
                                media::haptic(0);
                                this.open(Page::ProfileEdit);
                                cx.notify();
                            })),
                    ),
            )
    }

    fn select_profile_tab(&mut self, tab: ProfileTab, cx: &mut Context<Self>) {
        if self.profile.tab != tab {
            media::haptic(0);
            self.profile.tab = tab;
            self.tab_scroll_follow.cancel();
            self.tab_scrolls[super::Tab::Profile.index() as usize]
                .set_offset(point(px(0.), px(0.)));
            cx.notify();
        }
    }

    fn profile_tabs(&self, cx: &Context<Self>) -> Div {
        let colors = palette();
        surface()
            .relative()
            .h(px(47.))
            .p(px(3.))
            .flex()
            .items_center()
            .child(
                div()
                    .absolute()
                    .inset(px(3.))
                    .child(motion::sliding_pill_rail(
                        "profile-section-indicator",
                        self.profile.tab as usize,
                        ProfileTab::ALL.len(),
                        None,
                        36.,
                        rgb(colors.active).into(),
                    )),
            )
            .children(ProfileTab::ALL.map(|tab| {
                let active = tab == self.profile.tab;
                div()
                    .id(("profile-tab", tab as usize))
                    .relative()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if active { colors.accent } else { colors.muted }))
                    .child(tab.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.select_profile_tab(tab, cx)))
            }))
    }

    fn profile_period(&self, cx: &Context<Self>) -> Div {
        let periods = [
            (Some(7), "7 days"),
            (Some(30), "30 days"),
            (None, "All time"),
        ];
        let index = periods
            .iter()
            .position(|(days, _)| *days == self.profile.days)
            .unwrap_or(0);
        let colors = palette();
        surface()
            .relative()
            .flex_1()
            .h(px(44.))
            .p(px(3.))
            .flex()
            .items_center()
            .child(
                div()
                    .absolute()
                    .inset(px(3.))
                    .child(motion::sliding_pill_rail(
                        "profile-period-rail",
                        index,
                        periods.len(),
                        None,
                        34.,
                        rgb(colors.accent).into(),
                    )),
            )
            .children(periods.map(|(days, name)| {
                let active = days == self.profile.days;
                div()
                    .id(name)
                    .relative()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if active {
                        colors.on_accent
                    } else {
                        colors.muted
                    }))
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.profile.days != days {
                            media::haptic(0);
                            this.profile.days = days;
                            this.profile.activity_point = None;
                            this.profile.habit_point = None;
                            this.profile.genre_point = None;
                            this.refresh_profile(cx);
                            cx.notify();
                        }
                    }))
            }))
    }

    fn profile_metrics(&self, wide: bool) -> Div {
        let overview = &self.profile.overview;
        let metrics = [
            (overview.plays.to_string(), "Echoes", "icons/radio.svg"),
            (
                overview.unique_tracks.to_string(),
                "Unique tracks",
                "icons/note.svg",
            ),
            (
                overview.unique_artists.to_string(),
                "Unique artists",
                "icons/person.svg",
            ),
            (
                listening_duration(overview.elapsed_ms),
                "Listening time",
                "icons/clock.svg",
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(metrics.chunks(if wide { 4 } else { 2 }).map(|row| {
                div()
                    .flex()
                    .gap_2()
                    .children(row.iter().map(|(value, label, glyph)| {
                        surface()
                            .flex_1()
                            .min_w_0()
                            .h(px(64.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(emblem(glyph, 32., false))
                            .child(
                                div()
                                    .min_w_0()
                                    .child(
                                        title(
                                            value.clone(),
                                            if value.chars().count() > 8 { 18. } else { 22. },
                                        )
                                        .line_height(px(26.))
                                        .truncate(),
                                    )
                                    .child(caption(*label).text_size(px(12.)).truncate()),
                            )
                    }))
            }))
    }

    fn profile_habit(&self, compact: bool, cx: &Context<Self>) -> Div {
        const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        let hours = self.profile.overview.weekday_hours;
        let max = hours.iter().flatten().copied().max().unwrap_or_default();
        let selected = self.profile.habit_point;
        let cell_h = if compact { 8. } else { 12. };
        let row_step = cell_h + 4.;
        let height = 7. * row_step - 4.;
        let view = cx.entity();
        let detail = selected.map_or_else(
            || "Listening time by weekday and hour".to_owned(),
            |(day, hour)| {
                format!(
                    "{} {:02}:00 · {}",
                    DAYS[day],
                    hour,
                    listening_duration(hours[day][hour])
                )
            },
        );
        surface()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(OverviewPanel::Habit.title(), 18.))
            .child(caption(detail))
            .when(max == 0, |panel| {
                panel.child(caption("No listening time in this period").py_3())
            })
            .when(max > 0, |panel| {
                let heatmap = canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, _| {
                        if !bounds.intersects(&window.content_mask().bounds) {
                            return;
                        }
                        let colors = palette();
                        let cell_w = ((f32::from(bounds.size.width) - 46.) / 24.).max(1.);
                        for (day, row) in hours.iter().enumerate() {
                            for (hour, &played) in row.iter().enumerate() {
                                let intensity = if played == 0 {
                                    0.
                                } else {
                                    0.22 + 0.78 * (played as f32 / max as f32).sqrt()
                                };
                                let active = selected == Some((day, hour));
                                window.paint_quad(quad(
                                    Bounds::new(
                                        bounds.origin
                                            + point(
                                                px(hour as f32 * (cell_w + 2.)),
                                                px(day as f32 * row_step),
                                            ),
                                        size(px(cell_w), px(cell_h)),
                                    ),
                                    Corners::all(px(2.)),
                                    rgb(super::theme::mix_color(
                                        colors.active,
                                        colors.accent,
                                        intensity,
                                    )),
                                    Edges::all(px(if active { 1. } else { 0. })),
                                    rgb(colors.text),
                                    BorderStyle::Solid,
                                ));
                            }
                        }
                        let view = view.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble
                                || !hitbox.is_hovered(window)
                                || !bounds.contains(&event.position)
                            {
                                return;
                            }
                            let at = event.position - bounds.origin;
                            let hour = (f32::from(at.x) / (cell_w + 2.)) as usize;
                            let day = (f32::from(at.y) / row_step) as usize;
                            if day < DAYS.len() && hour < 24 {
                                let _ = view.update(cx, |this, cx| {
                                    this.profile.habit_point =
                                        (selected != Some((day, hour))).then_some((day, hour));
                                    media::haptic(0);
                                    cx.notify();
                                });
                            }
                        });
                    },
                )
                .flex_1()
                .h(px(height));
                panel
                    .child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .items_start()
                            .child(
                                div()
                                    .w(px(29.))
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(DAYS.map(|day| {
                                        caption(day)
                                            .h(px(cell_h))
                                            .line_height(px(cell_h))
                                            .text_size(px(if compact { 8.5 } else { 10. }))
                                    })),
                            )
                            .child(heatmap),
                    )
                    .child(
                        div().ml(px(34.)).flex().justify_between().children(
                            ["00:00", "06:00", "12:00", "18:00", "23:00"]
                                .map(|time| caption(time).text_size(px(10.))),
                        ),
                    )
            })
    }

    fn profile_genres(&self, compact: bool, cx: &Context<Self>) -> Div {
        let colors = [
            palette().accent,
            0x8bc9ff,
            0x7bd6c1,
            0xe6ad91,
            0xd39cd1,
            0x8c97b8,
        ];
        let genres = &self.profile.genres;
        let total: u64 = genres.iter().map(|(_, count)| count).sum();
        let selected = self.profile.genre_point;
        let display = selected.and_then(|index| genres.get(index));
        let side = if compact { 102. } else { 122. };
        surface()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(OverviewPanel::Genres.title(), 18.))
            .child(caption("Share of tagged echoes"))
            .when(total == 0, |panel| {
                panel.child(caption("Genre data appears as you listen").py_3())
            })
            .when(total > 0, |panel| {
                let mut start = -TAU / 4.;
                let arcs: Vec<_> = genres
                    .iter()
                    .zip(colors)
                    .map(|((_, count), color)| {
                        let sweep = TAU * (*count as f32 / total as f32);
                        let arc = (start, sweep, color);
                        start += sweep;
                        arc
                    })
                    .collect();
                let ring = canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let center = bounds.center();
                        let radius = bounds.size.width * 0.43;
                        let polar =
                            |angle: f32| center + point(radius * angle.cos(), radius * angle.sin());
                        for (index, &(start, sweep, color)) in arcs.iter().enumerate() {
                            let gap = if arcs.len() == 1 {
                                0.
                            } else {
                                (sweep * 0.13).min(0.04)
                            };
                            let start = start + gap;
                            let sweep = sweep - gap * 2.;
                            let r = point(radius, radius);
                            let mut ring = PathBuilder::stroke(px(8.));
                            ring.move_to(polar(start));
                            ring.arc_to(r, px(0.), false, true, polar(start + sweep * 0.5));
                            ring.arc_to(r, px(0.), false, true, polar(start + sweep));
                            if let Ok(path) = ring.build() {
                                let alpha = if selected.is_none_or(|active| active == index) {
                                    1.
                                } else {
                                    0.30
                                };
                                window.paint_path(path, motion::rgba_f32(color, alpha));
                            }
                        }
                    },
                )
                .absolute()
                .inset_0();
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .relative()
                                .size(px(side))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .child(ring)
                                .child(
                                    title(
                                        display.map_or(total, |(_, count)| *count).to_string(),
                                        24.,
                                    )
                                    .line_height(px(29.)),
                                )
                                .child(
                                    caption(if display.is_some() {
                                        "Echoes"
                                    } else {
                                        "Tagged echoes"
                                    })
                                    .text_size(px(10.)),
                                ),
                        )
                        .child(div().flex_1().min_w_0().flex().flex_col().children(
                            genres.iter().zip(colors).enumerate().map(
                                |(index, ((label, count), color))| {
                                    div()
                                        .id(("profile-genre", index))
                                        .h(px(if compact { 27. } else { 35. }))
                                        .px_2()
                                        .rounded(px(6.))
                                        .flex()
                                        .gap_2()
                                        .items_center()
                                        .when(selected == Some(index), |row| {
                                            row.bg(rgb(palette().active))
                                        })
                                        .child(
                                            div()
                                                .w(px(3.))
                                                .h(px(12.))
                                                .flex_none()
                                                .rounded_full()
                                                .bg(rgb(color)),
                                        )
                                        .child(
                                            title(label.clone(), 12.)
                                                .font_weight(FontWeight::MEDIUM)
                                                .min_w_0()
                                                .flex_1()
                                                .truncate(),
                                        )
                                        .child(
                                            caption(format!(
                                                "{:.0}%",
                                                *count as f32 / total as f32 * 100.
                                            ))
                                            .text_size(px(11.))
                                            .flex_none(),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.profile.genre_point =
                                                (selected != Some(index)).then_some(index);
                                            media::haptic(0);
                                            cx.notify();
                                        }))
                                },
                            ),
                        )),
                )
            })
    }

    fn profile_list_header(
        &self,
        panel: OverviewPanel,
        more: Option<ProfileTab>,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .h(px(44.))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(title(panel.title(), 18.))
            .when_some(more, |header, tab| {
                header.child(
                    div()
                        .id(("more-profile", panel as usize))
                        .h_full()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(12.))
                        .text_color(rgb(palette().muted))
                        .child("See all")
                        .child(icon("icons/forward.svg", palette().muted, 12.))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select_profile_tab(tab, cx)),
                        ),
                )
            })
    }

    fn profile_top_tracks(&self, limit: usize, overview: bool, cx: &Context<Self>) -> Div {
        let top = &self.profile.overview.top_tracks;
        let tracks: Arc<[_]> = top.iter().map(|(track, _)| track.clone()).collect();
        surface()
            .px_3()
            .pt_1()
            .child(self.profile_list_header(
                OverviewPanel::Tracks,
                (overview && top.len() > limit).then_some(ProfileTab::Library),
                cx,
            ))
            .when(top.is_empty(), |card| {
                card.child(caption("No tracks in this period").pb_3())
            })
            .children(
                top.iter()
                    .take(limit)
                    .enumerate()
                    .map(|(index, (track, count))| {
                        let tracks = tracks.clone();
                        self.track_row(
                            track,
                            index,
                            false,
                            Some(echo_count(u64::from(*count))),
                            move |this| this.send_tracks("replace", &tracks, index),
                            cx,
                        )
                    }),
            )
    }

    fn profile_top_artists(&self, limit: usize, overview: bool, cx: &Context<Self>) -> Div {
        let artists = &self.profile.overview.top_artists;
        surface()
            .px_3()
            .pt_1()
            .child(self.profile_list_header(
                OverviewPanel::Artists,
                (overview && artists.len() > limit).then_some(ProfileTab::Library),
                cx,
            ))
            .when(artists.is_empty(), |card| {
                card.child(caption("No artists in this period").pb_3())
            })
            .children(
                artists
                    .iter()
                    .take(limit)
                    .enumerate()
                    .map(|(index, (name, count))| {
                        let name = name.clone();
                        div()
                            .id(("top-artist", index))
                            .h(px(52.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(index > 0, |row| {
                                row.border_t_1().border_color(rgb(palette().border))
                            })
                            .child(
                                caption((index + 1).to_string())
                                    .text_size(px(11.))
                                    .w(px(20.)),
                            )
                            .child(emblem("icons/person.svg", 29., false).rounded_full())
                            .child(title(name.clone(), 14.).min_w_0().flex_1().truncate())
                            .child(caption(echo_count(*count)).text_size(px(11.)).flex_none())
                            .child(icon("icons/forward.svg", palette().muted, 12.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.artist(String::new(), name.clone(), cx);
                                cx.notify();
                            }))
                    }),
            )
    }

    fn profile_echo_history(&self, limit: usize, overview: bool, cx: &Context<Self>) -> Div {
        let echoes = &self.profile.overview.echoes;
        let queue: Arc<[_]> = echoes.iter().map(|(track, _)| track.clone()).collect();
        surface()
            .px_3()
            .pt_1()
            .child(self.profile_list_header(
                OverviewPanel::History,
                (overview && echoes.len() > limit).then_some(ProfileTab::Activity),
                cx,
            ))
            .when(echoes.is_empty(), |card| {
                card.child(caption("No echoes in this period").pb_3())
            })
            .children(
                echoes
                    .iter()
                    .take(limit)
                    .enumerate()
                    .map(|(index, (track, at))| {
                        let queue = queue.clone();
                        self.track_row(
                            track,
                            index,
                            false,
                            Some(echo_age(*at)),
                            move |this| this.send_tracks("replace", &queue, index),
                            cx,
                        )
                    }),
            )
    }

    fn dashboard_panel(&self, panel: OverviewPanel, cx: &Context<Self>) -> Div {
        let compact = self.saved.profile_layout.compact.contains(&panel);
        let limit = if compact { 2 } else { 4 };
        match panel {
            OverviewPanel::Activity => self.profile_activity(compact, cx),
            OverviewPanel::Habit => self.profile_habit(compact, cx),
            OverviewPanel::Genres => self.profile_genres(compact, cx),
            OverviewPanel::Tracks => self.profile_top_tracks(limit, true, cx),
            OverviewPanel::Artists => self.profile_top_artists(limit, true, cx),
            OverviewPanel::History => self.profile_echo_history(limit, true, cx),
        }
    }

    pub(super) fn profile_layout(&self, cx: &Context<Self>) -> Div {
        let order = OverviewPanel::ordered(&self.saved.profile_layout.order);
        let colors = palette();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(caption("Reorder the overview cards or change how much each one shows.").pb_1())
            .children(order.iter().copied().enumerate().map(|(index, panel)| {
                let compact = self.saved.profile_layout.compact.contains(&panel);
                let last = index + 1 == order.len();
                let move_panel = |delta: isize| {
                    cx.listener(move |this, _, _, cx| {
                        let layout = &mut this.saved.profile_layout;
                        let mut order = OverviewPanel::ordered(&layout.order);
                        if let Some(from) = order.iter().position(|&item| item == panel)
                            && let Some(to) = from
                                .checked_add_signed(delta)
                                .filter(|&to| to < order.len())
                        {
                            order.swap(from, to);
                            layout.order = order;
                            this.save(cx);
                            media::haptic(0);
                            cx.notify();
                        }
                    })
                };
                surface()
                    .id(("profile-layout-card", panel as usize))
                    .h(px(60.))
                    .pl_3()
                    .pr_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(title(panel.title(), 14.).flex_1().min_w_0().truncate())
                    .child(
                        super::choice_chip(if compact { "Compact" } else { "Full" }, compact)
                            .text_size(px(12.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let sizes = &mut this.saved.profile_layout.compact;
                                if let Some(index) = sizes.iter().position(|&entry| entry == panel)
                                {
                                    sizes.remove(index);
                                } else {
                                    sizes.push(panel);
                                }
                                this.save(cx);
                                media::haptic(0);
                                cx.notify();
                            })),
                    )
                    .child(
                        control(
                            ("profile-up", panel as usize),
                            "icons/chevron-up.svg",
                            colors.accent,
                        )
                        .when_else(
                            index == 0,
                            |button| button.opacity(0.28),
                            |button| button.on_click(move_panel(-1)),
                        ),
                    )
                    .child(
                        control(
                            ("profile-down", panel as usize),
                            "icons/chevron-down.svg",
                            colors.accent,
                        )
                        .when_else(
                            last,
                            |button| button.opacity(0.28),
                            |button| button.on_click(move_panel(1)),
                        ),
                    )
            }))
            .child(
                pill("reset-layout", "Reset layout", "icons/repeat.svg", false)
                    .self_start()
                    .mt_2()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.saved.profile_layout = ProfileLayout::default();
                        this.save(cx);
                        media::haptic(0);
                        cx.notify();
                    })),
            )
    }

    pub(super) fn profile_view(&self, wide: bool, cx: &Context<Self>) -> AnyElement {
        let active = self.profile.tab;
        let overview = active == ProfileTab::Overview;
        let ready = self.profile.loaded_days == Some(self.profile.days);
        let stats = &self.profile.overview;
        let has_listened = stats.plays > 0 || stats.elapsed_ms > 0;
        let dashboard = div()
            .flex()
            .flex_col()
            .px(px(super::PAGE_GUTTER))
            .gap_3()
            .child(
                div().flex().gap_2().children(
                    [
                        (
                            "device-sync",
                            "Sync devices",
                            "icons/link.svg",
                            Page::DeviceSync,
                        ),
                        (
                            "profile-friends",
                            "Friends",
                            "icons/person.svg",
                            Page::Friends,
                        ),
                    ]
                    .map(|(id, label, glyph, page)| {
                        pill(id, label, glyph, false).flex_1().on_click(cx.listener(
                            move |this, _, _, cx| {
                                media::haptic(0);
                                this.open(page);
                                cx.notify();
                            },
                        ))
                    }),
                ),
            )
            .child(self.profile_tabs(cx))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(self.profile_period(cx))
                    .when(overview, |row| {
                        row.child(
                            control(
                                "profile-dashboard-layout",
                                "icons/grid.svg",
                                palette().accent,
                            )
                            .rounded(px(9.))
                            .bg(rgb(palette().surface))
                            .border_1()
                            .border_color(rgb(palette().border))
                            .on_click(cx.listener(|this, _, _, cx| {
                                media::haptic(0);
                                this.open(Page::ProfileLayout);
                                cx.notify();
                            })),
                        )
                    }),
            )
            .when(active == ProfileTab::Library, |root| {
                root.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(self.shortcut(
                            "Liked Songs",
                            "icons/heart-filled.svg",
                            Page::Liked,
                            cx,
                        ))
                        .child(self.shortcut(
                            "Albums",
                            "icons/library.svg",
                            Page::LibraryAlbums,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(self.shortcut(
                            "Artists",
                            "icons/person.svg",
                            Page::LibraryArtists,
                            cx,
                        ))
                        .child(self.shortcut(
                            "Downloads",
                            "icons/download.svg",
                            Page::Downloads,
                            cx,
                        )),
                )
            })
            .when(!ready, |root| {
                root.child(
                    surface()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(motion::placeholder(px(4.)).w(px(138.)).h(px(16.)))
                        .child(motion::placeholder(px(8.)).h(px(96.))),
                )
            })
            .when(ready && !has_listened, |root| {
                root.child(self.empty_collection(
                    "No echoes in this period",
                    "Play music to see your listening activity and rankings here.",
                    "icons/radio.svg",
                    cx,
                ))
            })
            .when(ready && has_listened, |root| match active {
                ProfileTab::Overview => root.child(self.profile_metrics(wide)).children(
                    OverviewPanel::ordered(&self.saved.profile_layout.order)
                        .into_iter()
                        .map(|panel| self.dashboard_panel(panel, cx)),
                ),
                ProfileTab::Activity => root
                    .child(self.profile_activity(false, cx))
                    .child(self.profile_echo_history(50, false, cx))
                    .child(
                        self.shortcut("Recently played", "icons/clock.svg", Page::History, cx)
                            .flex_none(),
                    ),
                ProfileTab::Library => root
                    .child(self.profile_top_tracks(10, false, cx))
                    .child(self.profile_top_artists(10, false, cx)),
                ProfileTab::Insights => root
                    .child(self.profile_habit(false, cx))
                    .child(self.profile_genres(false, cx)),
            });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.profile_banner(cx))
            .child(dashboard)
            .into_any_element()
    }
}

fn echo_count(count: u64) -> String {
    format!("{count} {}", if count == 1 { "echo" } else { "echoes" })
}

fn echo_age(at: u64) -> String {
    let minutes = crate::device_sync::now().saturating_sub(at) / 60_000;
    match minutes {
        0 => "Now".into(),
        1..=59 => format!("{minutes}m ago"),
        60..=1439 => format!("{}h ago", minutes / 60),
        _ => format!("{}d ago", minutes / 1440),
    }
}

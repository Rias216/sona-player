use super::dialogs::{DialogScroll, register_dialog_key};
use super::*;
use crate::social::ReceivedTheme;

const NOTIFICATION_ROW_HEIGHT: f32 = 76.;
const NOTIFICATION_ROW_GAP: f32 = 7.;

#[derive(Clone)]
enum NotificationRow {
    Activity(Notification),
    Song(Arc<ReceivedShare>),
    Theme(Arc<ReceivedTheme>),
    Empty,
}

impl NotificationRow {
    fn time(&self) -> u64 {
        match self {
            Self::Activity(notice) => notice.at,
            Self::Song(share) => share.at,
            Self::Theme(share) => share.at,
            Self::Empty => 0,
        }
    }

    fn key(&self) -> u64 {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let hash = BuildHasherDefault::<DefaultHasher>::default();
        match self {
            Self::Activity(notice) => hash.hash_one((0, notice.id)),
            Self::Song(share) => hash.hash_one((1, share.peer, share.id)),
            Self::Empty => hash.hash_one(2),
            Self::Theme(share) => hash.hash_one((3, share.peer, share.id)),
        }
    }
}

#[derive(Default)]
pub(crate) struct NotificationMotion {
    rows: motion::RowReflow<NotificationRow>,
}

pub(super) fn notification_card() -> Div {
    div()
        .h(px(NOTIFICATION_ROW_HEIGHT))
        .rounded(px(9.))
        .border_1()
        .border_color(rgb(palette().border))
        .bg(rgb(mix_color(palette().elevated, palette().modal, 0.30)))
        .flex()
        .items_center()
        .gap(px(8.))
        .pr(px(6.))
}

fn notification_icon(icon: Icon, size: f32, accent: bool) -> Div {
    let color = if accent {
        palette().accent
    } else {
        palette().muted
    };
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded(px(10.))
        .bg(if accent {
            rgba(accent_rgba(0x24))
        } else {
            rgb(palette().pill)
        })
        .flex()
        .items_center()
        .justify_center()
        .child(draw_icon(icon, size * 0.48, rgb(color).into()))
}

pub(super) fn notification_time(at: u64) -> Div {
    let label = i64::try_from(at)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|date| {
            let local = date.with_timezone(&chrono::Local);
            if local.date_naive() == chrono::Local::now().date_naive() {
                local.format("%H:%M").to_string()
            } else {
                local.format("%b %-d").to_string()
            }
        });
    div()
        .flex_shrink_0()
        .text_size(text_px(11.))
        .text_color(rgb(palette().muted))
        .children(label)
}

impl Desk {
    fn theme_notification_row(
        &self,
        share: Arc<ReceivedTheme>,
        cx: &Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, &Context<Self>) -> Stateful<Div>,
    ) -> AnyElement {
        let peer = share.peer;
        let id = share.id;
        let key = format!("{}-{id}", peer.to_hex());
        let add_id = ElementId::Name(format!("add-shared-theme-{key}").into());
        let dismiss_id = ElementId::Name(format!("dismiss-shared-theme-{key}").into());
        let focus_id = dismiss_id.clone();
        let preset = share.theme.clone();
        let already_added = self.library.data.theme_presets.contains(&preset);
        let dismiss = icon_btn(
            dismiss_id.clone(),
            Icon::Close,
            13.,
            palette().muted,
            cx.listener(move |s, _, window, cx| {
                if s.dismiss_share_notification(peer, id, cx) {
                    s.dialog_keys.focus_after_dismiss(&focus_id, window);
                }
            }),
        )
        .rounded(px(7.))
        .flex_shrink_0()
        .tooltip(control_tooltip("Dismiss theme notification"));
        notification_card()
            .pl(px(10.))
            .border_color(rgb(mix_color(palette().border, palette().accent, 0.18)))
            .bg(rgb(mix_color(palette().elevated, palette().accent, 0.065)))
            .child(Self::theme_swatch(preset.colors, 30.))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_px(11.))
                            .text_color(rgb(palette().accent))
                            .truncate()
                            .child(format!("{} sent a theme", share.sender)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(preset.name.clone()),
                    )
                    .child(notification_time(share.at)),
            )
            .child(if already_added {
                div()
                    .text_xs()
                    .text_color(rgb(palette().muted))
                    .child("Added")
                    .into_any_element()
            } else {
                let focus_id = add_id.clone();
                let add = pill_btn(
                    add_id.clone(),
                    "Add theme",
                    true,
                    cx.listener(move |s, _, window, cx| {
                        if s.edit(|lib| {
                            if !lib.theme_presets.contains(&preset) {
                                lib.theme_presets.push(preset.clone());
                            }
                            Ok(())
                        })
                        .is_some()
                        {
                            s.dialog_keys.focus_after_dismiss(&focus_id, window);
                            s.show_action_notice("Theme added", cx);
                        } else {
                            s.show_action_notice("Could not add theme", cx);
                        }
                    }),
                )
                .flex_shrink_0();
                register(add_id, add, cx).into_any_element()
            })
            .child(register(dismiss_id, dismiss, cx))
            .into_any_element()
    }

    pub(super) fn render_notifications_dropdown(
        &mut self,
        interactive: bool,
        amount: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let reduced = self.library.data.lyrics.reduce_motion;
        let mut rows: Vec<_> = self
            .notifications
            .iter()
            .cloned()
            .map(NotificationRow::Activity)
            .chain(
                self.library
                    .data
                    .social
                    .shares
                    .inbox
                    .iter()
                    .filter(|share| share.song.track.playable().is_some())
                    .cloned()
                    .map(NotificationRow::Song),
            )
            .chain(
                self.library
                    .data
                    .social
                    .shares
                    .themes
                    .iter()
                    .cloned()
                    .map(NotificationRow::Theme),
            )
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.time()));
        if rows.is_empty() && matches!(self.app_update, crate::core::update::State::Idle) {
            rows.push(NotificationRow::Empty);
        }
        let active: HashSet<_> = rows.iter().map(NotificationRow::key).collect();
        let geometry = motion::RowGeometry {
            height: px(NOTIFICATION_ROW_HEIGHT),
            gap: px(NOTIFICATION_ROW_GAP),
            duration: motion::REORDER_DURATION,
        };
        let reflow = self.notification_motion.rows.update(
            rows.into_iter().map(|row| (row.key(), row)),
            &geometry,
            None,
            reduced,
            window,
        );

        let items = RefCell::new(Vec::new());
        let previous = if interactive {
            std::mem::take(&mut self.dialog_keys.items)
                .into_iter()
                .map(|item| (item.id, item.focus))
                .collect()
        } else {
            HashMap::new()
        };
        let scroll = self.dialog_keys.scroll.clone();
        let close = icon_btn(
            "close-notifications",
            Icon::Close,
            16.,
            palette().muted,
            cx.listener(|s, _, _, cx| {
                s.dialog = None;
                cx.notify();
            }),
        )
        .rounded(px(7.))
        .tooltip(control_tooltip("Close notifications"));
        let close = if interactive {
            register_dialog_key(
                &items,
                &previous,
                "close-notifications".into(),
                close,
                None,
                cx,
            )
        } else {
            close
        };
        let update_status = match &self.app_update {
            crate::core::update::State::Idle => None,
            crate::core::update::State::Available(release) => Some((
                format!("Sona {} is available", release.version),
                Some((
                    if release.release_page().is_some() {
                        "View on GitHub"
                    } else {
                        "Download"
                    },
                    false,
                )),
            )),
            crate::core::update::State::Downloading(percent) => {
                Some((format!("Downloading update… {percent}%"), None))
            }
            crate::core::update::State::Ready(staged) => Some((
                format!("Sona {} is ready", staged.release.version),
                Some((crate::core::update::INSTALL_ACTION, true)),
            )),
            crate::core::update::State::Failed(_) => {
                Some(("Update failed".into(), Some(("Retry", false))))
            }
            crate::core::update::State::Restarting => Some(("Restarting Sona…".into(), None)),
        };
        let update_card = update_status.map(|(status, action)| {
            notification_card()
                .min_h(px(58.))
                .px(px(10.))
                .child(notification_icon(Icon::Download, 32., true))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_sm()
                        .text_color(rgb(palette().text))
                        .child(status),
                )
                .when_some(action, |card, (label, restart)| {
                    let id = ElementId::from("sona-update-action");
                    let button = pill_btn(
                        id.clone(),
                        label,
                        true,
                        cx.listener(move |desk, _, _, cx| {
                            if restart {
                                desk.restart_for_update(cx);
                            } else {
                                desk.download_app_update(cx);
                            }
                        }),
                    )
                    .flex_shrink_0();
                    card.child(if interactive {
                        register_dialog_key(&items, &previous, id, button, None, cx)
                    } else {
                        button
                    })
                })
        });
        let list = reflow.render(|key, index, row| {
            let register = |id, button, cx: &Context<Self>| {
                if interactive && active.contains(&key) {
                    let top = (geometry.height + geometry.gap) * index;
                    register_dialog_key(
                        &items,
                        &previous,
                        id,
                        button,
                        Some(DialogScroll::Row(scroll.clone(), top, geometry.height)),
                        cx,
                    )
                } else {
                    button
                }
            };
            match row {
                NotificationRow::Empty => div()
                    .h(geometry.height)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(10.))
                    .child(notification_icon(Icon::Check, 36., true))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette().muted))
                            .child("You’re all caught up"),
                    )
                    .into_any_element(),
                NotificationRow::Activity(notice) => {
                    let (label, icon) = match notice.kind {
                        NotificationKind::Activity => ("Sona", Icon::Bell),
                        NotificationKind::Download => ("Downloads", Icon::Download),
                        NotificationKind::Playback => ("Playback", Icon::Note),
                        NotificationKind::Friends => ("Friends", Icon::Person),
                        NotificationKind::ListenTogether => ("Listen Together", Icon::Radio),
                    };
                    let dismiss_id = ElementId::from(("dismiss-notification", notice.id));
                    let focus_id = dismiss_id.clone();
                    let dismiss = icon_btn(
                        dismiss_id.clone(),
                        Icon::Close,
                        13.,
                        palette().muted,
                        cx.listener(move |s, _, window, cx| {
                            s.dialog_keys.focus_after_dismiss(&focus_id, window);
                            s.notifications.retain(|entry| entry.id != notice.id);
                            cx.notify();
                        }),
                    )
                    .rounded(px(7.))
                    .flex_shrink_0()
                    .tooltip(control_tooltip("Dismiss notification"));
                    let message = notice.message;
                    let tooltip_text = message.clone();
                    notification_card()
                        .pl(px(10.))
                        .child(notification_icon(icon, 36., false))
                        .child(
                            div()
                                .id(("notification-body", notice.id))
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| settings::SidebarTooltip(tooltip_text.clone()))
                                        .into()
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(text_px(11.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(palette().muted))
                                                .truncate()
                                                .child(label),
                                        )
                                        .child(notification_time(notice.at)),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .line_height(px(17.))
                                        .line_clamp(2)
                                        .text_color(rgb(palette().text))
                                        .child(message),
                                ),
                        )
                        .child(register(dismiss_id, dismiss, cx))
                        .into_any_element()
                }
                NotificationRow::Song(share) => {
                    self.song_notification_row(share, window, cx, &register)
                }
                NotificationRow::Theme(share) => self.theme_notification_row(share, cx, &register),
            }
        });
        if interactive {
            self.dialog_keys.items = items.into_inner();
        }

        context_menu_surface()
            .id("notifications-dropdown")
            .absolute()
            .top(px(42.) - px(5.) * (1. - amount))
            .right_0()
            .w(px(380.))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .occlude()
            .when(interactive, |el| el.track_focus(&self.dialog_keys.scope))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(notification_icon(Icon::Bell, 32., true))
                    .child(
                        div()
                            .flex_1()
                            .text_size(text_px(17.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(palette().heading))
                            .child("Notifications"),
                    )
                    .child(close),
            )
            .when_some(update_card, |el, card| el.child(card))
            .child(
                div()
                    .id("notification-list")
                    .track_scroll(&scroll)
                    .max_h(
                        px(325.)
                            .min(window.viewport_size().height - px(136.))
                            .max(geometry.height),
                    )
                    .overflow_y_scroll()
                    .child(list),
            )
    }
}

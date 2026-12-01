use super::*;
use crate::social::{Contact, Presence, Profile, Room, RoomSignal, SharedTrack};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use nostr::prelude::PublicKey;

#[derive(Default)]
pub(crate) struct ListeningInviteMotion {
    prompt: Option<(PublicKey, u64)>,
    reveal: motion::Reveal,
    switching_session: bool,
}

#[derive(Clone, Copy)]
pub(super) enum FriendInviteAction {
    Send(&'static str),
    Cancel,
    Unavailable,
}

impl FriendInviteAction {
    pub(super) fn label(self) -> Option<&'static str> {
        match self {
            Self::Send(label) => Some(label),
            Self::Cancel => Some("Cancel invite"),
            Self::Unavailable => None,
        }
    }
}

#[derive(Clone, Copy)]
enum SessionKind {
    Link,
    Hosting { shared: bool },
    Following { ready: bool },
}

#[derive(Clone)]
struct SessionPanel {
    kind: SessionKind,
    summary: String,
    person: Option<PublicKey>,
    unavailable: bool,
}

#[derive(Default)]
pub(crate) struct SessionPanelMotion {
    panel: Option<SessionPanel>,
    reveal: motion::MeasuredReveal,
}

fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(text_px(18.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

fn detail(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(text_px(13.))
        .text_color(rgb(palette().muted))
        .child(text.into())
}

fn card() -> Div {
    home::surface()
        .p(px(15.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .min_w_0()
}

fn social_title(icon: Icon, title: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(
            div()
                .size(px(32.))
                .rounded(px(9.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(accent_rgba(0x26)))
                .child(draw_icon(icon, 17., rgb(palette().accent).into())),
        )
        .child(heading(title))
}

fn photo(encoded: &str) -> Option<Arc<gpui::Image>> {
    let bytes = STANDARD.decode(encoded).ok()?;
    let reader =
        image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Jpeg);
    let (width, height) = reader.into_dimensions().ok()?;
    if !matches!((width, height), (56, 56) | (232, 66)) {
        return None;
    }
    Some(Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Jpeg,
        bytes,
    )))
}

fn avatar(profile: Option<&Profile>, size: f32) -> Div {
    let photo = profile.and_then(|profile| photo(&profile.avatar));
    div()
        .size(px(size))
        .rounded_full()
        .overflow_hidden()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(palette().pill))
        .child(if let Some(photo) = photo {
            img(photo)
                .size_full()
                .rounded_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else {
            draw_icon(Icon::Person, size * 0.53, rgb(palette().muted).into()).into_any_element()
        })
}

fn preview_control(button: Stateful<Div>) -> Stateful<Div> {
    button
        .h(px(28.))
        .rounded(px(7.))
        .bg(rgba((palette().card[0] << 8) | 0xd8))
        .border_1()
        .border_color(rgba((palette().text << 8) | 0x22))
}

fn friend_status<'a>(
    contact: &'a Contact,
    presence: Option<&'a Presence>,
) -> (&'static str, Option<&'a SharedTrack>) {
    let last = presence.and_then(|p| p.live.last.as_ref()).or_else(|| {
        contact
            .profile
            .as_ref()
            .and_then(|(_, profile)| profile.last.as_ref())
    });
    match presence.filter(|presence| presence.online()) {
        Some(presence) if presence.live.playing => ("Now playing", presence.live.track.as_ref()),
        _ if last.is_some() => ("Last played", last),
        Some(_) => ("Online", None),
        None => ("Offline", None),
    }
}

fn track_label(track: &SharedTrack) -> String {
    let title = if track.title.is_empty() {
        "Unknown track"
    } else {
        &track.title
    };
    if track.artist.is_empty() {
        title.to_owned()
    } else {
        format!("{title} · {}", track.artist)
    }
}

impl Desk {
    pub(super) fn render_friends(
        &mut self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        profile_scope!("render_friends");
        let prefs = self.library.data.social.clone();
        let reduced = self.library.data.lyrics.reduce_motion;
        let has_key = self.social.key.is_some();
        let page = div().flex().flex_col().gap(px(12.));
        if !prefs.enabled {
            let pending = self.social.pending_magnet.is_some();
            return page.child(
                card()
                    .child(social_title(Icon::Person, "Friends is off"))
                    .when(pending, |el| {
                        el.child(detail("Enable Friends to join the linked session."))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(keyboard_control(pill_btn(
                                "friends-settings",
                                "Open settings",
                                true,
                                cx.listener(|s, _, _, cx| {
                                    s.navigate(Page::Settings);
                                    s.select_settings_section(SettingsSection::Integrations);
                                    cx.notify();
                                }),
                            )))
                            .when(!pending, |el| el.child(self.paste_magnet_button(cx))),
                    )
                    .children(self.social.hint.map(detail)),
            );
        }

        let (mut friends, requests): (Vec<_>, Vec<_>) = prefs
            .contacts
            .iter()
            .filter(|(_, contact)| contact.visible())
            .partition(|(_, contact)| contact.mutual());
        friends.sort_by_cached_key(|&(&peer, contact)| (contact.name().to_lowercase(), peer));
        let columns = if width >= 1120. {
            4
        } else if width >= 810. {
            3
        } else if width >= 510. {
            2
        } else {
            1
        };
        let gap = 12.;
        let tile_width = (width - gap * (columns - 1) as f32) / columns as f32;
        let room_open = self.social.room.is_some() || self.social.pending_magnet.is_some();
        let room = self.render_social_room(window, cx);
        let relay_status = self
            .social
            .error
            .or_else(|| (has_key && !self.social.connected).then_some("Connecting…"));
        let toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(7.))
                    .when(has_key, |el| {
                        el.child(keyboard_control(pill_btn(
                            "paste-friend-code",
                            "Paste friend code",
                            true,
                            cx.listener(|s, _, _, cx| s.paste_friend_code(cx)),
                        )))
                        .child(keyboard_control(pill_btn(
                            "copy-friend-code",
                            "Copy friend code",
                            false,
                            cx.listener(|s, _, _, cx| {
                                if let Some(code) = s.social.code() {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(code));
                                    s.social.hint = None;
                                    s.show_action_notice("Friend code copied", cx);
                                    cx.notify();
                                }
                            }),
                        )))
                    })
                    .children(relay_status.map(detail)),
            )
            .when(!room_open, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(7.))
                        .when(has_key, |actions| {
                            actions.child(self.copy_magnet_button("Create magnet link", false, cx))
                        })
                        .child(self.paste_magnet_button(cx)),
                )
            });
        let grid = div()
            .flex()
            .flex_col()
            .gap(px(gap))
            .children(friends.chunks(columns).map(|row| {
                div()
                    .flex()
                    .gap(px(gap))
                    .children(row.iter().map(|&(&peer, contact)| {
                        motion::reveal(
                            ("friend-card-enter", crate::key_hash(&peer.to_hex())),
                            self.friend_preview(peer, contact, tile_width, window, cx),
                            reduced,
                        )
                    }))
            }));
        let (linked_room, active_room) = match room {
            Some((true, room)) => (Some(room), None),
            Some((false, room)) => (None, Some(room)),
            None => (None, None),
        };
        page.child(toolbar)
            .children(self.social.hint.map(|hint| {
                motion::reveal(
                    ("friend-feedback", crate::key_hash(hint)),
                    home::inset_surface()
                        .px(px(12.))
                        .py(px(8.))
                        .child(detail(hint)),
                    reduced,
                )
            }))
            .children(linked_room)
            .when(!requests.is_empty(), |el| {
                el.child(motion::reveal(
                    "friend-requests-panel",
                    card().child(heading("Friend requests")).children(
                        requests
                            .iter()
                            .map(|&(&peer, contact)| self.friend_request(peer, contact, cx)),
                    ),
                    reduced,
                ))
            })
            .when(friends.is_empty() && requests.is_empty(), |el| {
                el.child(
                    card()
                        .child(social_title(Icon::Person, "No friends yet"))
                        .when(has_key, |empty| {
                            empty.child(detail("Paste a friend code or share yours."))
                        }),
                )
            })
            .child(grid)
            .children(active_room)
    }

    fn paste_magnet_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        keyboard_control(pill_btn(
            "room-paste-link",
            "Paste magnet link",
            false,
            cx.listener(|s, _, _, cx| s.paste_magnet(cx)),
        ))
    }

    fn copy_magnet_button(
        &self,
        label: &'static str,
        primary: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        keyboard_control(pill_btn(
            "room-copy-link",
            label,
            primary,
            cx.listener(|s, _, _, cx| s.copy_magnet(cx)),
        ))
    }

    fn friend_request(&self, peer: PublicKey, contact: &Contact, cx: &Context<Self>) -> Div {
        let id = crate::key_hash(&peer.to_hex());
        let outgoing = contact.approved();
        home::inset_surface()
            .p(px(9.))
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(10.))
            .child(avatar(None, 34.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(contact.name().to_owned()),
                    )
                    .child(detail(if outgoing {
                        "Request sent"
                    } else {
                        "Incoming request"
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(7.))
                    .when(!outgoing, |el| {
                        el.child(keyboard_control(pill_btn(
                            ("accept-friend", id),
                            "Accept",
                            true,
                            cx.listener(move |s, _, _, cx| s.set_friend_approval(peer, true, cx)),
                        )))
                    })
                    .child(keyboard_control(pill_btn(
                        ("dismiss-friend-request", id),
                        if outgoing { "Cancel" } else { "Decline" },
                        false,
                        cx.listener(move |s, _, _, cx| s.set_friend_approval(peer, false, cx)),
                    ))),
            )
    }

    fn friend_preview(
        &mut self,
        peer: PublicKey,
        contact: &Contact,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let profile = contact
            .profile
            .as_ref()
            .map(|(_, profile)| profile.as_ref());
        let banner = profile.and_then(|profile| photo(&profile.banner));
        let presence = self.social.presence.get(&peer);
        let (status, track) = friend_status(contact, presence);
        let playing = status == "Now playing";
        let online = presence.is_some_and(Presence::online);
        let id = crate::key_hash(&peer.to_hex());
        let menu_open = matches!(&self.dialog, Some(Dialog::Friend(open, _)) if *open == peer);
        let reduced = self.library.data.lyrics.reduce_motion;
        let base = palette().card[0];
        let banner_layer = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(109.))
            .overflow_hidden()
            .bg(linear_gradient(
                116.,
                linear_color_stop(rgb(base), 0.),
                linear_color_stop(rgb(mix_color(base, palette().accent, 0.23)), 1.),
            ))
            .children(banner.map(|banner| img(banner).size_full().object_fit(ObjectFit::Cover)))
            .child(div().absolute().inset_0().bg(linear_gradient(
                180.,
                linear_color_stop(rgba((base << 8) | 0x10), 0.16),
                linear_color_stop(rgb(base), 1.),
            )));
        let identity = div()
            .flex()
            .items_center()
            .gap(px(11.))
            .min_w_0()
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .p(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgba((palette().text << 8) | 0x41))
                    .bg(rgb(base))
                    .shadow_sm()
                    .child(avatar(profile, 42.))
                    .when(online, |el| {
                        el.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .right_0()
                                .size(px(11.))
                                .rounded_full()
                                .border_1()
                                .border_color(rgb(base))
                                .bg(rgb(palette().accent)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(text_px(19.))
                    .line_height(px(25.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(contact.name().to_owned()),
            )
            .child(
                div()
                    .id(("friend-preview-arrow", id))
                    .flex_shrink_0()
                    .opacity(0.4)
                    .group_hover("friend-preview", |el| el.opacity(1.))
                    .child(draw_icon(Icon::Forward, 14., rgb(palette().muted).into())),
            );

        let listening = if let Some(track) = track {
            let art = track
                .playable()
                .and_then(|track| self.covers.get(&track, window, cx));
            let title = if track.title.is_empty() {
                "Unknown track"
            } else {
                &track.title
            };
            let byline = if track.artist.is_empty() {
                status.to_owned()
            } else {
                format!("{status} · {}", track.artist)
            };
            motion::reveal(
                (
                    "friend-track",
                    crate::key_hash(&format!("{title}/{byline}")),
                ),
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(div().flex_shrink_0().child(cover_tile(art, 32., 6.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(text_px(14.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(title.to_owned()),
                            )
                            .child(
                                detail(byline)
                                    .truncate()
                                    .text_size(text_px(11.))
                                    .line_height(px(15.))
                                    .when(playing, |label| label.text_color(rgb(palette().accent))),
                            ),
                    ),
                reduced,
            )
        } else {
            detail(status).into_any_element()
        };

        let preview = keyboard_control(div().id(("friend-preview", id)))
            .group("friend-preview")
            .relative()
            .min_w_0()
            .cursor_pointer()
            .pt(px(43.))
            .px(px(13.))
            .pb(px(10.))
            .child(identity)
            .child(
                div()
                    .mt(px(8.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(rgba((palette().text << 8) | 0x13))
                    .min_h(px(40.))
                    .flex()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(listening)),
            )
            .on_click(cx.listener(move |s, _, _, cx| {
                s.open_friend_profile(peer);
                cx.notify();
            }));

        home::surface()
            .id(("friend-card", id))
            .relative()
            .w(px(width))
            .min_w_0()
            .overflow_hidden()
            .bg(rgb(base))
            .when(menu_open, |el| el.border_color(rgba(accent_rgba(0x70))))
            .hover(|card| card.border_color(rgba(accent_rgba(0x65))))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    s.dialog = Some(Dialog::Friend(peer, event.position));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(banner_layer)
            .child(preview)
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .block_mouse_except_scroll()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .children(self.friend_listening_action(peer, false, cx))
                    .child(preview_control(self.friend_menu_button(peer, cx)).w(px(28.))),
            )
    }

    fn friend_menu_button(&self, peer: PublicKey, cx: &Context<Self>) -> Stateful<Div> {
        keyboard_control(icon_btn(
            ("friend-menu", crate::key_hash(&peer.to_hex())),
            Icon::Dots,
            16.,
            palette().muted,
            cx.listener(move |s, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                s.dialog = Some(Dialog::Friend(peer, event.position()));
                cx.notify();
            }),
        ))
        .flex_shrink_0()
        .tooltip(control_tooltip("Friend options"))
    }

    pub(super) fn render_listening_invite(
        &mut self,
        fullscreen: bool,
        mini_amount: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let open = self.social.prompt;
        let motion = &mut self.listening_invite_motion;
        if open.is_some() {
            if motion.prompt != open {
                motion.prompt = open;
                motion.reveal = Default::default();
            }
            motion.switching_session = self.social.room.is_some();
        }
        let Some(amount) = motion.reveal.update(
            open.is_some(),
            self.library.data.lyrics.reduce_motion,
            window,
        ) else {
            motion.prompt = None;
            return None;
        };
        let (peer, id) = motion.prompt?;
        let contact = self.library.data.social.contacts.get(&peer)?;
        let profile = contact
            .profile
            .as_ref()
            .map(|(_, profile)| profile.as_ref());
        let header = context_menu_header().child(avatar(profile, 36.)).child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(text_px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette().heading))
                        .child("Listen Together"),
                )
                .child(detail(format!("Invite from {}", contact.name())).truncate())
                .when(motion.switching_session, |el| {
                    el.child(detail("Joining will switch your session."))
                }),
        );
        let decline = keyboard_control(pill_btn(
            ("listen-invite-decline", id),
            "Decline",
            false,
            cx.listener(move |s, _, _, cx| {
                if s.social.invitation(peer) == Some(id) {
                    s.decline_social_room(peer);
                }
                cx.notify();
            }),
        ))
        .py(px(4.));
        let join = keyboard_control(pill_btn(
            ("listen-invite-join", id),
            "Join",
            true,
            cx.listener(move |s, _, _, cx| {
                if s.social.prompt == Some((peer, id)) && s.social.invitation(peer) == Some(id) {
                    s.join_social_room(peer);
                }
                cx.notify();
            }),
        ))
        .py(px(4.));
        let popup = context_menu_surface()
            .occlude()
            .p(px(7.))
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(6.))
                    .child(decline)
                    .child(join),
            );
        let bottom = if fullscreen { 18. } else { 94. } + 55. * mini_amount - 8. * (1. - amount);
        Some(
            div()
                .absolute()
                .right(px(18.))
                .bottom(px(bottom))
                .w(px(314.))
                .max_w(relative(0.9))
                .child(motion::panel_fade(
                    motion::pointer_events(popup, open.is_some()),
                    amount,
                )),
        )
    }

    fn session_panel(&self) -> Option<SessionPanel> {
        if self.social.pending_magnet.is_some() {
            return Some(SessionPanel {
                kind: SessionKind::Link,
                summary: "Join a session from a magnet link".into(),
                person: None,
                unavailable: false,
            });
        }
        let contacts = &self.library.data.social.contacts;
        let panel = match self.social.room.as_ref()? {
            Room::Hosting { id, invited, link } => {
                let mut joined = std::collections::BTreeMap::new();
                for &peer in invited {
                    if self
                        .social
                        .presence
                        .get(&peer)
                        .is_some_and(|p| p.listening_in(*id))
                        && let Some(contact) = contacts.get(&peer)
                    {
                        joined.insert(peer, contact.name());
                    }
                }
                if let Some(link) = link {
                    let now = crate::library::unix_time_ms();
                    joined.extend(link.guests.iter().filter_map(|(&peer, guest)| {
                        guest.active(now).then_some((peer, guest.name.as_str()))
                    }));
                }
                let person = joined
                    .keys()
                    .next()
                    .copied()
                    .or_else(|| invited.first().copied());
                let summary = match joined.len() {
                    0 if invited.len() > 1 => format!("Waiting for {} friends", invited.len()),
                    0 => person.and_then(|peer| contacts.get(&peer)).map_or_else(
                        || "Waiting for guests".into(),
                        |contact| format!("Waiting for {}", contact.name()),
                    ),
                    _ => format!(
                        "Listening with {}",
                        joined.values().copied().collect::<Vec<_>>().join(", ")
                    ),
                };
                SessionPanel {
                    kind: SessionKind::Hosting {
                        shared: link.is_some(),
                    },
                    summary,
                    person,
                    unavailable: false,
                }
            }
            Room::Following {
                host,
                failed_track,
                link,
                reconnecting,
                ..
            } => {
                let playback = if let Some(link) = link {
                    link.playback.as_ref()
                } else {
                    self.social.presence.get(host)
                };
                let name = link
                    .as_ref()
                    .map(|link| link.name.as_str())
                    .or_else(|| contacts.get(host).map(Contact::name))
                    .unwrap_or("your friend");
                SessionPanel {
                    kind: SessionKind::Following {
                        ready: playback.is_some(),
                    },
                    summary: if playback.is_none() {
                        format!("Connecting to {name}…")
                    } else if *reconnecting {
                        format!("Reconnecting to {name}…")
                    } else {
                        format!("Listening with {name}")
                    },
                    person: Some(*host),
                    unavailable: failed_track.is_some()
                        || playback
                            .and_then(|p| p.live.track.as_ref())
                            .is_some_and(|track| track.video.is_none()),
                }
            }
        };
        Some(panel)
    }

    fn render_social_room(
        &mut self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<(bool, AnyElement)> {
        let next = self.session_panel();
        let open = next.is_some();
        let reduced = self.library.data.lyrics.reduce_motion;
        let motion = &mut self.session_panel_motion;
        if let Some(next) = next {
            if motion.panel.as_ref().is_some_and(|old| {
                matches!(old.kind, SessionKind::Link) != matches!(next.kind, SessionKind::Link)
            }) {
                motion.reveal = Default::default();
            }
            motion.panel = Some(next);
        }
        let Some(amount) = motion.reveal.update(open, reduced, window) else {
            motion.panel = None;
            return None;
        };
        let panel = motion.panel.as_ref()?.clone();
        let avatar_profile = panel
            .person
            .and_then(|peer| {
                self.library
                    .data
                    .social
                    .contacts
                    .get(&peer)?
                    .profile
                    .as_ref()
            })
            .map(|(_, profile)| profile.as_ref());
        let mark = if avatar_profile.is_some() {
            avatar(avatar_profile, 37.)
        } else {
            div()
                .size(px(37.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.))
                .border_1()
                .border_color(rgba(accent_rgba(0x3a)))
                .bg(rgba(accent_rgba(0x1e)))
                .child(draw_icon(Icon::Radio, 17., rgb(palette().accent).into()))
        };
        let actions = div().flex().flex_shrink_0().items_center().gap(px(6.));
        let end = |label| {
            keyboard_control(pill_btn(
                "end-friends-room",
                label,
                false,
                cx.listener(|s, _, _, cx| {
                    s.end_social_room();
                    cx.notify();
                }),
            ))
            .py(px(4.))
        };
        let actions = match panel.kind {
            SessionKind::Link => actions
                .child(
                    keyboard_control(pill_btn(
                        "join-link-room",
                        "Join session",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.join_pending_magnet();
                            cx.notify();
                        }),
                    ))
                    .py(px(4.)),
                )
                .child(
                    keyboard_control(pill_btn(
                        "cancel-link-preview",
                        "Cancel",
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.social.pending_magnet = None;
                            cx.notify();
                        }),
                    ))
                    .py(px(4.)),
                ),
            SessionKind::Hosting { shared } => actions
                .when(self.social.key.is_some(), |el| {
                    el.child(
                        self.copy_magnet_button(
                            if shared { "Copy link" } else { "Create link" },
                            false,
                            cx,
                        )
                        .py(px(4.))
                        .tooltip(control_tooltip(if shared {
                            "Copy magnet link"
                        } else {
                            "Create magnet link"
                        })),
                    )
                })
                .child(end("End session")),
            SessionKind::Following { ready } => actions.child(end(if ready {
                "Leave session"
            } else {
                "Cancel join"
            })),
        };
        let summary_tooltip = panel.summary.clone();
        let status = motion::reveal(
            ("listen-together-state", crate::key_hash(&panel.summary)),
            detail(panel.summary)
                .truncate()
                .id("listen-together-status")
                .when(summary_tooltip.chars().count() > 25, |line| {
                    line.tooltip(move |_, cx| {
                        cx.new(|_| settings::SidebarTooltip(summary_tooltip.clone()))
                            .into()
                    })
                }),
            reduced,
        );
        let body = context_menu_surface()
            .w_full()
            .max_w(px(560.))
            .p(px(9.))
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(9.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(185.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(mark)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(text_px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Listen Together"),
                            )
                            .child(status)
                            .when(panel.unavailable, |el| {
                                el.child(detail("This track is unavailable on your player."))
                            }),
                    ),
            )
            .child(actions);
        Some((
            matches!(panel.kind, SessionKind::Link),
            self.session_panel_motion.reveal.render(
                "listen-together-panel",
                body,
                amount,
                open,
                reduced,
            ),
        ))
    }

    fn return_to_friends(&mut self) {
        if self.listener_view.friends_selected()
            && self
                .history
                .last()
                .is_some_and(|entry| entry.page == Page::Profile)
        {
            self.travel(true);
        } else {
            self.open_friends_tab();
        }
    }

    pub(super) fn friend_invite_action(&self, peer: PublicKey) -> FriendInviteAction {
        let presence = self.social.presence.get(&peer);
        match &self.social.room {
            Some(Room::Following { .. }) => FriendInviteAction::Unavailable,
            Some(Room::Hosting { id, invited, .. }) if invited.contains(&peer) => {
                if presence.is_some_and(|p| p.listening_in(*id)) {
                    FriendInviteAction::Unavailable
                } else {
                    FriendInviteAction::Cancel
                }
            }
            Some(Room::Hosting { id, .. })
                if presence.is_some_and(|p| p.live.room == RoomSignal::Declined(*id)) =>
            {
                FriendInviteAction::Unavailable
            }
            Some(Room::Hosting { .. }) => FriendInviteAction::Send("Invite to session"),
            None => FriendInviteAction::Send("Invite to listen together"),
        }
    }

    pub(super) fn apply_friend_invite(
        &mut self,
        peer: PublicKey,
        action: FriendInviteAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            FriendInviteAction::Send(_) if self.invite_to_room(peer) => {
                let name = self
                    .library
                    .data
                    .social
                    .contacts
                    .get(&peer)
                    .map_or("friend", Contact::name);
                self.social.hint = None;
                self.show_action_notice(format!("Invite sent to {name}"), cx);
            }
            FriendInviteAction::Cancel if self.cancel_room_invite(peer) => {
                self.show_action_notice("Invite canceled", cx);
            }
            _ => {}
        }
    }

    fn friend_listening_action(
        &self,
        peer: PublicKey,
        primary: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let action = self.friend_invite_action(peer);
        let label = action.label()?;
        let id = crate::key_hash(&peer.to_hex());
        let send = matches!(action, FriendInviteAction::Send(_));
        let button = keyboard_control(pill_btn(
            ("invite-to-friends-room", id),
            if !primary && send { "Invite" } else { label },
            primary && send,
            cx.listener(move |s, _, _, cx| {
                cx.stop_propagation();
                s.apply_friend_invite(peer, action, cx);
                cx.notify();
            }),
        ))
        .when(!primary, |button| {
            preview_control(button)
                .px(px(9.))
                .py_0()
                .flex()
                .items_center()
                .when(send, |button| button.tooltip(control_tooltip(label)))
        });
        Some(motion::reveal(
            ("friend-invite-state", id ^ crate::key_hash(label)),
            button,
            self.library.data.lyrics.reduce_motion,
        ))
    }

    pub(super) fn remove_friend(&mut self, peer: PublicKey, cx: &mut Context<Self>) {
        self.set_friend_approval(peer, false, cx);
        if !self
            .library
            .data
            .social
            .contacts
            .get(&peer)
            .is_some_and(Contact::mutual)
        {
            if self.page == Page::Friend(peer) {
                self.return_to_friends();
            }
        } else if let Some(hint) = self.social.hint.take() {
            self.show_action_notice(hint, cx);
        }
    }

    pub(super) fn render_friend_profile(
        &mut self,
        peer: PublicKey,
        side_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        profile_scope!("render_friend_profile");
        let width = f32::from(window.viewport_size().width) / UI_SCALE - side_width;
        let inset = listener::profile_page_inset(width);
        let narrow = width < 610.;
        let prefs = self.library.data.social.clone();
        let back = keyboard_control(
            div()
                .id("back-to-friends")
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(9.))
                .h(px(30.))
                .rounded(px(7.))
                .bg(rgb(palette().panel))
                .border_1()
                .border_color(rgb(palette().border))
                .hover(|el| el.bg(rgb(palette().hover)))
                .cursor_pointer()
                .text_size(text_px(13.))
                .font_weight(FontWeight::MEDIUM)
                .child(draw_icon(Icon::Back, 12., rgb(palette().muted).into()))
                .child("Friends")
                .on_click(cx.listener(|s, _, _, cx| {
                    s.return_to_friends();
                    cx.notify();
                })),
        );
        let body = || {
            div()
                .relative()
                .px(px(inset))
                .pt(px(16.))
                .pb(px(18.))
                .flex()
                .flex_col()
                .gap(px(13.))
        };
        let Some(contact) = prefs
            .contacts
            .get(&peer)
            .filter(|c| prefs.enabled && c.mutual())
        else {
            return body().child(div().flex().child(back)).child(
                card()
                    .p(px(22.))
                    .child(heading("Friend profile unavailable")),
            );
        };
        let profile = contact
            .profile
            .as_ref()
            .map(|(at, profile)| (*at, profile.as_ref()));
        let photo_profile = profile.map(|(_, profile)| profile);
        let presence = self.social.presence.get(&peer);
        let (status, track) = friend_status(contact, presence);
        let online = presence.is_some_and(Presence::online);
        let listening = detail(track.map_or_else(
            || {
                if online {
                    "Online".into()
                } else {
                    "Offline".into()
                }
            },
            |track| format!("{status} · {}", track_label(track)),
        ))
        .truncate();
        let listening = if let Some(track) = track.and_then(SharedTrack::playable) {
            keyboard_control(listening.id("friend-current-track"))
                .cursor_pointer()
                .hover(|label| label.text_color(rgb(palette().accent)))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if s.is_current_track(&track.id) {
                        s.toggle();
                    } else {
                        s.play(track.clone());
                    }
                    cx.notify();
                }))
                .into_any_element()
        } else {
            listening.into_any_element()
        };
        let actions = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(7.))
            .when(width < 740., |actions| actions.max_w_full().flex_wrap())
            .child(back)
            .children(self.friend_listening_action(peer, true, cx))
            .child(self.friend_menu_button(peer, cx));
        let banner = photo_profile
            .and_then(|profile| photo(&profile.banner))
            .map(|image| {
                img(image)
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            });
        let identity = div()
            .flex()
            .items_start()
            .gap(px(10.))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    s.dialog = Some(Dialog::Friend(peer, event.position));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .when(width < 740., |identity| identity.flex_col())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(px(if narrow { 13. } else { 21. }))
                    .child(
                        listener::profile_avatar_frame(narrow)
                            .child(avatar(photo_profile, if narrow { 67. } else { 92. })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                listener::profile_display_name(narrow)
                                    .child(contact.name().to_owned()),
                            )
                            .child(listening),
                    ),
            )
            .child(actions);
        self.render_friend_dashboard(width, banner, identity, profile, window, cx)
    }
}

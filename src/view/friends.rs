use super::*;
use crate::social::{Contact, Presence, Profile, Room, RoomSignal, SharedTrack};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use nostr::prelude::PublicKey;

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

fn presence_pill(text: impl Into<SharedString>, active: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .py(px(4.))
        .rounded_full()
        .border_1()
        .border_color(rgba(accent_rgba(if active { 0x42 } else { 0x15 })))
        .bg(if active {
            rgba(accent_rgba(0x20))
        } else {
            rgb(palette().pill).into()
        })
        .child(div().size(px(5.)).rounded_full().bg(rgb(if active {
            palette().accent
        } else {
            palette().dim
        })))
        .child(detail(text))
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
    pub(super) fn render_friends(&mut self, width: f32, cx: &mut Context<Self>) -> Div {
        profile_scope!("render_friends");
        let prefs = self.library.data.social.clone();
        let show_tools = prefs.enabled && self.social.key.is_some();
        let title = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(12.))
            .child(listener::profile_display_name(width < 610.).child("Friends"))
            .when(show_tools, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(7.))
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
                        .child(keyboard_control(pill_btn(
                            "paste-friend-code",
                            "Paste friend code",
                            true,
                            cx.listener(|s, _, _, cx| s.paste_friend_code(cx)),
                        ))),
                )
            });
        let page = div().flex().flex_col().gap(px(16.)).child(title);
        if !prefs.enabled {
            let pending = self.social.pending_magnet.is_some();
            return page.child(
                card()
                    .p(px(22.))
                    .child(social_title(Icon::Person, "Friends is off"))
                    .child(detail(if pending {
                        "Enable Friends to join the session from this magnet link."
                    } else {
                        "Enable Friends to see what your friends are playing and listen together."
                    }))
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
                            .when(!pending, |el| {
                                el.child(keyboard_control(pill_btn(
                                    "disabled-paste-session",
                                    "Paste magnet link",
                                    false,
                                    cx.listener(|s, _, _, cx| s.paste_magnet(cx)),
                                )))
                            }),
                    )
                    .children(self.social.hint.map(detail)),
            );
        }

        let (mut friends, requests): (Vec<_>, Vec<_>) = prefs
            .contacts
            .iter()
            .filter(|(_, contact)| contact.visible())
            .partition(|(_, contact)| contact.mutual());
        friends.sort_by_cached_key(|&(&peer, contact)| {
            (
                !self
                    .social
                    .presence
                    .get(&peer)
                    .is_some_and(Presence::online),
                contact.name().to_lowercase(),
                peer,
            )
        });
        let columns = if width >= 980. {
            4
        } else if width >= 700. {
            3
        } else if width >= 450. {
            2
        } else {
            1
        };
        let gap = 12.;
        let tile_width = (width - gap * (columns - 1) as f32) / columns as f32;
        let active_room = self.social.room.is_some() || self.social.pending_magnet.is_some();
        let relay_status = self
            .social
            .error
            .or_else(|| (!self.social.connected).then_some("Connecting to Friends…"));
        let room = self.render_social_room(cx);
        let (top_room, bottom_room) = if active_room {
            (Some(room), None)
        } else {
            (None, Some(room))
        };
        page.children(relay_status.map(detail))
            .children(self.social.hint.map(|hint| {
                home::inset_surface()
                    .px(px(12.))
                    .py(px(8.))
                    .child(detail(hint))
            }))
            .children(top_room)
            .when(!requests.is_empty(), |el| {
                el.child(
                    card().child(heading("Friend requests")).children(
                        requests
                            .into_iter()
                            .map(|(&peer, contact)| self.friend_request(peer, contact, cx)),
                    ),
                )
            })
            .when(friends.is_empty() && show_tools, |el| {
                el.child(
                    card()
                        .p(px(22.))
                        .child(social_title(Icon::Person, "No friends yet"))
                        .child(detail(
                            "Share your friend code or paste one to send a request.",
                        )),
                )
            })
            .children(friends.chunks(columns).map(|row| {
                div().flex().gap(px(gap)).children(
                    row.iter().map(|&(&peer, contact)| {
                        self.friend_preview(peer, contact, tile_width, cx)
                    }),
                )
            }))
            .children(bottom_room)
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
        &self,
        peer: PublicKey,
        contact: &Contact,
        width: f32,
        cx: &Context<Self>,
    ) -> Div {
        let profile = contact
            .profile
            .as_ref()
            .map(|(_, profile)| profile.as_ref());
        let presence = self.social.presence.get(&peer);
        let (status, track) = friend_status(contact, presence);
        let playing = status == "Now playing";
        let online = presence.is_some_and(Presence::online);
        let preview =
            keyboard_control(div().id(("friend-preview", crate::key_hash(&peer.to_hex()))))
                .group("friend-preview")
                .min_w_0()
                .overflow_hidden()
                .cursor_pointer()
                .child(
                    div()
                        .relative()
                        .h(px(62.))
                        .child(
                            div()
                                .size_full()
                                .overflow_hidden()
                                .bg(linear_gradient(
                                    118.,
                                    linear_color_stop(rgb(palette().elevated), 0.),
                                    linear_color_stop(rgb(palette().home_glow), 1.),
                                ))
                                .children(profile.and_then(|profile| photo(&profile.banner)).map(
                                    |banner| img(banner).size_full().object_fit(ObjectFit::Cover),
                                ))
                                .child(div().absolute().inset_0().bg(linear_gradient(
                                    180.,
                                    linear_color_stop(rgba((palette().panel << 8) | 0x00), 0.35),
                                    linear_color_stop(rgba((palette().panel << 8) | 0x70), 1.),
                                ))),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom(px(-17.))
                                .left(px(13.))
                                .p(px(2.))
                                .rounded_full()
                                .bg(rgb(palette().card[0]))
                                .border_1()
                                .border_color(rgb(palette().border))
                                .child(avatar(profile, 37.))
                                .when(online, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .bottom_0()
                                            .right_0()
                                            .size(px(11.))
                                            .rounded_full()
                                            .border_1()
                                            .border_color(rgb(palette().panel))
                                            .bg(rgb(palette().accent)),
                                    )
                                }),
                        ),
                )
                .child(
                    div()
                        .px(px(13.))
                        .pt(px(22.))
                        .pb(px(12.))
                        .min_h(px(84.))
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(text_px(17.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(contact.name().to_owned()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .opacity(0.55)
                                        .group_hover("friend-preview", |el| el.opacity(1.))
                                        .child(draw_icon(
                                            Icon::Forward,
                                            14.,
                                            rgb(palette().accent).into(),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_start()
                                .gap(px(6.))
                                .child(
                                    div().mt(px(2.)).flex_shrink_0().child(draw_icon(
                                        if playing { Icon::Radio } else { Icon::Clock },
                                        12.,
                                        rgb(if playing {
                                            palette().accent
                                        } else {
                                            palette().muted
                                        })
                                        .into(),
                                    )),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(detail(status).when(playing, |el| {
                                            el.text_color(rgb(palette().accent))
                                        }))
                                        .children(track.map(|track| {
                                            div()
                                                .truncate()
                                                .text_size(text_px(13.))
                                                .child(track_label(track))
                                        })),
                                ),
                        ),
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.open_friend_profile(peer);
                    cx.notify();
                }));
        let invite = self
            .friend_listening_action(peer, false, cx)
            .map(|invite| div().flex().px(px(13.)).pb(px(10.)).child(invite));
        home::surface()
            .w(px(width))
            .min_w_0()
            .overflow_hidden()
            .hover(|card| card.border_color(rgba(accent_rgba(0x70))))
            .child(preview)
            .children(invite)
    }

    pub(super) fn render_listening_invite(
        &self,
        fullscreen: bool,
        mini_amount: f32,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let (peer, id) = self.social.prompt?;
        let contact = self.library.data.social.contacts.get(&peer)?;
        let profile = contact
            .profile
            .as_ref()
            .map(|(_, profile)| profile.as_ref());
        let bottom = if fullscreen { 18. } else { 94. } + 55. * mini_amount;
        Some(
            div()
                .absolute()
                .right(px(18.))
                .bottom(px(bottom))
                .w(px(332.))
                .max_w(relative(0.9))
                .child(motion::reveal(
                    ("listen-invite", id),
                    div()
                        .occlude()
                        .rounded(px(11.))
                        .border_1()
                        .border_color(rgba(accent_rgba(0x6a)))
                        .shadow_md()
                        .bg(rgb(palette().modal))
                        .p(px(13.))
                        .flex()
                        .flex_col()
                        .gap(px(11.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(avatar(profile, 38.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(heading("Listen Together"))
                                        .child(detail(format!(
                                            "{} invited you to listen together.",
                                            contact.name()
                                        )))
                                        .when(self.social.room.is_some(), |el| {
                                            el.child(detail("Joining will switch your session."))
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .gap(px(7.))
                                .child(keyboard_control(pill_btn(
                                    ("listen-invite-decline", id),
                                    "Decline",
                                    false,
                                    cx.listener(move |s, _, _, cx| {
                                        if s.social.invitation(peer) == Some(id) {
                                            s.decline_social_room(peer);
                                        }
                                        cx.notify();
                                    }),
                                )))
                                .child(keyboard_control(pill_btn(
                                    ("listen-invite-join", id),
                                    "Join",
                                    true,
                                    cx.listener(move |s, _, _, cx| {
                                        if s.social.prompt == Some((peer, id))
                                            && s.social.invitation(peer) == Some(id)
                                        {
                                            s.join_social_room(peer);
                                        }
                                        cx.notify();
                                    }),
                                ))),
                        ),
                    self.library.data.lyrics.reduce_motion,
                )),
        )
    }

    fn render_social_room(&self, cx: &Context<Self>) -> Div {
        let title = || social_title(Icon::Radio, "Listen Together");
        let panel = card().when(
            self.social.room.is_some() || self.social.pending_magnet.is_some(),
            |el| {
                el.border_color(rgba(accent_rgba(0x34))).bg(linear_gradient(
                    130.,
                    linear_color_stop(rgba(accent_rgba(0x28)), 0.),
                    linear_color_stop(rgb(palette().card[0]), 0.85),
                ))
            },
        );
        let paste = || {
            keyboard_control(pill_btn(
                "room-paste-link",
                "Paste magnet link",
                false,
                cx.listener(|s, _, _, cx| s.paste_magnet(cx)),
            ))
        };
        let copy = |text| {
            keyboard_control(pill_btn(
                "room-copy-link",
                text,
                true,
                cx.listener(|s, _, _, cx| s.copy_magnet(cx)),
            ))
        };
        if self.social.pending_magnet.is_some() {
            return panel
                .child(title())
                .child(detail(
                    "Join the linked room to follow the host’s playback.",
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(keyboard_control(pill_btn(
                            "join-link-room",
                            "Join session",
                            true,
                            cx.listener(|s, _, _, cx| {
                                s.join_pending_magnet();
                                cx.notify();
                            }),
                        )))
                        .child(keyboard_control(pill_btn(
                            "cancel-link-preview",
                            "Cancel",
                            false,
                            cx.listener(|s, _, _, cx| {
                                s.social.pending_magnet = None;
                                cx.notify();
                            }),
                        ))),
                );
        }
        if let Some(room) = &self.social.room {
            let row = div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(9.));
            let end = |text| {
                keyboard_control(pill_btn(
                    "end-friends-room",
                    text,
                    false,
                    cx.listener(|s, _, _, cx| {
                        s.end_social_room();
                        cx.notify();
                    }),
                ))
            };
            return match room {
                Room::Hosting { id, invited, link } => {
                    let now = crate::library::unix_time_ms();
                    let mut joined: std::collections::BTreeMap<_, _> = invited
                        .iter()
                        .filter(|peer| {
                            self.social.presence.get(peer).is_some_and(|p| {
                                p.room_fresh() && p.live.room == RoomSignal::Guest(*id)
                            })
                        })
                        .filter_map(|peer| {
                            self.library
                                .data
                                .social
                                .contacts
                                .get(peer)
                                .map(|contact| (*peer, contact.name()))
                        })
                        .collect();
                    if let Some(link) = link {
                        joined.extend(
                            link.guests
                                .iter()
                                .filter(|(_, guest)| guest.active(now))
                                .map(|(key, guest)| (*key, guest.name.as_str())),
                        );
                    }
                    let count = joined.len();
                    panel
                        .child(title())
                        .child(
                            row.child(presence_pill(
                                if count == 0 {
                                    "Waiting for listeners".into()
                                } else {
                                    format!("Hosting · {count} joined")
                                },
                                count > 0,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .child(copy(if link.is_some() {
                                        "Copy magnet link"
                                    } else {
                                        "Create magnet link"
                                    }))
                                    .child(end("End session")),
                            ),
                        )
                        .when(!joined.is_empty(), |el| {
                            el.child(
                                div().flex().flex_wrap().gap(px(6.)).children(
                                    joined
                                        .into_values()
                                        .map(|name| presence_pill(name.to_owned(), true)),
                                ),
                            )
                        })
                }
                Room::Following {
                    host,
                    failed_track,
                    link,
                    reconnecting,
                    ..
                } => {
                    let playback = link
                        .as_ref()
                        .and_then(|link| link.playback.as_ref())
                        .or_else(|| {
                            if link.is_none() {
                                self.social.presence.get(host)
                            } else {
                                None
                            }
                        });
                    let unavailable = failed_track.is_some()
                        || playback
                            .and_then(|p| p.live.track.as_ref())
                            .is_some_and(|track| track.video.is_none());
                    let name = link
                        .as_ref()
                        .map(|link| link.name.as_str())
                        .or_else(|| {
                            self.library
                                .data
                                .social
                                .contacts
                                .get(host)
                                .map(Contact::name)
                        })
                        .unwrap_or("your friend");
                    let summary = if playback.is_none() {
                        "Waiting for the host…".into()
                    } else if *reconnecting {
                        format!("Reconnecting to {name}…")
                    } else {
                        format!("Listening with {name}")
                    };
                    panel
                        .child(
                            row.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap(px(9.))
                                    .child(title())
                                    .child(presence_pill(summary, playback.is_some())),
                            )
                            .child(end(if playback.is_some() {
                                "Leave session"
                            } else {
                                "Cancel join"
                            })),
                        )
                        .children(
                            unavailable
                                .then(|| detail("This track is unavailable on your player.")),
                        )
                }
            };
        }
        panel.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(title())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(self.social.key.is_some(), |el| {
                            el.child(copy("Create magnet link"))
                        })
                        .child(paste()),
                ),
        )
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

    fn friend_listening_action(
        &self,
        peer: PublicKey,
        primary: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let presence = self.social.presence.get(&peer);
        let status = match &self.social.room {
            Some(Room::Following { .. }) => return None,
            Some(Room::Hosting { id, invited, .. }) if invited.contains(&peer) => {
                let joined = presence
                    .is_some_and(|p| p.room_fresh() && p.live.room == RoomSignal::Guest(*id));
                Some(if joined {
                    "Listening together"
                } else {
                    "Invite sent"
                })
            }
            Some(Room::Hosting { id, .. })
                if presence.is_some_and(|p| p.live.room == RoomSignal::Declined(*id)) =>
            {
                Some("Invite closed")
            }
            _ => None,
        };
        Some(if let Some(status) = status {
            presence_pill(status, true).into_any_element()
        } else {
            keyboard_control(pill_btn(
                ("invite-to-friends-room", crate::key_hash(&peer.to_hex())),
                if self.social.room.is_some() {
                    "Invite to session"
                } else {
                    "Invite to listen together"
                },
                primary,
                cx.listener(move |s, _, _, cx| {
                    s.invite_to_room(peer);
                    cx.notify();
                }),
            ))
            .into_any_element()
        })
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
            .child(
                keyboard_control(icon_btn(
                    "remove-friend",
                    Icon::Trash,
                    14.,
                    palette().muted,
                    cx.listener(move |s, _, _, cx| {
                        s.set_friend_approval(peer, false, cx);
                        if !s
                            .library
                            .data
                            .social
                            .contacts
                            .get(&peer)
                            .is_some_and(Contact::mutual)
                        {
                            s.return_to_friends();
                        } else if let Some(hint) = s.social.hint.take() {
                            s.show_action_notice(hint, cx);
                        }
                        cx.notify();
                    }),
                ))
                .tooltip(control_tooltip("Remove friend")),
            );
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

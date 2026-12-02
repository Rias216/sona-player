use super::*;
use crate::social::{
    Contact, MAX_SUGGESTIONS, Member, Presence, Profile, Room, RoomSignal, SharedTrack, Stage,
    SuggestionKey,
};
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

impl SessionKind {
    fn end_label(self) -> Option<&'static str> {
        match self {
            Self::Link => None,
            Self::Hosting { .. } => Some("End session"),
            Self::Following { ready: true } => Some("Leave session"),
            Self::Following { ready: false } => Some("Cancel join"),
        }
    }
}

#[derive(Clone)]
pub(super) struct SessionPanel {
    kind: SessionKind,
    summary: String,
    host: Option<PublicKey>,
    stage: Option<Stage>,
    track: Option<SharedTrack>,
    playing: bool,
    controls_turn: bool,
    unavailable: bool,
}

#[derive(Default)]
pub(crate) struct SessionPanelMotion {
    panel: Option<SessionPanel>,
    reveal: motion::MeasuredReveal,
    pub(crate) suggestion_reorder: ReorderList<SuggestionKey>,
    pub(super) suggestion_scroll: ScrollHandle,
    room_wheel: Option<(RoomScroll, WheelMotion)>,
    scrollbar_grab: Option<(RoomScroll, Pixels)>,
    suggestion_dragged: bool,
    now_playing_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    promotion: Option<SuggestionPromotion>,
    portraits: HashMap<PublicKey, (String, Option<Arc<gpui::Image>>)>,
}

struct SessionListener {
    key: PublicKey,
    name: String,
    portrait: Option<Arc<gpui::Image>>,
    dj: bool,
    can_pass: bool,
}

impl SessionListener {
    fn face(&self, size: f32, accent: u32) -> Div {
        div()
            .size(px(size))
            .rounded_full()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(if self.dj { accent } else { 0xaaa0b2 }))
            .bg(rgb(0x302b38))
            .flex()
            .items_center()
            .justify_center()
            .child(if let Some(portrait) = &self.portrait {
                img(portrait.clone())
                    .size_full()
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else {
                div()
                    .text_size(text_px(size * 0.43))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xf4edf5))
                    .child(
                        self.name
                            .chars()
                            .next()
                            .unwrap_or('?')
                            .to_uppercase()
                            .collect::<String>(),
                    )
                    .into_any_element()
            })
    }
}

pub(super) struct ListeningRoomContent {
    panel: SessionPanel,
    cover: Option<art::CoverArt>,
    listeners: Vec<SessionListener>,
    suggestions: Vec<SuggestionRow>,
}

struct SuggestionRow {
    key: SuggestionKey,
    song: Track,
    cover: Option<art::CoverArt>,
    byline: String,
    mine: bool,
}

struct SuggestionPromotion {
    from: Bounds<Pixels>,
    cover: Option<art::CoverArt>,
    title: String,
    started: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RoomScroll {
    Suggestions,
    Listeners,
}

fn room_scroll_thumb(scroll: &ScrollHandle) -> Option<(Pixels, Pixels)> {
    let height = scroll.bounds().size.height;
    let limit = scroll.max_offset().height;
    if limit <= px(0.) || height <= px(0.) {
        return None;
    }
    let thumb = (height * (height / (height + limit))).clamp(px(22.).min(height), height);
    let top = (height - thumb) * (-scroll.offset().y / limit).clamp(0., 1.);
    Some((top, thumb))
}

fn room_surface_color() -> u32 {
    let colors = palette();
    mix_color(colors.card[0], colors.card[1], 0.62)
}

fn listening_banner(cover: Option<art::CoverArt>) -> Div {
    artist::artwork_banner(cover)
        .w_full()
        .rounded(px(9.))
        .child(div().absolute().inset_0().bg(linear_gradient(
            90.,
            linear_color_stop(rgba(0x100e13bd), 0.),
            linear_color_stop(rgba(0x100e137a), 1.),
        )))
}

const ROOM_WIDTH: f32 = 520.;
const ROOM_PADDING: f32 = 12.;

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

fn social_button(
    id: impl Into<ElementId>,
    icon: Icon,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let colors = palette();
    keyboard_control(div().id(id))
        .h(px(36.))
        .px(px(11.))
        .rounded(px(7.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .whitespace_nowrap()
        .text_size(text_px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .border_color(rgb(if primary {
            colors.accent
        } else {
            colors.border
        }))
        .bg(rgb(if primary { colors.accent } else { colors.pill }))
        .text_color(rgb(if primary {
            colors.on_accent
        } else {
            colors.text
        }))
        .hover(move |el| {
            if primary {
                el.bg(rgb(colors.accent_hover))
            } else {
                el.bg(rgb(colors.hover)).border_color(rgb(colors.outline))
            }
        })
        .active(move |el| {
            el.bg(rgb(if primary {
                mix_color(colors.accent, colors.on_accent, 0.13)
            } else {
                colors.active
            }))
        })
        .focus_visible(move |el| {
            el.border_color(rgb(if primary {
                colors.on_accent
            } else {
                colors.accent
            }))
        })
        .child(draw_icon(
            icon,
            15.,
            rgb(if primary {
                colors.on_accent
            } else {
                colors.muted
            })
            .into(),
        ))
        .child(label)
        .on_click(on_click)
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

pub(super) fn avatar(profile: Option<&Profile>, size: f32) -> Div {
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
                            .child(social_button(
                                "friends-settings",
                                Icon::Settings,
                                "Open settings",
                                true,
                                cx.listener(|s, _, _, cx| {
                                    s.navigate(Page::Settings);
                                    s.select_settings_section(SettingsSection::Integrations);
                                    cx.notify();
                                }),
                            ))
                            .when(!pending, |el| {
                                el.child(self.paste_magnet_button("Paste magnet link", cx))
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
        let room = self.render_social_room(width, window, cx);
        let relay_status = self
            .social
            .error
            .or_else(|| (has_key && !self.social.connected).then_some("Connecting…"));
        let toolbar = self.friends_toolbar(width, room_open, cx);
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
        page.children(room)
            .children(toolbar)
            .children(relay_status.map(|status| detail(status).px(px(3.))))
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
    }

    fn friends_toolbar(&self, width: f32, room_open: bool, cx: &Context<Self>) -> Option<Div> {
        let code = self.social.code();
        if code.is_none() && room_open {
            return None;
        }
        let has_code = code.is_some();
        let stacked = has_code && !room_open && width < 760.;
        Some(
            home::surface()
                .p(px(10.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .when(stacked, |el| el.flex_col().items_start())
                .when_some(code, |el, code| {
                    el.child(self.friend_code_actions(code, width, cx))
                })
                .when(!room_open, |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(7.))
                            .border_color(rgb(palette().border))
                            .when(has_code && !stacked, |el| el.border_l_1().pl(px(12.)))
                            .when(stacked, |el| el.w_full().border_t_1().pt(px(10.)))
                            .when(width < 300., |el| el.flex_col().items_start())
                            .when(has_code, |el| {
                                el.child(
                                    social_button(
                                        "start-listening-session",
                                        Icon::Radio,
                                        "Start session",
                                        true,
                                        cx.listener(|s, _, _, cx| s.start_listening_session(cx)),
                                    )
                                    .h(px(40.)),
                                )
                            })
                            .child(
                                self.paste_magnet_button("Join via link", cx)
                                    .h(px(40.))
                                    .tooltip(control_tooltip("Join from a copied session link")),
                            ),
                    )
                }),
        )
    }

    fn friend_code_actions(&self, code: String, width: f32, cx: &Context<Self>) -> Div {
        // Friend codes are ASCII: the Sona prefix followed by a Bech32 public key.
        let preview = format!("{}…{}", &code[..14], &code[code.len() - 6..]);
        let colors = palette();
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .when(width < 425., |el| el.flex_col().items_start())
            .child(
                keyboard_control(home::inset_surface().id("copy-friend-code"))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .h(px(40.))
                    .px(px(10.))
                    .cursor_pointer()
                    .hover(move |el| el.bg(rgb(colors.hover)).border_color(rgb(colors.outline)))
                    .active(move |el| el.bg(rgb(colors.active)))
                    .tooltip(control_tooltip("Copy friend code"))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .whitespace_nowrap()
                            .child(detail("Your friend code").text_size(text_px(12.)))
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_size(text_px(13.))
                                    .child(preview),
                            ),
                    )
                    .child(
                        div()
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .border_l_1()
                            .border_color(rgb(colors.border))
                            .pl(px(9.))
                            .text_size(text_px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(colors.accent))
                            .child(draw_icon(Icon::Copy, 14., rgb(colors.accent).into()))
                            .child("Copy"),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                        s.social.hint = None;
                        s.show_action_notice("Friend code copied", cx);
                        cx.notify();
                    })),
            )
            .child(
                social_button(
                    "paste-friend-code",
                    Icon::Clipboard,
                    "Paste friend code",
                    false,
                    cx.listener(|s, _, _, cx| s.paste_friend_code(cx)),
                )
                .h(px(40.))
                .bg(rgb(colors.panel))
                .tooltip(control_tooltip("Send a friend request using a copied code")),
            )
    }

    fn paste_magnet_button(&self, label: &'static str, cx: &Context<Self>) -> Stateful<Div> {
        social_button(
            "room-paste-link",
            Icon::Clipboard,
            label,
            false,
            cx.listener(|s, _, _, cx| s.paste_magnet(cx)),
        )
    }

    fn copy_magnet_button(&self, label: &'static str, cx: &Context<Self>) -> Stateful<Div> {
        social_button(
            "room-copy-link",
            Icon::Link,
            label,
            false,
            cx.listener(|s, _, _, cx| s.copy_magnet(cx)),
        )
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
                        el.child(social_button(
                            ("accept-friend", id),
                            Icon::Check,
                            "Accept",
                            true,
                            cx.listener(move |s, _, _, cx| s.set_friend_approval(peer, true, cx)),
                        ))
                    })
                    .child(social_button(
                        ("dismiss-friend-request", id),
                        Icon::Close,
                        if outgoing { "Cancel" } else { "Decline" },
                        false,
                        cx.listener(move |s, _, _, cx| s.set_friend_approval(peer, false, cx)),
                    )),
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
                } else {
                    s.show_action_notice("That invitation changed or expired. Ask your friend for a fresh invite.", cx);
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

    pub(crate) fn open_listening_room(&mut self) {
        if self.social.room.is_some() {
            if !matches!(self.dialog, Some(Dialog::ListeningSession)) {
                let motion = &mut self.session_panel_motion;
                motion.suggestion_reorder.cancel();
                motion.room_wheel = None;
                motion.scrollbar_grab = None;
                motion.promotion = None;
                motion.now_playing_bounds.set(None);
            }
            self.close_search();
            self.dialog = Some(Dialog::ListeningSession);
        }
    }

    fn session_panel(&self, preview_link: bool) -> Option<SessionPanel> {
        if preview_link && self.social.pending_magnet.is_some() {
            return Some(SessionPanel {
                kind: SessionKind::Link,
                summary: "You’ve been invited to a listening session.".into(),
                host: None,
                stage: None,
                track: None,
                playing: false,
                controls_turn: false,
                unavailable: false,
            });
        }
        let contacts = &self.library.data.social.contacts;
        let now = crate::social::room_time_ms();
        let local_playback = || {
            if self.social.waiting_for_song() {
                (None, false)
            } else {
                (
                    self.state.track.as_ref().map(SharedTrack::new),
                    self.state.playing,
                )
            }
        };
        let mut panel = match self.social.room.as_ref()? {
            Room::Hosting { link, failed_track } => {
                let host = link.magnet.host;
                let stage = link.stage(
                    crate::social::listener_name(&self.library.data.listener.username),
                    now,
                );
                let (track, playing) = if stage.turn.dj != host {
                    link.playback
                        .as_ref()
                        .filter(|frame| frame.playback_fresh())
                        .map_or((None, false), |frame| {
                            (frame.live.track.clone(), frame.live.playing)
                        })
                } else {
                    local_playback()
                };
                let alone = stage.members.len() == 1;
                SessionPanel {
                    kind: SessionKind::Hosting {
                        shared: link.shared,
                    },
                    summary: match (alone, link.has_invites()) {
                        (true, false) => "Waiting for listeners".into(),
                        (true, true) => "Waiting for friends to join…".into(),
                        (false, _) => format!("{} listening", stage.members.len()),
                    },
                    host: Some(host),
                    controls_turn: stage.turn.dj == host,
                    stage: Some(stage),
                    track,
                    playing,
                    unavailable: failed_track.as_ref().is_some_and(|id| {
                        self.state
                            .track
                            .as_ref()
                            .is_some_and(|track| track.id == *id)
                    }),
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
                    .filter(|name| !name.is_empty())
                    .or_else(|| contacts.get(host).map(Contact::name))
                    .unwrap_or("your friend");
                let stage = link.as_ref().and_then(|link| link.stage.as_ref());
                let controls_turn = stage
                    .is_some_and(|stage| Some(stage.turn.dj) == self.social.key)
                    && !self.social.playback_locked();
                let (track, playing) = if controls_turn {
                    local_playback()
                } else {
                    (
                        playback.and_then(|p| p.live.track.clone()),
                        playback.is_some_and(|p| p.live.playing) && !reconnecting,
                    )
                };
                SessionPanel {
                    kind: SessionKind::Following {
                        ready: playback.is_some(),
                    },
                    summary: if playback.is_none() {
                        format!("Connecting to {name}…")
                    } else if *reconnecting {
                        format!("Reconnecting to {name}…")
                    } else if link.as_ref().is_some_and(|link| link.passing_dj()) {
                        "Waiting for the host to confirm the DJ handoff…".into()
                    } else {
                        stage.map_or_else(
                            || format!("Listening with {name}"),
                            |stage| format!("{} listening", stage.members.len()),
                        )
                    },
                    host: Some(*host),
                    stage: stage.cloned(),
                    track,
                    playing,
                    controls_turn,
                    unavailable: failed_track.as_ref().is_some_and(|id| {
                        self.state
                            .track
                            .as_ref()
                            .is_some_and(|track| track.id == *id)
                    }),
                }
            }
        };
        if !self.social.connected {
            panel.summary = "Connecting to a relay…".into();
        } else if let Some(Room::Hosting { link, .. }) = &self.social.room
            && link.turn.dj != link.magnet.host
            && link.playback.as_ref().is_none_or(|frame| !frame.playback_fresh())
        {
            panel.summary = "Waiting for updates from the guest DJ…".into();
        }
        panel.unavailable |= panel
            .track
            .as_ref()
            .is_some_and(|track| track.video.is_none())
            && self.social.is_following();
        Some(panel)
    }

    fn render_social_room(
        &mut self,
        width: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let next = self.session_panel(true);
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
        let actions = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(7.))
            .when(width < 300., |el| el.flex_col().items_start());
        let actions = match panel.kind {
            SessionKind::Link => actions
                .child(
                    social_button(
                        "join-link-room",
                        Icon::Play,
                        "Join session",
                        true,
                        cx.listener(|s, _, _, cx| {
                            s.join_pending_magnet();
                            cx.notify();
                        }),
                    )
                    .h(px(30.)),
                )
                .child(
                    social_button(
                        "cancel-link-preview",
                        Icon::Close,
                        "Cancel",
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.social.pending_magnet = None;
                            cx.notify();
                        }),
                    )
                    .h(px(30.)),
                ),
            _ => actions.child(
                social_button(
                    "open-listening-room",
                    Icon::Forward,
                    "Open room",
                    true,
                    cx.listener(|s, _, _, cx| {
                        s.open_listening_room();
                        cx.notify();
                    }),
                )
                .h(px(32.)),
            )
            .when_some(panel.kind.end_label(), |el, label| {
                el.child(
                    social_button(
                        "leave-friends-room",
                        Icon::Close,
                        label,
                        false,
                        cx.listener(|s, _, _, cx| {
                            s.end_social_room();
                            cx.notify();
                        }),
                    )
                    .h(px(32.)),
                )
            }),
        };
        let summary = if let Some(track) = panel.track.as_ref() {
            format!("{} · {}", panel.summary, track_label(track))
        } else {
            panel.summary
        };
        let stacked = width < 470.;
        let body = home::surface()
            .px(px(11.))
            .py(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .when(stacked, |el| el.flex_col().items_start())
            .child(
                div()
                    .min_w_0()
                    .when(!stacked, |el| el.flex_1())
                    .when(stacked, |el| el.w_full())
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .size(px(34.))
                            .flex_shrink_0()
                            .rounded(px(7.))
                            .bg(rgba(accent_rgba(0x24)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(draw_icon(Icon::Radio, 16., rgb(palette().accent).into())),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(text_px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Listen Together"),
                            )
                            .child(detail(summary).truncate().id("listen-together-status")),
                    ),
            )
            .child(actions);
        Some(self.session_panel_motion.reveal.render(
            "listen-together-panel",
            body,
            amount,
            open,
            reduced,
        ))
    }

    pub(super) fn listening_room_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ListeningRoomContent> {
        let panel = self.session_panel(false)?;
        let my_turn = panel
            .stage
            .as_ref()
            .is_some_and(|stage| self.social.key == Some(stage.turn.dj));
        let cover = panel.track.as_ref().and_then(|shared| {
            let current = self.state.track.as_ref().filter(|track| {
                shared.video.as_deref() == Some(track.id.as_str())
                    || (my_turn && shared.video.is_none() && track.title == shared.title)
            });
            let track = current.cloned().or_else(|| shared.playable())?;
            self.covers.get_banner(&track, window, cx)
        });
        let local = self.social.key;
        let local_portrait = self.profile_avatar_image();
        let photos = &mut self.session_panel_motion.portraits;
        let members = panel
            .stage
            .as_ref()
            .map_or(&[][..], |stage| stage.members.as_slice());
        photos.retain(|key, _| members.iter().any(|member| member.key == *key));
        let listeners = members
            .iter()
            .map(|member: &Member| {
                let mine = Some(member.key) == local;
                let portrait = if mine {
                    local_portrait.clone()
                } else {
                    let encoded = self
                        .library
                        .data
                        .social
                        .contacts
                        .get(&member.key)
                        .and_then(|c| c.profile.as_ref())
                        .map_or("", |(_, p)| p.avatar.as_str());
                    let cached = photos.entry(member.key).or_default();
                    if cached.0 != encoded {
                        *cached = (encoded.to_owned(), photo(encoded));
                    }
                    cached.1.clone()
                };
                SessionListener {
                    key: member.key,
                    portrait,
                    name: if mine {
                        "You".into()
                    } else {
                        member.name.clone()
                    },
                    dj: panel
                        .stage
                        .as_ref()
                        .is_some_and(|stage| member.key == stage.turn.dj),
                    can_pass: panel.controls_turn && !mine && member.can_dj,
                }
            })
            .collect();
        let mut suggestions = Vec::new();
        if let Some(stage) = &panel.stage {
            let (displayed, legacy_pick) = match &self.social.room {
                Some(Room::Following {
                    link: Some(link), ..
                }) => (link.displayed_suggestions(), link.suggestion.clone()),
                _ => (None, None),
            };
            let mut add = |by: PublicKey, pick: &SharedTrack| {
                let Some(mut song) = pick.playable() else {
                    return;
                };
                // Prefer the artwork already known to this player, then use the video ID.
                song.thumbnail.clear();
                let song = self.playback_track(song);
                let Ok(key) = song.id.as_bytes().try_into() else {
                    return;
                };
                if suggestions.iter().any(|row: &SuggestionRow| row.key == key) {
                    return;
                }
                let mine = local == Some(by);
                let name = if mine {
                    "You"
                } else {
                    stage
                        .members
                        .iter()
                        .find(|member| member.key == by)
                        .map_or("Listener", |member| member.name.as_str())
                };
                let byline = if song.artist.is_empty() {
                    format!("Suggested by {name}")
                } else {
                    format!("{} · Suggested by {name}", song.artist)
                };
                suggestions.push(SuggestionRow {
                    key,
                    cover: self.covers.get_banner(&song, window, cx),
                    song,
                    byline,
                    mine,
                });
            };
            if let Some(queue) = displayed.as_ref().or(stage.suggestion_queue.as_ref()) {
                for item in &queue.items {
                    add(item.by, item.track());
                }
            } else {
                for member in &stage.members {
                    let pick = if local == Some(member.key) {
                        legacy_pick.as_ref()
                    } else {
                        member.suggestion.as_ref()
                    };
                    if let Some(pick) = pick {
                        add(member.key, pick);
                    }
                }
            }
        }
        Some(ListeningRoomContent {
            panel,
            cover,
            listeners,
            suggestions,
        })
    }

    fn room_scroll_handle(&self, area: RoomScroll) -> &ScrollHandle {
        match area {
            RoomScroll::Suggestions => &self.session_panel_motion.suggestion_scroll,
            RoomScroll::Listeners => &self.dialog_keys.scroll,
        }
    }

    fn scroll_room_list(
        &mut self,
        area: RoomScroll,
        event: &gpui::ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scroll = self.room_scroll_handle(area).clone();
        let motion = &mut self.session_panel_motion;
        if motion.suggestion_reorder.has_press()
            || motion.scrollbar_grab.is_some()
            || !matches!(event.delta, gpui::ScrollDelta::Lines(lines) if lines.x == 0. && lines.y != 0.)
            || scroll.max_offset().height <= px(0.)
        {
            motion.room_wheel = None;
            return;
        }
        cx.stop_propagation();
        let delta = event.delta.pixel_delta(window.line_height()).y * 0.72;
        if self.library.data.lyrics.reduce_motion {
            motion.room_wheel = None;
            let mut offset = scroll.offset();
            offset.y = (offset.y + delta).clamp(-scroll.max_offset().height, px(0.));
            scroll.set_offset(offset);
            cx.notify();
            return;
        }
        let previous = motion
            .room_wheel
            .take()
            .filter(|(list, _)| *list == area)
            .map(|(_, motion)| motion);
        motion.room_wheel = WheelMotion::retarget(
            previous,
            scroll.offset().y,
            scroll.max_offset().height,
            delta,
            0.165,
        )
        .map(|motion| (area, motion));
        cx.notify();
    }

    fn move_room_thumb(&mut self, y: Pixels) {
        if let Some((area, grab)) = self.session_panel_motion.scrollbar_grab {
            let scroll = self.room_scroll_handle(area);
            if let Some((_, thumb)) = room_scroll_thumb(scroll) {
                let bounds = scroll.bounds();
                let travel = bounds.size.height - thumb;
                if travel > px(0.) {
                    let position = ((y - bounds.top() - grab) / travel).clamp(0., 1.);
                    scroll.set_offset(point(
                        scroll.offset().x,
                        -scroll.max_offset().height * position,
                    ));
                }
            }
        }
    }

    fn room_scroll_frame(
        &self,
        area: RoomScroll,
        rows: Stateful<Div>,
        overflowing: bool,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .relative()
            .w_full()
            .child(rows)
            .when(overflowing, |el| {
                let paint_scroll = self.room_scroll_handle(area).clone();
                let surface = room_surface_color();
                let dragging = self
                    .session_panel_motion
                    .scrollbar_grab
                    .is_some_and(|(active, _)| active == area);
                let id = match area {
                    RoomScroll::Suggestions => "suggestion-scrollbar",
                    RoomScroll::Listeners => "listener-scrollbar",
                };
                el.child(motion::pointer_events(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let Some((top, height)) = room_scroll_thumb(&paint_scroll) else {
                                return;
                            };
                            let fade = px(15.).min(bounds.size.height * 0.25);
                            if fade > px(0.) {
                                let distance = -paint_scroll.offset().y;
                                let remaining = paint_scroll.max_offset().height - distance;
                                let transparent = linear_color_stop(rgba(surface << 8), 1.);
                                for (depth, y, angle) in [
                                    (distance, bounds.top(), 180.),
                                    (remaining, bounds.bottom() - fade, 0.),
                                ] {
                                    if depth > px(0.) {
                                        let alpha = (255. * (depth / fade).min(1.)) as u32;
                                        let strip = Bounds::new(
                                            point(bounds.left(), y),
                                            gpui::size(bounds.size.width, fade),
                                        );
                                        let solid =
                                            linear_color_stop(rgba((surface << 8) | alpha), 0.);
                                        window.paint_quad(gpui::fill(
                                            strip,
                                            linear_gradient(angle, solid, transparent),
                                        ));
                                    }
                                }
                            }
                            let thumb = Bounds::new(
                                point(bounds.right() - px(5.), bounds.top() + top),
                                gpui::size(px(2.5), height),
                            );
                            let alpha = if dragging { 0x74 } else { 0x39 };
                            window.paint_quad(
                                gpui::fill(thumb, rgba((palette().text << 8) | alpha))
                                    .corner_radii(gpui::Corners::all(px(1.25))),
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                    false,
                ))
                .child(
                    div()
                        .id(id)
                        .absolute()
                        .right_0()
                        .top_0()
                        .bottom_0()
                        .w(px(10.))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                                let scroll = s.room_scroll_handle(area);
                                if let Some((top, height)) = room_scroll_thumb(scroll) {
                                    let offset = event.position.y - scroll.bounds().top() - top;
                                    let room = &mut s.session_panel_motion;
                                    room.room_wheel = None;
                                    let grab = if (px(0.)..=height).contains(&offset) {
                                        offset
                                    } else {
                                        height * 0.5
                                    };
                                    room.scrollbar_grab = Some((area, grab));
                                    s.move_room_thumb(event.position.y);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }),
                        ),
                )
                // Paint the wheel handler after the viewport so it sees the event before native scrolling.
                .child(div().absolute().inset_0().on_scroll_wheel(cx.listener(
                    move |s, event, window, cx| s.scroll_room_list(area, event, window, cx),
                )))
            })
    }

    pub(super) fn move_room_pointer(&mut self, event: &gpui::MouseMoveEvent) -> Option<bool> {
        let motion = &mut self.session_panel_motion;
        if motion.scrollbar_grab.is_some() {
            if event.dragging() {
                self.move_room_thumb(event.position.y);
            } else {
                motion.scrollbar_grab = None;
            }
            return Some(true);
        }
        let redraw = motion.suggestion_reorder.move_pointer(event)?;
        motion.suggestion_dragged |= redraw;
        Some(redraw)
    }

    fn play_room_suggestion(
        &mut self,
        key: SuggestionKey,
        song: Track,
        cover: Option<art::CoverArt>,
        cx: &mut Context<Self>,
    ) {
        if !self
            .session_panel(false)
            .is_some_and(|panel| panel.controls_turn)
        {
            return;
        }
        let room = &mut self.session_panel_motion;
        if !self.library.data.lyrics.reduce_motion
            && let Some(from) = room
                .suggestion_reorder
                .item_bounds(key, &room.suggestion_scroll)
            && from.intersects(&room.suggestion_scroll.bounds())
        {
            room.promotion = Some(SuggestionPromotion {
                from,
                cover,
                title: song.title.clone(),
                started: Instant::now(),
            });
        }
        self.play(song);
        cx.notify();
    }

    pub(super) fn finish_suggestion_drag(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
    ) -> bool {
        let motion = &mut self.session_panel_motion;
        if motion.scrollbar_grab.take().is_some() {
            return true;
        }
        let (dragged, change) =
            motion
                .suggestion_reorder
                .finish(position, &motion.suggestion_scroll, window);
        motion.suggestion_dragged |= dragged;
        if matches!(self.dialog, Some(Dialog::ListeningSession))
            && let Some((from, to)) = change
        {
            self.reorder_room_suggestions(from, to);
        }
        dragged
    }

    pub(super) fn render_listening_room(
        &mut self,
        ListeningRoomContent {
            panel,
            cover,
            listeners,
            suggestions,
        }: ListeningRoomContent,
        window: &mut Window,
        cx: &Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, Option<usize>) -> Stateful<Div>,
        register_suggestion: &impl Fn(ElementId, Stateful<Div>, usize) -> Stateful<Div>,
    ) -> Option<Div> {
        let close = keyboard_control(icon_btn(
            "close-listening-room",
            Icon::Close,
            16.,
            palette().muted,
            cx.listener(|s, _, _, cx| {
                s.dialog = None;
                cx.notify();
            }),
        ))
        .tooltip(control_tooltip("Close room"));
        let shared = match panel.kind {
            SessionKind::Hosting { shared } => Some(shared),
            _ => None,
        };
        let end = social_button(
            "end-friends-room",
            Icon::Close,
            panel.kind.end_label()?,
            false,
            cx.listener(|s, _, _, cx| {
                s.end_social_room();
                cx.notify();
            }),
        )
        .h(px(31.));
        let height = f32::from(window.viewport_size().height) / UI_SCALE;
        let stage = panel.stage.as_ref();
        let colors = palette();
        let header = div()
            .flex()
            .items_center()
            .gap(px(11.))
            .px(px(4.))
            .child(
                div()
                    .size(px(38.))
                    .rounded(px(11.))
                    .flex_shrink_0()
                    .bg(rgba(accent_rgba(0x20)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(draw_icon(Icon::Radio, 20., rgb(colors.accent).into())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(heading("Listen Together").text_color(rgb(colors.heading)))
                    .child(detail(panel.summary.clone()).truncate()),
            )
            .child(register("close-listening-room".into(), close, None));
        let can_control = panel.controls_turn;
        let track = panel.track.as_ref();
        let title = match track {
            Some(track) if track.title.is_empty() => "Unknown track",
            Some(track) => &track.title,
            None => "Waiting for a song",
        };
        let subtitle = if let Some(track) = track {
            track.artist.clone()
        } else if can_control {
            "You have the baton".into()
        } else {
            stage
                .and_then(|stage| stage.members.iter().find(|m| m.key == stage.turn.dj))
                .map_or_else(String::new, |dj| format!("{} has the baton", dj.name))
        };
        let playback = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .when(can_control && track.is_some(), |el| {
                let button = keyboard_control(icon_btn(
                    "session-toggle-playback",
                    if panel.playing {
                        Icon::Pause
                    } else {
                        Icon::Play
                    },
                    17.,
                    0xffffff,
                    cx.listener(|s, _, _, cx| {
                        s.toggle();
                        cx.notify();
                    }),
                ))
                .size(px(34.))
                .rounded_full()
                .bg(rgba(0xffffff26))
                .tooltip(control_tooltip(if panel.playing {
                    "Pause"
                } else {
                    "Resume"
                }));
                el.child(register("session-toggle-playback".into(), button, None))
            })
            .when(can_control, |el| {
                let button = social_button(
                    "session-choose-song",
                    Icon::Search,
                    if track.is_some() {
                        "Change song"
                    } else {
                        "Choose a song"
                    },
                    true,
                    cx.listener(|s, _, window, cx| {
                        s.open_search(window);
                        cx.notify();
                    }),
                );
                el.child(register(
                    "session-choose-song".into(),
                    button.rounded_full().h(px(34.)),
                    None,
                ))
            });

        let listener_scroll = self.dialog_keys.scroll.clone();
        let room_motion = &mut self.session_panel_motion;
        if let Some((area, wheel)) = &mut room_motion.room_wheel {
            let scroll = match area {
                RoomScroll::Suggestions => &room_motion.suggestion_scroll,
                RoomScroll::Listeners => &listener_scroll,
            };
            if !self.library.data.lyrics.reduce_motion && wheel.advance(scroll) {
                window.request_animation_frame();
            } else {
                room_motion.room_wheel = None;
            }
        }
        let playing_bounds = room_motion.now_playing_bounds.clone();
        let promotion = room_motion.promotion.as_ref().and_then(|promotion| {
            let time = (promotion.started.elapsed().as_secs_f32() / 0.52).min(1.);
            let destination = playing_bounds.get()?;
            if time >= 1. || self.library.data.lyrics.reduce_motion {
                return None;
            }
            window.request_animation_frame();
            let progress = motion::ease_out(time);
            let offset = (promotion.from.origin - destination.origin) * (1. - progress);
            let width = promotion.from.size.width
                + (destination.size.width - promotion.from.size.width) * progress;
            let height = promotion.from.size.height
                + (destination.size.height - promotion.from.size.height) * progress;
            let alpha = (time / 0.10).min(1.) * (1. - ((time - 0.62) / 0.38).clamp(0., 1.));
            Some(deferred(motion::pointer_events(
                listening_banner(promotion.cover.clone())
                    .absolute()
                    .left(offset.x)
                    .top(offset.y)
                    .w(width)
                    .h(height)
                    .border_color(rgba(accent_rgba(0xb0)))
                    .opacity(alpha)
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .flex()
                            .items_center()
                            .px(px(13.))
                            .child(
                                heading(promotion.title.clone())
                                    .text_color(rgb(0xffffff))
                                    .truncate(),
                            ),
                    ),
                false,
            )))
        });
        if promotion.is_none() {
            room_motion.promotion = None;
        }
        let now_playing = listening_banner(cover).h(px(66.)).flex_shrink_0().child(
            div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(13.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            heading(title.to_owned())
                                .text_color(rgb(0xffffff))
                                .truncate(),
                        )
                        .when(!subtitle.is_empty(), |el| {
                            el.child(detail(subtitle).text_color(rgb(0xe4dfe3)).truncate())
                        }),
                )
                .when(can_control, |el| el.child(playback)),
        );
        let now_playing = div()
            .relative()
            .w_full()
            .h(px(66.))
            .flex_shrink_0()
            .child(now_playing)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, _| playing_bounds.set(Some(bounds)),
                )
                .absolute()
                .inset_0(),
            )
            .children(promotion);
        let suggestion_section = stage
            .filter(|stage| stage.accepts_suggestions)
            .map(|stage| {
                let queue_supported = stage.suggestion_queue.is_some();
                let can_remove = can_control
                    && stage
                        .suggestion_queue
                        .as_ref()
                        .is_some_and(|queue| queue.can_remove);
                let can_reorder = can_control && queue_supported && suggestions.len() > 1;
                let scroll = self.session_panel_motion.suggestion_scroll.clone();
                let reorder = &mut self.session_panel_motion.suggestion_reorder;
                if !can_reorder {
                    reorder.cancel();
                }
                let layout = reorder.layout(
                    suggestions.iter().map(|row| row.key).collect(),
                    &scroll,
                    self.library.data.lyrics.reduce_motion,
                    window,
                );
                let find = social_button(
                    "find-suggestion",
                    Icon::Search,
                    "Find a song",
                    false,
                    cx.listener(|s, _, window, cx| {
                        s.open_search(window);
                        cx.notify();
                    }),
                );
                let count = if queue_supported {
                    format!("{} / {}", suggestions.len(), MAX_SUGGESTIONS)
                } else {
                    suggestions.len().to_string()
                };
                let mut section = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(9.))
                                    .child(heading("Suggestions"))
                                    .child(detail(count)),
                            )
                            .when(self.room_accepts_suggestions(), |el| {
                                el.child(register("find-suggestion".into(), find, None))
                            }),
                    )
                    .children(self.social.hint.map(detail));
                let limit = (height * 0.30).clamp(64., 246.);
                let overflowing = layout.order.len() as f32 * 55. > limit;
                let mut rows = div()
                    .id("room-suggestions")
                    .track_scroll(&scroll)
                    .max_h(px(limit))
                    .overflow_y_scroll()
                    .when(overflowing, |el| el.pr(px(10.)))
                    .flex()
                    .flex_col();
                let mut by_key: HashMap<_, _> =
                    suggestions.into_iter().map(|row| (row.key, row)).collect();
                for (index, &key) in layout.order.iter().enumerate() {
                    let SuggestionRow {
                        song,
                        cover,
                        byline,
                        mine,
                        ..
                    } = by_key.remove(&key).expect("rendered suggestion");
                    let promotion_cover = cover.clone();
                    let title = song.title.clone();
                    let id = crate::key_hash(&song.id);
                    let label = div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(text_px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xffffff))
                                .truncate()
                                .child(title),
                        )
                        .child(detail(byline).text_color(rgb(0xe4dfe3)).truncate());
                    let content = div()
                        .relative()
                        .size_full()
                        .flex()
                        .items_center()
                        .px(px(4.))
                        .child(if can_control {
                            let play_id: ElementId = ("play-suggestion", id).into();
                            let play = keyboard_control(div().id(play_id.clone()))
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .rounded(px(6.))
                                .px(px(7.))
                                .flex()
                                .items_center()
                                .gap(px(9.))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgba(0xffffff1c)))
                                .child(draw_icon(Icon::Play, 13., rgb(0xffffff).into()))
                                .child(label)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(
                                        move |s, event: &gpui::MouseDownEvent, window, _| {
                                            let room = &mut s.session_panel_motion;
                                            room.suggestion_dragged = false;
                                            room.room_wheel = None;
                                            if can_reorder {
                                                room.suggestion_reorder.start(
                                                    key,
                                                    event.position,
                                                    &room.suggestion_scroll,
                                                    motion::ReorderAnchor::Row,
                                                    window,
                                                );
                                            }
                                        },
                                    ),
                                )
                                .on_click(cx.listener(move |s, event: &ClickEvent, _, cx| {
                                    if matches!(event, ClickEvent::Mouse(_))
                                        && s.session_panel_motion.suggestion_dragged
                                    {
                                        return;
                                    }
                                    s.play_room_suggestion(
                                        key,
                                        song.clone(),
                                        promotion_cover.clone(),
                                        cx,
                                    );
                                }))
                                .tooltip(control_tooltip("Play suggestion"));
                            register_suggestion(play_id, play, index).into_any_element()
                        } else {
                            div()
                                .px(px(8.))
                                .min_w_0()
                                .flex_1()
                                .child(label)
                                .into_any_element()
                        })
                        .when(
                            can_remove || (mine && self.room_accepts_suggestions()),
                            |el| {
                                let id: ElementId = ("remove-suggestion", id).into();
                                let button = keyboard_control(icon_btn(
                                    id.clone(),
                                    if can_remove { Icon::Trash } else { Icon::Close },
                                    14.,
                                    0xffffff,
                                    cx.listener(move |s, _, _, cx| {
                                        if can_remove {
                                            s.remove_room_suggestion(key, cx);
                                        } else {
                                            s.withdraw_room_suggestion(key, cx);
                                        }
                                    }),
                                ))
                                .tooltip(control_tooltip(if can_remove {
                                    "Remove suggestion"
                                } else {
                                    "Withdraw suggestion"
                                }));
                                el.child(register_suggestion(id, button, index))
                            },
                        );
                    let banner = listening_banner(cover)
                        .h(px(51.))
                        .child(content)
                        .when(layout.is_lifted(key), |el| {
                            el.border_color(rgba(accent_rgba(0xb0)))
                        });
                    rows = rows.child(layout.item(
                        ("suggestion-position", id),
                        key,
                        div().w_full().flex_shrink_0().pb(px(4.)).child(banner),
                    ));
                }
                if layout.order.is_empty() {
                    section =
                        section.child(detail("Find a song and choose Suggest to share your pick."));
                } else {
                    section = section.child(self.room_scroll_frame(
                        RoomScroll::Suggestions,
                        rows,
                        overflowing,
                        cx,
                    ));
                }
                section
            });

        Some(
            context_menu_surface()
                .bg(rgb(room_surface_color()))
                .w(px(ROOM_WIDTH))
                .max_w(window.viewport_size().width - px(24.))
                .p(px(ROOM_PADDING))
                .flex()
                .flex_col()
                .gap(px(12.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(header)
                .child(now_playing)
                .children(suggestion_section)
                .when(panel.unavailable, |el| {
                    el.child(detail("This track is unavailable on your player.").px(px(4.)))
                })
                .when(stage.is_some(), |el| {
                    let limit = (height * 0.18).clamp(42., 132.);
                    let overflowing = listeners.len() as f32 * 42. > limit;
                    let mut listener_list = div()
                        .id("session-listeners")
                        .max_h(px(limit))
                        .track_scroll(&self.dialog_keys.scroll)
                        .overflow_y_scroll()
                        .when(overflowing, |el| el.pr(px(10.)))
                        .flex()
                        .flex_col();
                    for (index, listener) in listeners.iter().enumerate() {
                        listener_list = listener_list.child(Self::session_listener(
                            panel.host, listener, index, cx, register,
                        ));
                    }
                    el.child(
                        div()
                            .child(
                                detail(format!("Listeners · {}", listeners.len()))
                                    .px(px(5.))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(self.room_scroll_frame(
                                RoomScroll::Listeners,
                                listener_list,
                                overflowing,
                                cx,
                            )),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .border_t_1()
                        .border_color(rgb(colors.border))
                        .pt(px(10.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .when(shared.is_none(), |el| el.justify_end())
                        .when_some(shared, |el, shared| {
                            let share = self
                                .copy_magnet_button(
                                    if shared {
                                        "Copy session link"
                                    } else {
                                        "Share session"
                                    },
                                    cx,
                                )
                                .h(px(31.));
                            el.child(register("room-copy-link".into(), share, None))
                        })
                        .child(register("end-friends-room".into(), end, None)),
                ),
        )
    }

    fn session_listener(
        host: Option<PublicKey>,
        listener: &SessionListener,
        index: usize,
        cx: &Context<Self>,
        register: &impl Fn(ElementId, Stateful<Div>, Option<usize>) -> Stateful<Div>,
    ) -> Div {
        let colors = palette();
        let peer = listener.key;
        let dj = listener.dj;
        let host = host == Some(peer);
        let role = match (host, dj) {
            (true, true) => "Host · DJ",
            (true, false) => "Host",
            (false, true) => "DJ",
            (false, false) => "Listener",
        };
        div()
            .h(px(42.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(5.))
            .child(listener.face(28., colors.accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(text_px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(listener.name.clone()),
                    )
                    .when(listener.can_pass, |el| {
                        let id: ElementId =
                            ("session-make-dj", crate::key_hash(&peer.to_hex())).into();
                        let make_dj = keyboard_control(pill_btn(
                            id.clone(),
                            "Make DJ",
                            false,
                            cx.listener(move |s, _, _, cx| s.pass_session_baton(peer, cx)),
                        ))
                        .h(px(22.))
                        .px(px(7.))
                        .py(px(0.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_size(text_px(11.));
                        el.child(register(id, make_dj, Some(index)))
                    }),
            )
            .child(detail(role).text_color(rgb(if dj { colors.accent } else { colors.muted })))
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
            Some(Room::Hosting { link, .. })
                if link.has_guest(peer, crate::social::room_time_ms()) =>
            {
                FriendInviteAction::Unavailable
            }
            Some(Room::Hosting { link, .. }) if link.is_invited(peer) => {
                if presence.is_some_and(|p| p.listening_in(link.magnet.id)) {
                    FriendInviteAction::Unavailable
                } else {
                    FriendInviteAction::Cancel
                }
            }
            Some(Room::Hosting { link, .. })
                if presence
                    .is_some_and(|p| p.live.room == RoomSignal::Declined(link.magnet.id)) =>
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

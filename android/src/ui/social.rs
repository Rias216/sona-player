use super::{
    Page, Sona, caption, choice_chip, control, cover, icon, motion, palette, pill, time, title,
};
use crate::{
    catalog::Track,
    library::ProfileImageBytes,
    media,
    social::{self, Magnet, SongHighlight, SongNote},
    waveform::Waveform,
};
use gpui::{prelude::*, *};
use nostr::prelude::PublicKey;
use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) struct ShareDraft {
    track: Track,
    peer: Option<PublicKey>,
    range: Option<SongHighlight>,
    scrubs: [motion::SharedScrub; 2],
    attachment: ProfileImageBytes,
    image: Option<Arc<Image>>,
    loading_image: bool,
    waveform: Option<Arc<Waveform>>,
    waveform_pending: Option<bool>,
}

pub(super) fn image_for(bytes: &ProfileImageBytes) -> Option<Arc<Image>> {
    let bytes = bytes.bytes();
    let format = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Gif => ImageFormat::Gif,
        _ => return None,
    };
    Some(Arc::new(Image::from_bytes(format, bytes.to_vec())))
}

fn card() -> Div {
    super::surface().flex().flex_col().gap_3().p_3()
}

fn song_card(track: &Track) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .size(px(60.))
                .rounded_md()
                .flex_none()
                .overflow_hidden()
                .child(cover(track, 180)),
        )
        .child(
            div()
                .min_w_0()
                .child(title(track.title.clone(), 19.).truncate())
                .child(caption(track.artist.clone()).truncate()),
        )
}

fn waveform_view(waveform: Arc<Waveform>, highlight: Option<SongHighlight>) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let step = bounds.size.width / waveform.peaks.len() as f32;
            for (i, &peak) in waveform.peaks.iter().enumerate() {
                let height = bounds.size.height * (f32::from(peak) / 255.).max(0.06);
                let millis = waveform.duration_ms * i as u32 / waveform.peaks.len() as u32;
                let active =
                    highlight.is_none_or(|range| millis >= range.start_ms && millis < range.end_ms);
                window.paint_quad(fill(
                    Bounds::new(
                        point(
                            bounds.left() + step * i as f32,
                            bounds.center().y - height * 0.5,
                        ),
                        size((step - px(1.)).max(px(1.)), height),
                    ),
                    rgb(if active {
                        palette().accent
                    } else {
                        palette().outline
                    }),
                ));
            }
        },
    )
    .w_full()
    .h(px(50.))
}

impl Sona {
    pub(super) fn social_enabled(&self) -> bool {
        self.saved
            .device
            .as_ref()
            .is_some_and(|saved| saved.friends)
    }

    fn configure_room(&mut self, cx: &mut Context<Self>) {
        self.select_phone_playback();
        media::keep_playback_controller(self.room.active());
        self.apply_playback_preferences();
        self.publish_device();
        if self.room.active() && self.room_tick.is_none() {
            self.room_tick = Some(cx.spawn(async move |entity, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(750))
                        .await;
                    if !entity
                        .update(cx, |this, cx| {
                            this.drive_room(cx);
                            this.publish_device();
                            if this.current_page() == Some(Page::Room) {
                                cx.notify();
                            }
                            this.room.active()
                        })
                        .unwrap_or(false)
                    {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }

    fn start_room(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.device.account.filter(|_| self.social_enabled()) {
            self.room.start(key);
            self.configure_room(cx);
        } else {
            self.open(Page::Friends);
            cx.notify();
        }
    }

    pub(super) fn open_room_link(&mut self, magnet: Magnet, cx: &mut Context<Self>) {
        let Some(key) = self.device.account.filter(|_| self.social_enabled()) else {
            self.message =
                Some("Enable Friends, then paste the room link in Listen Together".into());
            self.open(Page::Friends);
            cx.notify();
            return;
        };
        if magnet.host == key {
            self.message = Some("This room uses your Friends identity".into());
            cx.notify();
            return;
        }
        if self.room.active() {
            self.leave_room("Left your previous room", cx);
        }
        self.room.join(magnet);
        self.open(Page::Room);
        self.drive_room(cx);
        self.configure_room(cx);
    }

    pub(super) fn leave_room(&mut self, message: &str, cx: &mut Context<Self>) {
        if self.room.active() {
            let muted = self.room.locked(self.device.account);
            self.room.leave(crate::friend_profile::listener_name(
                &self.saved.listener_name,
            ));
            self.room_tick = None;
            media::keep_playback_controller(false);
            if muted {
                let _ = media::command("pause", "", 0);
            }
            self.apply_playback_preferences();
            self.publish_device();
            self.message = Some(message.into());
        }
        cx.notify();
    }

    pub(super) fn drive_room(&mut self, cx: &mut Context<Self>) {
        if let Some(local) = self.device.account
            && let Some(message) = self.room.drive(local, &self.playback)
        {
            self.leave_room(message, cx);
        }
    }

    pub(super) fn suggest_in_room(&mut self, track: Track, cx: &mut Context<Self>) {
        if let Some(local) = self.device.account {
            self.room.suggest(local, Some(&track), None);
            self.drive_room(cx);
            self.publish_device();
            self.message = Some("Suggestion added to the room".into());
            cx.notify();
        }
    }

    pub(super) fn room_view(&self, cx: &Context<Self>) -> Div {
        let name = crate::friend_profile::listener_name(&self.saved.listener_name);
        let contacts = self.saved.device.as_ref().map(|saved| &saved.contacts);
        let stage = self.room.stage(name.clone());
        let suggestions = self.room.suggestions(name);
        let local = self.device.account;
        let can_dj = !self.room.locked(local);
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                card()
                    .child(title(self.room.status(), 24.))
                    .child(caption(if self.device.connected {
                        "Connected to Friends"
                    } else {
                        "Connecting to relays…"
                    }))
                    .when_some(
                        self.playback.track().filter(|_| self.room.active()),
                        |box_, track| box_.child(song_card(track)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .when(!self.room.active(), |row| {
                                row.child(
                                    pill("host-room", "Start room", "icons/radio.svg", true)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.start_room(cx)),
                                        ),
                                )
                                .child(
                                    pill(
                                        "paste-room",
                                        "Paste room link",
                                        "icons/clipboard.svg",
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            let magnet = cx
                                                .read_from_clipboard()
                                                .and_then(|item| item.text())
                                                .as_deref()
                                                .and_then(Magnet::parse);
                                            if let Some(magnet) = magnet {
                                                this.open_room_link(magnet, cx);
                                            } else {
                                                this.message =
                                                    Some("Copy a Sona room link first".into());
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                            })
                            .when(self.room.hosting(), |row| {
                                row.child(
                                    pill("copy-room", "Copy room link", "icons/link.svg", true)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(link) = this.room.copy_link() {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    link,
                                                ));
                                                this.publish_device();
                                                this.message = Some("Room link copied".into());
                                                cx.notify();
                                            }
                                        })),
                                )
                            })
                            .when(self.room.active(), |row| {
                                row.child(
                                    pill(
                                        "leave-room",
                                        if self.room.hosting() {
                                            "End room"
                                        } else {
                                            "Leave room"
                                        },
                                        "icons/close.svg",
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.leave_room("Left the listening room", cx)
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .when_some(stage, |column, stage| {
                column.child(
                    card().child(title("Listeners", 19.)).children(
                        stage
                            .members
                            .into_iter()
                            .enumerate()
                            .map(|(index, member)| {
                                let peer = member.key;
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_h(px(44.))
                                    .child(icon("icons/person.svg", palette().accent, 19.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(title(member.name, 15.).truncate()),
                                    )
                                    .when(stage.turn.dj == peer, |row| row.child(caption("DJ")))
                                    .when(can_dj && member.can_dj && Some(peer) != local, |row| {
                                        row.child(
                                            pill(
                                                ("pass-baton", index),
                                                "Pass DJ",
                                                "icons/forward.svg",
                                                false,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(key) = this.device.account {
                                                        this.room.pass(key, peer);
                                                        this.publish_device();
                                                        cx.notify();
                                                    }
                                                }),
                                            ),
                                        )
                                    })
                            }),
                    ),
                )
            })
            .when_some(suggestions, |column, suggestions| {
                let previous: Vec<_> = suggestions.items.iter().map(|item| item.key()).collect();
                column.child(
                    card()
                        .child(title("Suggested songs", 19.))
                        .when(suggestions.items.is_empty(), |box_| {
                            box_.child(caption("Use any song’s menu to suggest it to the room."))
                        })
                        .children(suggestions.items.into_iter().enumerate().filter_map(
                            |(index, item)| {
                                let track = item.track().playable()?;
                                let key = item.key();
                                let up = index.checked_sub(1).map(|i| previous[i]);
                                let to_play = track.clone();
                                Some(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(div().flex_1().min_w_0().child(song_card(&track)))
                                        .when(can_dj, |row| {
                                            row.child(
                                                control(
                                                    ("play-suggested", index),
                                                    "icons/play.svg",
                                                    palette().accent,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.send_tracks(
                                                        "replace",
                                                        &[to_play.clone()],
                                                        0,
                                                    );
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .when_some(up.filter(|_| can_dj), |row, neighbor| {
                                            row.child(
                                                control(
                                                    ("bump-suggested", index),
                                                    "icons/prev.svg",
                                                    palette().muted,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.room.reorder(key, neighbor);
                                                    this.publish_device();
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .when(can_dj || Some(item.by) == local, |row| {
                                            row.child(
                                                control(
                                                    ("remove-suggested", index),
                                                    "icons/close.svg",
                                                    palette().muted,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(local) = this.device.account {
                                                        if Some(item.by) == Some(local) {
                                                            this.room.suggest(
                                                                local,
                                                                None,
                                                                Some(key),
                                                            );
                                                        } else {
                                                            this.room.remove(key);
                                                        }
                                                        this.publish_device();
                                                        cx.notify();
                                                    }
                                                })),
                                            )
                                        }),
                                )
                            },
                        )),
                )
            })
            .when_some(contacts, |column, contacts| {
                column.children(
                    contacts
                        .iter()
                        .filter(|(_, contact)| contact.mutual())
                        .enumerate()
                        .filter_map(|(index, (&peer, contact))| {
                            let invitation = self.room.invitation(peer);
                            if !self.room.hosting() && invitation.is_none() {
                                return None;
                            }
                            Some(
                                card()
                                    .child(title(contact.name().to_owned(), 17.))
                                    .when(self.room.hosting(), |row| {
                                        row.child(
                                            pill(
                                                ("invite-peer", index),
                                                if self.room.invited(peer) {
                                                    "Invited"
                                                } else {
                                                    "Invite to room"
                                                },
                                                "icons/plus.svg",
                                                false,
                                            )
                                            .self_start()
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.room.invite(peer);
                                                    this.publish_device();
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                    })
                                    .when_some(invitation, |row, magnet| {
                                        row.child(
                                            pill(
                                                ("join-peer", index),
                                                "Join room",
                                                "icons/play.svg",
                                                true,
                                            )
                                            .self_start()
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.open_room_link(magnet, cx)
                                                }),
                                            ),
                                        )
                                    }),
                            )
                        }),
                )
            })
    }

    pub(super) fn open_share_song(&mut self, track: Track, cx: &mut Context<Self>) {
        if !self.social_enabled() {
            self.open(Page::Friends);
            self.message = Some("Enable Friends to send a song".into());
            cx.notify();
            return;
        }
        let peer = self.saved.device.as_ref().and_then(|saved| {
            saved
                .contacts
                .iter()
                .find(|(_, contact)| contact.mutual())
                .map(|(&peer, _)| peer)
        });
        self.share_note
            .update(cx, |input, cx| input.set_value(String::new(), cx));
        self.share_draft = Some(ShareDraft {
            track,
            peer,
            range: None,
            attachment: ProfileImageBytes::default(),
            image: None,
            scrubs: std::array::from_fn(|_| motion::new_scrub()),
            loading_image: false,
            waveform: None,
            waveform_pending: None,
        });
        self.open(Page::ShareSong);
        cx.notify();
    }

    fn choose_share_image(&mut self, cx: &mut Context<Self>) {
        self.image_request = self.image_request.wrapping_add(1);
        if media::pick_image(0, self.image_request).is_err() {
            self.message = Some("Could not open Android’s image picker".into());
        }
        cx.notify();
    }

    pub(super) fn received_image(
        &mut self,
        purpose: i32,
        request: u64,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        if request != self.image_request {
            return;
        }
        if purpose != 0 {
            self.receive_profile_art(purpose, request, bytes, cx);
            return;
        }
        if self.current_page() != Some(Page::ShareSong) {
            return;
        }
        if let Some(draft) = &mut self.share_draft {
            draft.loading_image = true;
        }
        let work = cx.background_spawn(async move { social::prepare_share_attachment(&bytes) });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |this, cx| {
                if this.image_request != request || this.current_page() != Some(Page::ShareSong) {
                    return;
                }
                if let Some(draft) = &mut this.share_draft {
                    draft.loading_image = false;
                    match result {
                        Ok(bytes) => {
                            draft.image = image_for(&bytes);
                            draft.attachment = bytes;
                        }
                        Err(error) => this.message = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn send_song(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &self.share_draft else {
            return;
        };
        let Some(peer) = draft.peer else { return };
        let Some(saved) = &mut self.saved.device else {
            return;
        };
        let text = self
            .share_note
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(social::NOTE_LIMIT)
            .collect();
        let note = SongNote {
            track: crate::friend_profile::SharedTrack::new(&draft.track),
            text,
            highlight: draft.range,
            waveform: draft
                .waveform
                .as_ref()
                .filter(|waveform| {
                    draft
                        .range
                        .is_some_and(|range| range.end_ms <= waveform.duration_ms)
                })
                .cloned(),
        };
        let previous = saved.shares.clone();
        match social::queue_song(
            &mut saved.shares,
            &saved.contacts,
            peer,
            note,
            &draft.attachment.bytes(),
        ) {
            Ok(()) if self.save_confirmed() => {
                self.publish_device();
                self.message = Some("Song queued to send".into());
                self.back();
            }
            Ok(()) => self.saved.device.as_mut().unwrap().shares = previous,
            Err(error) => self.message = Some(error.to_string()),
        }
        cx.notify();
    }

    pub(super) fn receive_waveform(&mut self, request: u64, waveform: Option<Arc<Waveform>>) {
        if request == self.waveform_request
            && self.current_page() == Some(Page::ShareSong)
            && let Some(draft) = &mut self.share_draft
        {
            draft.waveform_pending = Some(false);
            draft.waveform = waveform.map(|mut waveform| {
                let max_duration = draft.track.duration.saturating_mul(1000);
                if waveform.duration_ms > max_duration {
                    Arc::make_mut(&mut waveform).duration_ms = max_duration;
                }
                waveform
            });
        }
    }

    fn set_share_highlight(&mut self, start: u32, duration: u32, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.share_draft {
            draft.range = draft.range.is_none().then_some(SongHighlight {
                start_ms: start,
                end_ms: start.saturating_add(15_000).min(duration),
            });
            if draft.range.is_some() && draft.waveform_pending.is_none() {
                self.waveform_request = self.waveform_request.wrapping_add(1);
                draft.waveform_pending =
                    Some(media::request_waveform(&draft.track.id, self.waveform_request).is_ok());
            }
        }
        cx.notify();
    }

    pub(super) fn share_song_view(&self, cx: &Context<Self>) -> Div {
        let Some(draft) = &self.share_draft else {
            return div();
        };
        let duration = draft.track.duration.saturating_mul(1000);
        let contacts = self.saved.device.as_ref().map(|saved| &saved.contacts);
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                card()
                    .child(song_card(&draft.track))
                    .child(self.share_note.clone())
                    .when(duration > 0, |content| {
                        content.child(
                            choice_chip("Highlight", draft.range.is_some())
                                .self_start()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let start = this
                                        .playback
                                        .track()
                                        .filter(|track| {
                                            this.share_draft
                                                .as_ref()
                                                .is_some_and(|draft| draft.track.id == track.id)
                                        })
                                        .map_or(0, |_| {
                                            this.playback.elapsed().min(u64::from(duration - 1))
                                                as u32
                                        });
                                    this.set_share_highlight(start, duration, cx);
                                })),
                        )
                    })
                    .when(
                        draft.range.is_some() && draft.waveform_pending == Some(true),
                        |content| content.child(caption("Preparing waveform…")),
                    )
                    .when_some(
                        draft.waveform.clone().filter(|_| draft.range.is_some()),
                        |content, waveform| content.child(waveform_view(waveform, draft.range)),
                    )
                    .when_some(draft.range, |content, range| {
                        content.children(
                            [("Start", range.start_ms), ("End", range.end_ms)]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (name, value))| {
                                    let entity = cx.entity();
                                    div()
                                        .child(caption(format!(
                                            "{name} · {}",
                                            time(u64::from(value))
                                        )))
                                        .child(
                                            motion::interactive_scrub_bar(
                                                draft.scrubs[i].clone(),
                                                u64::from(value),
                                                Instant::now(),
                                                u64::from(duration),
                                                false,
                                                Vec::new(),
                                                Rc::new(move |value, _, cx| {
                                                    entity.update(cx, |this, cx| {
                                                        if let Some(range) = this
                                                            .share_draft
                                                            .as_mut()
                                                            .and_then(|draft| draft.range.as_mut())
                                                        {
                                                            let value = value as u32;
                                                            if i == 0 {
                                                                range.start_ms = value.min(
                                                                    range.end_ms.saturating_sub(1),
                                                                );
                                                            } else {
                                                                range.end_ms = value
                                                                    .max(range.start_ms + 1)
                                                                    .min(duration);
                                                            }
                                                            cx.notify();
                                                        }
                                                    });
                                                }),
                                            )
                                            .w_full()
                                            .h(px(32.)),
                                        )
                                }),
                        )
                    })
                    .when_some(draft.image.as_ref(), |content, image| {
                        content.child(
                            img(image.clone())
                                .w_full()
                                .h(px(140.))
                                .object_fit(ObjectFit::Contain),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                pill(
                                    "attach-song-image",
                                    if draft.loading_image {
                                        "Preparing image…"
                                    } else {
                                        "Attach image or GIF"
                                    },
                                    "icons/plus.svg",
                                    false,
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.choose_share_image(cx)),
                                ),
                            )
                            .when(draft.image.is_some(), |row| {
                                row.child(
                                    control(
                                        "remove-song-image",
                                        "icons/trash.svg",
                                        palette().muted,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            if let Some(draft) = &mut this.share_draft {
                                                draft.attachment = ProfileImageBytes::default();
                                                draft.image = None;
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .child(
                card()
                    .child(title("Send to", 19.))
                    .children(
                        contacts
                            .into_iter()
                            .flatten()
                            .filter(|(_, contact)| contact.mutual())
                            .enumerate()
                            .map(|(index, (&peer, contact))| {
                                let selected = draft.peer == Some(peer);
                                div()
                                    .id(("recipient", index))
                                    .min_h(px(44.))
                                    .rounded_lg()
                                    .px_3()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .bg(rgb(palette().surface))
                                    .child(title(contact.name().to_owned(), 15.))
                                    .when(selected, |row| {
                                        row.child(icon("icons/check.svg", palette().accent, 17.))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(draft) = &mut this.share_draft {
                                            draft.peer = Some(peer);
                                        }
                                        cx.notify();
                                    }))
                            }),
                    )
                    .when(draft.peer.is_some() && !draft.loading_image, |content| {
                        content.child(
                            pill("send-song", "Send song", "icons/forward.svg", true)
                                .on_click(cx.listener(|this, _, _, cx| this.send_song(cx))),
                        )
                    })
                    .when(draft.peer.is_none(), |content| {
                        content
                            .child(caption("Add and approve a friend to send a song."))
                            .child(self.shortcut("Friends", "icons/person.svg", Page::Friends, cx))
                    }),
            )
    }

    pub(super) fn has_unread_shares(&self) -> bool {
        self.saved
            .device
            .as_ref()
            .is_some_and(|saved| saved.shares.unread())
    }

    fn dismiss_notification(&mut self, peer: PublicKey, id: u64, cx: &mut Context<Self>) {
        if let Some(saved) = &mut self.saved.device {
            saved
                .shares
                .inbox
                .retain(|share| share.peer != peer || share.id != id);
            saved
                .shares
                .themes
                .retain(|share| share.peer != peer || share.id != id);
            self.save(cx);
        }
        cx.notify();
    }

    pub(super) fn notifications_view(&self, cx: &Context<Self>) -> Div {
        let Some(saved) = self
            .saved
            .device
            .as_ref()
            .filter(|saved| !saved.shares.inbox.is_empty() || !saved.shares.themes.is_empty())
        else {
            return card()
                .items_center()
                .py_6()
                .child(super::emblem("icons/bell.svg", 56., false).rounded(px(13.)))
                .child(title("No notifications", 20.))
                .child(caption("Songs and themes from friends will appear here.").text_center());
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(saved.shares.inbox.iter().filter_map(|entry| {
                let track = entry.song.track.playable()?;
                let (peer, id) = (entry.peer, entry.id);
                let selected = entry.clone();
                Some(
                    card()
                        .child(caption(format!("{} sent you a song", entry.sender)))
                        .child(song_card(&track))
                        .when(!entry.song.text.is_empty(), |card| {
                            card.child(caption(entry.song.text.clone()))
                        })
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    pill(
                                        ("open-share", id as usize),
                                        "Open song",
                                        "icons/play.svg",
                                        entry.unread,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if let Some(saved) = &mut this.saved.device {
                                                if let Some(item) =
                                                    saved.shares.inbox.iter_mut().find(|item| {
                                                        item.peer == peer && item.id == id
                                                    })
                                                {
                                                    Arc::make_mut(item).unread = false;
                                                }
                                                this.save(cx);
                                            }
                                            this.received_image_preview =
                                                image_for(&selected.media);
                                            this.received_song = Some(selected.clone());
                                            this.open(Page::ReceivedSong);
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    control(
                                        ("dismiss-share", id as usize),
                                        "icons/close.svg",
                                        palette().muted,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.dismiss_notification(peer, id, cx)
                                        },
                                    )),
                                ),
                        ),
                )
            }))
            .children(saved.shares.themes.iter().map(|entry| {
                let (peer, id) = (entry.peer, entry.id);
                let preset = entry.theme.clone();
                card()
                    .child(caption(format!("{} sent you a theme", entry.sender)))
                    .child(title(preset.name.clone(), 20.))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                pill(
                                    ("save-shared-theme", id as usize),
                                    "Save and apply",
                                    "icons/check.svg",
                                    entry.unread,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.add_theme_preset(preset.clone(), cx);
                                        this.dismiss_notification(peer, id, cx);
                                    },
                                )),
                            )
                            .child(
                                control(
                                    ("dismiss-theme", id as usize),
                                    "icons/close.svg",
                                    palette().muted,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.dismiss_notification(peer, id, cx),
                                )),
                            ),
                    )
            }))
    }

    pub(super) fn received_song_view(&self, cx: &Context<Self>) -> Div {
        let Some(share) = &self.received_song else {
            return div();
        };
        let Some(track) = share.song.track.playable() else {
            return div();
        };
        let to_play = track.clone();
        let highlight = share.song.highlight;
        card()
            .child(caption(format!("From {}", share.sender)))
            .child(song_card(&track))
            .when(!share.song.text.is_empty(), |row| {
                row.child(title(share.song.text.clone(), 16.))
            })
            .when_some(self.received_image_preview.as_ref(), |row, image| {
                row.child(
                    img(image.clone())
                        .w_full()
                        .max_h(px(280.))
                        .object_fit(ObjectFit::Contain),
                )
            })
            .when_some(share.song.waveform.clone(), |row, waveform| {
                row.child(waveform_view(waveform, highlight))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        pill(
                            "play-shared-song",
                            "Play song",
                            "icons/play.svg",
                            highlight.is_none(),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_tracks("replace", &[to_play.clone()], 0);
                            this.open(Page::NowPlaying);
                            cx.notify();
                        })),
                    )
                    .when_some(highlight, |row, range| {
                        row.child(
                            pill(
                                "play-shared-highlight",
                                "Play highlight",
                                "icons/lyrics.svg",
                                true,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if this.room.locked(this.device.account) {
                                        return;
                                    }
                                    let json = serde_json::to_string(&[track.clone()])
                                        .expect("serializable song");
                                    if media::command("syncPlay", &json, u64::from(range.start_ms))
                                        .is_ok()
                                    {
                                        this.select_phone_playback();
                                        this.open(Page::NowPlaying);
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            )
            .when_some(highlight, |row, range| {
                row.child(caption(format!(
                    "{} – {}",
                    time(u64::from(range.start_ms)),
                    time(u64::from(range.end_ms))
                )))
            })
    }
}

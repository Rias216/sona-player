use super::share_data::*;
pub(crate) use super::share_data::{
    NOTE_LIMIT, ReceivedShare, ReceivedTheme, Shares, SongHighlight, SongNote,
    prepare_share_attachment, read_share_attachment,
};
use super::{Preferences, ProfileConsent};
use crate::{
    core::app::Desk,
    library::{ThemePreset, unix_time_ms},
};
use anyhow::{Context as _, Result, ensure};
use gpui::Context;
use nostr::prelude::PublicKey;
use std::sync::Arc;

impl Preferences {
    fn awaits_share(&self, peer: PublicKey, at: u64, consent: ProfileConsent) -> bool {
        self.contacts.get(&peer).is_some_and(|contact| {
            contact
                .local
                .as_ref()
                .is_some_and(|approval| approval.approved && approval.at == consent.recipient)
                && contact.remote.as_ref().is_none_or(|approval| {
                    approval.at < consent.sender
                        || (approval.at == consent.sender && approval.approved)
                })
        }) && at >= consent.sender
    }

    fn pending_share(&self, share: &PendingShare, now: u64) -> bool {
        share.first().is_some_and(|(packet, part)| {
            now.saturating_sub(packet.at) < SHARE_TTL
                && self
                    .contacts
                    .get(&share.peer)
                    .and_then(|c| c.profile_consent())
                    == Some(part.consent)
        })
    }

    pub(super) fn publish_shares(&self, outbox: &mut super::relay::Outbox, now: u64) {
        outbox.extend(
            self.shares
                .outgoing
                .iter()
                .filter(|share| self.pending_share(share, now))
                .flat_map(|share| {
                    share
                        .parts
                        .iter()
                        .map(|packet| (share.peer, packet.clone()))
                }),
        );
    }
}

impl Desk {
    pub(crate) fn queue_song_share(
        &mut self,
        peer: PublicKey,
        song: SongNote,
        media: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            song.valid() && media.len() <= MAX_ATTACHMENT,
            "This song share is invalid."
        );
        self.queue_share(peer, ShareContent::Song(song), media, cx)
    }

    pub(crate) fn queue_theme_share(
        &mut self,
        peer: PublicKey,
        theme: ThemePreset,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        validate_theme_share(&theme)?;
        self.queue_share(peer, ShareContent::Theme(theme), &[], cx)
    }

    fn queue_share(
        &mut self,
        peer: PublicKey,
        content: ShareContent,
        media: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let label = content.label();
        let prefs = &self.library.data.social;
        ensure!(
            prefs.enabled && self.social.key.is_some(),
            "Turn on Friends to send this {label}."
        );
        let contact = prefs
            .contacts
            .get(&peer)
            .context("Choose a friend to send this to.")?;
        let consent = contact
            .profile_consent()
            .context("Choose a friend to send this to.")?;
        let name = contact.name().to_owned();
        let now = unix_time_ms();
        let share = PendingShare::new(peer, consent, content, media);
        let Some(queued) = self.edit(move |library| {
            let prefs = Arc::make_mut(&mut library.social);
            let mut outgoing = std::mem::take(&mut prefs.shares.outgoing);
            outgoing.retain(|share| prefs.pending_share(share, now));
            let available = outgoing.len() < MAX_PENDING && prefs.pending_share(&share, now);
            if available {
                outgoing.push(share);
            }
            prefs.shares.outgoing = outgoing;
            Ok(available)
        }) else {
            anyhow::bail!("Couldn’t save your {label} share. Try again.");
        };
        ensure!(
            queued,
            "Your shares are still waiting to send. Try again soon."
        );
        self.publish_social();
        self.show_action_notice(
            if self.social.connected {
                format!("Sending to {name}…")
            } else {
                format!("Queued for {name}. Sona will send it when connected.")
            },
            cx,
        );
        Ok(())
    }

    pub(super) fn share_accepted(&mut self, peer: PublicKey, id: u64, cx: &mut Context<Self>) {
        let matches = |share: &PendingShare| {
            share.peer == peer && share.first().is_some_and(|(_, part)| part.id == id)
        };
        let Some((_, part)) = self
            .library
            .data
            .social
            .shares
            .outgoing
            .iter()
            .find(|share| matches(share))
            .and_then(PendingShare::first)
        else {
            return;
        };
        let label = if part.theme.is_some() {
            "theme"
        } else {
            "song"
        };
        if self
            .edit(|library| {
                let shares = &mut Arc::make_mut(&mut library.social).shares;
                shares.outgoing.retain(|share| !matches(share));
                Ok(())
            })
            .is_some()
            && let Some(contact) = self.library.data.social.contacts.get(&peer)
        {
            self.show_action_notice(format!("Sent {label} to {}", contact.name()), cx);
        }
    }

    pub(crate) fn read_share_notifications(&mut self) {
        if self.library.data.social.shares.unread() {
            self.edit(|library| {
                let shares = &mut Arc::make_mut(&mut library.social).shares;
                for share in &mut shares.inbox {
                    if share.unread {
                        Arc::make_mut(share).unread = false;
                    }
                }
                for share in &mut shares.themes {
                    if share.unread {
                        Arc::make_mut(share).unread = false;
                    }
                }
                Ok(())
            });
        }
    }

    pub(crate) fn dismiss_share_notification(
        &mut self,
        peer: PublicKey,
        id: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let dismissed = self
            .edit(|library| {
                let shares = &mut Arc::make_mut(&mut library.social).shares;
                shares
                    .inbox
                    .retain(|share| (share.peer, share.id) != (peer, id));
                shares
                    .themes
                    .retain(|share| (share.peer, share.id) != (peer, id));
                Ok(())
            })
            .is_some();
        if !dismissed {
            self.show_action_notice("Couldn’t dismiss notification", cx);
        }
        cx.notify();
        dismissed
    }

    pub(super) fn receive_share_part(
        &mut self,
        peer: PublicKey,
        at: u64,
        part: SharePart,
        cx: &mut Context<Self>,
    ) {
        let prefs = &self.library.data.social;
        if prefs.shares.seen(peer, part.id) || !prefs.awaits_share(peer, at, part.consent) {
            return;
        }
        let pending = &mut self.social.share_parts.0;
        let key = (peer, part.id);
        let now = unix_time_ms();
        pending.retain(|&(peer, _), bundle| {
            now.saturating_sub(bundle.at) < SHARE_TTL
                && prefs.awaits_share(peer, bundle.at, bundle.consent)
        });
        if !pending.contains_key(&key)
            && pending.len() >= 16
            && let Some((&oldest, _)) = pending.iter().min_by_key(|(_, bundle)| bundle.at)
        {
            pending.remove(&oldest);
        }
        let bundle = pending
            .entry(key)
            .or_insert_with(|| Assembly::new(at, &part));
        bundle.insert(at, part);
        if bundle.missing == 0 {
            self.complete_shares(peer, cx);
        }
    }

    pub(super) fn complete_shares(&mut self, peer: PublicKey, cx: &mut Context<Self>) {
        let Some(contact) = self.library.data.social.contacts.get(&peer) else {
            return;
        };
        let Some(consent) = contact.profile_consent() else {
            return;
        };
        let sender = contact.name().to_owned();
        let pending = &mut self.social.share_parts.0;
        let now = unix_time_ms();
        let ready: Vec<_> = pending
            .iter()
            .filter(|((key, _), bundle)| {
                *key == peer
                    && bundle.missing == 0
                    && bundle.consent.sender == consent.recipient
                    && bundle.consent.recipient == consent.sender
                    && now.saturating_sub(bundle.at) < SHARE_TTL
            })
            .map(|(&key, _)| key)
            .collect();
        if ready.is_empty() {
            return;
        }
        let unread = !matches!(self.dialog, Some(crate::core::app::Dialog::Notifications));
        let inbox: Vec<_> = ready
            .iter()
            .filter_map(|key| {
                pending[key]
                    .received(peer, key.1, &sender, unread)
                    .map(Arc::new)
            })
            .collect();
        let themes: Vec<_> = ready
            .iter()
            .filter_map(|key| {
                pending[key]
                    .received_theme(peer, key.1, &sender, unread)
                    .map(Arc::new)
            })
            .collect();
        if let Some(latest) = self.edit(move |library| {
            let shares = &mut Arc::make_mut(&mut library.social).shares;
            let now = unix_time_ms();
            shares
                .seen
                .retain(|&(_, _, at)| now.saturating_sub(at) < SHARE_TTL);
            let mut latest = None;
            let mut record = |at, label| {
                if latest.is_none_or(|(last, _)| at >= last) {
                    latest = Some((at, label));
                }
            };
            for item in inbox {
                if shares.mark_seen(peer, item.id, item.at) {
                    record(item.at, "song");
                    shares.inbox.push(item);
                }
            }
            for item in themes {
                if shares.mark_seen(peer, item.id, item.at) {
                    record(item.at, "theme");
                    shares.themes.push(item);
                }
            }
            shares.seen.drain(..shares.seen.len().saturating_sub(4096));
            shares.inbox.sort_by_key(|item| std::cmp::Reverse(item.at));
            shares.inbox.truncate(MAX_INBOX);
            shares.themes.sort_by_key(|item| std::cmp::Reverse(item.at));
            shares.themes.truncate(MAX_INBOX);
            Ok(latest)
        }) {
            for key in ready {
                self.social.share_parts.0.remove(&key);
            }
            if unread && let Some((_, label)) = latest {
                self.show_action_notice(format!("{sender} sent you a {label}"), cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::ThemeColors;
    use crate::social::{Body, SharedTrack, relay};
    use nostr::prelude::Keys;

    #[test]
    fn encrypted_theme_share_keeps_preset_colors_and_rejects_invalid_payloads() {
        let sender = Keys::generate();
        let receiver = Keys::generate();
        let theme = ThemePreset::new(
            "Dusk",
            ThemeColors::Custom {
                accent: 0xef896d,
                background: 0x232369,
            },
        )
        .unwrap();
        let pending = PendingShare::new(
            receiver.public_key(),
            ProfileConsent {
                sender: 1,
                recipient: 2,
            },
            ShareContent::Theme(theme.clone()),
            &[],
        );
        assert_eq!(pending.parts.len(), 1);
        let event = relay::wrap(&sender, receiver.public_key(), &pending.parts[0]).unwrap();
        assert!(relay::unwrap(&sender, &event).is_none());
        let (peer, packet) = relay::unwrap(&receiver, &event).unwrap();
        let Body::Share(part) = packet.body else {
            panic!("expected theme share");
        };
        assert_eq!(peer, sender.public_key());
        let mut bundle = Assembly::new(packet.at, &part);
        bundle.insert(packet.at, part.clone());
        let received = bundle
            .received_theme(peer, part.id, "Test sender", true)
            .unwrap();
        assert!(received.theme == theme);
        assert!(
            bundle
                .received(peer, part.id, "Test sender", true)
                .is_none()
        );

        let mut invalid = part;
        invalid.theme.as_mut().unwrap().colors = ThemeColors::Dark {
            accent: Some(0x1000000),
        };
        assert!(!invalid.valid());
        invalid.theme = Some(theme);
        invalid.media = vec![1].into();
        assert!(!invalid.valid());
    }

    #[test]
    fn encrypted_song_share_reassembles_an_animated_gif_from_out_of_order_parts() {
        let sender = Keys::generate();
        let receiver = Keys::generate();
        let mut gif = Vec::new();
        let mut rng = fastrand::Rng::with_seed(133);
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
            for _ in 0..3 {
                let pixels = image::RgbaImage::from_fn(160, 160, |_, _| {
                    image::Rgba([rng.u8(..), rng.u8(..), rng.u8(..), 255])
                });
                encoder.encode_frame(image::Frame::new(pixels)).unwrap();
            }
        }
        let media = prepare_share_attachment(&gif).unwrap();
        let track = SharedTrack {
            video: Some("example1234".into()),
            title: "Test track".into(),
            artist: "Test artist".into(),
            duration: 180,
        };
        let note = SongNote {
            track: track.clone(),
            text: format!("Felt like our road trip.\n{}", "🎵".repeat(475)),
            highlight: Some(SongHighlight {
                start_ms: 60_550,
                end_ms: 68_725,
            }),
            waveform: Some(Arc::new(crate::playback::engine::Waveform {
                duration_ms: 180_000,
                peaks: vec![180; crate::playback::waveform::WAVEFORM_BARS],
            })),
        };
        let pending = PendingShare::new(
            receiver.public_key(),
            ProfileConsent {
                sender: 1,
                recipient: 2,
            },
            ShareContent::Song(note.clone()),
            &media.bytes(),
        );
        assert!(pending.parts.len() > 2);
        let mut parts = pending.parts.iter().rev().map(|packet| {
            let event = relay::wrap(&sender, receiver.public_key(), packet).unwrap();
            assert!(relay::unwrap(&sender, &event).is_none());
            let (peer, packet) = relay::unwrap(&receiver, &event).unwrap();
            assert_eq!(peer, sender.public_key());
            let Body::Share(part) = packet.body else {
                panic!("expected song share")
            };
            (packet.at, part)
        });
        let (at, last) = parts.next().unwrap();
        let id = last.id;
        let mut bundle = Assembly::new(at, &last);
        bundle.insert(at, last.clone());
        bundle.insert(at, last);
        assert!(
            bundle
                .received(sender.public_key(), id, "Test sender", true)
                .is_none()
        );
        for (at, part) in parts {
            bundle.insert(at, part);
        }
        let received = bundle
            .received(sender.public_key(), id, "Test sender", true)
            .unwrap();
        assert_eq!(received.song.track, track);
        assert_eq!(received.song.text, note.text);
        assert_eq!(received.song.highlight, note.highlight);
        assert_eq!(received.song.waveform, note.waveform);
        assert_eq!(&*received.media.bytes(), &gif);
        assert!(received.unread);
    }
}

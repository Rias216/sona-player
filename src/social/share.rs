use super::{Body, Packet, Preferences, ProfileConsent, SharedTrack};
use crate::{
    core::app::Desk,
    library::{ProfileImageBytes, unix_time_ms},
};
use anyhow::{Context as _, Result, ensure};
use gpui::Context;
use image::{AnimationDecoder, ImageDecoder, ImageFormat, ImageReader, Limits};
use nostr::prelude::PublicKey;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    io::{Cursor, Read},
    path::Path,
    sync::Arc,
};

pub(crate) const NOTE_LIMIT: usize = 500;
pub(super) const SHARE_TTL: u64 = 30 * 86_400_000;
const MAX_ATTACHMENT: usize = 512 * 1024;
const PART_BYTES: usize = 12 * 1024;
const MAX_PARTS: usize = MAX_ATTACHMENT.div_ceil(PART_BYTES);
const MAX_PENDING: usize = 8;
const MAX_INBOX: usize = 12;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SongNote {
    pub track: SharedTrack,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<SongHighlight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform: Option<Arc<crate::playback::engine::Waveform>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SongHighlight {
    pub start_ms: u32,
    pub end_ms: u32,
}

impl SongHighlight {
    pub(crate) fn valid(self, duration: u32) -> bool {
        let limit = if duration == 0 {
            super::MAX_DURATION_MS
        } else {
            u64::from(duration) * 1_000
        };
        self.start_ms < self.end_ms && u64::from(self.end_ms) <= limit
    }
}

impl SongNote {
    fn valid(&self) -> bool {
        self.track.valid()
            && self.track.video.is_some()
            && self.text.chars().count() <= NOTE_LIMIT
            && self.text.chars().all(|c| !c.is_control() || c == '\n')
            && self
                .highlight
                .is_none_or(|range| range.valid(self.track.duration))
            && self.waveform.as_ref().is_none_or(|waveform| {
                self.highlight
                    .is_some_and(|range| range.end_ms <= waveform.duration_ms)
                    && waveform.peaks.len() == crate::playback::engine::WAVEFORM_BARS
                    && u64::from(waveform.duration_ms) <= u64::from(self.track.duration) * 1_000
            })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct SharePart {
    pub id: u64,
    pub index: u8,
    pub count: u8,
    consent: ProfileConsent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    song: Option<SongNote>,
    #[serde(default, skip_serializing_if = "ProfileImageBytes::is_empty")]
    media: ProfileImageBytes,
}

impl SharePart {
    pub fn valid(&self) -> bool {
        let len = self.media.bytes().len();
        self.index < self.count
            && usize::from(self.count) <= MAX_PARTS
            && (self.index == 0) == self.song.is_some()
            && self.song.as_ref().is_none_or(SongNote::valid)
            && len <= PART_BYTES
            && (self.index + 1 == self.count || len == PART_BYTES)
            && (self.count == 1 || len > 0)
            && (usize::from(self.index) * PART_BYTES + len <= MAX_ATTACHMENT)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct PendingShare {
    peer: PublicKey,
    parts: Vec<Arc<Packet>>,
}

impl PendingShare {
    fn new(peer: PublicKey, consent: ProfileConsent, song: SongNote, media: &[u8]) -> Self {
        let id = fastrand::u64(..);
        let at = unix_time_ms();
        let count = media.len().div_ceil(PART_BYTES).max(1) as u8;
        let parts = (0..count)
            .map(|index| {
                let start = usize::from(index) * PART_BYTES;
                let end = (start + PART_BYTES).min(media.len());
                Arc::new(Packet {
                    at,
                    body: Body::Share(SharePart {
                        id,
                        index,
                        count,
                        consent,
                        song: (index == 0).then(|| song.clone()),
                        media: Arc::<[u8]>::from(&media[start..end]).into(),
                    }),
                })
            })
            .collect();
        Self { peer, parts }
    }

    fn first(&self) -> Option<(&Packet, &SharePart)> {
        let packet = self.parts.first()?;
        match &packet.body {
            Body::Share(part) => Some((packet, part)),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ReceivedShare {
    pub peer: PublicKey,
    pub id: u64,
    pub at: u64,
    pub sender: String,
    pub song: SongNote,
    pub media: ProfileImageBytes,
    pub unread: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SongShares {
    pub inbox: Vec<Arc<ReceivedShare>>,
    seen: VecDeque<(PublicKey, u64, u64)>,
    outgoing: Vec<PendingShare>,
}

impl SongShares {
    pub fn is_empty(&self) -> bool {
        self.inbox.is_empty() && self.seen.is_empty() && self.outgoing.is_empty()
    }

    fn seen(&self, peer: PublicKey, id: u64) -> bool {
        self.seen
            .iter()
            .any(|&(key, seen, _)| key == peer && seen == id)
    }

    pub(super) fn drop_outgoing(&mut self, peer: PublicKey) {
        self.outgoing.retain(|share| share.peer != peer);
    }
}

struct Assembly {
    at: u64,
    consent: ProfileConsent,
    missing: usize,
    parts: Vec<Option<SharePart>>,
}

impl Assembly {
    fn new(at: u64, part: &SharePart) -> Self {
        Self {
            at,
            consent: part.consent,
            missing: usize::from(part.count),
            parts: vec![None; usize::from(part.count)],
        }
    }

    fn insert(&mut self, at: u64, part: SharePart) {
        if self.at != at
            || self.consent != part.consent
            || self.parts.len() != usize::from(part.count)
        {
            return;
        }
        let slot = &mut self.parts[usize::from(part.index)];
        if slot.is_none() {
            *slot = Some(part);
            self.missing -= 1;
        }
    }

    fn received(
        &self,
        peer: PublicKey,
        id: u64,
        sender: &str,
        unread: bool,
    ) -> Option<ReceivedShare> {
        if self.missing != 0 {
            return None;
        }
        let parts = self.parts.iter().flatten();
        let song = parts.clone().next()?.song.clone()?;
        let mut media = Vec::new();
        for part in parts {
            media.extend_from_slice(&part.media.bytes());
        }
        if !media.is_empty() && attachment_dimensions(&media).is_none() {
            media.clear();
        }
        Some(ReceivedShare {
            peer,
            id,
            at: self.at,
            sender: sender.to_owned(),
            song,
            media: media.into(),
            unread,
        })
    }
}

#[derive(Default)]
pub(super) struct ShareParts(HashMap<(PublicKey, u64), Assembly>);

impl ShareParts {
    pub(super) fn drop_peer(&mut self, peer: PublicKey) {
        self.0.retain(|&(key, _), _| key != peer);
    }
}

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
        let prefs = &self.library.data.social;
        ensure!(
            prefs.enabled && self.social.key.is_some(),
            "Turn on Friends to send songs."
        );
        let consent = prefs
            .contacts
            .get(&peer)
            .and_then(|contact| contact.profile_consent())
            .context("Choose a friend to send this song to.")?;
        let name = prefs.contacts[&peer].name().to_owned();
        ensure!(
            song.valid() && media.len() <= MAX_ATTACHMENT,
            "This song share is invalid."
        );
        let now = unix_time_ms();
        let share = PendingShare::new(peer, consent, song, media);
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
            anyhow::bail!("Couldn’t save your song share. Try again.");
        };
        ensure!(
            queued,
            "Your song shares are still waiting to send. Try again soon."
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
        if !self.library.data.social.shares.outgoing.iter().any(matches) {
            return;
        }
        if self
            .edit(|library| {
                let shares = &mut Arc::make_mut(&mut library.social).shares;
                shares.outgoing.retain(|share| !matches(share));
                Ok(())
            })
            .is_some()
            && let Some(contact) = self.library.data.social.contacts.get(&peer)
        {
            self.show_action_notice(format!("Sent song to {}", contact.name()), cx);
        }
    }

    pub(crate) fn read_song_notifications(&mut self) {
        if self
            .library
            .data
            .social
            .shares
            .inbox
            .iter()
            .any(|share| share.unread)
        {
            self.edit(|library| {
                for share in &mut Arc::make_mut(&mut library.social).shares.inbox {
                    if share.unread {
                        Arc::make_mut(share).unread = false;
                    }
                }
                Ok(())
            });
        }
    }

    pub(crate) fn dismiss_song_notification(
        &mut self,
        peer: PublicKey,
        id: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let dismissed = self
            .edit(|library| {
                Arc::make_mut(&mut library.social)
                    .shares
                    .inbox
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

    pub(super) fn receive_song_part(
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
            self.complete_song_shares(peer, cx);
        }
    }

    pub(super) fn complete_song_shares(&mut self, peer: PublicKey, cx: &mut Context<Self>) {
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
        let latest = inbox.iter().max_by_key(|share| share.at).cloned();
        if let Some(added) = self.edit(move |library| {
            let shares = &mut Arc::make_mut(&mut library.social).shares;
            let now = unix_time_ms();
            shares
                .seen
                .retain(|&(_, _, at)| now.saturating_sub(at) < SHARE_TTL);
            let mut added = false;
            for item in inbox {
                if shares.seen(peer, item.id) {
                    continue;
                }
                shares.seen.push_back((peer, item.id, item.at));
                shares.inbox.push(item);
                added = true;
            }
            shares.seen.drain(..shares.seen.len().saturating_sub(4096));
            shares.inbox.sort_by_key(|item| std::cmp::Reverse(item.at));
            shares.inbox.truncate(MAX_INBOX);
            Ok(added)
        }) {
            for key in ready {
                self.social.share_parts.0.remove(&key);
            }
            if added
                && unread
                && let Some(share) = latest
            {
                self.show_action_notice(format!("{} sent you a song", share.sender), cx);
            }
        }
    }
}

fn attachment_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let format = image::guess_format(bytes).ok()?;
    if bytes.len() > MAX_ATTACHMENT || !matches!(format, ImageFormat::Jpeg | ImageFormat::Gif) {
        return None;
    }
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .ok()?;
    (width > 0 && height > 0 && width <= 900 && height <= 900).then_some((width, height))
}

pub(crate) fn read_share_attachment(path: &Path) -> Result<ProfileImageBytes> {
    const FILE_LIMIT: u64 = 20 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .context("Couldn’t open this attachment.")?
        .take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .context("Couldn’t read this attachment.")?;
    prepare_share_attachment(&bytes)
}

pub(crate) fn prepare_share_attachment(bytes: &[u8]) -> Result<ProfileImageBytes> {
    ensure!(
        bytes.len() <= 20 * 1024 * 1024,
        "Choose an image smaller than 20 MB."
    );
    if bytes.starts_with(b"GIF8") {
        ensure!(
            bytes.len() <= MAX_ATTACHMENT,
            "Choose a GIF smaller than 512 KB."
        );
        let (width, height) = attachment_dimensions(bytes)
            .context("Choose a GIF no larger than 900 × 900 pixels.")?;
        let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
            .context("Couldn’t read this GIF.")?;
        let frame_limit = (32_000_000 / (width * height)).min(450) as usize;
        let mut count = 0;
        for frame in decoder.into_frames() {
            count += 1;
            ensure!(
                count <= frame_limit,
                "Choose a shorter GIF or one with smaller dimensions."
            );
            frame.context("Couldn’t read this GIF.")?;
        }
        ensure!(count > 0, "This GIF has no frames.");
        return Ok(Arc::<[u8]>::from(bytes).into());
    }

    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .context("Choose a JPEG, PNG, WebP, or GIF image.")?;
    let orientation = decoder.orientation().ok();
    let mut image =
        image::DynamicImage::from_decoder(decoder).context("Couldn’t read this image.")?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    let image = image.thumbnail(800, 800).into_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 83).encode_image(&image)?;
    ensure!(jpeg.len() <= MAX_ATTACHMENT, "Choose a smaller image.");
    Ok(jpeg.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::social::relay;
    use nostr::prelude::Keys;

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
                peaks: vec![180; crate::playback::engine::WAVEFORM_BARS],
            })),
        };
        let pending = PendingShare::new(
            receiver.public_key(),
            ProfileConsent {
                sender: 1,
                recipient: 2,
            },
            note.clone(),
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

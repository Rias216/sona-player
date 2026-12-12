#[path = "../../src/social/session.rs"]
#[allow(dead_code)]
mod session;
#[path = "../../src/social/share_data.rs"]
#[allow(dead_code)]
mod share_data;
#[path = "../../src/social/wire.rs"]
#[allow(dead_code)]
mod wire;

use crate::{
    catalog::Track,
    device_sync::now as unix_time_ms,
    friend_profile::{
        self as profile, Contact, ProfileConsent, SharedTrack, listener_name,
    },
    media::Snapshot,
    transport::Outbox,
};
use anyhow::{Context as _, Result, ensure};
use nostr::prelude::PublicKey;
use session::{GuestLink, HostLink, Phase};
use share_data::{Assembly, PendingShare, ShareContent, validate_theme_share};
use std::{collections::BTreeMap, sync::Arc, time::Instant};

pub(crate) use crate::friend_profile::MAX_DURATION_MS;
pub(crate) use session::{Magnet, Stage, SuggestionKey, SuggestionQueue};
pub(crate) use share_data::{
    NOTE_LIMIT, ReceivedShare, Shares, SongHighlight, SongNote, prepare_share_attachment,
};
pub(crate) use wire::{Body, Live, Packet, Presence, RoomSignal, TOPICS};
use wire::{ROOM_TTL, is_zero};

enum Link {
    Host(HostLink),
    Guest(GuestLink),
}

#[derive(Default)]
pub(crate) struct Room {
    link: Option<Link>,
    playback_pending: Option<(String, Instant)>,
    suggestion_pending: Option<(String, Instant)>,
    paused_for_host: bool,
    frames: BTreeMap<PublicKey, Arc<Packet>>,
    departures: BTreeMap<PublicKey, Arc<Packet>>,
    invites: BTreeMap<PublicKey, Presence>,
}

impl Room {
    pub fn active(&self) -> bool {
        self.link.is_some()
    }

    pub fn stage(&self, name: String) -> Option<Stage> {
        match self.link.as_ref()? {
            Link::Host(host) => Some(host.stage(name, session::time_ms())),
            Link::Guest(guest) => guest.stage.clone(),
        }
    }

    pub fn hosting(&self) -> bool {
        matches!(&self.link, Some(Link::Host(_)))
    }

    pub fn locked(&self, account: Option<PublicKey>) -> bool {
        match &self.link {
            Some(Link::Host(host)) => Some(host.turn.dj) != account,
            Some(Link::Guest(guest)) => {
                guest.phase(Instant::now()) != Phase::Live
                    || guest.passing_dj()
                    || guest.stage.as_ref().map(|stage| stage.turn.dj) != account
            }
            None => false,
        }
    }

    pub fn status(&self) -> &'static str {
        match &self.link {
            Some(Link::Guest(guest)) if guest.passing_dj() => "Passing the DJ baton…",
            Some(Link::Guest(guest)) => match guest.phase(Instant::now()) {
                Phase::Waiting => "Waiting for the host…",
                Phase::Reconnecting => "Reconnecting to the room…",
                _ => "Listening together",
            },
            Some(Link::Host(_)) => "Your listening room",
            None => "Start a room or join with a session link.",
        }
    }

    pub fn start(&mut self, local: PublicKey) {
        self.link = Some(Link::Host(HostLink::new(local, fastrand::u64(..))));
    }

    pub fn join(&mut self, magnet: Magnet) {
        self.link = Some(Link::Guest(GuestLink::new(magnet)));
    }

    pub fn copy_link(&mut self) -> Option<String> {
        let Some(Link::Host(host)) = &mut self.link else {
            return None;
        };
        host.shared = true;
        Some(host.magnet.uri())
    }

    pub fn invite(&mut self, peer: PublicKey) {
        if let Some(Link::Host(host)) = &mut self.link {
            host.invite(peer);
        }
    }

    pub fn invited(&self, peer: PublicKey) -> bool {
        matches!(&self.link, Some(Link::Host(host)) if host.is_invited(peer))
    }

    pub fn invitation(&self, peer: PublicKey) -> Option<Magnet> {
        let presence = self
            .invites
            .get(&peer)
            .filter(|presence| presence.room_fresh())?;
        if let RoomSignal::Host(id) = presence.live.room {
            Some(Magnet {
                host: peer,
                id,
                ticket: presence.live.invite_ticket?,
            })
        } else {
            None
        }
    }

    pub fn suggestions(&self, name: String) -> Option<SuggestionQueue> {
        match self.link.as_ref()? {
            Link::Host(host) => host.stage(name, session::time_ms()).suggestion_queue,
            Link::Guest(guest) => guest.displayed_suggestions(),
        }
    }

    pub fn suggest(
        &mut self,
        local: PublicKey,
        track: Option<&Track>,
        remove: Option<SuggestionKey>,
    ) {
        let track = track.map(SharedTrack::new);
        let now = session::time_ms();
        match &mut self.link {
            Some(Link::Host(host)) => host.edit_suggestion(track, remove, now),
            Some(Link::Guest(guest)) => guest.edit_suggestion(local, track, remove, now),
            None => (),
        }
    }

    pub fn remove(&mut self, key: SuggestionKey) {
        match &mut self.link {
            Some(Link::Host(host)) => {
                host.remove_suggestion(key);
            }
            Some(Link::Guest(guest)) => {
                guest.remove_suggestion(key);
            }
            None => (),
        }
    }

    pub fn reorder(&mut self, from: SuggestionKey, to: SuggestionKey) {
        match &mut self.link {
            Some(Link::Host(host)) => {
                host.reorder_suggestions(from, to, session::time_ms());
            }
            Some(Link::Guest(guest)) => {
                guest.reorder_suggestions(from, to);
            }
            None => (),
        }
    }

    pub fn pass(&mut self, local: PublicKey, to: PublicKey) {
        if self.locked(Some(local)) || local == to {
            return;
        }
        let now = session::time_ms();
        match &mut self.link {
            Some(Link::Host(host)) => {
                host.pass(to, now);
            }
            Some(Link::Guest(guest)) => {
                guest.pending_pass = Some((to, now));
            }
            None => (),
        }
    }

    pub fn leave(&mut self, name: String) {
        let now = session::time_ms();
        let departures: Vec<_> = match self.link.take() {
            Some(Link::Host(host)) => host
                .guest_magnets(now)
                .map(|(peer, magnet)| {
                    (
                        peer,
                        magnet
                            .host_message(name.clone(), None, None)
                            .timed(host.echo(peer)),
                    )
                })
                .collect(),
            Some(Link::Guest(guest)) => vec![(
                guest.magnet.host,
                guest.guest_message(false, name).timed(guest.echo()),
            )],
            None => Vec::new(),
        };
        for (peer, message) in departures {
            let at = self
                .frames
                .get(&peer)
                .map_or(now, |packet| now.max(packet.at + 1));
            self.departures.insert(
                peer,
                Arc::new(Packet {
                    at,
                    body: Body::Session(message),
                }),
            );
        }
        self.playback_pending = None;
        self.suggestion_pending = None;
        self.paused_for_host = false;
        self.frames.clear();
    }

    pub fn receive_live(&mut self, peer: PublicKey, at: u64, live: Live) {
        if self
            .invites
            .get(&peer)
            .is_some_and(|previous| previous.at >= at)
        {
            return;
        }
        self.invites.insert(
            peer,
            Presence {
                at,
                live,
                received: Instant::now(),
                age_at_receive: unix_time_ms().saturating_sub(at),
                timed: false,
            },
        );
    }

    pub fn receive_session(&mut self, peer: PublicKey, at: u64, message: session::Message) -> bool {
        let now = session::time_ms();
        match &mut self.link {
            Some(Link::Host(host)) => {
                host.receive(peer, at, message, now);
            }
            Some(Link::Guest(guest)) => {
                return matches!(guest.frame(peer, at, message, now), session::Frame::Closed);
            }
            None => (),
        }
        false
    }

    pub fn drive(&mut self, local: PublicKey, current: &Snapshot) -> Option<&'static str> {
        let now = Instant::now();
        if let Some(Link::Guest(guest)) = &mut self.link {
            guest.expire_pass(session::time_ms());
            match guest.phase(now) {
                Phase::JoinTimedOut => return Some("The host did not respond."),
                Phase::Disconnected => return Some("The listening room disconnected."),
                _ => (),
            }
        }
        if !self.locked(Some(local)) {
            self.advance_suggestions(local, current, false);
            self.paused_for_host = false;
            self.playback_pending = None;
            return None;
        }
        self.suggestion_pending = None;
        let frame = match &self.link {
            Some(Link::Host(host)) => host.playback.as_ref(),
            Some(Link::Guest(guest)) if !guest.passing_dj() => guest.playback.as_ref(),
            _ => None,
        }
        .filter(|frame| frame.playback_fresh());
        let track = frame.and_then(|frame| frame.live.track.as_ref()?.playable());
        let Some((frame, track)) = frame.zip(track) else {
            if !self.paused_for_host && current.wants_play {
                let _ = crate::media::command("pause", "", 0);
                self.paused_for_host = true;
            }
            return None;
        };
        self.paused_for_host = false;
        let target = frame.position_at(now);
        if current.track().is_none_or(|current| current.id != track.id) {
            if self
                .playback_pending
                .as_ref()
                .is_none_or(|(id, at)| *id != track.id || now.duration_since(*at).as_secs() >= 5)
            {
                self.playback_pending = Some((track.id.clone(), now));
                let json = serde_json::to_string(&[track]).expect("serializable room track");
                let _ = crate::media::command(
                    if frame.live.playing {
                        "syncPlay"
                    } else {
                        "syncPause"
                    },
                    &json,
                    target,
                );
            }
            return None;
        }
        self.playback_pending = None;
        if current.error.is_some() {
            return None;
        }
        if !current.buffering && current.elapsed().abs_diff(target) >= 450 && current.duration > 0 {
            let _ = crate::media::command("seek", "", target.min(current.duration));
        }
        if current.wants_play != frame.live.playing {
            let _ = crate::media::command(if frame.live.playing { "play" } else { "pause" }, "", 0);
        }
        None
    }

    pub fn advance_suggestions(
        &mut self,
        local: PublicKey,
        current: &Snapshot,
        skip: bool,
    ) -> bool {
        if self.locked(Some(local)) || current.sampled_at.is_none() {
            return false;
        }
        let now = Instant::now();
        if let Some((id, sent)) = &self.suggestion_pending {
            let confirmed = current.track().is_some_and(|track| track.id == *id)
                && current.sampled_at.is_some_and(|sampled| sampled >= *sent);
            if !confirmed && now.duration_since(*sent).as_secs() < 5 {
                return true;
            }
            self.suggestion_pending = None;
        }
        let ready = if skip {
            !current.has_next
        } else {
            !current.playing
                && !current.buffering
                && (current.track().is_none()
                    || current.ended
                    || current.error.is_some()
                    || self.paused_for_host)
        };
        if !ready {
            return false;
        }
        let item = match &mut self.link {
            Some(Link::Host(host)) => host.next_suggestion(session::time_ms()).cloned(),
            Some(Link::Guest(guest)) => guest.next_suggestion(),
            None => None,
        };
        let Some((key, track)) = item.and_then(|item| Some((item.key(), item.track().playable()?)))
        else {
            return false;
        };
        let id = track.id.clone();
        let json = serde_json::to_string(&[track]).expect("serializable room track");
        if crate::media::command("replace", &json, 0).is_err() {
            return false;
        }
        self.suggestion_pending = Some((id, now));
        self.remove(key);
        true
    }

    pub fn publish(
        &mut self,
        local: PublicKey,
        name: String,
        playback: &Snapshot,
        recent: Option<&Track>,
        contacts: &BTreeMap<PublicKey, Contact>,
        outbox: &mut Outbox<Packet>,
    ) {
        let now = session::time_ms();
        let duration = playback.duration.min(MAX_DURATION_MS);
        let live = Live {
            track: playback.track().map(SharedTrack::new),
            last: recent.map(SharedTrack::new),
            playing: playback.playing && duration > 0,
            duration_ms: duration,
            position_ms: playback.elapsed().min(duration),
            ..Live::default()
        };
        let mut active = Vec::new();
        match &mut self.link {
            Some(Link::Host(host)) => {
                host.recover_dj(now);
                let hosted = if host.turn.dj == host.magnet.host {
                    live.clone()
                } else {
                    host.playback
                        .as_ref()
                        .filter(|frame| frame.playback_fresh())
                        .map_or_else(Live::default, |frame| frame.relayed_at(Instant::now()))
                };
                host.clear_playing_suggestion(&hosted);
                let stage = host.stage(name.clone(), now);
                active.extend(host.guest_magnets(now).map(|(peer, magnet)| {
                    (
                        peer,
                        magnet
                            .host_message(name.clone(), Some(hosted.clone()), Some(stage.clone()))
                            .timed(host.echo(peer)),
                    )
                }));
                for (&peer, _) in contacts.iter().filter(|(_, contact)| contact.mutual()) {
                    if let Some(ticket) = host.invite_ticket(peer) {
                        outbox.push((
                            peer,
                            Arc::new(Packet {
                                at: unix_time_ms() / 8_000 * 8_000,
                                body: Body::Live(Live {
                                    room: RoomSignal::Host(host.magnet.id),
                                    invite_ticket: Some(ticket),
                                    ..hosted.clone()
                                }),
                            }),
                        ));
                    }
                }
            }
            Some(Link::Guest(guest)) => {
                let frame = if let Some(turn) = guest.stage.as_ref().map(|stage| stage.turn)
                    && guest.phase(Instant::now()) == Phase::Live
                    && guest.stage.as_ref().is_some_and(|stage| {
                        stage.members.iter().any(|member| member.key == turn.dj)
                    }) {
                    // The host ignores DJ updates from other members, but an ordinary guest frame
                    // keeps its suggestions and clock valid without relaying private playback.
                    if local == turn.dj {
                        guest.dj_message(name, turn, live.clone())
                    } else {
                        guest.guest_message(true, name)
                    }
                } else {
                    guest.guest_message(true, name)
                };
                active.push((guest.magnet.host, frame.timed(guest.echo())));
            }
            None => (),
        }
        self.frames
            .retain(|peer, _| active.iter().any(|(key, _)| key == peer));
        for (peer, message) in active {
            let entry = self.frames.entry(peer).or_insert_with(|| {
                Arc::new(Packet {
                    at: 0,
                    body: Body::Session(message.clone()),
                })
            });
            let age = now.saturating_sub(entry.at);
            if age >= message.interval_ms()
                || matches!(&entry.body, Body::Session(old) if message.changed(old, age))
            {
                let at = now
                    .max(entry.at.saturating_add(1))
                    .max(self.departures.get(&peer).map_or(0, |packet| packet.at + 1));
                *entry = Arc::new(Packet {
                    at,
                    body: Body::Session(message),
                });
            }
            outbox.push((peer, entry.clone()));
        }
        self.departures.retain(|peer, packet| {
            now.saturating_sub(packet.at) < ROOM_TTL && !self.frames.contains_key(peer)
        });
        outbox.extend(
            self.departures
                .iter()
                .map(|(&peer, packet)| (peer, packet.clone())),
        );
    }
}

#[derive(Default)]
pub(crate) struct ShareInbox(BTreeMap<(PublicKey, u64), Assembly>);

impl ShareInbox {
    pub fn receive(
        &mut self,
        shares: &mut Shares,
        contacts: &BTreeMap<PublicKey, Contact>,
        peer: PublicKey,
        at: u64,
        part: share_data::SharePart,
        unread: bool,
    ) -> Option<String> {
        let contact = contacts.get(&peer)?;
        let consent = contact.profile_consent()?;
        if part.consent.recipient != consent.sender
            || part.consent.sender != consent.recipient
            || shares.seen(peer, part.id)
            || at < part.consent.sender
        {
            return None;
        }
        let now = unix_time_ms();
        self.0
            .retain(|_, bundle| now.saturating_sub(bundle.at) < share_data::SHARE_TTL);
        let key = (peer, part.id);
        if self.0.len() >= 16
            && !self.0.contains_key(&key)
            && let Some((&oldest, _)) = self.0.iter().min_by_key(|(_, bundle)| bundle.at)
        {
            self.0.remove(&oldest);
        }
        let bundle = self
            .0
            .entry(key)
            .or_insert_with(|| Assembly::new(at, &part));
        bundle.insert(at, part);
        if bundle.missing > 0 {
            return None;
        }
        let bundle = self.0.remove(&key)?;
        let sender = contact.name();
        let label = if let Some(song) = bundle.received(peer, key.1, sender, unread) {
            shares.inbox.push(Arc::new(song));
            shares.inbox.sort_by_key(|item| std::cmp::Reverse(item.at));
            shares.inbox.truncate(share_data::MAX_INBOX);
            "song"
        } else if let Some(theme) = bundle.received_theme(peer, key.1, sender, unread) {
            shares.themes.push(Arc::new(theme));
            shares.themes.sort_by_key(|item| std::cmp::Reverse(item.at));
            shares.themes.truncate(share_data::MAX_INBOX);
            "theme"
        } else {
            return None;
        };
        shares.mark_seen(peer, key.1, at);
        shares
            .seen
            .retain(|&(_, _, at)| now.saturating_sub(at) < share_data::SHARE_TTL);
        shares.seen.drain(..shares.seen.len().saturating_sub(4096));
        Some(format!("{sender} sent you a {label}"))
    }
}

pub(crate) fn queue_song(
    shares: &mut Shares,
    contacts: &BTreeMap<PublicKey, Contact>,
    peer: PublicKey,
    song: SongNote,
    attachment: &[u8],
) -> Result<()> {
    ensure!(
        song.valid() && attachment.len() <= share_data::MAX_ATTACHMENT,
        "This song share is invalid"
    );
    queue_share(shares, contacts, peer, ShareContent::Song(song), attachment)
}

pub(crate) fn queue_theme(
    shares: &mut Shares,
    contacts: &BTreeMap<PublicKey, Contact>,
    peer: PublicKey,
    theme: crate::library::ThemePreset,
) -> Result<()> {
    validate_theme_share(&theme)?;
    queue_share(shares, contacts, peer, ShareContent::Theme(theme), &[])
}

fn queue_share(
    shares: &mut Shares,
    contacts: &BTreeMap<PublicKey, Contact>,
    peer: PublicKey,
    content: ShareContent,
    attachment: &[u8],
) -> Result<()> {
    let consent = contacts
        .get(&peer)
        .and_then(Contact::profile_consent)
        .context("Choose an approved friend")?;
    shares
        .outgoing
        .retain(|pending| is_pending(pending, contacts));
    ensure!(
        shares.outgoing.len() < share_data::MAX_PENDING,
        "Your shares are waiting to send"
    );
    shares
        .outgoing
        .push(PendingShare::new(peer, consent, content, attachment));
    Ok(())
}

fn is_pending(pending: &PendingShare, contacts: &BTreeMap<PublicKey, Contact>) -> bool {
    pending.first().is_some_and(|(packet, part)| {
        unix_time_ms().saturating_sub(packet.at) < share_data::SHARE_TTL
            && contacts
                .get(&pending.peer)
                .and_then(Contact::profile_consent)
                == Some(part.consent)
    })
}

pub(crate) fn publish_shares(
    shares: &Shares,
    contacts: &BTreeMap<PublicKey, Contact>,
    outbox: &mut Outbox<Packet>,
) {
    for pending in shares
        .outgoing
        .iter()
        .filter(|pending| is_pending(pending, contacts))
    {
        outbox.extend(
            pending
                .parts
                .iter()
                .map(|packet| (pending.peer, packet.clone())),
        );
    }
}

pub(crate) fn share_accepted(shares: &mut Shares, peer: PublicKey, id: u64) -> bool {
    let previous = shares.outgoing.len();
    shares
        .outgoing
        .retain(|item| item.peer != peer || !item.first().is_some_and(|(_, part)| part.id == id));
    shares.outgoing.len() != previous
}

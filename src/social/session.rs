use super::{Live, ROOM_TTL};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use nostr::prelude::{Keys, PublicKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use url::Url;

const URN: &str = "urn:sona:listen:v1:";
const MAX_GUESTS: usize = 24;
pub(super) const HEARTBEAT_MS: u64 = 6_000;
pub(super) const JOIN_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const RECONNECT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Ticket([u8; 32]);

impl Ticket {
    fn generate() -> Self {
        let mut bytes = [0; 32];
        bytes.copy_from_slice(Keys::generate().secret_key().as_secret_bytes());
        Self(bytes)
    }

    fn matches(self, other: Self) -> bool {
        // Check the whole capability before branching, independent of how much matches.
        self.0
            .iter()
            .zip(other.0)
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Magnet {
    pub host: PublicKey,
    pub id: u64,
    pub(super) ticket: Ticket,
}

impl Magnet {
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.len() > 512 || value.bytes().any(|byte| byte.is_ascii_control()) {
            return None;
        }
        let url = Url::parse(value).ok()?;
        if url.scheme() != "magnet"
            || !url.path().is_empty()
            || url.has_authority()
            || url.fragment().is_some()
        {
            return None;
        }
        let mut params = url.query_pairs().filter(|(name, _)| name == "xt");
        let (_, topic) = params.next()?;
        if params.next().is_some() {
            return None;
        }
        let mut parts = topic.strip_prefix(URN)?.split(':');
        let host = parts.next().filter(|key| key.len() == 64)?;
        let host = PublicKey::from_hex(host).ok()?;
        host.xonly().ok()?;
        let id = parts.next().filter(|id| id.len() == 16)?;
        let id = u64::from_str_radix(id, 16).ok()?;
        let encoded = parts.next().filter(|ticket| ticket.len() == 43)?;
        let ticket = Ticket(URL_SAFE_NO_PAD.decode(encoded).ok()?.try_into().ok()?);
        parts.next().is_none().then_some(Self { host, id, ticket })
    }

    pub fn uri(self) -> String {
        format!(
            "magnet:?xt={URN}{}:{:016x}:{}",
            self.host.to_hex(),
            self.id,
            URL_SAFE_NO_PAD.encode(self.ticket.0)
        )
    }

    pub(super) fn host_message(self, name: String, playback: Option<Live>) -> Message {
        Message::Host {
            id: self.id,
            ticket: self.ticket,
            name,
            playback,
        }
    }

    pub(super) fn is_join_request(self, message: &Message) -> bool {
        matches!(message, Message::Guest { id, ticket, joined: true, .. }
            if *id == self.id && ticket.matches(self.ticket))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Message {
    Guest {
        id: u64,
        ticket: Ticket,
        joined: bool,
        name: String,
    },
    Host {
        id: u64,
        ticket: Ticket,
        name: String,
        playback: Option<Live>,
    },
}

impl Message {
    pub fn valid(&self) -> bool {
        match self {
            Self::Guest { name, .. } => name.len() <= 128,
            Self::Host { name, playback, .. } => {
                name.len() <= 128
                    && playback.as_ref().is_none_or(|live| {
                        live.valid()
                            && live.last.is_none()
                            && live.room == super::RoomSignal::None
                            && live.profile_request == 0
                    })
            }
        }
    }

    pub fn changed(&self, old: &Self, age: u64) -> bool {
        match (self, old) {
            (
                Self::Host {
                    id,
                    name,
                    playback: Some(live),
                    ticket,
                },
                Self::Host {
                    id: before,
                    name: previous,
                    playback: Some(old_live),
                    ticket: old_ticket,
                },
            ) => {
                id != before
                    || name != previous
                    || ticket != old_ticket
                    || live.changed(old_live, age, true)
            }
            (
                Self::Guest {
                    id,
                    ticket,
                    joined,
                    name,
                },
                Self::Guest {
                    id: before,
                    ticket: old_ticket,
                    joined: was_joined,
                    name: previous,
                },
            ) => id != before || ticket != old_ticket || joined != was_joined || name != previous,
            _ => true,
        }
    }
}

pub(crate) struct Guest {
    pub name: String,
    at: u64,
    seen: Instant,
    joined: bool,
}

impl Guest {
    pub fn active(&self, now: u64) -> bool {
        self.joined
            && now.saturating_sub(self.at) < ROOM_TTL
            && self.seen.elapsed() < Duration::from_millis(ROOM_TTL)
    }
}

pub(crate) struct HostLink {
    pub magnet: Magnet,
    pub guests: BTreeMap<PublicKey, Guest>,
}

impl HostLink {
    pub(super) fn new(host: PublicKey, id: u64) -> Self {
        Self {
            magnet: Magnet {
                host,
                id,
                ticket: Ticket::generate(),
            },
            guests: BTreeMap::new(),
        }
    }

    pub(super) fn receive(&mut self, peer: PublicKey, at: u64, message: Message, now: u64) {
        let Message::Guest {
            id,
            ticket,
            joined,
            name,
        } = message
        else {
            return;
        };
        if id != self.magnet.id
            || !ticket.matches(self.magnet.ticket)
            || peer == self.magnet.host
            || now.saturating_sub(at) >= ROOM_TTL
        {
            return;
        }
        self.guests.retain(|_, guest| {
            now.saturating_sub(guest.at) < ROOM_TTL
                && guest.seen.elapsed() < Duration::from_millis(ROOM_TTL)
        });
        if self.guests.get(&peer).is_some_and(|guest| guest.at >= at)
            || (!self.guests.contains_key(&peer) && self.guests.len() >= MAX_GUESTS)
        {
            return;
        }
        self.guests.insert(
            peer,
            Guest {
                name,
                at,
                seen: Instant::now(),
                joined,
            },
        );
    }
}

pub(crate) struct GuestLink {
    pub magnet: Magnet,
    pub name: String,
    pub playback: Option<super::Presence>,
    pub waiting_since: Instant,
}

impl GuestLink {
    pub(super) fn new(magnet: Magnet) -> Self {
        Self {
            magnet,
            name: "Session host".into(),
            playback: None,
            waiting_since: Instant::now(),
        }
    }

    pub(super) fn frame(&mut self, peer: PublicKey, at: u64, message: Message, now: u64) -> Frame {
        let Message::Host {
            id,
            ticket,
            name,
            playback,
        } = message
        else {
            return Frame::Ignore;
        };
        if peer != self.magnet.host
            || id != self.magnet.id
            || !ticket.matches(self.magnet.ticket)
            || now.saturating_sub(at) >= ROOM_TTL
            || self.playback.as_ref().is_some_and(|old| old.at >= at)
        {
            return Frame::Ignore;
        }
        let Some(live) = playback else {
            return Frame::Closed;
        };
        self.name = name;
        self.playback = Some(super::Presence {
            at,
            live,
            received: Instant::now(),
        });
        Frame::Playback
    }

    pub(super) fn guest_message(&self, joined: bool, name: String) -> Message {
        Message::Guest {
            id: self.magnet.id,
            ticket: self.magnet.ticket,
            joined,
            name,
        }
    }

    pub(super) fn phase(&self, now: Instant) -> Phase {
        match &self.playback {
            None if now.duration_since(self.waiting_since) >= JOIN_TIMEOUT => Phase::JoinTimedOut,
            None => Phase::Waiting,
            Some(frame) => Phase::since_frame(now.duration_since(frame.received)),
        }
    }
}

pub(super) enum Frame {
    Playback,
    Closed,
    Ignore,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Waiting,
    Live,
    JoinTimedOut,
    Reconnecting,
    Disconnected,
}

impl Phase {
    pub fn since_frame(age: Duration) -> Self {
        if age >= RECONNECT_TIMEOUT {
            Self::Disconnected
        } else if age >= Duration::from_secs(16) {
            Self::Reconnecting
        } else {
            Self::Live
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnet_link_round_trip_and_strict_parsing() {
        let host = HostLink::new(Keys::generate().public_key(), 42);
        let uri = host.magnet.uri();
        assert!(Magnet::parse(&uri) == Some(host.magnet));
        assert!(Magnet::parse(&format!("  {uri}&dn=Sona%20room  ")).is_some());
        for invalid in [
            "magnet:?xt=urn:btih:deadbeef".to_owned(),
            format!("{uri}&xt=urn:btih:deadbeef"),
            format!("{uri}#test"),
            uri.replace("magnet:", "https:"),
            uri.replace("magnet:", "magnet://example.com"),
            uri.replace(&host.magnet.host.to_hex(), &"ff".repeat(32)),
            uri.replace(":000000000000002a:", ":42:"),
            format!("{uri}a"),
        ] {
            assert!(Magnet::parse(&invalid).is_none());
        }
        assert!(HostLink::new(host.magnet.host, 42).magnet != host.magnet);
    }

    #[test]
    fn only_a_current_ticket_grants_membership_and_newer_leaves_win() {
        let host = Keys::generate().public_key();
        let guest = Keys::generate().public_key();
        let mut room = HostLink::new(host, 7);
        let request = |magnet: Magnet, joined| {
            GuestLink::new(magnet).guest_message(joined, "Test guest".into())
        };
        let now = 100_000;
        room.receive(
            guest,
            now,
            request(HostLink::new(host, 7).magnet, true),
            now,
        );
        room.receive(
            guest,
            now,
            request(
                Magnet {
                    id: 8,
                    ..room.magnet
                },
                true,
            ),
            now,
        );
        room.receive(guest, now - ROOM_TTL, request(room.magnet, true), now);
        room.receive(host, now, request(room.magnet, true), now);
        assert!(room.guests.is_empty());
        room.receive(guest, now, request(room.magnet, true), now);
        assert!(room.guests[&guest].active(now));
        room.receive(guest, now + 2, request(room.magnet, false), now + 2);
        room.receive(guest, now + 1, request(room.magnet, true), now + 2);
        assert!(!room.guests[&guest].active(now + 2));
        room.receive(guest, now + 3, request(room.magnet, true), now + 3);
        assert!(room.guests[&guest].active(now + 3));
        assert!(!room.guests[&guest].active(now + 3 + ROOM_TTL));
    }

    #[test]
    fn guest_waits_for_the_exact_host_and_handles_reconnect_and_close() {
        let host = Keys::generate().public_key();
        let mut guest = GuestLink::new(HostLink::new(host, 7).magnet);
        let now = 100_000;
        let magnet = guest.magnet;
        let snap =
            |id, playback| Magnet { id, ..magnet }.host_message("Test host".into(), playback);
        assert!(matches!(
            guest.frame(
                host,
                now,
                HostLink::new(host, 7)
                    .magnet
                    .host_message("Test host".into(), None),
                now
            ),
            Frame::Ignore
        ));
        assert_eq!(guest.phase(guest.waiting_since), Phase::Waiting);
        assert_eq!(
            guest.phase(guest.waiting_since + JOIN_TIMEOUT),
            Phase::JoinTimedOut
        );
        assert!(matches!(
            guest.frame(
                Keys::generate().public_key(),
                now,
                snap(7, Some(Live::default())),
                now
            ),
            Frame::Ignore
        ));
        assert!(matches!(
            guest.frame(host, now, snap(8, Some(Live::default())), now),
            Frame::Ignore
        ));
        assert!(matches!(
            guest.frame(host, now - ROOM_TTL, snap(7, Some(Live::default())), now),
            Frame::Ignore
        ));
        assert!(guest.playback.is_none());
        assert!(matches!(
            guest.frame(host, now, snap(7, Some(Live::default())), now),
            Frame::Playback
        ));
        let received = guest.playback.as_ref().unwrap().received;
        assert_eq!(guest.phase(received), Phase::Live);
        assert_eq!(
            guest.phase(received + Duration::from_secs(16)),
            Phase::Reconnecting
        );
        assert_eq!(
            guest.phase(received + RECONNECT_TIMEOUT),
            Phase::Disconnected
        );
        assert!(matches!(
            guest.frame(host, now - 1, snap(7, None), now),
            Frame::Ignore
        ));
        assert!(matches!(
            guest.frame(host, now + 1, snap(7, Some(Live::default())), now + 1),
            Frame::Playback
        ));
        assert_eq!(guest.phase(Instant::now()), Phase::Live);
        assert!(matches!(
            guest.frame(host, now + 2, snap(7, None), now + 2),
            Frame::Closed
        ));
    }
}

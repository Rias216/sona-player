use super::{
    SharedTrack,
    profile::{self, Approval, ProfileUpdate},
    session, share_data, unix_time_ms,
};
use crate::transport::{Lane, Part, RelayPacket};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub(super) const LIVE_TTL: u64 = 80_000;
pub(super) const ROOM_TTL: u64 = 28_000;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum RoomSignal {
    #[default]
    None,
    Host(u64),
    Guest(u64),
    Declined(u64),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Live {
    pub track: Option<SharedTrack>,
    pub last: Option<SharedTrack>,
    pub playing: bool,
    pub(crate) position_ms: u64,
    pub(crate) duration_ms: u64,
    pub room: RoomSignal,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) profile_request: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) invite_ticket: Option<session::Ticket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) playback_valid_ms: Option<u64>,
}

pub(super) fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Live {
    pub(crate) fn valid(&self) -> bool {
        self.track.as_ref().is_none_or(SharedTrack::valid)
            && self.last.as_ref().is_none_or(SharedTrack::valid)
            && self.position_ms <= self.duration_ms
            && self.duration_ms <= profile::MAX_DURATION_MS
            && (!self.playing || self.track.is_some())
            && (self.invite_ticket.is_none() || matches!(self.room, RoomSignal::Host(_)))
            && self.playback_valid_ms.is_none_or(|ms| ms <= ROOM_TTL)
    }

    pub(crate) fn position(&self, age_ms: u64) -> u64 {
        (self.position_ms + if self.playing { age_ms } else { 0 }).min(self.duration_ms)
    }

    pub(crate) fn changed(&self, old: &Self, age: u64, sync_position: bool) -> bool {
        self.room != old.room
            || self.playing != old.playing
            || self.track != old.track
            || self.last != old.last
            || self.profile_request != old.profile_request
            || self.invite_ticket != old.invite_ticket
            || self.duration_ms != old.duration_ms
            || (sync_position && self.position_ms.abs_diff(old.position(age)) > 200)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Body {
    Contact(Approval),
    Profile(ProfileUpdate),
    Live(Live),
    Session(session::Message),
    Share(share_data::SharePart),
    Device(crate::device_sync::Wire),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Topic {
    Contact,
    Profile,
    Live,
    Session,
    Share,
    Device,
    DevicePlayback,
}

impl Topic {
    pub(crate) const fn tag(self) -> &'static str {
        match self {
            Self::Contact => profile::FRIENDS_TOPIC,
            Self::Profile => profile::PROFILE_TOPIC,
            Self::Live | Self::Session => "sona-listening-v1",
            Self::Share => "sona-song-share-v1",
            Self::Device => crate::device_sync::TOPIC,
            Self::DevicePlayback => crate::device_sync::PLAYBACK_TOPIC,
        }
    }

    pub(crate) fn is_live(self) -> bool {
        matches!(self, Self::Live | Self::Session)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Packet {
    pub(crate) at: u64,
    pub(crate) body: Body,
}

impl Packet {
    pub(super) fn topic(&self) -> Topic {
        match self.body {
            Body::Contact(_) => Topic::Contact,
            Body::Profile(_) => Topic::Profile,
            Body::Live(_) => Topic::Live,
            Body::Session(_) => Topic::Session,
            Body::Share(_) => Topic::Share,
            Body::Device(ref wire) if wire.is_playback() => Topic::DevicePlayback,
            Body::Device(_) => Topic::Device,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        if let Body::Session(message) = &self.body {
            return message.timely(self.at, session::time_ms()) && message.valid();
        }
        let now = unix_time_ms();
        if self.at > now.saturating_add(60_000) {
            return false;
        }
        let age = now.saturating_sub(self.at);
        match &self.body {
            Body::Contact(action) => {
                age <= 31 * 86_400_000 && action.at <= self.at && action.name.len() <= 128
            }
            Body::Profile(update) => age <= 31 * 86_400_000 && update.profile.valid(),
            Body::Live(live) => age < LIVE_TTL && live.valid(),
            Body::Share(part) => age < share_data::SHARE_TTL && part.valid(),
            Body::Device(message) => message.valid(self.at, now),
            Body::Session(_) => unreachable!(),
        }
    }
}

pub(crate) type NetworkEvent = crate::transport::EventUpdate<Packet>;

pub(crate) struct Presence {
    pub at: u64,
    pub live: Live,
    pub(crate) received: Instant,
    pub(crate) age_at_receive: u64,
    pub(crate) timed: bool,
}

impl Presence {
    pub fn online(&self) -> bool {
        unix_time_ms().saturating_sub(self.at) < LIVE_TTL
            && self.received.elapsed() < Duration::from_millis(LIVE_TTL)
    }

    pub fn room_fresh(&self) -> bool {
        self.age() < ROOM_TTL
    }

    pub(crate) fn age(&self) -> u64 {
        self.age_at(Instant::now())
    }

    pub(crate) fn age_at(&self, now: Instant) -> u64 {
        self.age_at_receive
            .saturating_add(now.saturating_duration_since(self.received).as_millis() as u64)
    }

    pub(crate) fn position_at(&self, now: Instant) -> u64 {
        self.live.position(self.age_at(now))
    }

    pub(crate) fn relayed_at(&self, now: Instant) -> Live {
        Live {
            position_ms: self.position_at(now),
            playback_valid_ms: Some(
                self.playback_deadline()
                    .saturating_duration_since(now)
                    .as_millis() as u64,
            ),
            ..self.live.clone()
        }
    }

    pub(crate) fn playback_timeout(&self) -> Duration {
        if self.timed {
            session::PLAYBACK_TIMEOUT
        } else {
            session::LEGACY_PLAYBACK_TIMEOUT
        }
    }

    pub(crate) fn playback_fresh(&self) -> bool {
        Instant::now() < self.playback_deadline()
    }

    pub(crate) fn playback_deadline(&self) -> Instant {
        let window = self
            .live
            .playback_valid_ms
            .map_or_else(|| self.playback_timeout(), Duration::from_millis)
            .min(self.playback_timeout());
        self.received + window.saturating_sub(Duration::from_millis(self.age_at_receive))
    }

    pub fn listening_in(&self, id: u64) -> bool {
        self.room_fresh() && self.live.room == RoomSignal::Guest(id)
    }
}

pub(crate) const TOPICS: &[(&str, usize)] = &[
    (Topic::Device.tag(), 500),
    (Topic::Contact.tag(), 350),
    (Topic::Profile.tag(), 350),
    (Topic::Live.tag(), 0),
    (Topic::Share.tag(), 500),
    (
        Topic::DevicePlayback.tag(),
        crate::device_sync::PLAYBACK_BACKLOG,
    ),
];

impl RelayPacket for Packet {
    fn at(&self) -> u64 {
        self.at
    }
    fn tag(&self) -> &'static str {
        self.topic().tag()
    }
    fn valid(&self) -> bool {
        self.valid()
    }
    fn live(&self) -> bool {
        matches!(self.topic(), Topic::DevicePlayback) || self.topic().is_live()
    }
    fn allow_self(&self) -> bool {
        matches!(&self.body, Body::Device(message) if message.allow_self())
    }
    fn lane(&self) -> Lane {
        match self.body {
            Body::Session(_) => Lane::Realtime,
            Body::Share(_) => Lane::Share,
            Body::Device(ref wire) if wire.is_playback() => Lane::Realtime,
            Body::Device(_) => Lane::Sync,
            _ => Lane::Ordinary,
        }
    }
    fn part(&self) -> Option<Part> {
        match &self.body {
            Body::Share(part) => Some(Part {
                id: part.id,
                index: part.index.into(),
                count: part.count.into(),
            }),
            Body::Device(message) => message.part(),
            _ => None,
        }
    }
    fn lifetime(&self) -> Duration {
        match &self.body {
            Body::Device(message) => message.lifetime(),
            _ => Duration::from_secs(30 * 86_400),
        }
    }
}

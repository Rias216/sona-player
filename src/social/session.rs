use super::{Live, ROOM_TTL, SharedTrack};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use nostr::prelude::{Keys, PublicKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::OnceLock,
    time::{Duration, Instant},
};
use url::Url;

const URN: &str = "urn:sona:listen:v1:";
const MAX_GUESTS: usize = 24;
pub(crate) const MAX_SUGGESTIONS: usize = 20;
pub(super) const HEARTBEAT_MS: u64 = 1_500;
pub(super) const JOIN_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const PASS_TIMEOUT: Duration = Duration::from_secs(12);
pub(super) const RECONNECT_TIMEOUT: Duration = Duration::from_secs(90);
pub(super) const PLAYBACK_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const LEGACY_PLAYBACK_TIMEOUT: Duration = Duration::from_secs(16);
pub(super) const MAX_CLOCK_SKEW_MS: u64 = 60_000;

pub(crate) fn time_ms() -> u64 {
    static START: OnceLock<(Instant, u64)> = OnceLock::new();
    let (at, epoch) = START.get_or_init(|| (Instant::now(), super::unix_time_ms()));
    epoch + at.elapsed().as_millis() as u64
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct ClockEcho {
    sent: u64,
    received: u64,
}

#[derive(Default)]
struct PeerClock {
    reply: ClockEcho,
    last_echo: u64,
    // (local receipt time, network round trip, remote minus local clock)
    samples: VecDeque<(u64, u64, i128)>,
}

impl PeerClock {
    fn age(&self, stamp: u64, now: u64, timed: bool) -> u64 {
        if !timed {
            return now.saturating_sub(stamp);
        }
        let offset = self
            .samples
            .iter()
            .rev()
            .filter(|(at, _, _)| now.saturating_sub(*at) < ROOM_TTL)
            .min_by_key(|(_, rtt, _)| *rtt)
            .or_else(|| self.samples.back())
            .map(|&(_, _, offset)| offset);
        offset.map_or(0, |offset| {
            (i128::from(now) - i128::from(stamp) + offset).max(0) as u64
        })
    }

    fn receive(&mut self, stamp: u64, now: u64, echo: Option<ClockEcho>) -> u64 {
        if let Some(echo) = echo
            && echo.sent > self.last_echo
            && now >= echo.sent
            && now - echo.sent <= ROOM_TTL
            && stamp >= echo.received
            && let Some(rtt) = (now - echo.sent).checked_sub(stamp - echo.received)
        {
            let forward = i128::from(echo.received) - i128::from(echo.sent);
            let reverse = i128::from(stamp) - i128::from(now);
            // A delayed or asymmetric round trip alone is not evidence that the clocks disagree.
            let aligned = (reverse..=forward).contains(&0);
            if aligned || rtt <= 2_000 {
                let offset = if aligned { 0 } else { (forward + reverse) / 2 };
                self.samples.push_back((now, rtt, offset));
                if self.samples.len() > 12 {
                    self.samples.pop_front();
                }
                self.last_echo = echo.sent;
            }
        }
        self.reply = ClockEcho {
            sent: stamp,
            received: now,
        };
        self.age(stamp, now, echo.is_some())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ticket([u8; 32]);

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

    pub(super) fn host_message(
        self,
        name: String,
        playback: Option<Live>,
        stage: Option<Stage>,
    ) -> Message {
        Message::Host {
            id: self.id,
            ticket: self.ticket,
            name,
            playback,
            stage,
            echo: None,
        }
    }

    pub(super) fn is_join_request(self, message: &Message) -> bool {
        matches!(message, Message::Guest { id, ticket, joined: true, .. }
            if *id == self.id && ticket.matches(self.ticket))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Turn {
    pub dj: PublicKey,
    pub number: u64,
}

pub(crate) type SuggestionKey = [u8; 11];

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SubmittedSong {
    added: u64,
    track: SharedTrack,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Suggestions {
    revision: u64,
    songs: Vec<SubmittedSong>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RoomSuggestion {
    pub by: PublicKey,
    #[serde(flatten)]
    song: SubmittedSong,
}

impl RoomSuggestion {
    pub(crate) fn track(&self) -> &SharedTrack {
        &self.song.track
    }

    pub(crate) fn key(&self) -> SuggestionKey {
        suggestion_key(self.track()).expect("validated room suggestion")
    }
}

fn suggestion_key(track: &SharedTrack) -> Option<SuggestionKey> {
    track.video.as_deref()?.as_bytes().try_into().ok()
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SuggestionQueue {
    pub items: Vec<RoomSuggestion>,
    order_revision: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_remove: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SuggestionOrder {
    revision: u64,
    keys: Vec<SuggestionKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed: Vec<RemovedSuggestion>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RemovedSuggestion {
    key: SuggestionKey,
    by: PublicKey,
    added: u64,
}

fn moved_order(
    items: &[RoomSuggestion],
    from: SuggestionKey,
    to: SuggestionKey,
) -> Option<Vec<SuggestionKey>> {
    let mut keys: Vec<_> = items.iter().map(RoomSuggestion::key).collect();
    let source = keys.iter().position(|key| *key == from)?;
    let target = keys.iter().position(|key| *key == to)?;
    keys.remove(source);
    keys.insert(target, from);
    Some(keys)
}

impl SuggestionQueue {
    fn apply_order(&mut self, order: &SuggestionOrder) {
        if self.order_revision >= order.revision {
            return;
        }
        self.items.retain(|item| {
            !order.removed.iter().any(|removed| {
                removed.key == item.key()
                    && removed.by == item.by
                    && removed.added == item.song.added
            })
        });
        // Keep the slots of new arrivals that the DJ had not seen during the drag.
        let mut reordered = order
            .keys
            .iter()
            .filter_map(|key| self.items.iter().find(|item| item.key() == *key).cloned())
            .collect::<Vec<_>>()
            .into_iter();
        for item in &mut self.items {
            if order.keys.contains(&item.key()) {
                *item = reordered.next().expect("one item per song key");
            }
        }
        self.order_revision = order.revision;
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Member {
    pub key: PublicKey,
    pub name: String,
    pub can_dj: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<SharedTrack>,
    #[serde(default, skip_serializing_if = "super::is_zero")]
    suggestion_revision: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stage {
    pub turn: Turn,
    pub members: Vec<Member>,
    #[serde(default)]
    pub accepts_suggestions: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion_queue: Option<SuggestionQueue>,
}

impl Stage {
    fn valid(&self) -> bool {
        self.members.len() <= MAX_GUESTS + 1
            && self.members.iter().enumerate().all(|(index, member)| {
                member.name.len() <= 128
                    && valid_suggestion(member.suggestion.as_ref())
                    && member.key.xonly().is_ok()
                    && !self.members[..index]
                        .iter()
                        .any(|other| other.key == member.key)
            })
            && self.suggestion_queue.as_ref().is_none_or(|queue| {
                queue.items.len() <= MAX_SUGGESTIONS
                    && queue.items.iter().enumerate().all(|(index, item)| {
                        valid_suggestion(Some(item.track()))
                            && self.members.iter().any(|member| member.key == item.by)
                            && !queue.items[..index]
                                .iter()
                                .any(|other| other.key() == item.key())
                    })
            })
            && self
                .members
                .iter()
                .any(|member| member.key == self.turn.dj && member.can_dj)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DjUpdate {
    pub turn: u64,
    pub playback: Live,
    pub pass_to: Option<PublicKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suggestion_order: Option<SuggestionOrder>,
}

fn valid_suggestion(pick: Option<&SharedTrack>) -> bool {
    pick.is_none_or(|t| {
        t.valid()
            && t.video.is_some()
            && !t
                .title
                .chars()
                .chain(t.artist.chars())
                .any(char::is_control)
            && t.title.len() + t.title.matches(['"', '\\']).count() <= 144
            && t.artist.len() + t.artist.matches(['"', '\\']).count() <= 112
    })
}

fn valid_playback(live: &Live) -> bool {
    live.valid()
        && live.last.is_none()
        && live.room == super::RoomSignal::None
        && live.profile_request == 0
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Message {
    Guest {
        id: u64,
        ticket: Ticket,
        joined: bool,
        name: String,
        #[serde(default, skip_serializing_if = "is_false")]
        can_dj: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suggestion: Option<SharedTrack>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suggestions: Option<Suggestions>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dj: Option<DjUpdate>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        echo: Option<ClockEcho>,
    },
    Host {
        id: u64,
        ticket: Ticket,
        name: String,
        playback: Option<Live>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage: Option<Stage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        echo: Option<ClockEcho>,
    },
}

pub(super) fn is_false(value: &bool) -> bool {
    !value
}

impl Message {
    pub(super) fn timed(mut self, reply: ClockEcho) -> Self {
        match &mut self {
            Self::Host { echo, .. } | Self::Guest { echo, .. } => *echo = Some(reply),
        }
        self
    }

    pub(super) fn timely(&self, at: u64, now: u64) -> bool {
        match self {
            Self::Host { echo: Some(_), .. } | Self::Guest { echo: Some(_), .. } => {
                at.abs_diff(now) <= MAX_CLOCK_SKEW_MS
            }
            _ => at <= now.saturating_add(MAX_CLOCK_SKEW_MS) && now.saturating_sub(at) < ROOM_TTL,
        }
    }

    pub(super) fn interval_ms(&self) -> u64 {
        match self {
            Self::Guest { dj: None, .. } => 4_000,
            _ => HEARTBEAT_MS,
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Guest {
                name,
                joined,
                suggestion,
                suggestions,
                can_dj,
                dj,
                ..
            } => {
                name.len() <= 128
                    && valid_suggestion(suggestion.as_ref())
                    && suggestions.as_ref().is_none_or(|update| {
                        *joined
                            && update.songs.len() <= MAX_SUGGESTIONS
                            && update.songs.iter().enumerate().all(|(index, song)| {
                                valid_suggestion(Some(&song.track))
                                    && song.added <= update.revision
                                    && !update.songs[..index].iter().any(|other| {
                                        suggestion_key(&other.track) == suggestion_key(&song.track)
                                    })
                            })
                    })
                    && dj.as_ref().is_none_or(|dj| {
                        *joined
                            && *can_dj
                            && valid_playback(&dj.playback)
                            && dj.suggestion_order.as_ref().is_none_or(|order| {
                                order.keys.len() <= MAX_SUGGESTIONS
                                    && order.removed.len() <= MAX_SUGGESTIONS
                                    && order
                                        .keys
                                        .iter()
                                        .enumerate()
                                        .all(|(index, key)| !order.keys[..index].contains(key))
                            })
                    })
            }
            Self::Host {
                name,
                playback,
                stage,
                ..
            } => {
                name.len() <= 128
                    && playback.as_ref().is_none_or(valid_playback)
                    && stage
                        .as_ref()
                        .is_none_or(|stage| playback.is_some() && stage.valid())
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
                    stage,
                    ..
                },
                Self::Host {
                    id: before,
                    name: previous,
                    playback: Some(old_live),
                    ticket: old_ticket,
                    stage: previous_stage,
                    ..
                },
            ) => {
                id != before
                    || name != previous
                    || ticket != old_ticket
                    || stage != previous_stage
                    || live.changed(old_live, age, true)
            }
            (
                Self::Guest {
                    id,
                    ticket,
                    joined,
                    name,
                    can_dj,
                    suggestion,
                    suggestions,
                    dj,
                    ..
                },
                Self::Guest {
                    id: before,
                    ticket: old_ticket,
                    joined: was_joined,
                    name: previous,
                    can_dj: could_dj,
                    suggestion: old_suggestion,
                    suggestions: old_suggestions,
                    dj: previous_dj,
                    ..
                },
            ) => {
                id != before
                    || ticket != old_ticket
                    || joined != was_joined
                    || name != previous
                    || can_dj != could_dj
                    || suggestion != old_suggestion
                    || suggestions != old_suggestions
                    || match (dj, previous_dj) {
                        (Some(dj), Some(old)) => {
                            dj.turn != old.turn
                                || dj.pass_to != old.pass_to
                                || dj.suggestion_order != old.suggestion_order
                                || dj.playback.changed(&old.playback, age, true)
                        }
                        _ => dj.is_some() != previous_dj.is_some(),
                    }
            }
            (
                Self::Host {
                    id,
                    ticket,
                    name,
                    playback: None,
                    ..
                },
                Self::Host {
                    id: before,
                    ticket: old_ticket,
                    name: previous,
                    playback: None,
                    ..
                },
            ) => id != before || ticket != old_ticket || name != previous,
            _ => true,
        }
    }
}

struct Guest {
    suggestions: Suggestions,
    name: String,
    can_dj: bool,
    ticket: Ticket,
    at: u64,
    seen: u64,
    age_at_receive: u64,
    clock: PeerClock,
    joined: bool,
}

impl Guest {
    fn active(&self, now: u64) -> bool {
        self.joined && self.fresh(now)
    }

    fn fresh(&self, now: u64) -> bool {
        self.age_at_receive
            .saturating_add(now.saturating_sub(self.seen))
            < ROOM_TTL
    }
}

pub(crate) struct HostLink {
    queue: SuggestionQueue,
    pub magnet: Magnet,
    invited: BTreeMap<PublicKey, Ticket>,
    guests: BTreeMap<PublicKey, Guest>,
    pub shared: bool,
    pub turn: Turn,
    dj_update_at: u64,
    pub playback: Option<super::Presence>,
}

impl HostLink {
    pub(super) fn new(host: PublicKey, id: u64) -> Self {
        Self {
            magnet: Magnet {
                host,
                id,
                ticket: Ticket::generate(),
            },
            queue: SuggestionQueue {
                can_remove: true,
                ..Default::default()
            },
            invited: BTreeMap::new(),
            guests: BTreeMap::new(),
            shared: false,
            turn: Turn {
                dj: host,
                number: 0,
            },
            dj_update_at: 0,
            playback: None,
        }
    }

    pub(crate) fn has_invites(&self) -> bool {
        !self.invited.is_empty()
    }

    pub(super) fn invite(&mut self, peer: PublicKey) -> bool {
        use std::collections::btree_map::Entry;
        if let Entry::Vacant(entry) = self.invited.entry(peer) {
            entry.insert(Ticket::generate());
            return true;
        }
        false
    }

    pub(crate) fn is_invited(&self, peer: PublicKey) -> bool {
        self.invited.contains_key(&peer)
    }

    pub(super) fn invite_ticket(&self, peer: PublicKey) -> Option<Ticket> {
        self.invited.get(&peer).copied()
    }

    pub(super) fn revoke_invite(&mut self, peer: PublicKey) -> bool {
        let Some(ticket) = self.invited.remove(&peer) else {
            return false;
        };
        if self
            .guests
            .get(&peer)
            .is_some_and(|guest| guest.ticket.matches(ticket))
        {
            self.guests.remove(&peer);
            self.queue.items.retain(|item| item.by != peer);
        }
        true
    }

    pub(super) fn guest_magnets(&self, now: u64) -> impl Iterator<Item = (PublicKey, Magnet)> + '_ {
        self.guests.iter().filter_map(move |(&peer, guest)| {
            guest.active(now).then_some((
                peer,
                Magnet {
                    ticket: guest.ticket,
                    ..self.magnet
                },
            ))
        })
    }

    pub(super) fn echo(&self, peer: PublicKey) -> ClockEcho {
        self.guests[&peer].clock.reply
    }

    fn guest_keys(&self, now: u64) -> impl Iterator<Item = PublicKey> + '_ {
        self.guests
            .iter()
            .filter_map(move |(&peer, guest)| guest.active(now).then_some(peer))
    }

    pub(crate) fn has_guest(&self, peer: PublicKey, now: u64) -> bool {
        self.guests
            .get(&peer)
            .is_some_and(|guest| guest.active(now))
    }

    pub(crate) fn stage(&self, name: String, now: u64) -> Stage {
        let suggestion = |by| {
            self.queue
                .items
                .iter()
                .find(|item| item.by == by)
                .map(|item| item.track().clone())
        };
        let host = Member {
            suggestion: suggestion(self.magnet.host),
            suggestion_revision: 0,
            key: self.magnet.host,
            name,
            can_dj: true,
        };
        let members = std::iter::once(host)
            .chain(self.guest_keys(now).map(|key| {
                let guest = &self.guests[&key];
                Member {
                    key,
                    name: guest.name.clone(),
                    suggestion: suggestion(key),
                    suggestion_revision: guest.suggestions.revision,
                    can_dj: guest.can_dj,
                }
            }))
            .collect();
        let mut queue = self.queue.clone();
        queue
            .items
            .retain(|item| item.by == self.magnet.host || self.has_guest(item.by, now));
        Stage {
            turn: self.turn,
            accepts_suggestions: true,
            suggestion_queue: Some(queue),
            members,
        }
    }

    fn prune_suggestions(&mut self, now: u64) {
        self.queue.items.retain(|item| {
            item.by == self.magnet.host
                || self
                    .guests
                    .get(&item.by)
                    .is_some_and(|guest| guest.active(now))
        });
    }

    pub(super) fn next_suggestion(&mut self, now: u64) -> Option<&RoomSuggestion> {
        self.prune_suggestions(now);
        self.queue.items.first()
    }

    pub(super) fn clear_playing_suggestion(&mut self, playing: &Live) {
        if playing.playing
            && let Some(key) = playing.track.as_ref().and_then(suggestion_key)
        {
            self.queue.items.retain(|item| item.key() != key);
        }
    }

    pub(super) fn edit_suggestion(
        &mut self,
        track: Option<SharedTrack>,
        remove: Option<SuggestionKey>,
        now: u64,
    ) {
        self.prune_suggestions(now);
        let by = self.magnet.host;
        if let Some(track) = track {
            self.add_suggestion(by, SubmittedSong { added: now, track });
        } else if let Some(key) = remove {
            self.queue
                .items
                .retain(|item| item.by != by || item.key() != key);
        }
    }

    fn add_suggestion(&mut self, by: PublicKey, song: SubmittedSong) {
        if self.queue.items.len() < MAX_SUGGESTIONS
            && let Some(key) = suggestion_key(&song.track)
            && !self.queue.items.iter().any(|item| item.key() == key)
        {
            self.queue.items.push(RoomSuggestion { by, song });
        }
    }

    pub(super) fn reorder_suggestions(
        &mut self,
        from: SuggestionKey,
        to: SuggestionKey,
        now: u64,
    ) -> bool {
        self.prune_suggestions(now);
        let Some(keys) = moved_order(&self.queue.items, from, to) else {
            return false;
        };
        self.queue.apply_order(&SuggestionOrder {
            keys,
            revision: self.queue.order_revision.saturating_add(1),
            removed: Vec::new(),
        });
        true
    }

    pub(super) fn remove_suggestion(&mut self, key: SuggestionKey) -> bool {
        let before = self.queue.items.len();
        self.queue.items.retain(|item| item.key() != key);
        self.queue.items.len() != before
    }

    pub(super) fn pass(&mut self, to: PublicKey, now: u64) -> bool {
        if to == self.turn.dj
            || (to != self.magnet.host
                && !self
                    .guests
                    .get(&to)
                    .is_some_and(|guest| guest.can_dj && guest.active(now)))
        {
            return false;
        }
        self.turn = Turn {
            dj: to,
            number: self.turn.number + 1,
        };
        self.dj_update_at = now;
        self.playback = None;
        self.queue.order_revision = 0;
        true
    }

    pub(super) fn recover_dj(&mut self, now: u64) -> bool {
        if self.turn.dj != self.magnet.host
            && (now.saturating_sub(self.dj_update_at) >= ROOM_TTL
                || !self
                    .guests
                    .get(&self.turn.dj)
                    .is_some_and(|guest| guest.can_dj && guest.active(now)))
        {
            return self.pass(self.magnet.host, now);
        }
        false
    }

    // Returns true only for an automatic return of DJ control to the host.
    pub(super) fn receive(&mut self, peer: PublicKey, at: u64, message: Message, now: u64) -> bool {
        let timely = message.timely(at, now);
        let Message::Guest {
            id,
            ticket,
            joined,
            name,
            suggestion,
            suggestions,
            can_dj,
            dj,
            echo,
        } = message
        else {
            return false;
        };
        if id != self.magnet.id
            || !(ticket.matches(self.magnet.ticket)
                || self
                    .invite_ticket(peer)
                    .is_some_and(|invited| ticket.matches(invited)))
            || peer == self.magnet.host
            || !timely
            || self.guests.get(&peer).is_some_and(|guest| {
                guest.at >= at || guest.clock.age(at, now, echo.is_some()) >= ROOM_TTL
            })
        {
            return false;
        }
        self.guests.retain(|_, guest| guest.fresh(now));
        if !self.guests.contains_key(&peer) && self.guests.len() >= MAX_GUESTS {
            return false;
        }
        let previous = self.guests.get(&peer).map(|guest| &guest.suggestions);
        let suggestions = suggestions.unwrap_or_else(|| Suggestions {
            revision: 0,
            songs: suggestion
                .into_iter()
                .map(|track| SubmittedSong { track, added: 0 })
                .collect(),
        });
        let additions = suggestions
            .songs
            .iter()
            .filter(|song| {
                previous.is_none_or(|old| {
                    !old.songs.iter().any(|previous| {
                        previous.added == song.added
                            && suggestion_key(&previous.track) == suggestion_key(&song.track)
                    })
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        self.queue.items.retain(|item| {
            item.by != peer
                || suggestions.songs.iter().any(|song| {
                    song.added == item.song.added && suggestion_key(&song.track) == Some(item.key())
                })
        });
        let mut clock = self
            .guests
            .get_mut(&peer)
            .map_or_else(PeerClock::default, |guest| std::mem::take(&mut guest.clock));
        let age_at_receive = clock.receive(at, now, echo);
        self.guests.insert(
            peer,
            Guest {
                suggestions,
                name: super::listener_name(&name),
                can_dj,
                ticket,
                at,
                seen: now,
                age_at_receive,
                clock,
                joined,
            },
        );
        self.prune_suggestions(now);
        if joined {
            for song in additions {
                self.add_suggestion(peer, song);
            }
        }
        let recovered = self.recover_dj(now);
        if let Some(update) = dj
            && self.turn.dj == peer
            && self.turn.number == update.turn
        {
            if let Some(order) = &update.suggestion_order {
                self.queue.apply_order(order);
            }
            if update.pass_to.is_some_and(|to| self.pass(to, now)) {
                return recovered;
            }
            // A guest can keep sending after it loses the host and locks its controls.
            // Its echo identifies the last host snapshot it actually received.
            let received_at = now.saturating_sub(age_at_receive);
            let confirmed_at = echo.map_or(received_at, |reply| received_at.min(reply.sent));
            self.dj_update_at = self.dj_update_at.max(confirmed_at);
            self.playback = Some(super::Presence {
                at,
                live: update.playback,
                received: Instant::now(),
                age_at_receive,
                timed: echo.is_some(),
            });
        }
        recovered
    }
}

pub(crate) struct GuestLink {
    pub suggestion: Option<SharedTrack>,
    suggestions: Option<Suggestions>,
    pending_order: Option<SuggestionOrder>,
    pub magnet: Magnet,
    pub name: String,
    pub playback: Option<super::Presence>,
    pub waiting_since: Instant,
    pub stage: Option<Stage>,
    pub(super) pending_pass: Option<(PublicKey, u64)>,
    clock: PeerClock,
}

impl GuestLink {
    pub(super) fn new(magnet: Magnet) -> Self {
        Self {
            magnet,
            suggestion: None,
            suggestions: None,
            pending_order: None,
            name: "Session host".into(),
            playback: None,
            waiting_since: Instant::now(),
            stage: None,
            pending_pass: None,
            clock: PeerClock::default(),
        }
    }

    pub(crate) fn passing_dj(&self) -> bool {
        self.pending_pass.is_some()
    }

    pub(super) fn expire_pass(&mut self, now: u64) -> bool {
        if self
            .pending_pass
            .is_some_and(|(_, at)| now.saturating_sub(at) >= PASS_TIMEOUT.as_millis() as u64)
        {
            self.pending_pass = None;
            return true;
        }
        false
    }

    pub(super) fn edit_suggestion(
        &mut self,
        local: PublicKey,
        track: Option<SharedTrack>,
        remove: Option<SuggestionKey>,
        now: u64,
    ) {
        let Some(stage) = &self.stage else { return };
        let Some(queue) = &stage.suggestion_queue else {
            self.suggestion = track;
            return;
        };
        let ack = stage
            .members
            .iter()
            .find(|member| member.key == local)
            .map_or(0, |member| member.suggestion_revision);
        let revision = self
            .suggestions
            .as_ref()
            .map_or(now, |old| now.max(old.revision.saturating_add(1)));
        let mut songs = self
            .suggestions
            .as_ref()
            .filter(|update| update.revision != ack)
            .map_or_else(
                || {
                    queue
                        .items
                        .iter()
                        .filter(|item| item.by == local)
                        .map(|item| item.song.clone())
                        .collect()
                },
                |update| update.songs.clone(),
            );
        if let Some(track) = track {
            let key = suggestion_key(&track);
            if songs.len() >= MAX_SUGGESTIONS
                || songs.iter().any(|song| suggestion_key(&song.track) == key)
            {
                return;
            }
            songs.push(SubmittedSong {
                added: revision,
                track,
            });
        } else if let Some(key) = remove {
            songs.retain(|song| suggestion_key(&song.track) != Some(key));
        }
        self.suggestions = Some(Suggestions { revision, songs });
    }

    pub(crate) fn displayed_suggestions(&self) -> Option<SuggestionQueue> {
        let mut queue = self.stage.as_ref()?.suggestion_queue.clone()?;
        if let Some(order) = &self.pending_order {
            queue.apply_order(order);
        }
        Some(queue)
    }

    pub(super) fn next_suggestion(&self) -> Option<RoomSuggestion> {
        let queue = self.displayed_suggestions()?;
        if !queue.can_remove
            || queue.order_revision == u64::MAX
            || self
                .pending_order
                .as_ref()
                .is_some_and(|order| order.removed.len() >= MAX_SUGGESTIONS)
        {
            return None;
        }
        queue.items.into_iter().next()
    }

    pub(super) fn reorder_suggestions(&mut self, from: SuggestionKey, to: SuggestionKey) -> bool {
        let Some(queue) = self.displayed_suggestions() else {
            return false;
        };
        let Some(keys) = moved_order(&queue.items, from, to) else {
            return false;
        };
        let Some(revision) = queue.order_revision.checked_add(1) else {
            return false;
        };
        let removed = self
            .pending_order
            .take()
            .map_or_else(Vec::new, |order| order.removed);
        self.pending_order = Some(SuggestionOrder {
            keys,
            revision,
            removed,
        });
        true
    }

    pub(super) fn remove_suggestion(&mut self, key: SuggestionKey) -> bool {
        let Some(queue) = self.displayed_suggestions() else {
            return false;
        };
        if !queue.can_remove {
            return false;
        }
        let Some(revision) = queue.order_revision.checked_add(1) else {
            return false;
        };
        let Some(item) = queue.items.iter().find(|item| item.key() == key) else {
            return false;
        };
        if self
            .pending_order
            .as_ref()
            .is_some_and(|order| order.removed.len() >= MAX_SUGGESTIONS)
        {
            return false;
        }
        let keys = queue
            .items
            .iter()
            .map(RoomSuggestion::key)
            .filter(|item| *item != key)
            .collect();
        let mut removed = self
            .pending_order
            .take()
            .map_or_else(Vec::new, |order| order.removed);
        removed.push(RemovedSuggestion {
            key,
            by: item.by,
            added: item.song.added,
        });
        self.pending_order = Some(SuggestionOrder {
            keys,
            revision,
            removed,
        });
        true
    }

    pub(super) fn frame(&mut self, peer: PublicKey, at: u64, message: Message, now: u64) -> Frame {
        let timely = message.timely(at, now);
        let Message::Host {
            id,
            ticket,
            name,
            playback,
            stage,
            echo,
        } = message
        else {
            return Frame::Ignore;
        };
        if peer != self.magnet.host
            || id != self.magnet.id
            || !ticket.matches(self.magnet.ticket)
            || !timely
            || self.clock.age(at, now, echo.is_some()) >= ROOM_TTL
            || self.playback.as_ref().is_some_and(|old| old.at >= at)
            || (playback.is_some() && self.stage.is_some() && stage.is_none())
            || stage.as_ref().is_some_and(|stage| {
                !stage
                    .members
                    .iter()
                    .any(|member| member.key == peer && member.can_dj)
                    || self.stage.as_ref().is_some_and(|old| {
                        stage.turn.number < old.turn.number
                            || (stage.turn.number == old.turn.number && stage.turn != old.turn)
                    })
            })
        {
            return Frame::Ignore;
        }
        let Some(live) = playback else {
            return Frame::Closed;
        };
        self.name = super::listener_name(&name);
        let turn_changed =
            self.stage.as_ref().map(|stage| stage.turn) != stage.as_ref().map(|stage| stage.turn);
        if turn_changed
            || self.pending_pass.is_some_and(|(target, _)| {
                !stage.as_ref().is_some_and(|stage| {
                    stage
                        .members
                        .iter()
                        .any(|member| member.key == target && member.can_dj)
                })
            })
        {
            self.pending_pass = None;
        }
        if self
            .suggestion
            .as_ref()
            .and_then(|pick| pick.video.as_ref())
            .is_some_and(|id| {
                live.track.as_ref().and_then(|track| track.video.as_ref()) == Some(id)
            })
        {
            self.suggestion = None;
        }
        if turn_changed
            || self.pending_order.as_ref().is_some_and(|order| {
                stage
                    .as_ref()
                    .and_then(|stage| stage.suggestion_queue.as_ref())
                    .is_some_and(|queue| queue.order_revision >= order.revision)
            })
        {
            self.pending_order = None;
        }
        self.stage = stage;
        self.playback = Some(super::Presence {
            at,
            live,
            received: Instant::now(),
            age_at_receive: self.clock.receive(at, now, echo),
            timed: echo.is_some(),
        });
        Frame::Playback
    }

    pub(super) fn guest_message(&self, joined: bool, name: String) -> Message {
        Message::Guest {
            id: self.magnet.id,
            ticket: self.magnet.ticket,
            joined,
            name,
            can_dj: true,
            suggestion: if joined {
                self.suggestion.clone()
            } else {
                None
            },
            suggestions: if joined {
                self.suggestions.clone()
            } else {
                None
            },
            dj: None,
            echo: None,
        }
    }

    pub(super) fn echo(&self) -> ClockEcho {
        self.clock.reply
    }

    pub(super) fn dj_message(&self, name: String, turn: Turn, playback: Live) -> Message {
        let mut message = self.guest_message(true, name);
        if let Message::Guest { dj, .. } = &mut message {
            *dj = Some(DjUpdate {
                turn: turn.number,
                playback,
                pass_to: self.pending_pass.map(|(target, _)| target),
                suggestion_order: self.pending_order.clone(),
            });
        }
        message
    }

    pub(super) fn phase(&self, now: Instant) -> Phase {
        match &self.playback {
            None if now.duration_since(self.waiting_since) >= JOIN_TIMEOUT => Phase::JoinTimedOut,
            None => Phase::Waiting,
            Some(frame) => Phase::since_frame(
                now.duration_since(frame.received),
                frame
                    .playback_timeout()
                    .saturating_sub(Duration::from_millis(frame.age_at_receive)),
            ),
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
    pub fn since_frame(age: Duration, playback_timeout: Duration) -> Self {
        if age >= RECONNECT_TIMEOUT {
            Self::Disconnected
        } else if age >= playback_timeout {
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
    fn a_slow_first_snapshot_still_accounts_for_time_spent_in_transit() {
        let mut clock = PeerClock::default();
        let echo = ClockEcho {
            sent: 20_000,
            received: 20_200,
        };
        assert_eq!(clock.receive(21_900, 24_700, Some(echo)), 2_800);
        assert_eq!(clock.age(24_100, 24_700, true), 600);
    }

    #[test]
    fn room_playback_survives_intercontinental_latency_loss_and_track_switches() {
        let host_key = Keys::generate().public_key();
        let dj_key = Keys::generate().public_key();
        let listener_key = Keys::generate().public_key();
        // One-way relay transit in milliseconds, including asymmetric last-mile delays.
        // These are simulated paths, not observations from the named locations.
        let routes = [
            ("local", [9, 12, 14, 11]),
            ("Poland / New Zealand / Japan", [165, 225, 195, 115]),
            ("Argentina / Japan / Germany", [268, 192, 100, 177]),
            ("South Africa / Canada / Australia", [160, 290, 156, 251]),
            (
                "Congested intercontinental uplink and downlink",
                [630, 30, 25, 665],
            ),
        ];
        let mut worst = 0;
        for (name, [dj_to_host, host_to_dj, listener_to_host, host_to_listener]) in routes {
            let mut host = HostLink::new(host_key, 7);
            let magnet = host.magnet;
            let mut dj = GuestLink::new(magnet);
            let mut listener = GuestLink::new(magnet);
            let start = 100_000;
            let dj_offset = 12_500;
            let listener_offset = 8_000;
            host.receive(
                dj_key,
                start + dj_offset,
                dj.guest_message(true, "DJ".into()).timed(dj.echo()),
                start + dj_to_host,
            );
            host.receive(
                listener_key,
                start - listener_offset,
                listener
                    .guest_message(true, "Listener".into())
                    .timed(listener.echo()),
                start + listener_to_host,
            );
            let mut time = start + 500;
            assert!(host.pass(dj_key, time));
            let stage = host.stage("Host".into(), time);
            for (peer, guest, local_time) in [
                (dj_key, &mut dj, time + host_to_dj + dj_offset),
                (
                    listener_key,
                    &mut listener,
                    time + host_to_listener - listener_offset,
                ),
            ] {
                let frame = magnet
                    .host_message("Host".into(), Some(Live::default()), Some(stage.clone()))
                    .timed(host.echo(peer));
                assert!(matches!(
                    guest.frame(host_key, time, frame, local_time),
                    Frame::Playback
                ));
            }

            let mut random = fastrand::Rng::with_seed(81);
            let mut last_packet: Option<(u64, Message)> = None;
            let mut checked = 0;
            let mut queue_delay = 0;
            for transition in 0..1_200 {
                time += queue_delay
                    + if transition < 30 {
                        1_500
                    } else {
                        random.u64(60..=360)
                    };
                queue_delay = 0;
                let track = SharedTrack {
                    video: Some(format!("song{:07}", transition / 5)),
                    duration: 180,
                    ..Default::default()
                };
                let live = Live {
                    track: Some(track),
                    position_ms: if transition % 5 == 0 {
                        0
                    } else {
                        random.u64(0..150_000)
                    },
                    duration_ms: 180_000,
                    playing: transition % 7 != 0,
                    ..Default::default()
                };
                // Regular guest heartbeats, plus a long outage and isolated packet loss.
                if transition % 5 == 0 {
                    host.receive(
                        listener_key,
                        time - listener_offset,
                        listener
                            .guest_message(true, "Listener".into())
                            .timed(listener.echo()),
                        time + listener_to_host,
                    );
                }
                if transition == 600 {
                    let frame = listener.playback.as_ref().unwrap();
                    assert_eq!(
                        listener.phase(frame.received + PLAYBACK_TIMEOUT),
                        Phase::Reconnecting
                    );
                    time += 12_000;
                }
                if transition > 30 && random.u8(0..100) < 38 {
                    continue;
                }
                let extra_up = if transition > 30 && transition % 9 == 0 {
                    700
                } else {
                    0
                };
                let extra_down = if transition > 30 && transition % 11 == 0 {
                    650
                } else {
                    0
                };
                queue_delay = extra_up + extra_down;
                let host_arrival = time + dj_to_host + extra_up;
                let update = dj
                    .dj_message("DJ".into(), host.turn, live.clone())
                    .timed(dj.echo());
                host.receive(dj_key, time + dj_offset, update, host_arrival);
                let host_frame = host.playback.as_ref().unwrap();
                let host_stamp = host_arrival + 15;
                let relayed =
                    host_frame.relayed_at(host_frame.received + Duration::from_millis(15));
                let stage = host.stage("Host".into(), host_stamp);
                let snapshot = |peer| {
                    magnet
                        .host_message("Host".into(), Some(relayed.clone()), Some(stage.clone()))
                        .timed(host.echo(peer))
                };
                dj.frame(
                    host_key,
                    host_stamp,
                    snapshot(dj_key),
                    host_stamp + host_to_dj + dj_offset,
                );
                if transition > 30 && random.u8(0..100) < 38 {
                    continue;
                }
                let received_at = host_stamp + host_to_listener + extra_down;
                let received = snapshot(listener_key);
                assert!(matches!(
                    listener.frame(
                        host_key,
                        host_stamp,
                        received.clone(),
                        received_at - listener_offset
                    ),
                    Frame::Playback
                ));
                if let Some((old_stamp, old)) = last_packet.replace((host_stamp, received)) {
                    assert!(matches!(
                        listener.frame(host_key, old_stamp, old, received_at - listener_offset + 1),
                        Frame::Ignore
                    ));
                }
                let actual = listener.playback.as_ref().unwrap();
                assert_eq!(actual.live.track, live.track, "{name}");
                assert_eq!(actual.live.playing, live.playing, "{name}");
                let expected_position = live.position(received_at - time);
                let actual_position = actual.position_at(actual.received);
                let host_position = host_frame.position_at(
                    host_frame.received + Duration::from_millis(received_at - host_arrival),
                );
                let gap = [expected_position, actual_position, host_position]
                    .into_iter()
                    .max()
                    .unwrap()
                    - [expected_position, actual_position, host_position]
                        .into_iter()
                        .min()
                        .unwrap();
                if transition >= 30 {
                    worst = worst.max(gap);
                    checked += 1;
                    assert!(gap < 1_000, "{name}, transition {transition}: {gap} ms");
                }
            }
            assert!(checked > 350, "{name}: {checked} playback samples");
        }
        eprintln!("Worst synchronized position gap across all simulated routes: {worst} ms");
    }

    #[test]
    fn ten_listeners_share_twenty_suggestions_and_only_the_dj_reorders() {
        let host = Keys::generate().public_key();
        let mut room = HostLink::new(host, 7);
        let now = 100_000;
        let name = "L".repeat(128);
        let song = |index| SharedTrack {
            video: Some(format!("song{index:07}")),
            title: "T".repeat(144),
            artist: "A".repeat(112),
            duration: 300,
        };
        let mut guests: Vec<_> = (0..9)
            .map(|_| (Keys::generate().public_key(), GuestLink::new(room.magnet)))
            .collect();
        for (peer, guest) in &guests {
            room.receive(*peer, now, guest.guest_message(true, name.clone()), now);
        }
        let frame = |room: &HostLink, at, playback| {
            room.magnet.host_message(
                name.clone(),
                Some(playback),
                Some(room.stage(name.clone(), at)),
            )
        };
        let initial_frame = frame(&room, now, Live::default());
        for (index, (peer, guest)) in guests.iter_mut().enumerate() {
            assert!(matches!(
                guest.frame(host, now, initial_frame.clone(), now),
                Frame::Playback
            ));
            guest.edit_suggestion(*peer, Some(song(index * 2)), None, now + 1);
            guest.edit_suggestion(*peer, Some(song(index * 2 + 1)), None, now + 1);
            let request = guest.guest_message(true, name.clone());
            assert!(request.valid());
            room.receive(*peer, now + 1, request, now + 1);
        }
        for index in 18..=20 {
            room.edit_suggestion(Some(song(index)), None, now + 1);
        }
        let full = frame(&room, now + 2, Live::default());
        assert!(full.valid());
        let packet = super::super::Packet {
            at: now + 2,
            body: super::super::Body::Session(full.clone()),
        };
        let bytes = serde_json::to_vec(&packet).unwrap();
        assert!(bytes.len() <= super::super::relay::MAX_PAYLOAD);
        let full = serde_json::from_slice::<super::super::Packet>(&bytes).unwrap();
        let super::super::Body::Session(full) = full.body else {
            unreachable!()
        };
        for (_, guest) in &mut guests {
            assert!(matches!(
                guest.frame(host, now + 2, full.clone(), now + 2),
                Frame::Playback
            ));
            let queue = guest.displayed_suggestions().unwrap();
            assert_eq!(queue.items.len(), 20);
            assert_eq!(guest.stage.as_ref().unwrap().members.len(), 10);
        }

        let (peer, guest) = &mut guests[0];
        let first = suggestion_key(&song(0)).unwrap();
        let last = suggestion_key(&song(19)).unwrap();
        let foreign = suggestion_key(&song(2)).unwrap();
        assert!(guest.reorder_suggestions(first, last));
        assert!(guest.remove_suggestion(foreign));
        room.receive(
            *peer,
            now + 3,
            guest.dj_message(name.clone(), room.turn, Live::default()),
            now + 3,
        );
        assert_eq!(room.queue.items[0].key(), first);
        assert_eq!(room.queue.items.len(), 20);
        assert!(room.pass(*peer, now + 4));
        let pass_frame = frame(&room, now + 4, Live::default());
        assert!(matches!(
            guest.frame(host, now + 4, pass_frame, now + 4),
            Frame::Playback
        ));
        assert!(guest.reorder_suggestions(first, last));
        room.receive(
            *peer,
            now + 5,
            guest.dj_message(name.clone(), room.turn, Live::default()),
            now + 5,
        );
        assert_eq!(room.queue.items.last().unwrap().key(), first);

        room.clear_playing_suggestion(&Live {
            track: Some(song(0)),
            playing: true,
            ..Default::default()
        });
        room.receive(
            *peer,
            now + 6,
            guest.guest_message(true, name.clone()),
            now + 6,
        );
        assert_eq!(room.queue.items.len(), 19);
        assert!(!room.queue.items.iter().any(|entry| entry.key() == first));
        let played = frame(
            &room,
            now + 7,
            Live {
                track: Some(song(0)),
                playing: true,
                ..Default::default()
            },
        );
        assert!(matches!(
            guest.frame(host, now + 7, played, now + 7),
            Frame::Playback
        ));
        guest.edit_suggestion(*peer, Some(song(20)), None, now + 8);
        room.receive(
            *peer,
            now + 8,
            guest.guest_message(true, name.clone()),
            now + 8,
        );
        assert_eq!(room.queue.items.len(), 20);
        assert_eq!(
            room.queue.items.last().unwrap().key(),
            suggestion_key(&song(20)).unwrap()
        );
        let refreshed = frame(&room, now + 9, Live::default());
        assert!(matches!(
            guest.frame(host, now + 9, refreshed, now + 9),
            Frame::Playback
        ));
        assert!(guest.remove_suggestion(foreign));
        let moderated = guest.dj_message(name.clone(), room.turn, Live::default());
        assert!(moderated.valid());
        room.receive(*peer, now + 10, moderated, now + 10);
        let (author, original) = &guests[1];
        room.receive(
            *author,
            now + 11,
            original.guest_message(true, name),
            now + 11,
        );
        assert_eq!(room.queue.items.len(), 19);
        assert!(!room.queue.items.iter().any(|entry| entry.key() == foreign));
    }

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

        let friend = Keys::generate().public_key();
        assert!(room.invite(friend));
        let direct = Magnet {
            ticket: room.invite_ticket(friend).unwrap(),
            ..room.magnet
        };
        assert!(direct != room.magnet);
        room.receive(guest, now + 4, request(direct, true), now + 4);
        assert_eq!(room.guests[&guest].at, now + 3);
        room.receive(friend, now + 4, request(direct, true), now + 4);
        assert!(room.has_guest(friend, now + 4));
        assert!(room.revoke_invite(friend));
        room.receive(friend, now + 5, request(direct, true), now + 5);
        assert!(!room.has_guest(friend, now + 5));
    }

    #[test]
    fn guest_waits_for_the_exact_host_and_handles_reconnect_and_close() {
        let host = Keys::generate().public_key();
        let mut guest = GuestLink::new(HostLink::new(host, 7).magnet);
        let now = 100_000;
        let magnet = guest.magnet;
        let snap =
            |id, playback| Magnet { id, ..magnet }.host_message("Test host".into(), playback, None);
        assert!(matches!(
            guest.frame(
                host,
                now,
                HostLink::new(host, 7)
                    .magnet
                    .host_message("Test host".into(), None, None),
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

    #[test]
    fn one_way_disconnect_returns_dj_to_host_despite_continuing_guest_heartbeats() {
        let host = Keys::generate().public_key();
        let peer = Keys::generate().public_key();
        let start = 100_000;
        let mut room = HostLink::new(host, 7);
        let mut guest = GuestLink::new(room.magnet);
        room.receive(
            peer,
            start,
            guest.guest_message(true, "Guest".into()),
            start,
        );
        assert!(room.pass(peer, start));
        let turn = room.turn;
        let snapshot = room
            .magnet
            .host_message(
                "Host".into(),
                Some(Live::default()),
                Some(room.stage("Host".into(), start)),
            )
            .timed(room.echo(peer));
        assert!(matches!(
            guest.frame(host, start, snapshot, start),
            Frame::Playback
        ));

        // Only guest-to-host delivery works from here on.
        for elapsed in (1_000..=ROOM_TTL + 1_000).step_by(1_000) {
            let now = start + elapsed;
            let update = guest
                .dj_message("Guest".into(), turn, Live::default())
                .timed(guest.echo());
            room.receive(peer, now, update, now);
            assert!(room.has_guest(peer, now));
        }
        assert_eq!(room.turn.dj, host);
        let now = start + ROOM_TTL + 2_000;
        let recovered = room
            .magnet
            .host_message(
                "Host".into(),
                Some(Live::default()),
                Some(room.stage("Host".into(), now)),
            )
            .timed(room.echo(peer));
        assert!(matches!(
            guest.frame(host, now, recovered, now),
            Frame::Playback
        ));
        assert!(guest.stage.unwrap().turn == room.turn);
    }

    #[test]
    fn only_the_current_dj_can_publish_or_pass_and_departure_returns_the_baton() {
        let host = Keys::generate().public_key();
        let alice = Keys::generate().public_key();
        let bob = Keys::generate().public_key();
        let mut room = HostLink::new(host, 7);
        let mut alice_link = GuestLink::new(room.magnet);
        let mut bob_link = GuestLink::new(room.magnet);
        let pick = super::super::SharedTrack {
            video: Some("5NV6Rdv1a3I".into()),
            title: "Bob's pick".into(),
            ..Default::default()
        };
        bob_link.suggestion = Some(pick.clone());
        let now = 100_000;
        room.receive(
            alice,
            now,
            alice_link.guest_message(true, "Alice".into()),
            now,
        );
        room.receive(bob, now, bob_link.guest_message(true, "Bob".into()), now);
        assert!(room.pass(alice, now));
        let alice_turn = room.turn;
        let stage = room.stage("Host".into(), now);
        assert_eq!(stage.members.len(), 3);
        let snap = room
            .magnet
            .host_message("Host".into(), Some(Live::default()), Some(stage));
        assert!(matches!(
            alice_link.frame(host, now, snap.clone(), now),
            Frame::Playback
        ));
        assert!(matches!(
            bob_link.frame(host, now, snap, now),
            Frame::Playback
        ));

        bob_link.pending_pass = Some((host, now + 1));
        assert_eq!(
            alice_link
                .stage
                .as_ref()
                .unwrap()
                .members
                .iter()
                .find(|member| member.key == bob)
                .unwrap()
                .suggestion,
            Some(pick)
        );
        bob_link.suggestion = None;
        room.receive(
            bob,
            now + 1,
            bob_link.dj_message("Bob".into(), alice_turn, Live::default()),
            now + 1,
        );
        assert!(room.turn.dj == alice && room.playback.is_none());
        assert!(
            room.stage("Host".into(), now + 1)
                .members
                .iter()
                .find(|member| member.key == bob)
                .unwrap()
                .suggestion
                .is_none()
        );

        alice_link.pending_pass = Some((bob, now + 2));
        room.receive(
            alice,
            now + 2,
            alice_link.dj_message("Alice".into(), alice_turn, Live::default()),
            now + 2,
        );
        let bob_turn = room.turn;
        assert!(bob_turn.dj == bob && bob_turn.number > alice_turn.number);
        room.receive(
            bob,
            now + 3,
            bob_link.dj_message("Bob".into(), alice_turn, Live::default()),
            now + 3,
        );
        assert!(room.turn == bob_turn && room.playback.is_none());

        bob_link.pending_pass = None;
        room.receive(
            bob,
            now + 4,
            bob_link.dj_message("Bob".into(), bob_turn, Live::default()),
            now + 4,
        );
        assert!(room.playback.is_some());
        room.receive(
            bob,
            now + 5,
            bob_link.guest_message(false, "Bob".into()),
            now + 5,
        );
        assert!(room.turn.dj == host && room.playback.is_none());

        assert!(room.pass(alice, now + 6));
        let reassigned = room.turn;
        let deadline = now + 6 + ROOM_TTL;
        room.receive(
            alice,
            deadline - 1,
            alice_link.dj_message("Alice".into(), alice_turn, Live::default()),
            deadline - 1,
        );
        assert!(room.turn == reassigned && room.has_guest(alice, deadline));
        room.recover_dj(deadline);
        assert_eq!(room.turn.dj, host);

        assert!(room.pass(alice, deadline + 1));
        let alice_turn = room.turn;
        let host_frame = room.magnet.host_message(
            "Host".into(),
            Some(Live::default()),
            Some(room.stage("Host".into(), deadline + 1)),
        );
        assert!(matches!(
            alice_link.frame(host, deadline + 1, host_frame.clone(), deadline + 1),
            Frame::Playback
        ));
        alice_link.pending_pass = Some((host, deadline + 2));
        let timeout = deadline + 2 + PASS_TIMEOUT.as_millis() as u64;
        assert!(!alice_link.expire_pass(timeout - 1));
        assert!(alice_link.expire_pass(timeout));
        assert!(!alice_link.expire_pass(timeout + 1));
        let after_pass = deadline + 2 + ROOM_TTL;
        assert!(matches!(
            alice_link.frame(host, after_pass, host_frame, after_pass),
            Frame::Playback
        ));
        assert!(!alice_link.passing_dj());

        room.receive(
            alice,
            deadline + 3,
            alice_link.dj_message("Alice".into(), alice_turn, Live::default()),
            deadline + 3,
        );
        room.recover_dj(after_pass);
        assert!(room.turn == alice_turn && room.playback.is_some());
    }
}

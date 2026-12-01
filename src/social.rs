mod relay;
mod session;
pub(crate) use session::{MAX_SUGGESTIONS, Magnet, Member, Stage, SuggestionKey};

use crate::{
    Desk,
    catalog::{Track, TrackData},
    library::unix_time_ms,
    player::Message,
};
use anyhow::{Result, ensure};
use gpui::{Context, Task};
use nostr::prelude::{FromBech32, Keys, PublicKey, SecretKey, ToBech32};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

const CODE_PREFIX: &str = "sona:";
const MAX_CONTACTS: usize = 64;
const MAX_REQUESTS: usize = 16;
const PROFILE_REFRESH: Duration = Duration::from_secs(120);
const CONTACT_REFRESH: u64 = 12 * 60 * 60 * 1000;
const PROFILE_RENEW: u64 = 6 * 60 * 60 * 1000;
const LIVE_TTL: u64 = 80_000;
const ROOM_TTL: u64 = 28_000;
const MAX_DURATION_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub enabled: bool,
    identity: Vec<u8>,
    pub contacts: BTreeMap<PublicKey, Contact>,
}

impl Preferences {
    pub(crate) fn is_empty(&self) -> bool {
        !self.enabled && self.identity.is_empty() && self.contacts.is_empty()
    }

    fn make_contact(&mut self, peer: PublicKey) -> Option<&mut Contact> {
        if !self.contacts.contains_key(&peer) && self.contacts.len() >= 2 * MAX_CONTACTS {
            let oldest = self
                .contacts
                .iter()
                .filter(|(_, contact)| !contact.visible())
                .min_by_key(|(_, contact)| contact.local.as_ref().map_or(0, |action| action.at))
                .map(|(key, _)| *key)?;
            self.contacts.remove(&oldest);
        }
        Some(self.contacts.entry(peer).or_default())
    }

    fn can_receive_approval(&self, peer: PublicKey, action: &Approval) -> bool {
        if let Some(contact) = self.contacts.get(&peer) {
            return contact.remote.as_ref().is_none_or(|old| old.at < action.at);
        }
        !action.approved
            || self
                .contacts
                .values()
                .filter(|c| c.requested() && !c.approved())
                .count()
                < MAX_REQUESTS
    }

    fn receive_approval(&mut self, peer: PublicKey, action: Approval) -> Option<ApprovalChange> {
        if !self.can_receive_approval(peer, &action) {
            return None;
        }
        let contact = self.make_contact(peer)?;
        let change = if !action.approved {
            // A cancellation can arrive before its request during relay backfill.
            contact.local = None;
            contact.profile = None;
            ApprovalChange::Withdrawn
        } else if contact.approved() {
            ApprovalChange::Paired
        } else {
            ApprovalChange::Request(listener_name(&action.name))
        };
        contact.remote = Some(action);
        contact.dismissed = false;
        Some(change)
    }
}

enum ApprovalChange {
    Withdrawn,
    Paired,
    Request(String),
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Contact {
    local: Option<Approval>,
    remote: Option<Approval>,
    dismissed: bool,
    pub profile: Option<(u64, Arc<Profile>)>,
}

impl Contact {
    pub fn approved(&self) -> bool {
        self.local.as_ref().is_some_and(|action| action.approved)
    }

    pub fn requested(&self) -> bool {
        !self.dismissed && self.remote.as_ref().is_some_and(|action| action.approved)
    }

    pub fn mutual(&self) -> bool {
        self.approved() && self.requested()
    }

    pub fn visible(&self) -> bool {
        self.approved() || self.requested()
    }

    pub fn name(&self) -> &str {
        self.profile
            .as_ref()
            .map(|(_, profile)| profile.name.as_str())
            .or_else(|| self.remote.as_ref().map(|action| action.name.as_str()))
            .filter(|name| !name.is_empty())
            .unwrap_or("Sona listener")
    }

    fn profile_request(&self, now: u64) -> u64 {
        if self
            .profile
            .as_ref()
            .is_none_or(|(at, _)| now.saturating_sub(*at) >= PROFILE_RENEW)
        {
            now / 120_000 + 1
        } else {
            0
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Approval {
    at: u64,
    approved: bool,
    name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SharedTrack {
    pub video: Option<String>,
    pub title: String,
    pub artist: String,
    pub duration: u32,
}

impl SharedTrack {
    pub fn new(track: &Track) -> Self {
        Self {
            video: video_id(&track.id).then(|| track.id.clone()),
            title: label(&track.title, 144),
            artist: label(&track.artist, 112),
            duration: track.duration.min((MAX_DURATION_MS / 1000) as u32),
        }
    }

    pub fn playable(&self) -> Option<Track> {
        let id = self.video.as_ref().filter(|id| video_id(id))?.clone();
        Some(
            TrackData {
                thumbnail: format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
                title: if self.title.is_empty() {
                    id.clone()
                } else {
                    self.title.clone()
                },
                artist: self.artist.clone(),
                duration: self.duration,
                id,
                ..Default::default()
            }
            .into(),
        )
    }

    fn valid(&self) -> bool {
        self.video.as_deref().is_none_or(video_id)
            && self.title.len() <= 144
            && self.artist.len() <= 112
            && u64::from(self.duration) * 1000 <= MAX_DURATION_MS
    }
}

fn video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn label(text: &str, max_bytes: usize) -> String {
    let mut remaining = max_bytes;
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .map_while(|c| {
            let escaped = c.len_utf8() + usize::from(matches!(c, '"' | '\\'));
            remaining = remaining.checked_sub(escaped)?;
            Some(c)
        })
        .collect()
}

pub(crate) fn listener_name(name: &str) -> String {
    let name = label(name, 128);
    if name.is_empty() {
        "Sona listener".into()
    } else {
        name
    }
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ranking {
    pub echoes: usize,
    pub unique_tracks: usize,
    pub unique_artists: usize,
    pub seconds: u64,
    pub tracks: Vec<(SharedTrack, usize)>,
    pub artists: Vec<(String, usize)>,
    pub genres: Vec<(String, usize)>,
    pub activity: [usize; 12],
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Profile {
    pub name: String,
    pub avatar: String,
    pub banner: String,
    pub periods: [Ranking; 3],
    pub last: Option<SharedTrack>,
    pub history: Vec<(SharedTrack, u64)>,
    pub liked: usize,
    pub followed: usize,
    pub playlist_count: usize,
    pub playlists: Vec<(String, usize)>,
}

impl Profile {
    fn fit(mut self) -> Self {
        let fits = |profile: &Self| {
            serde_json::to_vec(profile).is_ok_and(|bytes| bytes.len() < relay::MAX_PAYLOAD - 128)
        };
        if !fits(&self) {
            self.history.truncate(8);
            self.playlists.truncate(8);
        }
        if !fits(&self) {
            self.banner.clear();
        }
        self
    }

    fn valid(&self) -> bool {
        self.name.len() <= 128
            && self.avatar.len() <= 2400
            && self.banner.len() <= 5600
            && self.last.as_ref().is_none_or(SharedTrack::valid)
            && self.history.len() <= 12
            && self.history.iter().all(|(track, _)| track.valid())
            && self.playlists.len() <= 12
            && self.playlists.iter().all(|(name, _)| name.len() <= 96)
            && self.periods.iter().all(|rank| {
                rank.tracks.len() <= 6
                    && rank.tracks.iter().all(|(track, _)| track.valid())
                    && rank.artists.len() <= 6
                    && rank.artists.iter().all(|(name, _)| name.len() <= 96)
                    && rank.genres.len() <= 6
                    && rank.genres.iter().all(|(name, _)| name.len() <= 70)
            })
    }
}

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
    position_ms: u64,
    duration_ms: u64,
    pub room: RoomSignal,
    #[serde(default, skip_serializing_if = "is_zero")]
    profile_request: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invite_ticket: Option<session::Ticket>,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Live {
    fn valid(&self) -> bool {
        self.track.as_ref().is_none_or(SharedTrack::valid)
            && self.last.as_ref().is_none_or(SharedTrack::valid)
            && self.position_ms <= self.duration_ms
            && self.duration_ms <= MAX_DURATION_MS
            && (!self.playing || self.track.is_some())
            && (self.invite_ticket.is_none() || matches!(self.room, RoomSignal::Host(_)))
    }

    fn position(&self, age_ms: u64) -> u64 {
        (self.position_ms + if self.playing { age_ms } else { 0 }).min(self.duration_ms)
    }

    fn changed(&self, old: &Self, age: u64, sync_position: bool) -> bool {
        self.room != old.room
            || self.playing != old.playing
            || self.track != old.track
            || self.last != old.last
            || self.profile_request != old.profile_request
            || self.invite_ticket != old.invite_ticket
            || self.duration_ms != old.duration_ms
            || (sync_position && self.position_ms.abs_diff(old.position(age)) > 900)
    }
}

#[derive(Clone, Serialize, Deserialize)]
enum Body {
    Contact(Approval),
    Profile(Arc<Profile>),
    Live(Live),
    Session(session::Message),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Topic {
    Contact,
    Profile,
    Live,
    Session,
}

impl Topic {
    fn tag(self) -> &'static str {
        match self {
            Self::Contact => "sona-friends-v1",
            Self::Profile => "sona-profile-v1",
            Self::Live | Self::Session => "sona-listening-v1",
        }
    }

    fn is_live(self) -> bool {
        matches!(self, Self::Live | Self::Session)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Packet {
    at: u64,
    body: Body,
}

impl Packet {
    fn at(&self) -> u64 {
        self.at
    }

    fn topic(&self) -> Topic {
        match self.body {
            Body::Contact(_) => Topic::Contact,
            Body::Profile(_) => Topic::Profile,
            Body::Live(_) => Topic::Live,
            Body::Session(_) => Topic::Session,
        }
    }

    fn valid(&self) -> bool {
        let now = unix_time_ms();
        if self.at > now.saturating_add(60_000) {
            return false;
        }
        let age = now.saturating_sub(self.at);
        match &self.body {
            Body::Contact(action) => {
                age <= 31 * 86_400_000 && action.at <= self.at && action.name.len() <= 128
            }
            Body::Profile(profile) => age <= 31 * 86_400_000 && profile.valid(),
            Body::Live(live) => age < LIVE_TTL && live.valid(),
            Body::Session(message) => age < ROOM_TTL && message.valid(),
        }
    }
}

pub(crate) enum NetworkEvent {
    Connected(bool),
    Incoming(PublicKey, Packet),
}

pub(crate) struct Presence {
    pub at: u64,
    pub live: Live,
    received: Instant,
}

impl Presence {
    pub fn online(&self) -> bool {
        unix_time_ms().saturating_sub(self.at) < LIVE_TTL
            && self.received.elapsed() < Duration::from_millis(LIVE_TTL)
    }

    pub fn room_fresh(&self) -> bool {
        unix_time_ms().saturating_sub(self.at) < ROOM_TTL
            && self.received.elapsed() < Duration::from_millis(ROOM_TTL)
    }

    pub fn listening_in(&self, id: u64) -> bool {
        self.room_fresh() && self.live.room == RoomSignal::Guest(id)
    }
}

pub(crate) enum Room {
    Hosting {
        link: session::HostLink,
        failed_track: Option<String>,
    },
    Following {
        host: PublicKey,
        id: u64,
        failed_track: Option<String>,
        link: Option<session::GuestLink>,
        friend_invite: bool,
        reconnecting: bool,
    },
}

#[derive(Default)]
pub(crate) struct Social {
    service: Option<relay::Service>,
    tick: Option<Task<()>>,
    generation: u64,
    pub key: Option<PublicKey>,
    pub connected: bool,
    pub error: Option<&'static str>,
    pub hint: Option<&'static str>,
    pub prompt: Option<(PublicKey, u64)>,
    pub room: Option<Room>,
    pub pending_magnet: Option<Magnet>,
    pub presence: HashMap<PublicKey, Presence>,
    declined: HashMap<PublicKey, u64>,
    live: BTreeMap<PublicKey, Arc<Packet>>,
    session_frames: BTreeMap<PublicKey, Arc<Packet>>,
    session_departures: BTreeMap<PublicKey, Arc<Packet>>,
    closed_links: VecDeque<(Instant, Magnet)>,
    profile: Option<Arc<Packet>>,
    profile_resends: HashMap<PublicKey, Arc<Packet>>,
    profile_work: Option<Task<()>>,
    profile_built: Option<Instant>,
    had_friends: bool,
    turn_start: TurnStart,
}

#[derive(Default)]
enum TurnStart {
    #[default]
    Live,
    Waiting,
    Starting(String),
}

impl Social {
    pub fn is_following(&self) -> bool {
        match &self.room {
            Some(Room::Hosting { link, .. }) => link.turn.dj != link.magnet.host,
            Some(Room::Following {
                link, reconnecting, ..
            }) => {
                *reconnecting
                    || link.as_ref().is_none_or(|link| {
                        link.stage.as_ref().map_or_else(
                            || link.playback.is_some(),
                            |stage| Some(stage.turn.dj) != self.key,
                        )
                    })
            }
            _ => false,
        }
    }

    pub fn playback_locked(&self) -> bool {
        match &self.room {
            Some(Room::Hosting { .. }) => self.is_following(),
            Some(Room::Following {
                link: Some(link),
                reconnecting,
                ..
            }) => {
                *reconnecting
                    || link.stage.as_ref().map_or_else(
                        || link.playback.is_none(),
                        |stage| Some(stage.turn.dj) != self.key || link.pass_to.is_some(),
                    )
            }
            _ => false,
        }
    }

    pub fn waiting_for_song(&self) -> bool {
        matches!(self.turn_start, TurnStart::Waiting | TurnStart::Starting(_))
    }

    pub fn code(&self) -> Option<String> {
        Some(format!("{CODE_PREFIX}{}", self.key?.to_bech32().ok()?))
    }

    pub fn invitation(&self, peer: PublicKey) -> Option<u64> {
        let presence = self.presence.get(&peer)?;
        match presence.live.room {
            RoomSignal::Host(id)
                if presence.room_fresh() && self.declined.get(&peer) != Some(&id) =>
            {
                Some(id)
            }
            _ => None,
        }
    }

    fn refresh_invitation(&mut self, prefs: &Preferences) {
        let eligible = |peer| {
            prefs
                .contacts
                .get(&peer)
                .filter(|contact| contact.mutual())
                .and_then(|_| self.invitation(peer))
                .filter(|&id| {
                    !matches!(&self.room, Some(Room::Following { host, id: current, .. })
                        if *host == peer && *current == id)
                })
        };
        self.prompt = if prefs.enabled {
            self.prompt
                .filter(|&(peer, id)| eligible(peer) == Some(id))
                .or_else(|| {
                    prefs.contacts.keys().find_map(|&peer| {
                        eligible(peer).map(|id| (peer, id))
                    })
                })
        } else {
            None
        };
    }

    fn signal(&self, peer: PublicKey) -> RoomSignal {
        match &self.room {
            Some(Room::Hosting { link, .. }) if link.is_invited(peer) => {
                RoomSignal::Host(link.magnet.id)
            }
            Some(Room::Following {
                host,
                id,
                friend_invite: true,
                ..
            }) if *host == peer => RoomSignal::Guest(*id),
            _ => self
                .declined
                .get(&peer)
                .copied()
                .map_or(RoomSignal::None, RoomSignal::Declined),
        }
    }
}

fn protect(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use windows::{
        Win32::{
            Foundation::{HLOCAL, LocalFree},
            Security::Cryptography::{
                CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
            },
        },
        core::PCWSTR,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // DPAPI protects the identity for the current Windows user.
    unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        }
        let result = if output.cbData == 0 {
            Vec::new()
        } else {
            let buffer = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
            let result = buffer.to_vec();
            if !encrypt {
                buffer.fill(0);
            }
            result
        };
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

impl Desk {
    pub(crate) fn set_social_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled && self.library.data.social.identity.is_empty() {
            let keys = Keys::generate();
            let Ok(identity) = protect(keys.secret_key().as_secret_bytes(), true) else {
                self.social.error = Some("Windows couldn’t save your Friends identity.");
                cx.notify();
                return;
            };
            if self
                .edit(move |library| {
                    let prefs = Arc::make_mut(&mut library.social);
                    prefs.identity = identity;
                    prefs.enabled = true;
                    Ok(())
                })
                .is_none()
            {
                self.social.error = Some("Couldn’t save your Friends settings.");
                cx.notify();
                return;
            }
        } else if self
            .edit(|library| {
                Arc::make_mut(&mut library.social).enabled = enabled;
                Ok(())
            })
            .is_none()
        {
            self.social.error = Some("Couldn’t save your Friends settings.");
            cx.notify();
            return;
        }
        if enabled {
            self.start_social(cx);
            if self.social.pending_magnet.is_some() {
                self.open_friends_tab();
            }
        } else {
            self.stop_social();
        }
        cx.notify();
    }

    pub(crate) fn start_social(&mut self, cx: &mut Context<Self>) {
        if !self.library.data.social.enabled || self.social.service.is_some() {
            return;
        }
        let start = || -> Result<_> {
            let sealed = &self.library.data.social.identity;
            ensure!(!sealed.is_empty(), "Missing Friends identity");
            let mut plain = protect(sealed, false)?;
            let secret = SecretKey::from_slice(&plain);
            plain.fill(0);
            let keys = Keys::new(secret?);
            let public = keys.public_key();
            let service =
                relay::Service::start(keys, self.events_tx.clone(), self.social.generation)?;
            Ok((service, public))
        };
        match start() {
            Ok((service, key)) => {
                self.social.service = Some(service);
                self.social.key = Some(key);
                self.social.error = None;
                self.social_tick(cx);
            }
            Err(_) => {
                self.social.error =
                    Some("Couldn’t open your Friends identity on this Windows account.")
            }
        }
    }

    fn stop_social(&mut self) {
        if self.social.is_following() {
            let _ = self.player.send(Message::SetPlaying(false));
        }
        self.social = Social {
            generation: self.social.generation.wrapping_add(1),
            ..Default::default()
        };
        self.sync_preload();
    }

    pub(crate) fn paste_friend_code(&mut self, cx: &mut Context<Self>) {
        let peer = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .and_then(|text| friend_code(&text));
        self.social.hint = Some(match peer {
            Some(peer) if Some(peer) == self.social.key => "This is your own friend code.",
            Some(peer) => {
                self.set_friend_approval(peer, true, cx);
                cx.notify();
                return;
            }
            None => "Copy a Sona friend code, then select Paste friend code.",
        });
        cx.notify();
    }

    pub(crate) fn paste_social(&mut self, cx: &mut Context<Self>) {
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        if let Some(magnet) = clipboard.as_deref().and_then(Magnet::parse) {
            self.preview_magnet(magnet);
        } else if let Some(peer) = clipboard.as_deref().and_then(friend_code)
            && self.social.key.is_some_and(|key| key != peer)
        {
            self.set_friend_approval(peer, true, cx);
        } else {
            self.social.hint = Some("Copy a Sona friend code or magnet link first.");
        }
        cx.notify();
    }

    pub(crate) fn set_friend_approval(
        &mut self,
        peer: PublicKey,
        approve: bool,
        cx: &mut Context<Self>,
    ) {
        if self.social.key.is_none() || Some(peer) == self.social.key {
            return;
        }
        let name = listener_name(&self.library.data.listener.username);
        let now = unix_time_ms();
        let changed = self.edit(move |library| {
            let prefs = Arc::make_mut(&mut library.social);
            if approve
                && prefs
                    .contacts
                    .values()
                    .filter(|contact| contact.approved())
                    .count()
                    >= MAX_CONTACTS
                && !prefs.contacts.get(&peer).is_some_and(Contact::approved)
            {
                return Ok(false);
            }
            let Some(contact) = prefs.make_contact(peer) else {
                return Ok(false);
            };
            let at = contact
                .local
                .as_ref()
                .map_or(now, |action| now.max(action.at.saturating_add(1)));
            contact.local = Some(Approval {
                at,
                approved: approve,
                name,
            });
            contact.dismissed = !approve;
            if !approve {
                contact.profile = None;
            }
            Ok(true)
        });
        self.social.hint = match changed {
            Some(true) if approve => None,
            Some(true) => {
                self.drop_friend_session(peer);
                None
            }
            Some(false) => Some("Your Friends list is full."),
            None => Some("Couldn’t save the change."),
        };
        self.publish_social();
        cx.notify();
    }

    fn drop_friend_session(&mut self, peer: PublicKey) {
        self.social.presence.remove(&peer);
        self.social.live.remove(&peer);
        self.social.profile_resends.remove(&peer);
        self.social.declined.remove(&peer);
        match &mut self.social.room {
            Some(Room::Following {
                host,
                friend_invite: true,
                ..
            }) if *host == peer => self.end_social_room(),
            Some(Room::Hosting { link, .. }) => {
                link.revoke_invite(peer);
            }
            _ => (),
        }
    }

    pub(crate) fn invite_to_room(&mut self, peer: PublicKey) -> bool {
        if !self.library.data.social.enabled
            || matches!(self.social.room, Some(Room::Following { .. }))
            || matches!(&self.social.room, Some(Room::Hosting { link, .. })
                if link.has_guest(peer, unix_time_ms()) || self.social.presence.get(&peer)
                    .is_some_and(|p| p.live.room == RoomSignal::Declined(link.magnet.id)))
            || !self
                .library
                .data
                .social
                .contacts
                .get(&peer)
                .is_some_and(Contact::mutual)
        {
            return false;
        }
        if let Some(Room::Hosting { link, .. }) = self.host_room()
            && link.invite(peer)
        {
            self.publish_social();
            return true;
        }
        false
    }

    pub(crate) fn cancel_room_invite(&mut self, peer: PublicKey) -> bool {
        let Social { room, presence, .. } = &mut self.social;
        if let Some(Room::Hosting { link, .. }) = room
            && !link.has_guest(peer, unix_time_ms())
            && !presence
                .get(&peer)
                .is_some_and(|p| p.listening_in(link.magnet.id))
            && link.revoke_invite(peer)
        {
            self.publish_social();
            return true;
        }
        false
    }

    pub(crate) fn join_social_room(&mut self, host: PublicKey) {
        let Some(id) = self.social.invitation(host) else {
            return;
        };
        if !self
            .library
            .data
            .social
            .contacts
            .get(&host)
            .is_some_and(Contact::mutual)
        {
            return;
        }
        let link = self
            .social
            .presence
            .get(&host)
            .and_then(|presence| presence.live.invite_ticket)
            .map(|ticket| session::GuestLink::new(Magnet { host, id, ticket }));
        self.end_social_room();
        self.social.room = Some(Room::Following {
            host,
            id,
            failed_track: None,
            link,
            friend_invite: true,
            reconnecting: false,
        });
        self.sync_preload();
        self.sync_room_playback();
        self.publish_social();
        self.open_listening_room();
    }

    pub(crate) fn decline_social_room(&mut self, host: PublicKey) {
        if let Some(id) = self.social.invitation(host) {
            self.social.declined.insert(host, id);
            self.publish_social();
        }
    }

    pub(crate) fn leave_following(&mut self, pause: bool) -> bool {
        let Some(Room::Following {
            host,
            id,
            link,
            friend_invite,
            ..
        }) = self.social.room.as_ref()
        else {
            return false;
        };
        let host = *host;
        if *friend_invite {
            self.social.declined.insert(host, *id);
        }
        if let Some(link) = link {
            let name = listener_name(&self.library.data.listener.username);
            self.session_departure(host, link.guest_message(false, name));
        }
        self.social.room = None;
        self.social.turn_start = TurnStart::Live;
        if pause {
            let _ = self.player.send(Message::SetPlaying(false));
        }
        self.publish_social();
        true
    }

    pub(crate) fn end_social_room(&mut self) {
        let was_following = self.social.is_following();
        let guest_joined = matches!(&self.social.room, Some(Room::Following { link, .. })
            if link.as_ref().is_none_or(|link| link.playback.is_some()));
        if self.leave_following(guest_joined) {
            self.sync_preload();
        } else {
            if let Some(Room::Hosting { link, .. }) = self.social.room.take() {
                let magnet = link.magnet;
                self.social
                    .closed_links
                    .push_front((Instant::now(), magnet));
                self.social.closed_links.truncate(4);
                let name = listener_name(&self.library.data.listener.username);
                for (peer, magnet) in link.guest_magnets(unix_time_ms()) {
                    self.session_departure(peer, magnet.host_message(name.clone(), None, None));
                }
            }
            self.social.turn_start = TurnStart::Live;
            if was_following {
                let _ = self.player.send(Message::SetPlaying(false));
            }
            self.sync_preload();
            self.publish_social();
        }
    }

    fn host_room(&mut self) -> Option<&mut Room> {
        let host = self.social.key?;
        Some(self.social.room.get_or_insert_with(|| Room::Hosting {
            link: session::HostLink::new(host, fastrand::u64(..)),
            failed_track: None,
        }))
    }

    pub(crate) fn start_listening_session(&mut self, cx: &mut Context<Self>) {
        if self.host_room().is_some() {
            self.social.hint = None;
            self.publish_social();
            self.open_listening_room();
            cx.notify();
        }
    }

    pub(crate) fn copy_magnet(&mut self, cx: &mut Context<Self>) {
        let Some(magnet) = self.room_magnet() else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(magnet.uri()));
        self.social.hint = None;
        self.show_action_notice("Session link copied", cx);
        self.publish_social();
        cx.notify();
    }

    fn room_magnet(&mut self) -> Option<Magnet> {
        let Room::Hosting { link, .. } = self.host_room()? else {
            return None;
        };
        link.shared = true;
        Some(link.magnet)
    }

    pub(crate) fn paste_magnet(&mut self, cx: &mut Context<Self>) {
        if let Some(magnet) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .and_then(|text| Magnet::parse(&text))
        {
            self.preview_magnet(magnet);
        } else {
            self.social.hint = Some("Copy a Listen Together session link first.");
        }
        cx.notify();
    }

    pub(crate) fn preview_magnet(&mut self, magnet: Magnet) {
        self.open_friends_tab();
        if self.social.key == Some(magnet.host) {
            self.social.pending_magnet = None;
            self.social.hint = Some("This link points to a room you host.");
        } else {
            self.social.pending_magnet = Some(magnet);
            self.social.hint = None;
        }
    }

    pub(crate) fn join_pending_magnet(&mut self) {
        let Some(magnet) = self.social.pending_magnet else {
            return;
        };
        let Some(self_key) = self.social.key else {
            return;
        };
        self.social.pending_magnet = None;
        if self_key == magnet.host {
            self.social.hint = Some("This link points to a room you host.");
            return;
        }
        if matches!(&self.social.room, Some(Room::Following { host, id, .. })
            if *host == magnet.host && *id == magnet.id)
        {
            return;
        }
        self.end_social_room();
        self.social.hint = None;
        self.social.room = Some(Room::Following {
            host: magnet.host,
            id: magnet.id,
            failed_track: None,
            link: Some(session::GuestLink::new(magnet)),
            friend_invite: false,
            reconnecting: false,
        });
        self.sync_preload();
        self.publish_social();
        self.open_listening_room();
    }

    fn session_departure(&mut self, peer: PublicKey, message: session::Message) {
        let at = unix_time_ms().max(
            self.social
                .session_frames
                .get(&peer)
                .map_or(0, |p| p.at + 1),
        );
        self.social.session_departures.insert(
            peer,
            Arc::new(Packet {
                at,
                body: Body::Session(message),
            }),
        );
    }

    fn receive_session(&mut self, peer: PublicKey, at: u64, message: session::Message) {
        let now = unix_time_ms();
        if let Some(magnet) = self
            .social
            .closed_links
            .iter()
            .find_map(|(closed, magnet)| {
                (closed.elapsed() < session::RECONNECT_TIMEOUT && magnet.is_join_request(&message))
                    .then_some(*magnet)
            })
        {
            let replies = &self.social.session_departures;
            if replies.len() < 48
                && replies
                    .get(&peer)
                    .is_none_or(|packet| now.saturating_sub(packet.at) >= session::HEARTBEAT_MS)
            {
                let name = listener_name(&self.library.data.listener.username);
                self.session_departure(peer, magnet.host_message(name, None, None));
            }
            return;
        }
        match &mut self.social.room {
            Some(Room::Hosting { link, .. }) => {
                let turn = link.turn;
                let previous = link.playback.as_ref().map(|frame| frame.at);
                link.receive(peer, at, message, now);
                if link.turn != turn {
                    self.room_turn_changed();
                    self.sync_room_playback();
                } else if link.playback.as_ref().map(|frame| frame.at) != previous {
                    self.sync_room_playback();
                }
            }
            Some(Room::Following {
                link: Some(link), ..
            }) => {
                let initial = link.playback.is_none();
                let turn = link.stage.as_ref().map(|stage| stage.turn);
                match link.frame(peer, at, message, now) {
                    session::Frame::Playback => {
                        let next_turn = link.stage.as_ref().map(|stage| stage.turn);
                        let reconnected = if let Some(Room::Following { reconnecting, .. }) =
                            &mut self.social.room
                        {
                            std::mem::take(reconnecting)
                        } else {
                            false
                        };
                        if turn != next_turn {
                            self.room_turn_changed();
                        } else if initial || reconnected {
                            self.sync_preload();
                        }
                        self.sync_room_playback();
                    }
                    session::Frame::Closed => {
                        self.end_social_room();
                        self.social.hint = Some("The host ended the Listen Together session.");
                    }
                    session::Frame::Ignore => (),
                }
            }
            _ => (),
        }
    }

    pub(crate) fn social_playback_failed(&mut self) {
        if self.social.is_following() {
            if let Some(Room::Following { failed_track, .. } | Room::Hosting { failed_track, .. }) =
                &mut self.social.room
            {
                *failed_track = self.state.track.as_ref().map(|track| track.id.clone());
            }
        } else if matches!(self.social.turn_start, TurnStart::Starting(_)) {
            self.social.turn_start = TurnStart::Waiting;
        }
    }

    fn room_turn_changed(&mut self) {
        self.session_panel_motion.suggestion_reorder.cancel();
        if matches!(self.drag, Some(crate::Drag::Seek)) {
            self.drag = None;
            self.drag_seek = None;
        }
        self.seek_preview = None;
        self.social.turn_start = if self.social.is_following() {
            TurnStart::Live
        } else {
            let _ = self.player.send(Message::SetPlaying(false));
            TurnStart::Waiting
        };
        match &mut self.social.room {
            Some(Room::Hosting { failed_track, .. } | Room::Following { failed_track, .. }) => {
                *failed_track = None;
            }
            None => (),
        }
        self.sync_preload();
    }

    pub(crate) fn room_accepts_suggestions(&self) -> bool {
        match &self.social.room {
            Some(Room::Hosting { .. }) => true,
            Some(Room::Following { link: Some(link), reconnecting: false, .. }) =>
                link.stage.as_ref().is_some_and(|stage| stage.accepts_suggestions),
            _ => false,
        }
    }

    pub(crate) fn suggest_to_room(&mut self, song: SharedTrack, cx: &mut Context<Self>) {
        self.edit_room_suggestion(Some(song), None, cx);
    }

    pub(crate) fn withdraw_room_suggestion(&mut self, key: SuggestionKey, cx: &mut Context<Self>) {
        self.edit_room_suggestion(None, Some(key), cx);
    }

    pub(crate) fn remove_room_suggestion(&mut self, key: SuggestionKey, cx: &mut Context<Self>) {
        if self.social.playback_locked() {
            return;
        }
        let changed = match &mut self.social.room {
            Some(Room::Hosting { link, .. }) => link.remove_suggestion(key),
            Some(Room::Following { link: Some(link), .. }) => link.remove_suggestion(key),
            _ => false,
        };
        if changed {
            self.publish_social();
            cx.notify();
        }
    }

    fn edit_room_suggestion(&mut self, song: Option<SharedTrack>, remove: Option<SuggestionKey>, cx: &mut Context<Self>) {
        let Some(local) = self.social.key else { return };
        if !self.room_accepts_suggestions() || song.as_ref().is_some_and(|track| track.video.is_none()) {
            return;
        }
        let now = unix_time_ms();
        let queue = match &self.social.room {
            Some(Room::Hosting { link, .. }) => link.stage(String::new(), now).suggestion_queue,
            Some(Room::Following { link: Some(link), .. }) => link.displayed_suggestions(),
            _ => None,
        };
        let error = song.as_ref().and_then(|song| {
            let video = song.video.as_deref()?;
            if queue.as_ref().is_some_and(|queue| queue.items.iter().any(|entry| entry.track().video.as_deref() == Some(video))) {
                Some("That song is already in Suggestions.")
            } else if queue.as_ref().is_some_and(|queue| queue.items.len() >= MAX_SUGGESTIONS) {
                Some("Suggestions is full. There are 20 songs in the room.")
            } else {
                None
            }
        });
        self.social.hint = error;
        if error.is_none() {
            match &mut self.social.room {
                Some(Room::Hosting { link, .. }) => link.edit_suggestion(song, remove, now),
                Some(Room::Following { link: Some(link), .. }) => link.edit_suggestion(local, song, remove, now),
                _ => return,
            }
            self.publish_social();
        }
        self.open_listening_room();
        cx.notify();
    }

    pub(crate) fn reorder_room_suggestions(&mut self, from: SuggestionKey, to: SuggestionKey) {
        if self.social.playback_locked() {
            return;
        }
        let changed = match &mut self.social.room {
            Some(Room::Hosting { link, .. }) => link.reorder_suggestions(from, to, unix_time_ms()),
            Some(Room::Following { link: Some(link), .. }) => link.reorder_suggestions(from, to),
            _ => false,
        };
        if changed {
            self.publish_social();
        }
    }

    pub(crate) fn pass_session_baton(&mut self, peer: PublicKey, cx: &mut Context<Self>) {
        let now = unix_time_ms();
        let Some(local) = self.social.key else { return };
        match &mut self.social.room {
            Some(Room::Hosting { link, .. }) if link.turn.dj == local => {
                if !link.pass(peer, now) {
                    return;
                }
                self.room_turn_changed();
                self.sync_room_playback();
            }
            Some(Room::Following {
                link: Some(link),
                reconnecting: false,
                ..
            }) if link.pass_to.is_none()
                && peer != local
                && link.stage.as_ref().is_some_and(|stage| {
                    stage.turn.dj == local
                        && stage
                            .members
                            .iter()
                            .any(|member| member.key == peer && member.can_dj)
                }) =>
            {
                link.pass_to = Some(peer);
            }
            _ => return,
        }
        self.social.hint = None;
        self.publish_social();
        cx.notify();
    }

    pub(crate) fn take_playback_control(&mut self) -> bool {
        if self.social.playback_locked() {
            return false;
        }
        if self.social.is_following() && self.leave_following(false) {
            self.sync_preload();
        }
        true
    }

    pub(crate) fn start_dj_song(&mut self, track: &Track) {
        if self.social.waiting_for_song() {
            self.social.turn_start = TurnStart::Starting(track.id.clone());
        }
    }

    pub(crate) fn update_dj_song(&mut self) {
        if self.state.playing
            && let TurnStart::Starting(id) = &self.social.turn_start
            && self.is_current_track(id)
        {
            self.social.turn_start = TurnStart::Live;
            self.sync_preload();
        }
    }

    fn received_approval(&mut self, peer: PublicKey, action: Approval) {
        if !self.library.data.social.can_receive_approval(peer, &action) {
            return;
        }
        match self
            .edit(move |library| {
                Ok(Arc::make_mut(&mut library.social).receive_approval(peer, action))
            })
            .flatten()
        {
            Some(ApprovalChange::Withdrawn) => self.drop_friend_session(peer),
            Some(ApprovalChange::Request(name)) => self.add_notification(format!(
                "{name} sent a friend request. Open Profile → Friends to review it."
            )),
            _ => (),
        }
    }

    pub(crate) fn receive_social(&mut self, generation: u64, event: NetworkEvent) {
        if generation != self.social.generation || !self.library.data.social.enabled {
            return;
        }
        match event {
            NetworkEvent::Connected(connected) => self.social.connected = connected,
            NetworkEvent::Incoming(peer, Packet { at, body }) => match body {
                Body::Session(message) => self.receive_session(peer, at, message),
                Body::Contact(action) => self.received_approval(peer, action),
                Body::Profile(profile) => {
                    if self
                        .library
                        .data
                        .social
                        .contacts
                        .get(&peer)
                        .is_some_and(|c| {
                            c.approved() && c.profile.as_ref().is_none_or(|(old, _)| *old < at)
                        })
                    {
                        self.edit(move |library| {
                            if let Some(contact) =
                                Arc::make_mut(&mut library.social).contacts.get_mut(&peer)
                                && contact.approved()
                            {
                                contact.profile = Some((at, profile));
                            }
                            Ok(())
                        });
                    }
                }
                Body::Live(live) => {
                    if !self
                        .library
                        .data
                        .social
                        .contacts
                        .get(&peer)
                        .is_some_and(Contact::mutual)
                        || self.social.presence.get(&peer).is_some_and(|p| p.at >= at)
                    {
                        return;
                    }
                    self.answer_profile_request(peer, live.profile_request);
                    if let Some(&id) = self.social.declined.get(&peer)
                        && live.room != RoomSignal::Host(id)
                        && self.social.presence.get(&peer).is_some_and(|p| p.live.room == RoomSignal::Host(id))
                    {
                        self.social.declined.remove(&peer);
                    }
                    if let Some(Room::Hosting { link, .. }) = &mut self.social.room
                        && unix_time_ms().saturating_sub(at) < ROOM_TTL
                        && live.room == RoomSignal::Declined(link.magnet.id)
                    {
                        link.revoke_invite(peer);
                    }
                    let first_frame = self.social.presence.get(&peer).is_none_or(|p| !p.online());
                    self.social.presence.insert(
                        peer,
                        Presence {
                            at,
                            live,
                            received: Instant::now(),
                        },
                    );
                    if first_frame {
                        self.social.live.remove(&peer);
                    }
                    if matches!(self.social.room, Some(Room::Following { host, link: None, .. }) if host == peer)
                    {
                        self.sync_room_playback();
                    }
                }
            },
        }
        self.publish_social();
    }

    fn answer_profile_request(&mut self, peer: PublicKey, request: u64) {
        if request == 0
            || self
                .social
                .presence
                .get(&peer)
                .is_some_and(|previous| previous.live.profile_request == request)
        {
            return;
        }
        let Some(profile) = &self.social.profile else {
            return;
        };
        let now = unix_time_ms();
        if self
            .social
            .profile_resends
            .get(&peer)
            .is_some_and(|previous| now.saturating_sub(previous.at) < 30_000)
        {
            return;
        }
        let at = now.max(profile.at + 1);
        self.social.profile_resends.insert(
            peer,
            Arc::new(Packet {
                at,
                body: profile.body.clone(),
            }),
        );
    }

    fn sync_room_playback(&mut self) {
        if !self.social.is_following() {
            return;
        }
        let (presence, failed_track) = match &mut self.social.room {
            Some(Room::Hosting {
                link, failed_track, ..
            }) => (link.playback.as_ref(), failed_track),
            Some(Room::Following {
                link: Some(link),
                failed_track,
                ..
            }) => (link.playback.as_ref(), failed_track),
            Some(Room::Following {
                host,
                id,
                failed_track,
                reconnecting,
                ..
            }) => {
                let Some(presence) = self.social.presence.get(host) else {
                    return;
                };
                if presence.live.room != RoomSignal::Host(*id) {
                    self.end_social_room();
                    self.social.hint = Some("The Listen Together session ended.");
                    return;
                }
                *reconnecting = false;
                (Some(presence), failed_track)
            }
            None => return,
        };
        let Some(presence) = presence else {
            let _ = self.player.send(Message::SetPlaying(false));
            return;
        };
        if !presence.room_fresh() {
            return;
        }
        let live = &presence.live;
        let Some(mut track) = live.track.as_ref().and_then(SharedTrack::playable) else {
            *failed_track = None;
            let _ = self.player.send(Message::SetPlaying(false));
            return;
        };
        if failed_track.as_ref() == Some(&track.id) {
            return;
        }
        *failed_track = None;
        let age = unix_time_ms().saturating_sub(presence.at).min(4_000);
        let target = live.position(age) as f64 / 1000.;
        let duration = live.duration_ms;
        let playing = live.playing && (duration == 0 || target + 0.15 < duration as f64 / 1000.);
        if !self.is_current_track(&track.id) {
            track = self.playback_track(track);
            track.duration = track.duration.max(duration.div_ceil(1000) as u32);
            self.record_track_switch(&track, Some(false), true);
            let _ = self.player.send(Message::Follow(track, target, playing));
        } else {
            let tolerance = if playing { 1.1 } else { 0.35 };
            if self.state.duration > 0. && (self.elapsed() - target).abs() > tolerance {
                let _ = self
                    .player
                    .send(Message::SeekTo(target.min(self.state.duration)));
            }
            let _ = self.player.send(Message::SetPlaying(playing));
        }
    }

    fn social_tick(&mut self, cx: &mut Context<Self>) {
        if self.social.service.is_none() {
            return;
        }
        if !self.library.data.social.enabled {
            self.stop_social();
            cx.notify();
            return;
        }
        if self
            .social
            .service
            .as_ref()
            .is_some_and(relay::Service::stopped)
        {
            self.social.service.take();
            self.social.connected = false;
            self.start_social(cx);
            cx.notify();
            return;
        }
        let previous_prompt = self.social.prompt;
        let room_state = (self.social.room.is_some(), self.social.playback_locked());
        self.sync_room_timeout();
        let has_friends = self
            .library
            .data
            .social
            .contacts
            .values()
            .any(Contact::mutual);
        let newly_paired = has_friends && !self.social.had_friends;
        self.social.had_friends = has_friends;
        let name = listener_name(&self.library.data.listener.username);
        let changed_name = self.social.profile.as_ref().is_some_and(
            |packet| matches!(&packet.body, Body::Profile(profile) if profile.name != name),
        );
        if has_friends
            && self.social.profile_work.is_none()
            && (newly_paired
                || changed_name
                || self
                    .social
                    .profile_built
                    .is_none_or(|t| t.elapsed() >= PROFILE_REFRESH))
        {
            let library = self.library.data.clone();
            let generation = self.social.generation;
            self.social.profile_work = Some(cx.spawn(async move |desk, cx| {
                let profile = cx
                    .background_executor()
                    .spawn(async move { crate::view::shared_listener_profile(&library).fit() })
                    .await;
                let _ = desk.update(cx, |desk, _| {
                    if desk.social.generation != generation {
                        return;
                    }
                    desk.social.profile_work.take();
                    desk.social.profile_built = Some(Instant::now());
                    let now = unix_time_ms();
                    if desk.social.profile.as_ref().is_none_or(|previous| {
                        now.saturating_sub(previous.at) >= PROFILE_RENEW
                            || !matches!(&previous.body, Body::Profile(old) if **old == profile)
                    }) {
                        desk.social.profile = Some(Arc::new(Packet {
                            at: now,
                            body: Body::Profile(Arc::new(profile)),
                        }));
                        desk.publish_social();
                    }
                });
            }));
        }
        self.publish_social();
        if self.social.prompt != previous_prompt
            || matches!(self.page, crate::Page::Friend(_))
            || (self.page == crate::Page::Profile && self.listener_view.friends_selected())
            || room_state != (self.social.room.is_some(), self.social.playback_locked())
        {
            cx.notify();
        }
        self.social.tick = Some(cx.spawn(async move |desk, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = desk.update(cx, |desk, cx| desk.social_tick(cx));
        }));
    }

    fn sync_room_timeout(&mut self) {
        let Some(Room::Following {
            host,
            link,
            reconnecting,
            ..
        }) = &mut self.social.room
        else {
            return;
        };
        let phase = match link {
            Some(link) => link.phase(Instant::now()),
            None => self
                .social
                .presence
                .get(host)
                .map_or(session::Phase::Disconnected, |p| {
                    session::Phase::since_frame(p.received.elapsed())
                }),
        };
        let problem = match phase {
            session::Phase::JoinTimedOut => {
                Some("The host didn’t respond. Check that the session is still open.")
            }
            session::Phase::Disconnected => {
                Some("Lost the connection to the Listen Together host.")
            }
            session::Phase::Reconnecting if !*reconnecting => {
                *reconnecting = true;
                let _ = self.player.send(Message::SetPlaying(false));
                self.sync_preload();
                None
            }
            _ => None,
        };
        if let Some(problem) = problem {
            self.end_social_room();
            self.social.hint = Some(problem);
        }
    }

    pub(crate) fn publish_social(&mut self) {
        self.social.refresh_invitation(&self.library.data.social);
        if !self.library.data.social.enabled {
            return;
        }
        if self.social.service.is_none() {
            return;
        }
        let now = unix_time_ms();
        if let Some(Room::Hosting { link, .. }) = &mut self.social.room {
            let turn = link.turn;
            link.recover_dj(now);
            if link.turn != turn {
                self.room_turn_changed();
            }
        }
        let mut outbox: relay::Outbox = Vec::new();
        let current = self.state.track.as_ref().map(SharedTrack::new);
        let duration_ms = ((self.state.duration.max(0.) * 1000.) as u64).min(MAX_DURATION_MS);
        let position_ms = ((self.elapsed().max(0.) * 1000.) as u64).min(duration_ms);
        let playback = Live {
            playing: self.state.playing && current.is_some(),
            track: current,
            position_ms,
            duration_ms,
            ..Default::default()
        };
        let dj_playback = if self.social.waiting_for_song() {
            Live::default()
        } else {
            playback.clone()
        };
        let hosted_playback = match &self.social.room {
            Some(Room::Hosting { link, .. }) if link.turn.dj != link.magnet.host => link
                .playback
                .as_ref()
                .filter(|frame| frame.room_fresh())
                .map_or_else(Live::default, |frame| Live {
                    position_ms: frame.live.position(now.saturating_sub(frame.at).min(4_000)),
                    ..frame.live.clone()
                }),
            _ => dj_playback.clone(),
        };
        self.publish_session(now, &dj_playback, &hosted_playback, &mut outbox);
        let prefs = &self.library.data.social;
        let profile = &self.social.profile;
        let contact_epoch = now / CONTACT_REFRESH * CONTACT_REFRESH;
        let last = self.library.data.recent.first().map(SharedTrack::new);
        for (&peer, contact) in &prefs.contacts {
            if let Some(action) = &contact.local
                && (action.approved || now.saturating_sub(action.at) < 31 * 86_400_000)
            {
                outbox.push((
                    peer,
                    Arc::new(Packet {
                        at: contact_epoch.max(action.at),
                        body: Body::Contact(action.clone()),
                    }),
                ));
            }
            if !contact.mutual() {
                self.social.live.remove(&peer);
                continue;
            }
            let room = self.social.signal(peer);
            let (invite_ticket, current) = match &self.social.room {
                Some(Room::Hosting { link, .. }) if matches!(room, RoomSignal::Host(_)) => {
                    (link.invite_ticket(peer), &hosted_playback)
                }
                _ => (None, &playback),
            };
            let live = Live {
                last: last.clone(),
                room,
                profile_request: contact.profile_request(now),
                invite_ticket,
                ..current.clone()
            };
            let interval = if matches!(room, RoomSignal::Guest(_) | RoomSignal::Host(_)) {
                8_000
            } else {
                35_000
            };
            let entry = self.social.live.entry(peer).or_insert_with(|| {
                Arc::new(Packet {
                    at: 0,
                    body: Body::Live(Live::default()),
                })
            });
            let previous = entry.at;
            if now.saturating_sub(previous) >= interval
                || matches!(&entry.body, Body::Live(old) if live.changed(old, now.saturating_sub(previous), matches!(room, RoomSignal::Host(_))))
            {
                *entry = Arc::new(Packet {
                    at: now.max(previous + 1),
                    body: Body::Live(live),
                });
            }
            outbox.push((peer, entry.clone()));
            if let Some(profile) = profile {
                let profile = self
                    .social
                    .profile_resends
                    .get(&peer)
                    .filter(|sent| sent.at > profile.at)
                    .unwrap_or(profile);
                outbox.push((peer, profile.clone()));
            }
        }
        if let Some(service) = &self.social.service {
            service.outbox.send_replace(outbox);
        }
    }

    fn publish_session(
        &mut self,
        now: u64,
        dj_playback: &Live,
        hosted_playback: &Live,
        outbox: &mut relay::Outbox,
    ) {
        let name = listener_name(&self.library.data.listener.username);
        let mut active = Vec::new();
        match &mut self.social.room {
            Some(Room::Hosting { link, .. }) => {
                link.clear_playing_suggestion(hosted_playback);
                let stage = link.stage(name.clone(), now);
                active.extend(link.guest_magnets(now).map(|(peer, magnet)| {
                    let frame = magnet.host_message(
                        name.clone(),
                        Some(hosted_playback.clone()),
                        Some(stage.clone()),
                    );
                    (peer, frame)
                }));
            }
            Some(Room::Following {
                host,
                link: Some(link),
                ..
            }) => {
                let turn = link
                    .stage
                    .as_ref()
                    .map(|stage| stage.turn)
                    .filter(|turn| Some(turn.dj) == self.social.key);
                let frame = if let Some(turn) = turn {
                    link.dj_message(name, turn, dj_playback.clone())
                } else {
                    link.guest_message(true, name)
                };
                active.push((*host, frame));
            }
            _ => (),
        }
        let frames = &mut self.social.session_frames;
        frames.retain(|peer, _| active.iter().any(|(key, _)| key == peer));
        for (peer, message) in active {
            let entry = frames.entry(peer).or_insert_with(|| {
                Arc::new(Packet {
                    at: 0,
                    body: Body::Session(message.clone()),
                })
            });
            let age = now.saturating_sub(entry.at);
            if age >= session::HEARTBEAT_MS
                || matches!(&entry.body, Body::Session(old) if message.changed(old, age))
            {
                let at = now.max(entry.at + 1);
                *entry = Arc::new(Packet {
                    at,
                    body: Body::Session(message),
                });
            }
            outbox.push((peer, entry.clone()));
        }
        self.social.session_departures.retain(|peer, packet| {
            now.saturating_sub(packet.at) < ROOM_TTL && !frames.contains_key(peer)
        });
        outbox.extend(
            self.social
                .session_departures
                .iter()
                .map(|(&peer, packet)| (peer, packet.clone())),
        );
    }
}

#[cfg(feature = "profiling")]
impl Desk {
    pub(crate) fn benchmark_friends(&mut self, command: &str, cx: &mut Context<Self>) {
        let (command, value) = command.split_once(' ').unwrap_or((command, ""));
        match command {
            "enable" => self.set_social_enabled(true, cx),
            "disable" => self.set_social_enabled(false, cx),
            "code" => println!(
                "{}",
                serde_json::json!({"event": "friend-code", "code": self.social.code()})
            ),
            "approve" | "remove" => {
                if let Some(peer) = friend_code(value) {
                    self.set_friend_approval(peer, command == "approve", cx);
                }
            }
            "host" => {
                println!(
                    "{}",
                    serde_json::json!({"event": "session-link", "link": self.room_magnet().map(Magnet::uri)})
                );
                self.publish_social();
                self.open_listening_room();
            }
            "preview" => {
                if let Some(magnet) = Magnet::parse(value) {
                    self.preview_magnet(magnet);
                }
            }
            "join" => self.join_pending_magnet(),
            "invite" | "join-friend" => {
                if let Some(peer) = friend_code(value) {
                    if command == "invite" {
                        self.invite_to_room(peer);
                    } else {
                        self.join_social_room(peer);
                    }
                }
            }
            "end" => self.end_social_room(),
            "seek" => {
                if let Ok(position) = value.parse::<f64>() {
                    self.seek_to(position);
                }
            }
            "status" => {
                let contacts = &self.library.data.social.contacts;
                let room = match &self.social.room {
                    Some(Room::Hosting { .. }) => "host",
                    Some(Room::Following { link, .. })
                        if link.as_ref().is_none_or(|link| link.playback.is_some()) =>
                    {
                        "guest"
                    }
                    Some(Room::Following { .. }) => "joining",
                    None => "none",
                };
                println!(
                    "{}",
                    serde_json::json!({
                        "event": "friends",
                        "enabled": self.library.data.social.enabled,
                        "view": self.page == crate::Page::Profile && self.listener_view.friends_selected(),
                        "connected": self.social.connected,
                        "contacts": contacts.values().filter(|contact| contact.visible()).count(),
                        "requests": contacts.values().filter(|contact| contact.requested() && !contact.approved()).count(),
                        "friends": contacts.values().filter(|contact| contact.mutual()).count(),
                        "profile": contacts.values().find(|contact| contact.mutual()).and_then(|contact| {
                            let (_, profile) = contact.profile.as_ref()?;
                            Some(serde_json::json!({
                                "name": profile.name, "last": profile.last,
                                "history": profile.history.len(), "top_tracks": profile.periods[2].tracks.len(),
                                "top_artists": profile.periods[2].artists.len(),
                            }))
                        }),
                        "online_friends": self.social.presence.values().filter(|presence| presence.online()).count(),
                        "has_magnet": self.social.pending_magnet.is_some(),
                        "room": room,
                        "playing": self.state.playing,
                        "track": self.state.track.as_ref().map(|track| &track.id),
                        "position": self.elapsed(),
                        "hint": self.social.hint,
                    })
                );
            }
            _ => (),
        }
    }
}

fn friend_code(text: &str) -> Option<PublicKey> {
    let code = text.trim().strip_prefix(CODE_PREFIX)?;
    let key = (code.len() == 63)
        .then(|| PublicKey::from_bech32(code).ok())
        .flatten()?;
    key.xonly().ok().map(|_| key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval(at: u64, approved: bool) -> Approval {
        Approval {
            at,
            approved,
            name: "Synthetic listener".into(),
        }
    }

    #[test]
    fn a_full_profile_with_json_escaped_labels_fits_a_relay_packet() {
        let name = "\"\\".repeat(200);
        let track = SharedTrack::new(
            &TrackData {
                id: "LfgNorryffc".into(),
                title: name.clone(),
                artist: name.clone(),
                duration: 86_400,
                ..Default::default()
            }
            .into(),
        );
        let profile = Profile {
            name: listener_name(&name),
            avatar: "A".repeat(2400),
            banner: "A".repeat(5600),
            periods: std::array::from_fn(|_| Ranking {
                echoes: usize::MAX,
                unique_tracks: usize::MAX,
                unique_artists: usize::MAX,
                seconds: u64::MAX,
                tracks: vec![(track.clone(), usize::MAX); 6],
                artists: vec![(label(&name, 96), usize::MAX); 6],
                genres: vec![(label(&name, 70), usize::MAX); 6],
                activity: [usize::MAX; 12],
            }),
            last: Some(track.clone()),
            history: vec![(track, u64::MAX); 12],
            playlists: vec![(label(&name, 96), usize::MAX); 12],
            ..Default::default()
        }
        .fit();
        let packet = Packet {
            at: unix_time_ms(),
            body: Body::Profile(Arc::new(profile)),
        };
        assert!(packet.valid());
        assert!(serde_json::to_vec(&packet).unwrap().len() <= relay::MAX_PAYLOAD);
    }

    #[test]
    fn mutual_consent_and_cached_profile_survive_restart_until_removed() {
        let peer = Keys::generate().public_key();
        let mut prefs = Preferences::default();
        assert!(prefs.is_empty());
        assert!(matches!(
            prefs.receive_approval(peer, approval(1, true)),
            Some(ApprovalChange::Request(_))
        ));
        assert!(!prefs.contacts[&peer].mutual());
        let contact = prefs.contacts.get_mut(&peer).unwrap();
        contact.local = Some(approval(2, true));
        assert!(contact.mutual());
        assert_ne!(contact.profile_request(3), 0);
        contact.profile = Some((
            3,
            Arc::new(Profile {
                name: "Offline profile".into(),
                ..Default::default()
            }),
        ));
        assert_eq!(contact.profile_request(4), 0);
        let mut prefs: Preferences =
            serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert!(prefs.contacts[&peer].mutual());
        assert_eq!(prefs.contacts[&peer].name(), "Offline profile");
        assert_ne!(prefs.contacts[&peer].profile_request(3 + PROFILE_RENEW), 0);
        assert!(matches!(
            prefs.receive_approval(peer, approval(5, false)),
            Some(ApprovalChange::Withdrawn)
        ));
        assert!(!prefs.contacts[&peer].visible());
        assert!(prefs.contacts[&peer].profile.is_none());
        assert!(prefs.receive_approval(peer, approval(4, true)).is_none());
    }

    #[test]
    fn approval_backfill_cannot_reopen_cancelled_requests() {
        let peer = Keys::generate().public_key();
        let mut prefs = Preferences::default();
        assert!(matches!(
            prefs.receive_approval(peer, approval(3, false)),
            Some(ApprovalChange::Withdrawn)
        ));
        assert!(prefs.receive_approval(peer, approval(2, true)).is_none());
        assert!(!prefs.contacts[&peer].visible());
        assert!(matches!(
            prefs.receive_approval(peer, approval(4, true)),
            Some(ApprovalChange::Request(_))
        ));
        assert!(!prefs.contacts[&peer].mutual());
    }

    #[test]
    fn valid_friend_codes_round_trip_and_local_identity_is_protected() {
        let keys = Keys::generate();
        let code = format!(
            "  {CODE_PREFIX}{}  ",
            keys.public_key().to_bech32().unwrap()
        );
        assert_eq!(friend_code(&code), Some(keys.public_key()));
        assert!(friend_code("sona:invalid").is_none());
        assert!(friend_code("magnet:?xt=invalid").is_none());
        let encrypted = protect(keys.secret_key().as_secret_bytes(), true).unwrap();
        assert_ne!(encrypted, keys.secret_key().as_secret_bytes());
        let mut raw = protect(&encrypted, false).unwrap();
        let reloaded = Keys::new(SecretKey::from_slice(&raw).unwrap());
        raw.fill(0);
        assert_eq!(keys.public_key(), reloaded.public_key());
    }
}

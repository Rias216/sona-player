mod relay;
mod session;
mod share;
pub(crate) use session::time_ms as room_time_ms;
pub(crate) use session::{MAX_SUGGESTIONS, Magnet, Member, Stage, SuggestionKey};
pub(crate) use share::{
    NOTE_LIMIT, ReceivedShare, SongHighlight, SongNote, prepare_share_attachment,
    read_share_attachment,
};

use crate::{
    core::app::{Desk, Dialog, Drag, NotificationKind, Page},
    library::{
        ListenerProfile,
        catalog::{Track, TrackData},
        unix_time_ms,
    },
    playback::player::{Message, RoomPlayback},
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
const RELAY_WARNING_AFTER: Duration = Duration::from_secs(10);
const DJ_RECOVERED: &str =
    "The guest DJ left or stopped confirming updates. DJ control returned to you.";
pub(crate) const MAX_DURATION_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub enabled: bool,
    identity: Vec<u8>,
    pub contacts: BTreeMap<PublicKey, Contact>,
    #[serde(skip_serializing_if = "share::SongShares::is_empty")]
    pub shares: share::SongShares,
}

impl Preferences {
    pub(crate) fn is_empty(&self) -> bool {
        !self.enabled
            && self.identity.is_empty()
            && self.contacts.is_empty()
            && self.shares.is_empty()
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
        let contact = self.contacts.get(&peer);
        if contact
            .and_then(|contact| contact.remote.as_ref())
            .is_some_and(|old| old.at >= action.at)
        {
            return false;
        }
        !action.approved
            || contact.is_some_and(Contact::visible)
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
        if matches!(change, ApprovalChange::Withdrawn) {
            self.shares.drop_outgoing(peer);
        }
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
    #[serde(skip_serializing_if = "session::is_false")]
    scoped_profile: bool,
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

    fn profile_consent(&self) -> Option<ProfileConsent> {
        let local = self.local.as_ref().filter(|approval| approval.approved)?;
        let remote = self
            .remote
            .as_ref()
            .filter(|approval| approval.approved && !self.dismissed)?;
        Some(ProfileConsent {
            sender: local.at,
            recipient: remote.at,
        })
    }

    fn accepts_profile(&self, at: u64, update: &ProfileUpdate) -> bool {
        let Some(consent) = self.profile_consent() else {
            return false;
        };
        at >= consent.recipient
            && update.consent.map_or(!self.scoped_profile, |pair| {
                pair.sender == consent.recipient && pair.recipient == consent.sender
            })
            && self.profile.as_ref().is_none_or(|(newest, _)| at > *newest)
    }

    fn receive_profile(&mut self, at: u64, update: ProfileUpdate) {
        if self.accepts_profile(at, &update) {
            self.scoped_profile |= update.consent.is_some();
            self.profile = Some((at, update.profile));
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

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct ProfileConsent {
    sender: u64,
    recipient: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct ProfileUpdate {
    #[serde(flatten)]
    profile: Arc<Profile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consent: Option<ProfileConsent>,
}

impl Profile {
    fn fit(mut self) -> Self {
        let fits = |profile: &Self| {
            serde_json::to_vec(profile).is_ok_and(|bytes| bytes.len() < relay::MAX_PAYLOAD - 160)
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

fn profile_appearance_changed(
    previous: &Arc<ListenerProfile>,
    current: &Arc<ListenerProfile>,
) -> bool {
    !Arc::ptr_eq(previous, current)
        && (previous.username != current.username
            || !Arc::ptr_eq(&previous.avatar.bytes(), &current.avatar.bytes())
            || previous.active_banner() != current.active_banner()
            || previous.banner_position != current.banner_position
            || !Arc::ptr_eq(&previous.banner.bytes(), &current.banner.bytes())
            || !Arc::ptr_eq(
                &previous.banner_collage.bytes(),
                &current.banner_collage.bytes(),
            ))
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playback_valid_ms: Option<u64>,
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
            && self.playback_valid_ms.is_none_or(|ms| ms <= ROOM_TTL)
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
            || (sync_position && self.position_ms.abs_diff(old.position(age)) > 200)
    }
}

#[derive(Clone, Serialize, Deserialize)]
enum Body {
    Contact(Approval),
    Profile(ProfileUpdate),
    Live(Live),
    Session(session::Message),
    Share(share::SharePart),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Topic {
    Contact,
    Profile,
    Live,
    Session,
    Share,
}

impl Topic {
    fn tag(self) -> &'static str {
        match self {
            Self::Contact => "sona-friends-v1",
            Self::Profile => "sona-profile-v1",
            Self::Live | Self::Session => "sona-listening-v1",
            Self::Share => "sona-song-share-v1",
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
            Body::Share(_) => Topic::Share,
        }
    }

    fn valid(&self) -> bool {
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
            Body::Share(part) => age < share::SHARE_TTL && part.valid(),
            Body::Session(_) => unreachable!(),
        }
    }
}

pub(crate) enum NetworkEvent {
    Connected(bool),
    Incoming(PublicKey, Packet),
    ShareAccepted(PublicKey, u64),
}

pub(crate) struct Presence {
    pub at: u64,
    pub live: Live,
    received: Instant,
    age_at_receive: u64,
    timed: bool,
}

impl Presence {
    pub fn online(&self) -> bool {
        unix_time_ms().saturating_sub(self.at) < LIVE_TTL
            && self.received.elapsed() < Duration::from_millis(LIVE_TTL)
    }

    pub fn room_fresh(&self) -> bool {
        self.age() < ROOM_TTL
    }

    fn age(&self) -> u64 {
        self.age_at(Instant::now())
    }

    fn age_at(&self, now: Instant) -> u64 {
        self.age_at_receive
            .saturating_add(now.saturating_duration_since(self.received).as_millis() as u64)
    }

    fn position_at(&self, now: Instant) -> u64 {
        self.live.position(self.age_at(now))
    }

    fn relayed_at(&self, now: Instant) -> Live {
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

    fn playback_timeout(&self) -> Duration {
        if self.timed {
            session::PLAYBACK_TIMEOUT
        } else {
            session::LEGACY_PLAYBACK_TIMEOUT
        }
    }

    pub(crate) fn playback_fresh(&self) -> bool {
        Instant::now() < self.playback_deadline()
    }

    fn playback_deadline(&self) -> Instant {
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

struct ProfileFrame {
    packet: Arc<Packet>,
    resent_at: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Social {
    service: Option<relay::Service>,
    tick: Option<Task<()>>,
    generation: u64,
    pub key: Option<PublicKey>,
    pub connected: bool,
    room_relay_wait: RelayWait,
    pending_room_notice: Option<&'static str>,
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
    share_parts: share::ShareParts,
    closed_links: VecDeque<(Instant, Magnet)>,
    profile: Option<(u64, Arc<Profile>)>,
    profile_frames: HashMap<PublicKey, ProfileFrame>,
    profile_source: Option<Arc<ListenerProfile>>,
    profile_work: Option<Task<()>>,
    profile_built: Option<Instant>,
    had_friends: bool,
    turn_start: TurnStart,
    following_track: Option<String>,
    player_in_room: bool,
    resume_dj_on_reconnect: bool,
}

#[derive(Default)]
enum RelayWait {
    #[default]
    Idle,
    Waiting(Instant),
    Reported,
}

#[derive(Default)]
enum TurnStart {
    #[default]
    Live,
    Waiting,
    Starting(String),
}

#[derive(PartialEq, Eq)]
enum GuestExit {
    Leave,
    Timeout,
    PlayLocally,
}

impl Social {
    fn profile_for(
        &mut self,
        peer: PublicKey,
        contact: &Contact,
        now: u64,
        refresh: bool,
    ) -> Option<Arc<Packet>> {
        let (built_at, profile) = self.profile.as_ref()?;
        let consent = contact.profile_consent()?;
        let previous = self.profile_frames.get(&peer);
        let resent_at = previous.and_then(|frame| frame.resent_at);
        let refresh = refresh && resent_at.is_none_or(|at| now.saturating_sub(at) >= 30_000);
        if let Some(previous) = previous
            && let Body::Profile(update) = &previous.packet.body
            && update.consent == Some(consent)
            && Arc::ptr_eq(&update.profile, profile)
            && previous.packet.at >= *built_at
            && !refresh
        {
            return Some(previous.packet.clone());
        }
        let at = now
            .max(*built_at)
            .max(consent.sender)
            .max(previous.map_or(0, |frame| frame.packet.at + 1));
        let packet = Arc::new(Packet {
            at,
            body: Body::Profile(ProfileUpdate {
                profile: profile.clone(),
                consent: Some(consent),
            }),
        });
        self.profile_frames.insert(
            peer,
            ProfileFrame {
                packet: packet.clone(),
                resent_at: if refresh { Some(now) } else { resent_at },
            },
        );
        Some(packet)
    }

    pub fn is_following(&self) -> bool {
        match &self.room {
            Some(Room::Hosting { link, .. }) => link.turn.dj != link.magnet.host,
            Some(Room::Following {
                link, reconnecting, ..
            }) => {
                *reconnecting
                    || link
                        .as_ref()
                        .and_then(|link| link.stage.as_ref())
                        .is_none_or(|stage| Some(stage.turn.dj) != self.key)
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
                        |stage| Some(stage.turn.dj) != self.key || link.passing_dj(),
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
                    prefs
                        .contacts
                        .keys()
                        .find_map(|&peer| eligible(peer).map(|id| (peer, id)))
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
    fn report_room_event(&mut self, message: &'static str) {
        crate::core::compatibility::append_log(&format!(
            "{} [Listen Together] {message}",
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        ));
        self.add_notification_as(NotificationKind::ListenTogether, message.into());
        self.social.pending_room_notice = Some(message);
    }

    fn show_room_notice(&mut self, cx: &mut Context<Self>) {
        if let Some(message) = self.social.pending_room_notice.take() {
            self.show_action_notice(message, cx);
            cx.notify();
        }
    }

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
            Err(error) => {
                crate::core::compatibility::append_log(&format!(
                    "{} [Friends startup] {error:#}",
                    chrono::Utc::now()
                ));
                let message = if self.social.room.is_some() {
                    self.stop_social();
                    "The session ended because Friends couldn’t restart. Reopen Sona and try again."
                } else {
                    "Friends couldn’t start. Check the Sona log for details, then reopen the app."
                };
                self.social.error = Some(message);
                self.report_room_event(message);
                self.show_room_notice(cx);
            }
        }
    }

    fn stop_social(&mut self) {
        let _ = self.player.send(Message::SetRoomActive(false));
        if self.social.is_following() {
            let _ = self.player.send(Message::SetPlaying(false));
        }
        self.social = Social {
            generation: self.social.generation.wrapping_add(1),
            ..Default::default()
        };
        self.publish_social();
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
                prefs.shares.drop_outgoing(peer);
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
        self.social.share_parts.drop_peer(peer);
        self.social.presence.remove(&peer);
        self.social.live.remove(&peer);
        self.social.profile_frames.remove(&peer);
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
                if link.has_guest(peer, session::time_ms()) || self.social.presence.get(&peer)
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
            && !link.has_guest(peer, session::time_ms())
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
        self.social.hint = None;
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

    fn leave_following(&mut self, reason: GuestExit) -> bool {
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
        let pause = reason != GuestExit::PlayLocally
            && link.as_ref().is_none_or(|link| link.playback.is_some());
        if *friend_invite && reason != GuestExit::Timeout {
            self.social.declined.insert(host, *id);
        }
        if let Some(link) = link {
            let name = listener_name(&self.library.data.listener.username);
            self.session_departure(host, link.guest_message(false, name));
        }
        self.social.room = None;
        self.social.turn_start = TurnStart::Live;
        self.social.following_track = None;
        self.social.resume_dj_on_reconnect = false;
        if pause {
            let _ = self.player.send(Message::SetPlaying(false));
        }
        self.publish_social();
        true
    }

    pub(crate) fn end_social_room(&mut self) {
        let was_following = self.social.is_following();
        if self.leave_following(GuestExit::Leave) {
            self.sync_preload();
        } else {
            if let Some(Room::Hosting { link, .. }) = self.social.room.take() {
                let magnet = link.magnet;
                self.social
                    .closed_links
                    .push_front((Instant::now(), magnet));
                self.social.closed_links.truncate(4);
                let name = listener_name(&self.library.data.listener.username);
                for (peer, magnet) in link.guest_magnets(session::time_ms()) {
                    self.session_departure(peer, magnet.host_message(name.clone(), None, None));
                }
            }
            self.social.turn_start = TurnStart::Live;
            self.social.following_track = None;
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
        } else {
            self.show_action_notice(
                self.social
                    .error
                    .unwrap_or("Enable Friends before starting a session."),
                cx,
            );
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
            self.social.hint = self
                .social
                .error
                .or(Some("Enable Friends before joining this session."));
            return;
        };
        self.social.pending_magnet = None;
        if self_key == magnet.host {
            self.social.hint = Some("This link points to a room you host.");
            return;
        }
        if matches!(&self.social.room, Some(Room::Following { link: Some(link), .. })
            if link.magnet == magnet && link.playback.is_some())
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
        self.sync_room_playback();
        self.sync_preload();
        self.publish_social();
        self.open_listening_room();
    }

    fn session_departure(&mut self, peer: PublicKey, message: session::Message) {
        let at = session::time_ms().max(
            self.social
                .session_frames
                .get(&peer)
                .map_or(0, |p| p.at + 1),
        );
        self.social.session_departures.insert(
            peer,
            Arc::new(Packet {
                at,
                body: Body::Session(message.timed(Default::default())),
            }),
        );
    }

    fn receive_session(&mut self, peer: PublicKey, at: u64, message: session::Message) {
        let now = session::time_ms();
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
                let recovered = link.receive(peer, at, message, now);
                if link.turn != turn {
                    self.room_turn_changed();
                    self.sync_room_playback();
                    if recovered {
                        self.report_room_event(DJ_RECOVERED);
                    }
                } else if link.playback.as_ref().map(|frame| frame.at) != previous {
                    self.sync_room_playback();
                }
            }
            Some(Room::Following {
                link: Some(link), ..
            }) => {
                let initial = link.playback.is_none();
                let turn = link.stage.as_ref().map(|stage| stage.turn);
                let passing = link.passing_dj();
                match link.frame(peer, at, message, now) {
                    session::Frame::Playback => {
                        let next_turn = link.stage.as_ref().map(|stage| stage.turn);
                        let target_left = passing && !link.passing_dj() && next_turn == turn;
                        let reconnected = link.phase(Instant::now()) == session::Phase::Live
                            && if let Some(Room::Following { reconnecting, .. }) =
                                &mut self.social.room
                            {
                                std::mem::take(reconnecting)
                            } else {
                                false
                            };
                        if turn != next_turn {
                            self.room_turn_changed();
                            if !passing
                                && turn.is_some_and(|turn| Some(turn.dj) == self.social.key)
                                && next_turn.is_some_and(|turn| turn.dj == peer)
                            {
                                self.report_room_event("DJ control returned to the host.");
                            }
                        } else if initial || reconnected {
                            self.sync_preload();
                            if reconnected
                                && std::mem::take(&mut self.social.resume_dj_on_reconnect)
                                && !self.social.is_following()
                            {
                                let _ = self.player.send(Message::SetPlaying(true));
                            }
                        }
                        if target_left {
                            self.report_room_event("That listener is no longer available to DJ. Choose another listener.");
                        } else if reconnected {
                            self.report_room_event("Reconnected to the host.");
                        }
                        self.sync_room_playback();
                    }
                    session::Frame::Closed => {
                        self.end_social_room();
                        self.social.hint = Some("The host ended the Listen Together session.");
                        self.report_room_event("The host ended the Listen Together session.");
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
        if matches!(self.drag, Some(Drag::Seek)) {
            self.drag = None;
            self.drag_seek = None;
        }
        self.seek_preview = None;
        self.social.following_track = None;
        self.social.resume_dj_on_reconnect = false;
        let _ = self.player.send(Message::SyncRoom(None));
        if let Some(Room::Following { failed_track, .. } | Room::Hosting { failed_track, .. }) =
            &mut self.social.room
        {
            *failed_track = None;
        }
        self.social.turn_start = if self.social.is_following() {
            TurnStart::Live
        } else {
            TurnStart::Waiting
        };
        self.sync_preload();
    }

    pub(crate) fn room_accepts_suggestions(&self) -> bool {
        match &self.social.room {
            Some(Room::Hosting { .. }) => true,
            Some(Room::Following {
                link: Some(link),
                reconnecting: false,
                ..
            }) => link
                .stage
                .as_ref()
                .is_some_and(|stage| stage.accepts_suggestions),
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
            Some(Room::Following {
                link: Some(link), ..
            }) => link.remove_suggestion(key),
            _ => false,
        };
        if changed {
            self.publish_social();
            cx.notify();
        }
    }

    fn edit_room_suggestion(
        &mut self,
        song: Option<SharedTrack>,
        remove: Option<SuggestionKey>,
        cx: &mut Context<Self>,
    ) {
        let Some(local) = self.social.key else { return };
        if !self.room_accepts_suggestions()
            || song.as_ref().is_some_and(|track| track.video.is_none())
        {
            return;
        }
        let now = session::time_ms();
        let queue = match &self.social.room {
            Some(Room::Hosting { link, .. }) => link.stage(String::new(), now).suggestion_queue,
            Some(Room::Following {
                link: Some(link), ..
            }) => link.displayed_suggestions(),
            _ => None,
        };
        let error = song.as_ref().and_then(|song| {
            let video = song.video.as_deref()?;
            if queue.as_ref().is_some_and(|queue| {
                queue
                    .items
                    .iter()
                    .any(|entry| entry.track().video.as_deref() == Some(video))
            }) {
                Some("That song is already in Suggestions.")
            } else if queue
                .as_ref()
                .is_some_and(|queue| queue.items.len() >= MAX_SUGGESTIONS)
            {
                Some("Suggestions is full. There are 20 songs in the room.")
            } else {
                None
            }
        });
        self.social.hint = error;
        if error.is_none() {
            match &mut self.social.room {
                Some(Room::Hosting { link, .. }) => link.edit_suggestion(song, remove, now),
                Some(Room::Following {
                    link: Some(link), ..
                }) => link.edit_suggestion(local, song, remove, now),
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
            Some(Room::Hosting { link, .. }) => {
                link.reorder_suggestions(from, to, session::time_ms())
            }
            Some(Room::Following {
                link: Some(link), ..
            }) => link.reorder_suggestions(from, to),
            _ => false,
        };
        if changed {
            self.publish_social();
        }
    }

    pub(crate) fn pass_session_baton(&mut self, peer: PublicKey, cx: &mut Context<Self>) {
        let now = session::time_ms();
        let Some(local) = self.social.key else { return };
        match &mut self.social.room {
            Some(Room::Hosting { link, .. }) if link.turn.dj == local => {
                if !link.pass(peer, now) {
                    self.report_room_event(
                        "Couldn’t pass DJ control. Check the current listener list and try again.",
                    );
                    return;
                }
                self.room_turn_changed();
                self.sync_room_playback();
            }
            Some(Room::Following {
                link: Some(link),
                reconnecting: false,
                ..
            }) if !link.passing_dj()
                && peer != local
                && link.stage.as_ref().is_some_and(|stage| {
                    stage.turn.dj == local
                        && stage
                            .members
                            .iter()
                            .any(|member| member.key == peer && member.can_dj)
                }) =>
            {
                link.pending_pass = Some((peer, now));
            }
            _ => {
                self.report_room_event(
                    "DJ handoff unavailable. Check your connection and who has DJ control.",
                );
                return;
            }
        }
        self.social.hint = None;
        self.publish_social();
        cx.notify();
    }

    pub(crate) fn take_playback_control(&mut self) -> bool {
        if self.social.playback_locked() {
            return false;
        }
        if self.social.is_following() && self.leave_following(GuestExit::PlayLocally) {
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
            && let Some(Room::Following { failed_track, .. } | Room::Hosting { failed_track, .. }) =
                &mut self.social.room
        {
            *failed_track = None;
        }
        if self.state.playing
            && let TurnStart::Starting(id) = &self.social.turn_start
            && self.is_current_track(id)
        {
            self.social.turn_start = TurnStart::Live;
            self.sync_preload();
        }
    }

    fn received_approval(&mut self, peer: PublicKey, action: Approval, cx: &mut Context<Self>) {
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
            Some(ApprovalChange::Paired) => self.complete_song_shares(peer, cx),
            Some(ApprovalChange::Request(name)) => self.add_notification_as(
                NotificationKind::Friends,
                format!("{name} sent a friend request. Open Profile → Friends to review it."),
            ),
            _ => (),
        }
    }

    pub(crate) fn receive_social(
        &mut self,
        generation: u64,
        event: NetworkEvent,
        cx: &mut Context<Self>,
    ) {
        if generation != self.social.generation || !self.library.data.social.enabled {
            return;
        }
        match event {
            NetworkEvent::Connected(connected) => self.social.connected = connected,
            NetworkEvent::ShareAccepted(peer, id) => self.share_accepted(peer, id, cx),
            NetworkEvent::Incoming(peer, Packet { at, body }) => match body {
                Body::Share(part) => self.receive_song_part(peer, at, part, cx),
                Body::Session(message) => self.receive_session(peer, at, message),
                Body::Contact(action) => self.received_approval(peer, action, cx),
                Body::Profile(update) => {
                    if self
                        .library
                        .data
                        .social
                        .contacts
                        .get(&peer)
                        .is_some_and(|contact| contact.accepts_profile(at, &update))
                    {
                        self.edit(move |library| {
                            if let Some(contact) =
                                Arc::make_mut(&mut library.social).contacts.get_mut(&peer)
                            {
                                contact.receive_profile(at, update);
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
                        && self
                            .social
                            .presence
                            .get(&peer)
                            .is_some_and(|p| p.live.room == RoomSignal::Host(id))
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
                            age_at_receive: unix_time_ms().saturating_sub(at),
                            timed: false,
                        },
                    );
                    if first_frame {
                        self.social.live.remove(&peer);
                    }
                    if let Some(Room::Following { host, id, link, .. }) = &mut self.social.room
                        && *host == peer
                        && link.is_none()
                    {
                        let presence = &self.social.presence[&peer];
                        if presence.live.room == RoomSignal::Host(*id)
                            && presence.room_fresh()
                            && let Some(ticket) = presence.live.invite_ticket
                        {
                            *link = Some(session::GuestLink::new(Magnet {
                                host: peer,
                                id: *id,
                                ticket,
                            }));
                        }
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
        if let Some(contact) = self.library.data.social.contacts.get(&peer) {
            self.social.profile_for(peer, contact, unix_time_ms(), true);
        }
    }

    fn sync_room_playback(&mut self) {
        if !self.social.is_following() {
            return;
        }
        let presence = match &mut self.social.room {
            Some(Room::Hosting { link, .. }) => link.playback.as_ref(),
            Some(Room::Following {
                link: Some(link), ..
            }) => link.playback.as_ref(),
            Some(Room::Following { host, id, .. }) => {
                let Some(presence) = self.social.presence.get(host) else {
                    return;
                };
                if presence.live.room != RoomSignal::Host(*id) {
                    self.end_social_room();
                    self.social.hint = Some("The Listen Together session ended.");
                    self.report_room_event("The Listen Together session ended.");
                    return;
                }
                Some(presence)
            }
            None => return,
        };
        let sampled_at = Instant::now();
        let desired = presence
            .filter(|frame| frame.playback_fresh())
            .and_then(|frame| {
                let live = &frame.live;
                let track = live.track.as_ref()?.playable()?;
                Some(RoomPlayback {
                    track,
                    position: frame.position_at(sampled_at) as f64 / 1000.,
                    duration: live.duration_ms as f64 / 1000.,
                    playing: live.playing,
                    sampled_at,
                    valid_until: frame.playback_deadline(),
                })
            });
        if let Some(mut desired) = desired {
            if self.social.following_track.as_ref() != Some(&desired.track.id) {
                self.social.following_track = Some(desired.track.id.clone());
                if !self.is_current_track(&desired.track.id) {
                    self.record_track_switch(&desired.track, Some(false), true);
                }
            }
            desired.track = self.playback_track(desired.track);
            let _ = self.player.send(Message::SyncRoom(Some(desired)));
        } else {
            let _ = self.player.send(Message::SyncRoom(None));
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
            if self.social.room.is_some() {
                self.report_room_event(
                    "The relay service stopped. Sona is restarting the connection.",
                );
            }
            self.start_social(cx);
            cx.notify();
            return;
        }
        let previous_prompt = self.social.prompt;
        let room_state = (self.social.room.is_some(), self.social.playback_locked());
        self.sync_room_timeout();
        if self.social.is_following() {
            self.sync_room_playback();
        } else if self.social.room.is_some() && self.state.playing {
            let _ = self.player.send(Message::SampleRoom);
        }
        let has_friends = self
            .library
            .data
            .social
            .contacts
            .values()
            .any(Contact::mutual);
        let newly_paired = has_friends && !self.social.had_friends;
        self.social.had_friends = has_friends;
        let listener = &self.library.data.listener;
        let appearance_changed = self
            .social
            .profile_source
            .as_ref()
            .is_some_and(|previous| profile_appearance_changed(previous, listener));
        if has_friends
            && self.social.profile_work.is_none()
            && (newly_paired
                || appearance_changed
                || self
                    .social
                    .profile_built
                    .is_none_or(|t| t.elapsed() >= PROFILE_REFRESH))
        {
            let library = self.library.data.clone();
            let source = library.listener.clone();
            self.social.profile_source = Some(source.clone());
            if appearance_changed {
                self.social.profile = None;
            }
            let generation = self.social.generation;
            self.social.profile_work = Some(cx.spawn(async move |desk, cx| {
                let profile = cx
                    .background_executor()
                    .spawn(async move { crate::ui::shared_listener_profile(&library).fit() })
                    .await;
                let _ = desk.update(cx, |desk, _| {
                    if desk.social.generation != generation {
                        return;
                    }
                    desk.social.profile_work.take();
                    if profile_appearance_changed(&source, &desk.library.data.listener) {
                        return;
                    }
                    desk.social.profile_built = Some(Instant::now());
                    let now = unix_time_ms();
                    if desk.social.profile.as_ref().is_none_or(|(at, previous)| {
                        now.saturating_sub(*at) >= PROFILE_RENEW || **previous != profile
                    }) {
                        desk.social.profile = Some((now, Arc::new(profile)));
                        desk.publish_social();
                    }
                });
            }));
        }
        self.publish_social();
        self.show_room_notice(cx);
        if self.social.prompt != previous_prompt
            || matches!(self.page, Page::Friend(_))
            || (self.page == Page::Profile && self.listener_view.friends_selected())
            || room_state != (self.social.room.is_some(), self.social.playback_locked())
        {
            cx.notify();
        }
        let interval = if self.social.room.is_some() {
            200
        } else {
            1_000
        };
        self.social.tick = Some(cx.spawn(async move |desk, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(interval))
                .await;
            let _ = desk.update(cx, |desk, cx| desk.social_tick(cx));
        }));
    }

    fn sync_room_timeout(&mut self) {
        if self.social.room.is_some() {
            match (&self.social.room_relay_wait, self.social.connected) {
                (RelayWait::Idle, false) => {
                    self.social.room_relay_wait = RelayWait::Waiting(Instant::now());
                }
                (RelayWait::Waiting(since), false) if since.elapsed() >= RELAY_WARNING_AFTER => {
                    self.social.room_relay_wait = RelayWait::Reported;
                    self.report_room_event("No relay connection for 10 seconds. Sona is retrying. Check your internet connection.");
                }
                (RelayWait::Reported, true) => {
                    self.social.room_relay_wait = RelayWait::Idle;
                    self.report_room_event("Relay connection restored.");
                }
                (_, true) => self.social.room_relay_wait = RelayWait::Idle,
                _ => {}
            }
        }
        let resume_dj = !self.social.is_following()
            && self.state.can_pause()
            && !self.social.waiting_for_song();
        let Some(Room::Following {
            host,
            link,
            reconnecting,
            ..
        }) = &mut self.social.room
        else {
            return;
        };
        let pass_expired = link
            .as_mut()
            .is_some_and(|link| link.expire_pass(session::time_ms()));
        let phase = match link {
            Some(link) => link.phase(Instant::now()),
            None => self
                .social
                .presence
                .get(host)
                .map_or(session::Phase::Disconnected, |p| {
                    session::Phase::since_frame(
                        p.received.elapsed(),
                        p.playback_timeout()
                            .saturating_sub(Duration::from_millis(p.age_at_receive)),
                    )
                }),
        };
        let problem = match phase {
            session::Phase::JoinTimedOut => Some(if self.social.connected {
                "Join timed out after 30 seconds. Ask the host to confirm the room is open and resend the invite."
            } else {
                "Join timed out after 30 seconds. No relay is connected. Check your internet connection and retry the invite."
            }),
            session::Phase::Disconnected => Some(
                if link.is_some() || self.social.presence.contains_key(host) {
                    "No host updates for 90 seconds. The session disconnected. Rejoin using the current invite."
                } else {
                    "Lost the connection to the host. Rejoin using the current invite."
                },
            ),
            session::Phase::Reconnecting if !*reconnecting => {
                self.social.resume_dj_on_reconnect = resume_dj;
                *reconnecting = true;
                let _ = self.player.send(Message::SyncRoom(None));
                self.sync_preload();
                self.report_room_event(
                    "Host updates stopped. Playback is paused while Sona reconnects.",
                );
                None
            }
            session::Phase::Live if *reconnecting && link.is_none() => {
                *reconnecting = false;
                self.report_room_event("Reconnected to the host.");
                None
            }
            _ => None,
        };
        if let Some(problem) = problem {
            self.leave_following(GuestExit::Timeout);
            self.sync_preload();
            self.social.hint = Some(problem);
            self.report_room_event(problem);
        } else if pass_expired {
            self.report_room_event("The host didn’t confirm the DJ handoff within 12 seconds. Check who has control before trying again.");
        }
    }

    pub(crate) fn publish_social(&mut self) {
        let in_room = self.social.room.is_some();
        if !in_room {
            self.social.room_relay_wait = RelayWait::Idle;
        }
        if !in_room && matches!(self.dialog, Some(Dialog::ListeningSession)) {
            self.dialog = None;
        }
        if in_room != self.social.player_in_room {
            self.social.player_in_room = in_room;
            let _ = self.player.send(Message::SetRoomActive(in_room));
        }
        self.social.refresh_invitation(&self.library.data.social);
        if !self.library.data.social.enabled {
            return;
        }
        if self.social.service.is_none() {
            return;
        }
        let now = unix_time_ms();
        let room_now = session::time_ms();
        if let Some(Room::Hosting { link, .. }) = &mut self.social.room
            && link.recover_dj(room_now)
        {
            self.room_turn_changed();
            self.report_room_event(DJ_RECOVERED);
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
        let dj_playback = match &self.social.turn_start {
            TurnStart::Live => playback.clone(),
            TurnStart::Starting(id) if self.is_current_track(id) && self.state.can_pause() => {
                playback.clone()
            }
            TurnStart::Waiting | TurnStart::Starting(_) => Live::default(),
        };
        let hosted_playback = match &self.social.room {
            Some(Room::Hosting { link, .. }) if link.turn.dj != link.magnet.host => link
                .playback
                .as_ref()
                .filter(|frame| frame.playback_fresh())
                .map_or_else(Live::default, |frame| frame.relayed_at(Instant::now())),
            _ => dj_playback.clone(),
        };
        self.publish_session(room_now, &dj_playback, &hosted_playback, &mut outbox);
        let prefs = &self.library.data.social;
        prefs.publish_shares(&mut outbox, now);
        let share_profile =
            self.social.profile_source.as_ref().is_some_and(|source| {
                !profile_appearance_changed(source, &self.library.data.listener)
            });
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
                self.social.profile_frames.remove(&peer);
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
            if share_profile
                && let Some(profile) = self.social.profile_for(peer, contact, now, false)
            {
                outbox.push((peer, profile));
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
                    let frame = magnet
                        .host_message(
                            name.clone(),
                            Some(hosted_playback.clone()),
                            Some(stage.clone()),
                        )
                        .timed(link.echo(peer));
                    (peer, frame)
                }));
            }
            Some(Room::Following {
                host,
                link: Some(link),
                reconnecting,
                ..
            }) => {
                let turn = link
                    .stage
                    .as_ref()
                    .map(|stage| stage.turn)
                    .filter(|turn| !*reconnecting && Some(turn.dj) == self.social.key);
                let frame = if let Some(turn) = turn {
                    link.dj_message(name, turn, dj_playback.clone())
                } else {
                    link.guest_message(true, name)
                };
                active.push((*host, frame.timed(link.echo())));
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
            if age >= message.interval_ms()
                || matches!(&entry.body, Body::Session(old) if message.changed(old, age))
            {
                let at = now.max(entry.at + 1).max(
                    self.social
                        .session_departures
                        .get(&peer)
                        .map_or(0, |packet| packet.at + 1),
                );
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
            "pass" => {
                if let Some(peer) = friend_code(value) {
                    self.pass_session_baton(peer, cx);
                }
            }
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
                        "view": self.page == Page::Profile && self.listener_view.friends_selected(),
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
                        "controls_playback": self.social.room.is_some() && !self.social.playback_locked(),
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
            body: Body::Profile(ProfileUpdate {
                profile: Arc::new(profile),
                consent: Some(ProfileConsent {
                    sender: 1,
                    recipient: 2,
                }),
            }),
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
    fn profile_updates_require_current_bilateral_consent_and_a_newer_snapshot() {
        let sender = Keys::generate().public_key();
        let recipient = Keys::generate().public_key();
        let mut contacts = Preferences::default();
        contacts.make_contact(sender).unwrap().local = Some(approval(10, true));

        let snapshot = |name: &str| {
            Arc::new(Profile {
                name: name.into(),
                ..Default::default()
            })
        };
        let legacy = serde_json::to_value(snapshot("Legacy snapshot")).unwrap();
        let legacy: ProfileUpdate = serde_json::from_value(legacy).unwrap();
        assert!(legacy.consent.is_none());
        assert_eq!(legacy.profile.name, "Legacy snapshot");
        let update = |name, consent| ProfileUpdate {
            profile: snapshot(name),
            consent,
        };
        let original = ProfileConsent {
            sender: 20,
            recipient: 10,
        };
        let contact = contacts.contacts.get_mut(&sender).unwrap();
        contact.receive_profile(30, update("Before mutual consent", Some(original)));
        assert!(contact.profile.is_none());

        contacts.receive_approval(sender, approval(20, true));
        let contact = contacts.contacts.get_mut(&sender).unwrap();
        contact.receive_profile(19, update("Before sender approval", None));
        assert!(contact.profile.is_none());
        contact.receive_profile(30, update("Old protocol", None));
        contact.receive_profile(32, update("Current profile", Some(original)));
        contact.receive_profile(31, update("Reordered profile", Some(original)));
        contact.receive_profile(33, update("Unscoped replay", None));
        assert_eq!(contact.name(), "Current profile");

        contacts.receive_approval(sender, approval(40, false));
        let mut contacts: Preferences =
            serde_json::from_slice(&serde_json::to_vec(&contacts).unwrap()).unwrap();
        let contact = contacts.contacts.get_mut(&sender).unwrap();
        contact.receive_profile(41, update("After removal", Some(original)));
        assert!(contact.profile.is_none() && contact.scoped_profile);

        contacts.receive_approval(sender, approval(50, true));
        let contact = contacts.contacts.get_mut(&sender).unwrap();
        contact.local = Some(approval(60, true));
        contact.receive_profile(70, update("Old pairing", Some(original)));
        contact.receive_profile(
            71,
            update(
                "Wrong recipient approval",
                Some(ProfileConsent {
                    sender: 50,
                    recipient: 10,
                }),
            ),
        );
        contact.receive_profile(72, update("Legacy replay", None));
        assert!(contact.profile.is_none());

        let mut publisher = Social {
            profile: Some((20, snapshot("Current consent"))),
            ..Default::default()
        };
        let remote_contact = Contact {
            local: Some(approval(50, true)),
            remote: Some(approval(60, true)),
            ..Default::default()
        };
        let sent = publisher
            .profile_for(recipient, &remote_contact, 73, false)
            .unwrap();
        assert!(Arc::ptr_eq(
            &sent,
            &publisher
                .profile_for(recipient, &remote_contact, 74, false)
                .unwrap()
        ));
        let Body::Profile(wire) =
            serde_json::from_slice::<Packet>(&serde_json::to_vec(&sent).unwrap())
                .unwrap()
                .body
        else {
            panic!("expected a profile packet");
        };
        contact.receive_profile(sent.at, wire);
        assert_eq!(contact.name(), "Current consent");

        let refreshed = publisher
            .profile_for(recipient, &remote_contact, 75, true)
            .unwrap();
        assert!(refreshed.at > sent.at);
        assert!(Arc::ptr_eq(
            &refreshed,
            &publisher
                .profile_for(recipient, &remote_contact, 76, true)
                .unwrap()
        ));
        assert!(
            publisher
                .profile_for(recipient, &Contact::default(), 30_074, true)
                .is_none()
        );
    }

    #[test]
    fn profile_appearance_changes_are_detected_while_a_snapshot_is_building() {
        let original = Arc::new(ListenerProfile {
            username: "Synthetic listener".into(),
            avatar: vec![1, 2, 3].into(),
            ..Default::default()
        });
        let mut current = original.clone();
        Arc::make_mut(&mut current).overview_order.clear();
        assert!(!profile_appearance_changed(&original, &current));
        Arc::make_mut(&mut current).avatar = Default::default();
        assert!(profile_appearance_changed(&original, &current));

        let mut current = original.clone();
        Arc::make_mut(&mut current).banner_position = Some([0.75, 0.25]);
        assert!(profile_appearance_changed(&original, &current));
    }

    #[test]
    fn old_contact_records_cannot_bypass_the_pending_request_limit() {
        let mut prefs = Preferences::default();
        let returning = Keys::generate().public_key();
        prefs.receive_approval(returning, approval(1, false));
        for _ in 0..MAX_REQUESTS {
            assert!(
                prefs
                    .receive_approval(Keys::generate().public_key(), approval(2, true))
                    .is_some()
            );
        }
        assert!(
            prefs
                .receive_approval(returning, approval(3, true))
                .is_none()
        );
        assert!(!prefs.contacts[&returning].requested());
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

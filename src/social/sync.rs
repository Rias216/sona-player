use crate::{
    library::{ThemeColors, ThemePreset, catalog::Track},
    transport::Part,
};
use anyhow::{Result, ensure};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use nostr::prelude::{Keys, PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) const TOPIC: &str = "sona-device-v1";
pub(crate) const PLAYBACK_TOPIC: &str = "sona-device-playback-v1";
pub(crate) const PLAYBACK_BACKLOG: usize = 8;
pub(crate) const PLAYBACK_LEASE: u64 = 16_000;
pub(crate) const COMMAND_TTL: u64 = 8_000;
pub(crate) const PLAYBACK_REFRESH: u64 = 4_000;
const MAX_PLAYBACK_MS: u64 = 86_400_000;
pub(crate) const MINUTE: u64 = 60_000;
pub(crate) const PLAYBACK_CLOCK_SKEW: u64 = MINUTE;
#[cfg(any(target_os = "android", test))]
const LOCAL_CLOCK_BACKSTEP: u64 = 5_000;
pub(crate) const PAIR_TTL: u64 = 5 * MINUTE;
pub(crate) const WEEK_MS: u64 = 7 * 86_400_000;
const PREFIX: &str = "sona-link:";
const QR_PREFIX: &str = "sona-pair:";
const CHUNK: usize = 14_000;
const WINDOW: usize = 8;
const MAX_SIZE: usize = 32 * 1024 * 1024;
const MAX_DECODED: u64 = 48 * 1024 * 1024;

#[cfg(any(target_os = "android", test))]
pub(crate) fn command_is_fresh(at: u64, now: u64) -> bool {
    at <= now.saturating_add(LOCAL_CLOCK_BACKSTEP) && now.saturating_sub(at) < COMMAND_TTL
}

pub(crate) fn is_local(origin: &u64) -> bool {
    *origin == 0
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(any(not(target_os = "android"), test))]
pub(crate) fn qr_pairing_code(public: &PublicKey, desktop: u64, token: [u8; 8]) -> String {
    let mut bytes = [0; 48];
    bytes[..32].copy_from_slice(&public.to_bytes());
    bytes[32..40].copy_from_slice(&desktop.to_be_bytes());
    bytes[40..].copy_from_slice(&token);
    let code = format!("{QR_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    bytes.fill(0);
    code
}

#[cfg(any(target_os = "android", test))]
pub(crate) fn qr_pairing_peer(code: &str) -> Option<(PublicKey, u64, [u8; 8])> {
    let code = code.trim().strip_prefix(QR_PREFIX)?;
    if code.len() != 64 {
        return None;
    }
    let mut bytes = [0; 48];
    if URL_SAFE_NO_PAD.decode_slice(code, &mut bytes).ok()? != bytes.len() {
        return None;
    }
    let peer = PublicKey::from_slice(&bytes[..32]).ok()?;
    let desktop = u64::from_be_bytes(bytes[32..40].try_into().ok()?);
    let token: [u8; 8] = bytes[40..].try_into().ok()?;
    bytes.fill(0);
    if desktop == 0 {
        return None;
    }
    Some((peer, desktop, token))
}

#[cfg(any(not(target_os = "android"), test))]
pub(crate) fn token_matches(expected: &[u8; 8], candidate: &[u8; 8]) -> bool {
    let mut diff = 0u8;
    for (a, b) in expected.iter().zip(candidate) {
        diff |= a ^ b;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(any(target_os = "android", test))]
pub(crate) fn pairing_code(keys: &Keys, phone: u64) -> String {
    let mut bytes = [0; 40];
    bytes[..32].copy_from_slice(keys.secret_key().as_secret_bytes());
    bytes[32..].copy_from_slice(&phone.to_be_bytes());
    let code = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    bytes.fill(0);
    code
}

pub(crate) fn pairing_peer(code: &str) -> Option<(PublicKey, u64)> {
    let code = code.trim().strip_prefix(PREFIX)?;
    if code.len() != 54 {
        return None;
    }
    let mut bytes = [0; 40];
    if URL_SAFE_NO_PAD.decode_slice(code, &mut bytes).ok()? != bytes.len() {
        return None;
    }
    let secret = SecretKey::from_slice(&bytes[..32]);
    let phone = u64::from_be_bytes(bytes[32..].try_into().ok()?);
    bytes.fill(0);
    if phone == 0 {
        return None;
    }
    Some((Keys::new(secret.ok()?).public_key(), phone))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Section(pub u64);

impl Section {
    pub(crate) const NAME: Self = Self(0);
    pub(crate) const ART: Self = Self(1);
    pub(crate) const FRIENDS: Self = Self(2);
    // The top three part IDs are used by pairing; history IDs encode listening weeks.
    pub(crate) const THEMES: Self = Self(u64::MAX - 3);

    pub(crate) fn history(at: u64) -> Self {
        Self(at / WEEK_MS + 3)
    }

    pub(crate) fn range(self) -> Option<std::ops::Range<u64>> {
        let start = self.0.checked_sub(3)?.checked_mul(WEEK_MS)?;
        Some(start..start.checked_add(WEEK_MS)?)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct History {
    pub tracks: BTreeMap<String, Track>,
    pub listens: Vec<(String, u64)>,
    pub spans: Vec<(String, u64, u64, u64)>,
}

impl History {
    pub(crate) fn valid(&self, section: Section) -> bool {
        let Some(range) = section.range() else {
            return false;
        };
        self.tracks
            .iter()
            .all(|(id, track)| id == &track.id && !id.is_empty())
            && self
                .listens
                .iter()
                .all(|(id, at)| range.contains(at) && self.tracks.contains_key(id))
            && self.spans.iter().all(|(id, start, end, played)| {
                range.contains(start)
                    && end
                        .checked_sub(*start)
                        .is_some_and(|length| length > 0 && length <= 7 * 86_400_000)
                    && *played > 0
                    && *played <= *end - *start
                    && self.tracks.contains_key(id)
            })
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Art {
    pub avatar: String,
    pub banner: String,
    pub position: [u16; 2],
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Themes {
    pub current: ThemeColors,
    pub presets: Vec<ThemePreset>,
}

#[cfg(target_os = "android")]
impl Themes {
    pub(crate) fn valid(&self) -> bool {
        self.current.is_valid()
            && self.presets.iter().all(|preset| {
                !preset.name.trim().is_empty()
                    && !preset.name.chars().any(char::is_control)
                    && preset.colors.is_valid()
            })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub local: u64,
    pub peer: u64,
    pub confirmed: bool,
    pub themes_requested: bool,
    pub name_at: u64,
    pub received: BTreeMap<Section, Version>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Version {
    at: u64,
    hash: [u8; 32],
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) enum PlaybackAction {
    Play,
    Pause,
    Previous,
    Next,
    VolumeDown,
    VolumeUp,
    Shuffle,
    Repeat,
    Seek { position_ms: u64, track_key: u64 },
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Playback {
    pub track: Option<(String, String)>,
    pub playing: bool,
    #[serde(default)]
    pub video: Option<String>,
    #[serde(default)]
    pub track_key: u64,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub buffering: bool,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat: u8,
    pub locked: bool,
    pub volume: u8,
    pub command: Option<(u64, bool)>,
}

impl Playback {
    pub(crate) fn position_at(&self, age: u64) -> u64 {
        let advance = if self.playing && !self.buffering {
            age
        } else {
            0
        };
        self.position_ms
            .saturating_add(advance)
            .min(self.duration_ms)
    }

    pub(crate) fn changed(&self, previous: &Self, age: u64) -> bool {
        self.position_ms.abs_diff(previous.position_at(age)) > 750
            || Self {
                position_ms: previous.position_ms,
                ..self.clone()
            } != *previous
    }

    fn valid(&self) -> bool {
        self.volume <= 100
            && self.repeat <= 2
            && self.position_ms <= self.duration_ms
            && self.duration_ms <= MAX_PLAYBACK_MS
            && self.video.as_ref().is_none_or(|id| {
                id.len() == 11
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
            && self
                .track
                .as_ref()
                .is_none_or(|(title, artist)| title.len() <= 144 && artist.len() <= 112)
    }
}

pub(crate) fn track_key(id: &str) -> u64 {
    u64::from_be_bytes(hash(id.as_bytes())[..8].try_into().unwrap()).max(1)
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Wire {
    PairRequest {
        desktop: u64,
        phone: u64,
        token: [u8; 8],
    },
    Offer {
        desktop: u64,
        phone: u64,
        secret: [u8; 32],
    },
    Ready {
        from: u64,
        to: u64,
        #[serde(default)]
        themes: bool,
    },
    WatchPlayback {
        from: u64,
        to: u64,
    },
    Playback {
        from: u64,
        to: u64,
        session: u64,
        state: Playback,
    },
    ControlPlayback {
        from: u64,
        to: u64,
        session: u64,
        id: u64,
        action: PlaybackAction,
    },
    Data {
        from: u64,
        to: u64,
        section: Section,
        version: Version,
        index: u16,
        count: u16,
        bytes: Arc<str>,
    },
    Ack {
        from: u64,
        to: u64,
        section: Section,
        version: Version,
        session: u64,
        next: u16,
        complete: bool,
    },
}

impl Wire {
    pub(crate) fn allow_self(&self) -> bool {
        !matches!(self, Self::PairRequest { .. } | Self::Offer { .. })
    }

    pub(crate) fn is_playback(&self) -> bool {
        matches!(
            self,
            Self::WatchPlayback { .. } | Self::Playback { .. } | Self::ControlPlayback { .. }
        )
    }

    pub(crate) fn lifetime(&self) -> Duration {
        Duration::from_millis(match self {
            Self::PairRequest { .. } | Self::Offer { .. } => PAIR_TTL,
            Self::WatchPlayback { .. } | Self::Playback { .. } => {
                PLAYBACK_LEASE + PLAYBACK_CLOCK_SKEW
            }
            Self::ControlPlayback { .. } => COMMAND_TTL + PLAYBACK_CLOCK_SKEW,
            Self::Ack { .. } => 2 * MINUTE,
            _ => 30 * 86_400_000,
        })
    }

    pub(crate) fn valid(&self, at: u64, now: u64) -> bool {
        let future_limit = if self.is_playback() {
            PLAYBACK_CLOCK_SKEW
        } else {
            MINUTE
        };
        if at > now.saturating_add(future_limit)
            || now.saturating_sub(at) >= self.lifetime().as_millis() as u64
        {
            return false;
        }
        match self {
            Self::PairRequest { desktop, phone, .. } | Self::Offer { desktop, phone, .. } => {
                *desktop != 0 && *phone != 0
            }
            Self::Playback { session, state, .. } => *session != 0 && state.valid(),
            Self::ControlPlayback {
                session,
                id,
                action,
                ..
            } => {
                *session != 0
                    && *id != 0
                    && !matches!(action, PlaybackAction::Seek { position_ms, track_key }
                        if *position_ms > MAX_PLAYBACK_MS || *track_key == 0)
            }
            Self::Data {
                index,
                count,
                bytes,
                ..
            } => {
                *count != 0
                    && usize::from(*count) <= MAX_SIZE.div_ceil(CHUNK)
                    && index < count
                    && !bytes.is_empty()
                    && bytes.len() <= CHUNK.div_ceil(3) * 4
            }
            _ => true,
        }
    }

    pub(crate) fn part(&self) -> Option<Part> {
        match self {
            Self::WatchPlayback { .. } => Some(Part {
                id: 0,
                index: 0,
                count: 1,
            }),
            Self::Playback { .. } => Some(Part {
                id: 1,
                index: 0,
                count: 1,
            }),
            Self::ControlPlayback { .. } => Some(Part {
                id: 2,
                index: 0,
                count: 1,
            }),
            Self::PairRequest { .. } => Some(Part {
                id: u64::MAX - 2,
                index: 0,
                count: 1,
            }),
            Self::Offer { .. } => Some(Part {
                id: u64::MAX,
                index: 0,
                count: 1,
            }),
            Self::Ready { .. } => Some(Part {
                id: u64::MAX - 1,
                index: 0,
                count: 1,
            }),
            Self::Data {
                section,
                index,
                count,
                ..
            } => Some(Part {
                id: section.0,
                index: *index,
                count: *count,
            }),
            Self::Ack { section, .. } => Some(Part {
                id: section.0,
                index: u16::MAX,
                count: 1,
            }),
        }
    }

    pub(crate) fn addressed_to(&self, state: &Settings) -> bool {
        let (from, to) = match *self {
            Self::Ready { from, to, .. }
            | Self::WatchPlayback { from, to }
            | Self::Playback { from, to, .. }
            | Self::ControlPlayback { from, to, .. }
            | Self::Data { from, to, .. }
            | Self::Ack { from, to, .. } => (from, to),
            Self::PairRequest { .. } | Self::Offer { .. } => return false,
        };
        from == state.peer && to == state.local && state.peer != 0
    }
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .try_into()
        .unwrap()
}

pub(crate) fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut encoder, value)?;
    let bytes = encoder.finish()?;
    ensure!(bytes.len() <= MAX_SIZE, "Device sync item is too large");
    Ok(bytes)
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let mut json = Vec::new();
    ZlibDecoder::new(bytes)
        .take(MAX_DECODED + 1)
        .read_to_end(&mut json)?;
    ensure!(
        json.len() as u64 <= MAX_DECODED,
        "Device sync item is too large"
    );
    Ok(serde_json::from_slice(&json)?)
}

struct Transfer {
    version: Version,
    chunks: Vec<Arc<str>>,
    next: u16,
    complete: bool,
    ack_at: u64,
    session: u64,
    frame_at: u64,
    queued: Option<Vec<u8>>,
}

struct Incoming {
    version: Version,
    count: u16,
    chunks: BTreeMap<u16, Vec<u8>>,
    next: u16,
}

pub(crate) struct Sync {
    session: u64,
    outgoing: BTreeMap<Section, Transfer>,
    incoming: HashMap<Section, Incoming>,
    acks: BTreeMap<Section, (u64, Wire)>,
}

impl Default for Sync {
    fn default() -> Self {
        Self {
            session: fastrand::u64(1..),
            outgoing: BTreeMap::new(),
            incoming: HashMap::new(),
            acks: BTreeMap::new(),
        }
    }
}

impl Sync {
    pub(crate) fn update(&mut self, values: BTreeMap<Section, Vec<u8>>) {
        let now = now();
        for (section, bytes) in values {
            if let Some(transfer) = self.outgoing.get_mut(&section)
                && !transfer.complete
                && transfer.next > 0
            {
                transfer.queued = (transfer.version.hash != hash(&bytes)).then_some(bytes);
                continue;
            }
            let hash = hash(&bytes);
            if self
                .outgoing
                .get(&section)
                .is_some_and(|transfer| transfer.version.hash == hash)
            {
                continue;
            }
            let at = self
                .outgoing
                .get(&section)
                .map_or(now, |old| now.max(old.version.at + 1));
            self.outgoing.insert(
                section,
                Transfer {
                    version: Version { at, hash },
                    chunks: bytes
                        .chunks(CHUNK)
                        .map(|part| STANDARD.encode(part).into())
                        .collect(),
                    next: 0,
                    complete: false,
                    ack_at: 0,
                    session: 0,
                    frame_at: at,
                    queued: None,
                },
            );
        }
    }

    pub(crate) fn frames(&mut self, state: &Settings) -> Vec<(u64, Wire)> {
        let now = now();
        self.acks
            .retain(|_, (at, _)| now.saturating_sub(*at) < MINUTE);
        let mut frames: Vec<_> = self.acks.values().cloned().collect();
        let pending = self
            .outgoing
            .iter_mut()
            .filter(|(_, transfer)| !transfer.complete);
        // Keep profile and Friends changes moving while sending the newest listening weeks.
        for (&section, transfer) in
            pending.filter(|(section, _)| section.0 < 3 || **section == Section::THEMES)
        {
            Self::write_window(&mut frames, state, section, transfer, now);
        }
        for (&section, transfer) in self
            .outgoing
            .iter_mut()
            .rev()
            .filter(|(section, transfer)| section.range().is_some() && !transfer.complete)
            .take(2)
        {
            Self::write_window(&mut frames, state, section, transfer, now);
        }
        frames
    }

    fn write_window(
        frames: &mut Vec<(u64, Wire)>,
        state: &Settings,
        section: Section,
        transfer: &mut Transfer,
        now: u64,
    ) {
        if now.saturating_sub(transfer.frame_at) >= MINUTE {
            transfer.frame_at = now;
            // A relay may have dropped the current window while the peer was offline.
        }
        let count = transfer.chunks.len() as u16;
        let next = usize::from(transfer.next).min(transfer.chunks.len() - 1);
        for (index, bytes) in transfer.chunks.iter().enumerate().skip(next).take(WINDOW) {
            frames.push((
                transfer.frame_at,
                Wire::Data {
                    from: state.local,
                    to: state.peer,
                    section,
                    version: transfer.version,
                    index: index as u16,
                    count,
                    bytes: bytes.clone(),
                },
            ));
        }
    }

    pub(crate) fn receive(
        &mut self,
        state: &Settings,
        at: u64,
        wire: Wire,
    ) -> Option<(Section, Version, Vec<u8>)> {
        match wire {
            Wire::Ack {
                section,
                version,
                session,
                next,
                complete,
                ..
            } => {
                if let Some(transfer) = self.outgoing.get_mut(&section)
                    && transfer.version == version
                    && !transfer.complete
                    && (complete || at >= transfer.ack_at)
                {
                    transfer.next = if transfer.session == session {
                        transfer.next.max(next)
                    } else {
                        next
                    };
                    transfer.session = session;
                    transfer.ack_at = at;
                    transfer.complete = complete;
                    if complete {
                        transfer.chunks.clear();
                    }
                    if complete && let Some(bytes) = transfer.queued.take() {
                        self.update(BTreeMap::from([(section, bytes)]));
                    }
                }
            }
            Wire::Data {
                section,
                version,
                index,
                count,
                bytes,
                ..
            } => {
                if state.received.get(&section).is_some_and(|old| {
                    old.hash == version.hash || (old.at, old.hash) > (version.at, version.hash)
                }) {
                    self.ack(state, section, version, count, true);
                    return None;
                }
                if !self.incoming.contains_key(&section) && self.incoming.len() >= 12 {
                    return None;
                }
                let transfer = self.incoming.entry(section).or_insert_with(|| Incoming {
                    version,
                    count,
                    chunks: BTreeMap::new(),
                    next: 0,
                });
                if (transfer.version.at, transfer.version.hash) < (version.at, version.hash) {
                    *transfer = Incoming {
                        version,
                        count,
                        chunks: BTreeMap::new(),
                        next: 0,
                    };
                }
                if transfer.version != version || transfer.count != count {
                    return None;
                }
                if index >= transfer.next && usize::from(index - transfer.next) < WINDOW {
                    let bytes = STANDARD.decode(bytes.as_bytes()).ok()?;
                    if bytes.len() > CHUNK || (index + 1 < count && bytes.len() != CHUNK) {
                        return None;
                    }
                    transfer.chunks.insert(index, bytes);
                    while transfer.chunks.contains_key(&transfer.next) {
                        transfer.next += 1;
                    }
                }
                let next = transfer.next;
                if next == count {
                    let transfer = self.incoming.remove(&section)?;
                    let bytes = transfer.chunks.into_values().flatten().collect::<Vec<_>>();
                    if bytes.len() <= MAX_SIZE && hash(&bytes) == version.hash {
                        return Some((section, version, bytes));
                    }
                } else {
                    self.ack(state, section, version, next, false);
                }
            }
            _ => {}
        }
        None
    }

    pub(crate) fn committed(&mut self, state: &Settings, section: Section, version: Version) {
        self.ack(state, section, version, 0, true);
    }

    fn ack(
        &mut self,
        state: &Settings,
        section: Section,
        version: Version,
        next: u16,
        complete: bool,
    ) {
        let now = now();
        let at = self
            .acks
            .get(&section)
            .map_or(now, |(at, _)| now.max(at + 1));
        self.acks.insert(
            section,
            (
                at,
                Wire::Ack {
                    from: state.local,
                    to: state.peer,
                    section,
                    version,
                    session: self.session,
                    next,
                    complete,
                },
            ),
        );
    }
}

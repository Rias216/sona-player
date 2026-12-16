use crate::{
    library::{ProfileImageBytes, Shared, ThemeColors, ThemePreset, catalog::Track},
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
    cmp::Reverse,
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
#[cfg(any(target_os = "android", target_os = "ios", test))]
const LOCAL_CLOCK_BACKSTEP: u64 = 5_000;
pub(crate) const PAIR_TTL: u64 = 5 * MINUTE;
pub(crate) const WEEK_MS: u64 = 7 * 86_400_000;
const PREFIX: &str = "sona-link:";
const QR_PREFIX: &str = "sona-pair:";
const CHUNK: usize = 14_000;
const WINDOW: usize = 8;
const MAX_SIZE: usize = 32 * 1024 * 1024;
const MAX_DECODED: u64 = 48 * 1024 * 1024;

#[cfg(any(target_os = "android", target_os = "ios", test))]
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

#[cfg(any(not(any(target_os = "android", target_os = "ios")), test))]
pub(crate) fn qr_pairing_code(public: &PublicKey, desktop: u64, token: [u8; 8]) -> String {
    let mut bytes = [0; 48];
    bytes[..32].copy_from_slice(&public.to_bytes());
    bytes[32..40].copy_from_slice(&desktop.to_be_bytes());
    bytes[40..].copy_from_slice(&token);
    let code = format!("{QR_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    bytes.fill(0);
    code
}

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

#[cfg(any(not(any(target_os = "android", target_os = "ios")), test))]
pub(crate) fn token_matches(expected: &[u8; 8], candidate: &[u8; 8]) -> bool {
    let mut diff = 0u8;
    for (a, b) in expected.iter().zip(candidate) {
        diff |= a ^ b;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(any(target_os = "android", target_os = "ios", test))]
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
    pub(crate) const COLLECTION: Self = Self(u64::MAX - 4);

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

fn is_zero(value: &u64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Art {
    pub avatar: String,
    pub banner: String,
    pub position: [u16; 2],
    #[serde(default, skip_serializing_if = "is_zero")]
    pub at: u64,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ProfilePreview {
    pub name: String,
    pub avatar: String,
    pub banner: String,
    pub friends: u16,
    pub playlists: u16,
    pub liked: u16,
    pub listens: u32,
    pub has_identity: bool,
    pub has_social_data: bool,
    pub has_art: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<PublicKey>,
}

impl ProfilePreview {
    #[cfg(any(not(any(target_os = "android", target_os = "ios")), test))]
    pub(crate) fn has_profile(&self) -> bool {
        !self.name.trim().is_empty() || self.has_art || self.friends > 0 || self.has_social_data
    }

    pub(crate) fn valid(&self) -> bool {
        self.name.len() <= 160 && self.avatar.len() <= 3500 && self.banner.len() <= 8000
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Themes {
    pub current: ThemeColors,
    pub presets: Vec<ThemePreset>,
}

#[cfg(any(target_os = "android", target_os = "ios"))]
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_platform: Option<DevicePlatform>,
    pub confirmed: bool,
    pub themes_requested: bool,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub art_from_peer: bool,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub two_way_art: bool,
    pub name_at: u64,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub art_at: u64,
    pub received: BTreeMap<Section, Version>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DevicePlatform {
    Android,
    Ios,
    Windows,
    Mac,
    #[serde(other)]
    Computer,
}

impl DevicePlatform {
    pub(crate) const CURRENT: Self = if cfg!(target_os = "ios") {
        Self::Ios
    } else if cfg!(target_os = "android") {
        Self::Android
    } else if cfg!(target_os = "windows") {
        Self::Windows
    } else if cfg!(target_os = "macos") {
        Self::Mac
    } else {
        Self::Computer
    };

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Android => "Android phone",
            Self::Ios => "iPhone",
            Self::Windows => "Windows PC",
            Self::Mac => "Mac",
            Self::Computer => "Computer",
        }
    }
}

const UNLINK_LIFETIME: u64 = 30 * 86_400_000;

#[derive(Clone, Serialize, Deserialize)]
struct Unlink {
    at: u64,
    from: u64,
    to: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Unlinks(Vec<Unlink>);

impl Unlinks {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn record(&mut self, state: &Settings, now: u64) {
        self.0
            .retain(|unlink| now.saturating_sub(unlink.at) < UNLINK_LIFETIME);
        self.0.push(Unlink {
            at: now,
            from: state.local,
            to: state.peer,
        });
    }

    pub(crate) fn frames(&self, now: u64) -> impl Iterator<Item = (u64, Wire)> + '_ {
        self.0
            .iter()
            .filter(move |unlink| now.saturating_sub(unlink.at) < UNLINK_LIFETIME)
            .map(|unlink| {
                (
                    unlink.at,
                    Wire::Unlink {
                        from: unlink.from,
                        to: unlink.to,
                    },
                )
            })
    }
}

#[cfg(test)]
#[test]
fn saved_unlink_cannot_remove_a_new_link_to_the_same_peer() {
    let original = Settings {
        local: 1,
        peer: 2,
        ..Settings::default()
    };
    let recipient = Settings {
        local: 2,
        peer: 1,
        ..Settings::default()
    };
    let relinked = Settings {
        local: 3,
        peer: 1,
        ..Settings::default()
    };
    let at = 100;
    let mut unlinks = Unlinks::default();
    unlinks.record(&original, at);
    let restored: Unlinks = serde_json::from_slice(&serde_json::to_vec(&unlinks).unwrap()).unwrap();
    let (sent_at, unlink) = restored.frames(at + MINUTE).next().unwrap();
    assert!(unlink.valid(sent_at, at + MINUTE));
    assert!(unlink.addressed_to(&recipient));
    assert!(!unlink.addressed_to(&original));
    assert!(!unlink.addressed_to(&relinked));
    assert!(restored.frames(at + UNLINK_LIFETIME).next().is_none());
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Version {
    at: u64,
    hash: [u8; 32],
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Playlist {
    #[serde(default = "playlist_id")]
    pub id: u64,
    pub name: String,
    pub tracks: Shared<Vec<Track>>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "ProfileImageBytes::is_empty")]
    pub cover: ProfileImageBytes,
}

pub(crate) fn playlist_id() -> u64 {
    fastrand::u64(1..)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Edit {
    at: u64,
    device: u64,
    // A missing digest records a deletion so a stale peer cannot restore the item.
    digest: Option<[u8; 32]>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct CollectionEdits {
    liked: BTreeMap<String, Edit>,
    playlists: BTreeMap<u64, Edit>,
}

#[derive(Serialize, Deserialize)]
struct Item<T> {
    edit: Edit,
    value: Option<T>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Collection {
    liked: BTreeMap<String, Item<Track>>,
    playlists: BTreeMap<u64, Item<Playlist>>,
}

impl CollectionEdits {
    pub(crate) fn capture(&mut self, device: u64, liked: &[Track], playlists: &[Playlist]) {
        capture_edits(
            &mut self.liked,
            device,
            liked.iter().rev().map(|track| (track.id.clone(), track)),
        );
        capture_edits(
            &mut self.playlists,
            device,
            playlists.iter().map(|playlist| (playlist.id, playlist)),
        );
    }

    pub(crate) fn snapshot(&self, liked: &[Track], playlists: &[Playlist]) -> Collection {
        Collection {
            liked: items(&self.liked, liked, |track| track.id.clone()),
            playlists: items(&self.playlists, playlists, |playlist| playlist.id),
        }
    }

    pub(crate) fn merge(
        &mut self,
        liked: &mut Vec<Track>,
        playlists: &mut Vec<Playlist>,
        incoming: Collection,
    ) -> Result<bool> {
        ensure!(
            incoming.liked.iter().all(|(id, item)| {
                !id.is_empty() && item.value.as_ref().is_none_or(|track| &track.id == id)
            }),
            "Invalid synced liked songs"
        );
        ensure!(
            incoming.playlists.iter().all(|(&id, item)| {
                id != 0
                    && item.value.as_ref().is_none_or(|playlist| {
                        playlist.id == id
                            && !playlist.name.trim().is_empty()
                            && playlist.tracks.iter().all(|track| !track.id.is_empty())
                    })
            }),
            "Invalid synced playlists"
        );
        let changed_likes = merge_items(&mut self.liked, liked, incoming.liked, |track| {
            track.id.clone()
        });
        if changed_likes {
            liked.sort_by_key(|track| Reverse(self.liked.get(&track.id).copied()));
        }
        let changed_playlists = merge_items(
            &mut self.playlists,
            playlists,
            incoming.playlists,
            |playlist| playlist.id,
        );
        Ok(changed_likes || changed_playlists)
    }
}

#[cfg(test)]
mod collection_tests {
    use super::*;
    use crate::library::catalog::TrackData;

    #[test]
    fn collection_sync_merges_both_libraries_and_keeps_offline_deletions() {
        let song = |id: &str| {
            Track::from(TrackData {
                id: id.into(),
                ..Default::default()
            })
        };
        let legacy = r#"{"name":"Local playlist","tracks":[]}"#;
        let mut first_playlists = vec![serde_json::from_str::<Playlist>(legacy).unwrap()];
        let mut second_playlists = vec![serde_json::from_str::<Playlist>(legacy).unwrap()];
        let first_id = first_playlists[0].id;
        let second_id = second_playlists[0].id;
        let mut first_liked = vec![song("first")];
        let mut second_liked = vec![song("second")];
        let mut first = CollectionEdits::default();
        let mut second = CollectionEdits::default();
        first.capture(1, &first_liked, &first_playlists);
        second.capture(2, &second_liked, &second_playlists);
        let from_first = encode(&first.snapshot(&first_liked, &first_playlists)).unwrap();
        let from_second = encode(&second.snapshot(&second_liked, &second_playlists)).unwrap();
        first
            .merge(
                &mut first_liked,
                &mut first_playlists,
                decode(&from_second).unwrap(),
            )
            .unwrap();
        second
            .merge(
                &mut second_liked,
                &mut second_playlists,
                decode(&from_first).unwrap(),
            )
            .unwrap();
        assert_eq!(first_liked, second_liked);
        assert_eq!(first_playlists.len(), 2);
        assert_eq!(second_playlists.len(), 2);

        first_liked.retain(|track| track.id != "second");
        first_playlists.retain(|playlist| playlist.id != second_id);
        first.capture(1, &first_liked, &first_playlists);
        second_liked.insert(0, song("third"));
        let playlist = second_playlists
            .iter_mut()
            .find(|playlist| playlist.id == first_id)
            .unwrap();
        playlist.name = "Renamed on the other device".into();
        playlist.tracks.push(song("third"));
        second.capture(2, &second_liked, &second_playlists);
        let stale = second.snapshot(&second_liked, &second_playlists);
        let restarted = serde_json::to_vec(&first).unwrap();
        first = serde_json::from_slice(&restarted).unwrap();
        first
            .merge(&mut first_liked, &mut first_playlists, stale)
            .unwrap();
        second
            .merge(
                &mut second_liked,
                &mut second_playlists,
                first.snapshot(&first_liked, &first_playlists),
            )
            .unwrap();
        assert_eq!(first_liked, [song("third"), song("first")]);
        assert_eq!(first_liked, second_liked);
        assert_eq!(first_playlists.len(), 1);
        assert_eq!(second_playlists.len(), 1);
        assert_eq!(first_playlists[0].name, "Renamed on the other device");
        assert_eq!(second_playlists[0].tracks.as_slice(), &[song("third")]);
    }
}

fn fingerprint(value: &impl Serialize) -> [u8; 32] {
    // Item values only contain strings, byte arrays and integers.
    hash(&serde_json::to_vec(value).expect("serializable collection item"))
}

fn capture_edits<'a, K: Ord + Clone, T: Serialize + 'a>(
    edits: &mut BTreeMap<K, Edit>,
    device: u64,
    values: impl Iterator<Item = (K, &'a T)>,
) {
    let mut at = now().max(edits.values().map(|edit| edit.at).max().unwrap_or(0));
    let mut present = std::collections::BTreeSet::new();
    for (key, value) in values {
        present.insert(key.clone());
        let digest = Some(fingerprint(value));
        if edits.get(&key).is_none_or(|edit| edit.digest != digest) {
            at = at.saturating_add(1);
            edits.insert(key, Edit { at, device, digest });
        }
    }
    for (key, edit) in edits {
        if edit.digest.is_some() && !present.contains(key) {
            at = at.saturating_add(1);
            *edit = Edit {
                at,
                device,
                digest: None,
            };
        }
    }
}

fn items<K: Ord + Clone, T: Clone>(
    edits: &BTreeMap<K, Edit>,
    values: &[T],
    key: impl Fn(&T) -> K,
) -> BTreeMap<K, Item<T>> {
    let mut result = BTreeMap::new();
    for value in values {
        let key = key(value);
        if let Some(&edit) = edits.get(&key) {
            result.insert(
                key,
                Item {
                    edit,
                    value: Some(value.clone()),
                },
            );
        }
    }
    result.extend(
        edits
            .iter()
            .filter(|(_, edit)| edit.digest.is_none())
            .map(|(key, &edit)| (key.clone(), Item { edit, value: None })),
    );
    result
}

fn merge_items<K: Ord, T: Serialize>(
    edits: &mut BTreeMap<K, Edit>,
    values: &mut Vec<T>,
    mut incoming: BTreeMap<K, Item<T>>,
    key: impl Fn(&T) -> K,
) -> bool {
    incoming.retain(|key, item| {
        edits.get(key).is_none_or(|current| item.edit > *current)
            && item.edit.digest == item.value.as_ref().map(fingerprint)
    });
    if incoming.is_empty() {
        return false;
    }
    values.retain_mut(|value| {
        let key = key(value);
        let Some(item) = incoming.remove(&key) else {
            return true;
        };
        edits.insert(key, item.edit);
        if let Some(remote) = item.value {
            *value = remote;
            true
        } else {
            false
        }
    });
    let mut added = Vec::new();
    for (key, item) in incoming {
        edits.insert(key, item.edit);
        if let Some(value) = item.value {
            added.push((item.edit.at, value));
        }
    }
    added.sort_by_key(|(at, _)| *at);
    values.extend(added.into_iter().map(|(_, value)| value));
    true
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<ProfilePreview>,
    },
    PairPreview {
        desktop: u64,
        phone: u64,
        preview: ProfilePreview,
    },
    PairAccept {
        desktop: u64,
        phone: u64,
        token: [u8; 8],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<[u8; 32]>,
        keep_host_name: bool,
        keep_host_art: bool,
    },
    PairConfirmed {
        desktop: u64,
        phone: u64,
    },
    PairCancel {
        desktop: u64,
        phone: u64,
        token: [u8; 8],
    },
    Offer {
        desktop: u64,
        phone: u64,
        secret: [u8; 32],
        #[serde(default, skip_serializing_if = "is_false")]
        two_way_art: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        host_has_art: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        host_has_name: bool,
    },
    Ready {
        from: u64,
        to: u64,
        #[serde(default)]
        themes: bool,
        #[serde(default)]
        collections: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        platform: Option<DevicePlatform>,
    },
    Unlink {
        from: u64,
        to: u64,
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
        !matches!(
            self,
            Self::PairRequest { .. }
                | Self::PairPreview { .. }
                | Self::PairAccept { .. }
                | Self::PairConfirmed { .. }
                | Self::PairCancel { .. }
                | Self::Offer { .. }
        )
    }

    pub(crate) fn is_playback(&self) -> bool {
        matches!(
            self,
            Self::WatchPlayback { .. } | Self::Playback { .. } | Self::ControlPlayback { .. }
        )
    }

    pub(crate) fn lifetime(&self) -> Duration {
        Duration::from_millis(match self {
            Self::PairRequest { .. }
            | Self::PairPreview { .. }
            | Self::PairAccept { .. }
            | Self::PairConfirmed { .. }
            | Self::PairCancel { .. }
            | Self::Offer { .. } => PAIR_TTL,
            Self::WatchPlayback { .. } | Self::Playback { .. } => {
                PLAYBACK_LEASE + PLAYBACK_CLOCK_SKEW
            }
            Self::ControlPlayback { .. } => COMMAND_TTL + PLAYBACK_CLOCK_SKEW,
            Self::Ack { .. } => 2 * MINUTE,
            Self::Unlink { .. } => UNLINK_LIFETIME,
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
            Self::PairRequest {
                desktop,
                phone,
                preview,
                ..
            } => *desktop != 0 && *phone != 0 && preview.as_ref().is_none_or(ProfilePreview::valid),
            Self::PairPreview {
                desktop,
                phone,
                preview,
            } => *desktop != 0 && *phone != 0 && preview.valid(),
            Self::PairAccept { desktop, phone, .. }
            | Self::PairConfirmed { desktop, phone }
            | Self::PairCancel { desktop, phone, .. }
            | Self::Offer { desktop, phone, .. } => *desktop != 0 && *phone != 0,
            Self::Unlink { from, to } => *from != 0 && *to != 0 && from != to,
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
            Self::PairPreview { .. } => Some(Part {
                id: u64::MAX - 5,
                index: 0,
                count: 1,
            }),
            Self::PairAccept { .. } => Some(Part {
                id: u64::MAX - 6,
                index: 0,
                count: 1,
            }),
            Self::PairConfirmed { .. } => Some(Part {
                id: u64::MAX - 7,
                index: 0,
                count: 1,
            }),
            Self::PairCancel { .. } => Some(Part {
                id: u64::MAX - 8,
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
            Self::Unlink { from, .. } => Some(Part {
                id: *from,
                index: u16::MAX - 1,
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
            | Self::Unlink { from, to }
            | Self::WatchPlayback { from, to }
            | Self::Playback { from, to, .. }
            | Self::ControlPlayback { from, to, .. }
            | Self::Data { from, to, .. }
            | Self::Ack { from, to, .. } => (from, to),
            Self::PairRequest { .. }
            | Self::PairPreview { .. }
            | Self::PairAccept { .. }
            | Self::PairConfirmed { .. }
            | Self::PairCancel { .. }
            | Self::Offer { .. } => return false,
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
    encoder.try_finish()?;
    ensure!(
        encoder.total_in() <= MAX_DECODED,
        "Device sync item is too large"
    );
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
        // Keep library and profile updates moving while sending the newest listening weeks.
        for (&section, transfer) in pending.filter(|(section, _)| section.range().is_none()) {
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

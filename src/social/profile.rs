use crate::library::catalog::{Track, TrackData};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(crate) const FRIENDS_TOPIC: &str = "sona-friends-v1";
pub(crate) const PROFILE_TOPIC: &str = "sona-profile-v1";
pub(crate) const MAX_DURATION_MS: u64 = 24 * 60 * 60 * 1000;
const PROFILE_RENEW: u64 = 6 * 60 * 60 * 1000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Contact {
    pub(crate) local: Option<Approval>,
    pub(crate) remote: Option<Approval>,
    pub(crate) dismissed: bool,
    pub profile: Option<(u64, Arc<Profile>)>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) scoped_profile: bool,
}

impl Contact {
    pub(crate) fn merge(&mut self, other: Self) {
        let previous = self.profile_consent();
        let other_consent = other.profile_consent();
        if other
            .local
            .as_ref()
            .is_some_and(|new| self.local.as_ref().is_none_or(|old| new.at > old.at))
        {
            self.local = other.local;
            self.dismissed = other.dismissed;
        }
        if other
            .remote
            .as_ref()
            .is_some_and(|new| self.remote.as_ref().is_none_or(|old| new.at > old.at))
        {
            if let Some(remote) = &other.remote
                && !remote.approved
                && self
                    .local
                    .as_ref()
                    .is_some_and(|local| local.at <= remote.at)
            {
                self.local = None;
            }
            self.remote = other.remote;
            self.dismissed = other.dismissed;
        }
        if let (Some(local), Some(remote)) = (&self.local, &self.remote)
            && !remote.approved
            && local.approved
            && local.at <= remote.at
        {
            self.local = None;
        }
        let consent = self.profile_consent();
        self.scoped_profile |= other.scoped_profile;
        if consent != previous {
            self.profile = None;
        }
        if let Some((at, profile)) = other.profile
            && consent.is_some()
            && consent == other_consent
            && self.profile.as_ref().is_none_or(|(old, _)| at > *old)
            && profile.valid()
        {
            self.profile = Some((at, profile));
        }
    }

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

    pub(crate) fn profile_request(&self, now: u64) -> u64 {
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

    pub(crate) fn profile_consent(&self) -> Option<ProfileConsent> {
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

    pub(crate) fn accepts_profile(&self, at: u64, update: &ProfileUpdate) -> bool {
        let Some(consent) = self.profile_consent() else {
            return false;
        };
        at >= consent.recipient
            && update.consent.map_or(!self.scoped_profile, |pair| {
                pair.sender == consent.recipient && pair.recipient == consent.sender
            })
            && self.profile.as_ref().is_none_or(|(newest, _)| at > *newest)
    }

    pub(crate) fn receive_profile(&mut self, at: u64, update: ProfileUpdate) {
        if self.accepts_profile(at, &update) {
            self.scoped_profile |= update.consent.is_some();
            self.profile = Some((at, update.profile));
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Approval {
    pub(crate) at: u64,
    pub(crate) approved: bool,
    pub(crate) name: String,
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

    pub(crate) fn valid(&self) -> bool {
        self.video.as_deref().is_none_or(video_id)
            && self.title.len() <= 144
            && self.artist.len() <= 112
            && u64::from(self.duration) * 1000 <= MAX_DURATION_MS
    }
}

pub(crate) fn video_id(id: &str) -> bool {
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
pub(crate) struct ProfileConsent {
    pub(crate) sender: u64,
    pub(crate) recipient: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ProfileUpdate {
    #[serde(flatten)]
    pub(crate) profile: Arc<Profile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) consent: Option<ProfileConsent>,
}

impl Profile {
    pub(crate) fn fit(mut self) -> Self {
        let fits = |profile: &Self| {
            serde_json::to_vec(profile)
                .is_ok_and(|bytes| bytes.len() < crate::transport::MAX_PAYLOAD - 160)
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

    pub(crate) fn valid(&self) -> bool {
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

pub(crate) fn image_preview(
    bytes: &[u8],
    width: u32,
    height: u32,
    position: [f32; 2],
    budget: usize,
) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{codecs::jpeg::JpegEncoder, imageops::FilterType};
    let Ok(image) = image::load_from_memory(bytes) else {
        return String::new();
    };
    let (w, h) = (image.width(), image.height());
    let crop_w = w.min((u64::from(h) * u64::from(width) / u64::from(height)).max(1) as u32);
    let crop_h = h.min((u64::from(w) * u64::from(height) / u64::from(width)).max(1) as u32);
    let origin = |size, crop, center: f32| {
        ((size as f32 * center - crop as f32 / 2.).clamp(0., (size - crop) as f32)) as u32
    };
    let scaled = image
        .crop_imm(
            origin(w, crop_w, position[0]),
            origin(h, crop_h, position[1]),
            crop_w,
            crop_h,
        )
        .resize_exact(width, height, FilterType::Triangle)
        .to_rgb8();
    let mut encoded = Vec::new();
    for quality in [60, 38, 20] {
        encoded.clear();
        if JpegEncoder::new_with_quality(&mut encoded, quality)
            .encode(
                scaled.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgb8,
            )
            .is_ok()
            && encoded.len().div_ceil(3) * 4 <= budget
        {
            return STANDARD.encode(&encoded);
        }
    }
    String::new()
}

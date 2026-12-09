use super::{Body, Packet, ProfileConsent, SharedTrack, unix_time_ms};
use crate::library::{ProfileImageBytes, ThemePreset};
use anyhow::{Context as _, Result, ensure};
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
pub(super) const MAX_ATTACHMENT: usize = 512 * 1024;
const PART_BYTES: usize = 12 * 1024;
const MAX_PARTS: usize = MAX_ATTACHMENT.div_ceil(PART_BYTES);
pub(super) const MAX_PENDING: usize = 8;
pub(super) const MAX_INBOX: usize = 12;
const MAX_THEME_NAME_BYTES: usize = 256;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SongNote {
    pub track: SharedTrack,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<SongHighlight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform: Option<Arc<crate::playback::waveform::Waveform>>,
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
    pub(super) fn valid(&self) -> bool {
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
                    && waveform.peaks.len() == crate::playback::waveform::WAVEFORM_BARS
                    && u64::from(waveform.duration_ms) <= u64::from(self.track.duration) * 1_000
            })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SharePart {
    pub id: u64,
    pub index: u8,
    pub count: u8,
    pub(super) consent: ProfileConsent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) song: Option<SongNote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) theme: Option<ThemePreset>,
    #[serde(default, skip_serializing_if = "ProfileImageBytes::is_empty")]
    pub(super) media: ProfileImageBytes,
}

impl SharePart {
    pub fn valid(&self) -> bool {
        let len = self.media.bytes().len();
        let content_valid = match (&self.song, &self.theme) {
            (Some(song), None) => self.index == 0 && song.valid(),
            (None, Some(theme)) => {
                self.index == 0
                    && self.count == 1
                    && len == 0
                    && validate_theme_share(theme).is_ok()
            }
            (None, None) => self.index != 0,
            (Some(_), Some(_)) => false,
        };
        self.index < self.count
            && usize::from(self.count) <= MAX_PARTS
            && content_valid
            && len <= PART_BYTES
            && (self.index + 1 == self.count || len == PART_BYTES)
            && (self.count == 1 || len > 0)
            && (usize::from(self.index) * PART_BYTES + len <= MAX_ATTACHMENT)
    }
}

pub(super) fn validate_theme_share(theme: &ThemePreset) -> Result<()> {
    ensure!(
        theme.name.len() <= MAX_THEME_NAME_BYTES,
        "Use a shorter theme name to share this theme."
    );
    let validated = ThemePreset::new(&theme.name, theme.colors)?;
    ensure!(validated.name == theme.name, "Invalid theme name");
    Ok(())
}

pub(crate) enum ShareContent {
    Song(SongNote),
    Theme(ThemePreset),
}

impl ShareContent {
    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Song(_) => "song",
            Self::Theme(_) => "theme",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PendingShare {
    pub(super) peer: PublicKey,
    pub(super) parts: Vec<Arc<Packet>>,
}

impl PendingShare {
    pub(super) fn new(
        peer: PublicKey,
        consent: ProfileConsent,
        content: ShareContent,
        media: &[u8],
    ) -> Self {
        let id = fastrand::u64(..);
        let at = unix_time_ms();
        let count = media.len().div_ceil(PART_BYTES).max(1) as u8;
        let parts = (0..count)
            .map(|index| {
                let start = usize::from(index) * PART_BYTES;
                let end = (start + PART_BYTES).min(media.len());
                let (song, theme) = match (&content, index) {
                    (ShareContent::Song(song), 0) => (Some(song.clone()), None),
                    (ShareContent::Theme(theme), 0) => (None, Some(theme.clone())),
                    _ => (None, None),
                };
                Arc::new(Packet {
                    at,
                    body: Body::Share(SharePart {
                        id,
                        index,
                        count,
                        consent,
                        song,
                        theme,
                        media: Arc::<[u8]>::from(&media[start..end]).into(),
                    }),
                })
            })
            .collect();
        Self { peer, parts }
    }

    pub(super) fn first(&self) -> Option<(&Packet, &SharePart)> {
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

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ReceivedTheme {
    pub peer: PublicKey,
    pub id: u64,
    pub at: u64,
    pub sender: String,
    pub theme: ThemePreset,
    pub unread: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Shares {
    pub inbox: Vec<Arc<ReceivedShare>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub themes: Vec<Arc<ReceivedTheme>>,
    pub(super) seen: VecDeque<(PublicKey, u64, u64)>,
    pub(super) outgoing: Vec<PendingShare>,
}

impl Shares {
    pub fn is_empty(&self) -> bool {
        self.inbox.is_empty()
            && self.themes.is_empty()
            && self.seen.is_empty()
            && self.outgoing.is_empty()
    }

    pub(crate) fn unread(&self) -> bool {
        self.inbox.iter().any(|share| share.unread) || self.themes.iter().any(|share| share.unread)
    }

    pub(super) fn seen(&self, peer: PublicKey, id: u64) -> bool {
        self.seen
            .iter()
            .any(|&(key, seen, _)| key == peer && seen == id)
    }

    pub(super) fn mark_seen(&mut self, peer: PublicKey, id: u64, at: u64) -> bool {
        if self.seen(peer, id) {
            return false;
        }
        self.seen.push_back((peer, id, at));
        true
    }

    pub(super) fn drop_outgoing(&mut self, peer: PublicKey) {
        self.outgoing.retain(|share| share.peer != peer);
    }
}

pub(crate) struct Assembly {
    pub(super) at: u64,
    pub(super) consent: ProfileConsent,
    pub(super) missing: usize,
    pub(super) parts: Vec<Option<SharePart>>,
}

impl Assembly {
    pub(super) fn new(at: u64, part: &SharePart) -> Self {
        Self {
            at,
            consent: part.consent,
            missing: usize::from(part.count),
            parts: vec![None; usize::from(part.count)],
        }
    }

    pub(super) fn insert(&mut self, at: u64, part: SharePart) {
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

    pub(super) fn received(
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

    pub(super) fn received_theme(
        &self,
        peer: PublicKey,
        id: u64,
        sender: &str,
        unread: bool,
    ) -> Option<ReceivedTheme> {
        let theme = self.parts.first()?.as_ref()?.theme.clone()?;
        Some(ReceivedTheme {
            peer,
            id,
            at: self.at,
            sender: sender.to_owned(),
            theme,
            unread,
        })
    }
}

#[derive(Default)]
pub(crate) struct ShareParts(pub(super) HashMap<(PublicKey, u64), Assembly>);

impl ShareParts {
    pub(super) fn drop_peer(&mut self, peer: PublicKey) {
        self.0.retain(|&(key, _), _| key != peer);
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

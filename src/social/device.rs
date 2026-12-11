use super::{Body, Contact, Desk, Packet, PublicKey, SecretKey, protect, relay};
use crate::{
    core::app::Dialog,
    device_sync::{
        self as sync, Art, DevicePlatform, History, Playback, PlaybackAction, Section, Settings,
        Wire,
    },
    library::{
        Library, Listen, ListenerBanner, PlaybackSpan, Playlist, PlaylistCover, Repeat, ShuffleMode,
    },
    playback::player::Message,
    transport,
};
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::{Either, select};
use gpui::{Context, PromptLevel, Task, Window};
use nostr::prelude::Keys;
use qrcode::{Color, QrCode};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum QrPairingStage {
    Connecting,
    WaitingForScan,
    WaitingForChoice,
    Handshaking,
    Expired,
}

pub(crate) struct QrPairing {
    pub generation: u64,
    pub created: u64,
    pub desktop: u64,
    pub token: [u8; 8],
    pub code: String,
    pub width: usize,
    pub modules: Arc<[bool]>,
    pub stage: QrPairingStage,
    claimed: Option<(PublicKey, u64)>,
    preview: sync::ProfilePreview,
    service: Option<transport::Service<Packet>>,
    reader: Option<Task<()>>,
}

pub(crate) struct DeviceQrView<'a> {
    pub width: usize,
    pub modules: &'a [bool],
    pub stage: QrPairingStage,
    pub remaining_secs: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProfileChoice {
    pub use_local_identity: bool,
    pub use_local_name: bool,
    pub use_local_art: bool,
}

pub(crate) struct DeviceProfileChoiceView<'a> {
    pub local: &'a sync::ProfilePreview,
    pub remote: &'a sync::ProfilePreview,
    pub choice: ProfileChoice,
    pub waiting_confirm: bool,
    pub identity_differs: bool,
    pub name_differs: bool,
    pub art_differs: bool,
}

#[derive(Default)]
pub(super) struct Device {
    sync: sync::Sync,
    pending: Option<(u64, PublicKey, Wire)>,
    pending_choice: Option<(bool, bool, bool)>,
    qr: Option<QrPairing>,
    qr_generation: u64,
    join: Option<DeviceJoin>,
    collections: bool,
    watch_at: Option<(u64, Instant)>,
    playback_session: Option<u64>,
    playback: Option<Arc<Packet>>,
    last_command: Option<(u64, u64, bool)>,
    work: Option<Task<()>>,
    built: Option<Instant>,
    pub hint: Option<&'static str>,
}

struct DeviceJoin {
    created: u64,
    local: u64,
    host: u64,
    host_peer: PublicKey,
    token: [u8; 8],
    local_preview: sync::ProfilePreview,
    remote_preview: Option<sync::ProfilePreview>,
    choice: Option<ProfileChoice>,
    waiting_confirm: bool,
    service: transport::Service<Packet>,
    _reader: Task<()>,
}

impl super::Preferences {
    pub(crate) fn touch_device_name(&mut self) {
        if let Some(device) = &mut self.device {
            device.name_at = sync::now().max(device.name_at.saturating_add(1));
        }
    }

    pub(crate) fn touch_device_art(&mut self) {
        if let Some(device) = &mut self.device {
            device.art_at = sync::now().max(device.art_at.saturating_add(1));
        }
    }
}

impl Library {
    fn sync_playlists(&self) -> Vec<sync::Playlist> {
        self.playlists
            .iter()
            .map(|playlist| sync::Playlist {
                id: playlist.sync_id,
                name: playlist.name.clone(),
                tracks: playlist.tracks.clone(),
                favorite: playlist.favorite,
                cover: playlist.cover.sync_bytes(),
            })
            .collect()
    }

    pub(crate) fn capture_collection_edits(&mut self, changed: bool) {
        let Some(device) = self.social.device.as_ref() else {
            return;
        };
        if !changed && self.social.collection_edits.is_some() {
            return;
        }
        let local = device.local;
        if self.playlists.iter().any(|playlist| playlist.sync_id == 0) {
            for playlist in self
                .playlists
                .iter_mut()
                .filter(|playlist| playlist.sync_id == 0)
            {
                playlist.sync_id = sync::playlist_id();
            }
        }
        let playlists = self.sync_playlists();
        let edits = Arc::make_mut(&mut self.social)
            .collection_edits
            .get_or_insert_with(Default::default);
        Arc::make_mut(edits).capture(local, &self.liked, &playlists);
    }

    fn merge_collection(&mut self, incoming: sync::Collection) -> Result<bool> {
        let mut liked = self.liked.to_vec();
        let mut playlists = self.sync_playlists();
        let mut edits = self.social.collection_edits.clone().unwrap_or_default();
        if !Arc::make_mut(&mut edits).merge(&mut liked, &mut playlists, incoming)? {
            return Ok(false);
        }
        let existing: BTreeMap<_, _> = self
            .playlists
            .iter()
            .map(|playlist| (playlist.sync_id, playlist))
            .collect();
        let mut last_id = self
            .playlists
            .iter()
            .map(|playlist| playlist.id)
            .max()
            .unwrap_or(0);
        let playlists = playlists
            .into_iter()
            .map(|playlist| {
                let old = existing.get(&playlist.id);
                let id = if let Some(old) = old {
                    old.id
                } else {
                    last_id = last_id
                        .checked_add(1)
                        .ok_or_else(|| anyhow::anyhow!("Too many playlists"))?;
                    last_id
                };
                let cover = old
                    .filter(|old| old.cover.sync_bytes().bytes() == playlist.cover.bytes())
                    .map_or_else(
                        || PlaylistCover::from_sync(playlist.cover),
                        |old| old.cover.clone(),
                    );
                Ok(Playlist {
                    id,
                    sync_id: playlist.id,
                    name: playlist.name,
                    tracks: playlist.tracks,
                    favorite: playlist.favorite,
                    cover,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if liked != *self.liked {
            self.liked = liked.into();
        }
        self.playlists = playlists.into();
        Arc::make_mut(&mut self.social).collection_edits = Some(edits);
        Ok(true)
    }
}

fn snapshot(
    library: &Library,
    state: &Settings,
    collections: bool,
) -> Result<(BTreeMap<Section, Vec<u8>>, bool)> {
    let own = &library.listener;
    let art = Art {
        avatar: STANDARD.encode(own.avatar.bytes()),
        banner: match own.active_banner() {
            ListenerBanner::Uploaded => STANDARD.encode(own.banner.bytes()),
            ListenerBanner::Collage => STANDARD.encode(own.banner_collage.bytes()),
            ListenerBanner::Default => String::new(),
        },
        position: if own.active_banner() == ListenerBanner::Uploaded {
            own.banner_position.unwrap_or([0.5; 2])
        } else {
            [0.5; 2]
        }
        .map(|value| (value.clamp(0., 1.) * 10_000.).round() as u16),
        at: state.art_at,
    };
    let mut snapshot = BTreeMap::new();
    snapshot.insert(
        Section::NAME,
        sync::encode(&(state.name_at, &own.username))?,
    );
    if !state.art_from_peer && (!state.two_way_art || state.art_at > 0) {
        snapshot.insert(Section::ART, sync::encode(&art)?);
    }
    let contacts = &library.social.contacts;
    snapshot.insert(Section::FRIENDS, sync::encode(contacts)?);
    if state.themes_requested {
        let current = crate::library::ThemeColors::capture(
            library.theme,
            library.custom_theme,
            library.dark_accent,
        );
        snapshot.insert(
            Section::THEMES,
            sync::encode(&sync::Themes {
                current,
                presets: library.theme_presets.to_vec(),
            })?,
        );
    }
    let mut collection_too_large = false;
    if collections && let Some(edits) = &library.social.collection_edits {
        match sync::encode(&edits.snapshot(&library.liked, &library.sync_playlists())) {
            Ok(bytes) => {
                snapshot.insert(Section::COLLECTION, bytes);
            }
            Err(_) => collection_too_large = true,
        }
    }
    let mut history: BTreeMap<Section, History> = BTreeMap::new();
    for listen in own.listens.iter().filter(|listen| listen.origin == 0) {
        let at = listen.played_at.saturating_mul(1000);
        if let Some(track) = own.tracks.get(listen.track_id.as_ref()) {
            let week = history.entry(Section::history(at)).or_default();
            week.tracks
                .entry(track.id.clone())
                .or_insert_with(|| track.clone());
            week.listens.push((track.id.clone(), at));
        }
    }
    for span in own.playback_time.iter().filter(|span| span.origin == 0) {
        if let Some(track) = own.tracks.get(span.track_id.as_ref()) {
            let week = history.entry(Section::history(span.start_ms)).or_default();
            week.tracks
                .entry(track.id.clone())
                .or_insert_with(|| track.clone());
            week.spans.push((
                track.id.clone(),
                span.start_ms,
                span.end_ms,
                span.played_ms
                    .min(span.end_ms.saturating_sub(span.start_ms)),
            ));
        }
    }
    for (week, mut data) in history {
        data.listens.sort_unstable();
        data.spans.retain(|span| span.3 != 0);
        data.spans.sort_unstable();
        snapshot.insert(week, sync::encode(&data)?);
    }
    Ok((snapshot, collection_too_large))
}

fn local_profile_preview(library: &Library, identity: Option<PublicKey>) -> sync::ProfilePreview {
    let own = &library.listener;
    let trimmed = own.username.trim();
    let name = if trimmed.is_empty() {
        String::new()
    } else {
        super::label(trimmed, 40)
    };
    let has_art = !own.avatar.is_empty() || own.active_banner() == ListenerBanner::Uploaded;
    let avatar = super::image_preview(&own.avatar.bytes(), 56, 56, [0.5, 0.5], 2400);
    let banner = match own.active_banner() {
        ListenerBanner::Uploaded => super::image_preview(
            &own.banner.bytes(),
            232,
            66,
            own.banner_position.unwrap_or([0.5, 0.5]),
            5600,
        ),
        ListenerBanner::Collage => {
            super::image_preview(&own.banner_collage.bytes(), 232, 66, [0.5, 0.5], 5600)
        }
        ListenerBanner::Default => String::new(),
    };
    let friends = library
        .social
        .contacts
        .values()
        .filter(|contact| contact.mutual())
        .count()
        .min(usize::from(u16::MAX)) as u16;
    sync::ProfilePreview {
        name,
        avatar,
        banner,
        friends,
        playlists: library.playlists.len().min(usize::from(u16::MAX)) as u16,
        liked: library.liked.len().min(usize::from(u16::MAX)) as u16,
        listens: library.listener.listens.len().min(u32::MAX as usize) as u32,
        has_identity: !library.social.identity.is_empty(),
        has_social_data: !library.social.contacts.is_empty() || !library.social.shares.is_empty(),
        has_art,
        identity,
    }
}

fn profiles_conflict(a: &sync::ProfilePreview, b: &sync::ProfilePreview) -> bool {
    if !a.has_profile() || !b.has_profile() {
        return false;
    }
    let identity_differs = (a.identity.is_none() || b.identity.is_none() || a.identity != b.identity)
        && (a.has_social_data || b.has_social_data);
    let name_differs = !a.name.trim().is_empty()
        && !b.name.trim().is_empty()
        && a.name.trim() != b.name.trim();
    let art_differs = a.has_art && b.has_art && (a.avatar != b.avatar || a.banner != b.banner);
    identity_differs || name_differs || art_differs
}

fn build_offer(
    identity: &[u8],
    desktop: u64,
    phone: u64,
    two_way_art: bool,
    host_has_art: bool,
    host_has_name: bool,
) -> Result<Wire> {
    let mut plain = protect(identity, false)?;
    let secret = SecretKey::from_slice(&plain);
    plain.fill(0);
    Ok(Wire::Offer {
        desktop,
        phone,
        secret: secret?.as_secret_bytes().try_into()?,
        two_way_art,
        host_has_art,
        host_has_name,
    })
}

impl Desk {
    pub(crate) fn linked_device(&self) -> Option<(u64, DevicePlatform)> {
        let state = self
            .library
            .data
            .social
            .device
            .as_ref()
            .filter(|state| state.peer != 0)?;
        let platform = state
            .peer_platform
            .unwrap_or(if state.two_way_art || state.art_from_peer {
                DevicePlatform::Computer
            } else {
                DevicePlatform::Android
            });
        Some((state.peer, platform))
    }

    pub(crate) fn unlink_device(&mut self, peer: u64, cx: &mut Context<Self>) {
        if self.clear_device_link(peer, true, cx) {
            self.dialog = Some(Dialog::DeviceSync);
        }
        cx.notify();
    }

    fn clear_device_link(&mut self, peer: u64, notify_peer: bool, cx: &mut Context<Self>) -> bool {
        let Some(link) = self
            .library
            .data
            .social
            .device
            .as_ref()
            .filter(|state| state.peer == peer && peer != 0)
        else {
            return false;
        };
        let binding = (link.local, link.peer);
        if self.edit(|library| {
            let prefs = Arc::make_mut(&mut library.social);
            let Some(state) = prefs.device.take_if(|state| (state.local, state.peer) == binding)
            else {
                return Ok(false);
            };
            if notify_peer {
                prefs.device_unlinks.record(&state, sync::now());
            }
            prefs.collection_edits = None;
            Ok(true)
        }) != Some(true)
        {
            cx.notify();
            return false;
        }
        self.social.device = Device {
            qr_generation: self.social.device.qr_generation.wrapping_add(1),
            ..Device::default()
        };
        self.publish_social();
        self.show_action_notice("Device unlinked", cx);
        cx.notify();
        true
    }

    pub(crate) fn device_status(&self) -> &'static str {
        if let Some(hint) = self.social.device.hint {
            return hint;
        }
        match &self.library.data.social.device {
            Some(state) if state.confirmed && !self.library.data.social.enabled => {
                "Sync is paused while Friends is off."
            }
            Some(state) if state.confirmed && self.social.connected => "Device linked. Sync is on.",
            Some(state) if state.confirmed => "Device linked. Connecting to relays…",
            Some(_) => "Waiting for the other computer to confirm the link…",
            None => "Link another computer or an Android phone.",
        }
    }

    pub(crate) fn device_qr(&self) -> Option<DeviceQrView<'_>> {
        let qr = self.social.device.qr.as_ref()?;
        let elapsed = sync::now().saturating_sub(qr.created);
        let remaining_secs = sync::PAIR_TTL.saturating_sub(elapsed).div_ceil(1000);
        Some(DeviceQrView {
            width: qr.width,
            modules: &qr.modules,
            stage: qr.stage,
            remaining_secs,
        })
    }

    pub(crate) fn device_profile_choice(&self) -> Option<DeviceProfileChoiceView<'_>> {
        let join = self.social.device.join.as_ref()?;
        let remote = join.remote_preview.as_ref()?;
        let choice = join.choice?;
        let local = &join.local_preview;
        let identity_differs = (local.identity.is_none()
            || remote.identity.is_none()
            || local.identity != remote.identity)
            && (local.has_social_data || remote.has_social_data);
        let name_differs = !local.name.trim().is_empty()
            && !remote.name.trim().is_empty()
            && local.name.trim() != remote.name.trim();
        let art_differs = (local.has_art || remote.has_art)
            && (local.avatar != remote.avatar || local.banner != remote.banner);
        Some(DeviceProfileChoiceView {
            local,
            remote,
            choice,
            waiting_confirm: join.waiting_confirm,
            identity_differs,
            name_differs,
            art_differs,
        })
    }

    pub(crate) fn select_profile_card(&mut self, use_local: bool, cx: &mut Context<Self>) {
        let Some(join) = self.social.device.join.as_mut() else {
            return;
        };
        if join.waiting_confirm {
            return;
        }
        let Some(remote) = &join.remote_preview else {
            return;
        };
        let local = &join.local_preview;
        join.choice = Some(ProfileChoice {
            use_local_identity: use_local,
            use_local_name: if local.name.trim().is_empty() != remote.name.trim().is_empty() {
                !local.name.trim().is_empty()
            } else {
                use_local
            },
            use_local_art: if local.has_art != remote.has_art {
                local.has_art
            } else {
                use_local
            },
        });
        cx.notify();
    }

    pub(crate) fn set_profile_choice_identity(&mut self, use_local: bool, cx: &mut Context<Self>) {
        if let Some(join) = self.social.device.join.as_mut()
            && !join.waiting_confirm
            && let Some(choice) = join.choice.as_mut()
        {
            choice.use_local_identity = use_local;
            cx.notify();
        }
    }

    pub(crate) fn set_profile_choice_name(&mut self, use_local: bool, cx: &mut Context<Self>) {
        if let Some(join) = self.social.device.join.as_mut()
            && !join.waiting_confirm
            && let Some(choice) = join.choice.as_mut()
        {
            choice.use_local_name = use_local;
            cx.notify();
        }
    }

    pub(crate) fn set_profile_choice_art(&mut self, use_local: bool, cx: &mut Context<Self>) {
        if let Some(join) = self.social.device.join.as_mut()
            && !join.waiting_confirm
            && let Some(choice) = join.choice.as_mut()
        {
            choice.use_local_art = use_local;
            cx.notify();
        }
    }

    pub(crate) fn cancel_profile_choice(&mut self, cx: &mut Context<Self>) {
        if let Some(join) = &self.social.device.join
            && join.remote_preview.is_some()
            && !join.waiting_confirm
        {
            join.service.outbox.send_replace(vec![(
                join.host_peer,
                Arc::new(Packet {
                    at: sync::now(),
                    body: Body::Device(Wire::PairCancel {
                        desktop: join.host,
                        phone: join.local,
                        token: join.token,
                    }),
                }),
            )]);
        }
        self.stop_device_qr();
        self.social.device.hint = None;
        self.feedback.clear();
        cx.notify();
    }

    pub(crate) fn confirm_profile_choice(&mut self, cx: &mut Context<Self>) {
        let Some(join) = self.social.device.join.as_mut() else {
            return;
        };
        if join.waiting_confirm {
            return;
        }
        let (Some(remote), Some(choice)) = (&join.remote_preview, join.choice) else {
            return;
        };
        let identity_differs =
            join.local_preview.identity.is_none() || join.local_preview.identity != remote.identity;
        let secret = if choice.use_local_identity && identity_differs {
            let Ok(mut plain) = protect(&self.library.data.social.identity, false) else {
                self.feedback = "Couldn’t open your Friends identity.".into();
                cx.notify();
                return;
            };
            let key: Result<[u8; 32], _> = plain.as_slice().try_into();
            plain.fill(0);
            let Ok(key) = key else {
                self.feedback = "Couldn’t open your Friends identity.".into();
                cx.notify();
                return;
            };
            Some(key)
        } else {
            None
        };
        join.waiting_confirm = true;
        join.service.outbox.send_replace(vec![(
            join.host_peer,
            Arc::new(Packet {
                at: sync::now(),
                body: Body::Device(Wire::PairAccept {
                    desktop: join.host,
                    phone: join.local,
                    token: join.token,
                    secret,
                    keep_host_name: !choice.use_local_name,
                    keep_host_art: !choice.use_local_art,
                }),
            }),
        )]);
        self.social.device.hint = Some("Finishing the device link…");
        self.feedback.clear();
        cx.notify();
    }

    pub(crate) fn open_device_sync(&mut self, cx: &mut Context<Self>) {
        self.feedback.clear();
        self.dialog = Some(Dialog::DeviceSync);
        if self.linked_device().is_none() {
            self.start_device_qr(cx);
        }
        cx.notify();
    }

    pub(crate) fn joining_computer(&self) -> bool {
        self.social.device.join.is_some()
    }

    pub(crate) fn close_device_sync(&mut self) {
        if let Some(join) = &self.social.device.join
            && join.remote_preview.is_some()
            && !join.waiting_confirm
        {
            join.service.outbox.send_replace(vec![(
                join.host_peer,
                Arc::new(Packet {
                    at: sync::now(),
                    body: Body::Device(Wire::PairCancel {
                        desktop: join.host,
                        phone: join.local,
                        token: join.token,
                    }),
                }),
            )]);
        }
        self.stop_device_qr();
        if matches!(self.dialog, Some(Dialog::DeviceSync)) {
            self.dialog = None;
            self.feedback.clear();
        }
    }

    pub(crate) fn stop_device_qr(&mut self) {
        self.social.device.join = None;
        self.social.device.qr = None;
        self.social.device.qr_generation = self.social.device.qr_generation.wrapping_add(1);
    }

    pub(crate) fn copy_device_qr(&mut self, cx: &mut Context<Self>) {
        let Some(qr) = &self.social.device.qr else {
            return;
        };
        if qr.stage == QrPairingStage::Expired {
            self.feedback = "Create a new QR code first.".into();
            cx.notify();
            return;
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(qr.code.clone()));
        self.feedback.clear();
        self.show_action_notice("Pairing code copied", cx);
        cx.notify();
    }

    pub(crate) fn start_device_qr(&mut self, cx: &mut Context<Self>) {
        self.stop_device_qr();
        if !self.library.data.social.enabled {
            self.set_social_enabled(true, cx);
        }
        if self.social.service.is_none() || self.social.key.is_none() {
            self.stop_device_qr();
            self.social.device.hint =
                Some("Couldn’t open your Friends identity. Check the Friends setting.");
            cx.notify();
            return;
        }
        self.social.device.hint = None;
        let keys = Keys::generate();
        let desktop = self
            .library
            .data
            .social
            .device
            .as_ref()
            .map_or_else(|| fastrand::u64(1..), |state| state.local);
        let mut token = [0u8; 8];
        fastrand::fill(&mut token);
        let code = sync::qr_pairing_code(&keys.public_key(), desktop, token);
        let Ok(qr_matrix) = QrCode::new(code.as_bytes()) else {
            self.stop_device_qr();
            self.social.device.hint = Some("Couldn’t create a pairing QR code.");
            cx.notify();
            return;
        };
        let width = qr_matrix.width();
        let modules: Arc<[bool]> = qr_matrix
            .into_colors()
            .into_iter()
            .map(|color| color == Color::Dark)
            .collect();
        let generation = self.social.device.qr_generation.wrapping_add(1);
        self.social.device.qr_generation = generation;
        let (tx, rx) = async_channel::unbounded();
        let Ok(service) = relay::Service::start_pairing(keys, tx) else {
            self.stop_device_qr();
            self.social.device.hint = Some("Couldn’t connect to the sync relays.");
            cx.notify();
            return;
        };
        let reader = cx.spawn(async move |entity, cx| {
            while let Ok(event) = rx.recv().await {
                if entity
                    .update(cx, |desk, cx| desk.receive_device_qr(generation, event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.social.device.qr = Some(QrPairing {
            generation,
            created: sync::now(),
            desktop,
            token,
            code,
            width,
            modules,
            stage: QrPairingStage::Connecting,
            claimed: None,
            preview: local_profile_preview(&self.library.data, self.social.key),
            service: Some(service),
            reader: Some(reader),
        });
        cx.notify();
    }

    fn receive_device_qr(
        &mut self,
        generation: u64,
        event: super::NetworkEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(qr) = self
            .social
            .device
            .qr
            .as_mut()
            .filter(|qr| qr.generation == generation)
        else {
            return;
        };
        match event {
            super::NetworkEvent::Connected(connected) => {
                if !matches!(
                    qr.stage,
                    QrPairingStage::WaitingForChoice
                        | QrPairingStage::Handshaking
                        | QrPairingStage::Expired
                ) {
                    qr.stage = if connected {
                        QrPairingStage::WaitingForScan
                    } else {
                        QrPairingStage::Connecting
                    };
                    cx.notify();
                }
            }
            super::NetworkEvent::Incoming(
                peer,
                Packet {
                    at,
                    body:
                        Body::Device(Wire::PairRequest {
                            desktop,
                            phone,
                            token,
                            preview,
                        }),
                },
            ) => {
                if sync::now().saturating_sub(qr.created) >= sync::PAIR_TTL {
                    qr.stage = QrPairingStage::Expired;
                    qr.service = None;
                    qr.reader = None;
                    cx.notify();
                    return;
                }
                if at.saturating_add(sync::MINUTE) < qr.created
                    || desktop != qr.desktop
                    || phone == desktop
                    || !sync::token_matches(&qr.token, &token)
                    || qr.claimed.is_some_and(|claimed| claimed != (peer, phone))
                {
                    return;
                }
                qr.claimed = Some((peer, phone));
                if let Some(joiner_preview) = preview.as_ref()
                    && profiles_conflict(&qr.preview, joiner_preview)
                {
                    qr.stage = QrPairingStage::WaitingForChoice;
                    if let Some(service) = &qr.service {
                        service.outbox.send_replace(vec![(
                            peer,
                            Arc::new(Packet {
                                at: sync::now(),
                                body: Body::Device(Wire::PairPreview {
                                    desktop,
                                    phone,
                                    preview: qr.preview.clone(),
                                }),
                            }),
                        )]);
                    }
                    cx.notify();
                    return;
                }
                let two_way_art = preview.is_some();
                let keep_host_name = !qr.preview.name.trim().is_empty()
                    || !preview
                        .as_ref()
                        .is_some_and(|joiner| !joiner.name.trim().is_empty());
                let keep_host_art = qr.preview.has_art
                    || !two_way_art
                    || !preview.as_ref().is_some_and(|joiner| joiner.has_art);
                match build_offer(
                    &self.library.data.social.identity,
                    desktop,
                    phone,
                    two_way_art,
                    keep_host_art,
                    keep_host_name,
                ) {
                    Ok(offer) => {
                        self.social.device.pending = Some((sync::now(), peer, offer));
                        self.social.device.pending_choice =
                            Some((two_way_art, keep_host_name, keep_host_art));
                        if let Some(qr) = self
                            .social
                            .device
                            .qr
                            .as_mut()
                            .filter(|qr| qr.generation == generation)
                        {
                            qr.stage = QrPairingStage::Handshaking;
                        }
                        self.publish_social();
                    }
                    Err(_) => {
                        self.stop_device_qr();
                        self.close_device_sync();
                        self.social.device.hint =
                            Some("Couldn’t open your Friends identity. Check the Friends setting.");
                    }
                }
                cx.notify();
            }
            super::NetworkEvent::Incoming(
                peer,
                Packet {
                    at,
                    body: Body::Device(Wire::PairCancel {
                        desktop,
                        phone,
                        token,
                    }),
                },
            ) => {
                if at.saturating_add(sync::MINUTE) >= qr.created
                    && desktop == qr.desktop
                    && sync::token_matches(&qr.token, &token)
                    && qr.claimed == Some((peer, phone))
                    && qr.stage == QrPairingStage::WaitingForChoice
                {
                    qr.claimed = None;
                    qr.stage = QrPairingStage::WaitingForScan;
                    if let Some(service) = &qr.service {
                        service.outbox.send_replace(Vec::new());
                    }
                    cx.notify();
                }
            }
            super::NetworkEvent::Incoming(
                peer,
                Packet {
                    at,
                    body:
                        Body::Device(Wire::PairAccept {
                            desktop,
                            phone,
                            token,
                            mut secret,
                            keep_host_name,
                            keep_host_art,
                        }),
                },
            ) => {
                if sync::now().saturating_sub(qr.created) >= sync::PAIR_TTL {
                    secret.iter_mut().for_each(|s| s.fill(0));
                    qr.stage = QrPairingStage::Expired;
                    qr.service = None;
                    qr.reader = None;
                    cx.notify();
                    return;
                }
                if at.saturating_add(sync::MINUTE) < qr.created
                    || desktop != qr.desktop
                    || phone == desktop
                    || !sync::token_matches(&qr.token, &token)
                    || qr.claimed != Some((peer, phone))
                {
                    secret.iter_mut().for_each(|s| s.fill(0));
                    return;
                }
                if let Some(mut raw_secret) = secret.take() {
                    let parsed = SecretKey::from_slice(&raw_secret).map(Keys::new);
                    raw_secret.fill(0);
                    let Ok(keys) = parsed else { return };
                    let Ok(identity) = protect(keys.secret_key().as_secret_bytes(), true) else {
                        self.stop_device_qr();
                        self.close_device_sync();
                        self.social.device.hint = Some("Couldn’t save your Friends identity.");
                        cx.notify();
                        return;
                    };
                    let prefs = &self.library.data.social;
                    let matches_identity = self.social.key == Some(keys.public_key())
                        || protect(&prefs.identity, false).is_ok_and(|mut plain| {
                            let matches = plain == keys.secret_key().as_secret_bytes();
                            plain.fill(0);
                            matches
                        });
                    if self
                        .edit(move |library| {
                            let prefs = Arc::make_mut(&mut library.social);
                            if !matches_identity {
                                prefs.contacts.clear();
                                prefs.shares = Default::default();
                                prefs.collection_edits = None;
                                prefs.device_unlinks = Default::default();
                            }
                            prefs.identity = identity;
                            prefs.enabled = true;
                            if !keep_host_name {
                                Arc::make_mut(&mut library.listener).username.clear();
                            }
                            let name_at = if keep_host_name
                                && !library.listener.username.trim().is_empty()
                            {
                                sync::now().max(1)
                            } else {
                                0
                            };
                            let art_at = if keep_host_art {
                                sync::now().max(1)
                            } else {
                                0
                            };
                            let mut settings = if matches_identity
                                && prefs.device.as_ref().is_some_and(|state| {
                                    state.local == desktop && state.peer == phone
                                }) {
                                prefs.device.take().unwrap()
                            } else {
                                prefs.collection_edits = None;
                                Settings::default()
                            };
                            settings.local = desktop;
                            settings.peer = phone;
                            settings.confirmed = false;
                            settings.art_from_peer = false;
                            settings.two_way_art = true;
                            settings.name_at = name_at;
                            settings.art_at = art_at;
                            prefs.device = Some(settings);
                            Ok(())
                        })
                        .is_some()
                    {
                        let mut saved_qr = self.social.device.qr.take();
                        if let Some(qr) = saved_qr.as_mut() {
                            qr.stage = QrPairingStage::Handshaking;
                            if let Some(service) = &qr.service {
                                service.outbox.send_replace(vec![(
                                    peer,
                                    Arc::new(Packet {
                                        at: sync::now(),
                                        body: Body::Device(Wire::PairConfirmed { desktop, phone }),
                                    }),
                                )]);
                            }
                        }
                        if !matches_identity {
                            self.stop_social();
                        }
                        self.social.device.pending = None;
                        self.social.device.pending_choice = None;
                        self.social.device.qr = saved_qr;
                        self.start_social(cx);
                        self.publish_social();
                    }
                    cx.notify();
                    return;
                }

                match build_offer(
                    &self.library.data.social.identity,
                    desktop,
                    phone,
                    true,
                    keep_host_art,
                    keep_host_name,
                ) {
                    Ok(offer) => {
                        self.social.device.pending = Some((sync::now(), peer, offer));
                        self.social.device.pending_choice =
                            Some((true, keep_host_name, keep_host_art));
                        if let Some(qr) = self
                            .social
                            .device
                            .qr
                            .as_mut()
                            .filter(|qr| qr.generation == generation)
                        {
                            qr.stage = QrPairingStage::Handshaking;
                        }
                        self.publish_social();
                    }
                    Err(_) => {
                        self.stop_device_qr();
                        self.close_device_sync();
                        self.social.device.hint =
                            Some("Couldn’t open your Friends identity. Check the Friends setting.");
                    }
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub(crate) fn paste_device_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = cx.read_from_clipboard().and_then(|item| item.text());
        let Some(code) = code else {
            self.feedback = "Copy a current pairing code first.".into();
            cx.notify();
            return;
        };
        if let Some(target) = sync::qr_pairing_peer(&code) {
            let own_code = self
                .social
                .device
                .qr
                .as_ref()
                .is_some_and(|qr| qr.desktop == target.1)
                || self
                    .library
                    .data
                    .social
                    .device
                    .as_ref()
                    .is_some_and(|state| state.local == target.1);
            if own_code {
                self.feedback = "Copy the pairing code from the other computer.".into();
                cx.notify();
            } else if self.library.data.social.device.is_some() {
                let generation = self.social.device.qr_generation;
                let answer = window.prompt(
                    PromptLevel::Warning,
                    "Switch linked device?",
                    Some("This switches the linked device on both computers. Playlists, liked songs, and listening history will merge, and you can choose which profile to keep if they differ."),
                    &["Continue", "Cancel"],
                    cx,
                );
                cx.spawn(async move |entity, cx| {
                    if answer.await.ok() == Some(0) {
                        let _ = entity.update(cx, |desk, cx| {
                            if matches!(desk.dialog, Some(Dialog::DeviceSync))
                                && desk.social.device.qr_generation == generation
                            {
                                desk.join_computer(target, cx);
                            }
                        });
                    }
                })
                .detach();
            } else {
                self.join_computer(target, cx);
            }
        } else if let Some((peer, phone)) = sync::pairing_peer(&code) {
            self.link_phone(peer, phone, cx);
        } else {
            self.feedback = "Copy a current Sona pairing code from the other device.".into();
            cx.notify();
        }
    }

    fn join_computer(
        &mut self,
        (peer, host, token): (PublicKey, u64, [u8; 8]),
        cx: &mut Context<Self>,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let Ok(service) = relay::Service::start_pairing(Keys::generate(), tx) else {
            self.feedback = "Couldn’t connect to the sync relays.".into();
            cx.notify();
            return;
        };
        self.stop_device_qr();
        self.social.device.pending = None;
        self.social.device.pending_choice = None;
        let generation = self.social.device.qr_generation;
        let created = sync::now();
        let local = self
            .library
            .data
            .social
            .device
            .as_ref()
            .map(|state| state.local)
            .filter(|&id| id != 0 && id != host)
            .unwrap_or_else(|| loop {
                let id = fastrand::u64(1..);
                if id != host {
                    break id;
                }
            });
        let local_preview = local_profile_preview(&self.library.data, self.social.key);
        service.outbox.send_replace(vec![(
            peer,
            Arc::new(Packet {
                at: created,
                body: Body::Device(Wire::PairRequest {
                    desktop: host,
                    phone: local,
                    token,
                    preview: Some(local_preview.clone()),
                }),
            }),
        )]);
        let reader = cx.spawn(async move |entity, cx| {
            let mut timeout = Box::pin(cx.background_executor().timer(Duration::from_millis(sync::PAIR_TTL)));
            loop {
                match select(Box::pin(rx.recv()), timeout.as_mut()).await {
                    Either::Left((Ok(super::NetworkEvent::Incoming(sender, packet)), _)) => {
                        if entity.update(cx, |desk, cx| desk.receive_computer_packet(generation, sender, packet, cx)).is_err() {
                            break;
                        }
                    }
                    Either::Left((Ok(_), _)) => {}
                    _ => {
                        let _ = entity.update(cx, |desk, cx| {
                            if desk.social.device.qr_generation == generation {
                                desk.stop_device_qr();
                                desk.social.device.hint = Some("Connection timed out. Copy a new pairing code from the other computer.");
                                cx.notify();
                            }
                        });
                        break;
                    }
                }
            }
        });
        self.social.device.join = Some(DeviceJoin {
            created,
            local,
            host,
            host_peer: peer,
            token,
            local_preview,
            remote_preview: None,
            choice: None,
            waiting_confirm: false,
            service,
            _reader: reader,
        });
        self.social.device.hint =
            Some("Waiting for the other computer. Keep its Device Sync window open.");
        self.feedback.clear();
        cx.notify();
    }

    fn receive_computer_packet(
        &mut self,
        generation: u64,
        sender: PublicKey,
        packet: Packet,
        cx: &mut Context<Self>,
    ) {
        if self.social.device.qr_generation != generation
            || !matches!(self.dialog, Some(Dialog::DeviceSync))
        {
            return;
        }
        let Some(join) = self.social.device.join.as_mut() else {
            return;
        };
        if packet.at.saturating_add(sync::MINUTE) < join.created
            || sync::now().saturating_sub(join.created) >= sync::PAIR_TTL
        {
            return;
        }
        match packet.body {
            Body::Device(Wire::PairPreview {
                desktop,
                phone,
                preview,
            }) => {
                if sender != join.host_peer
                    || (desktop, phone) != (join.host, join.local)
                    || join.remote_preview.is_some()
                {
                    return;
                }
                let local = &join.local_preview;
                let prefer_local = (local.friends, local.listens, local.playlists)
                    > (preview.friends, preview.listens, preview.playlists);
                let use_local_name = if local.name.trim().is_empty() != preview.name.trim().is_empty() {
                    !local.name.trim().is_empty()
                } else {
                    prefer_local
                };
                let use_local_art = if local.has_art != preview.has_art {
                    local.has_art
                } else {
                    prefer_local
                };
                join.choice = Some(ProfileChoice {
                    use_local_identity: prefer_local,
                    use_local_name,
                    use_local_art,
                });
                join.remote_preview = Some(preview);
                self.social.device.hint = None;
                self.feedback.clear();
                cx.notify();
            }
            Body::Device(Wire::PairConfirmed { desktop, phone }) => {
                if sender != join.host_peer
                    || (desktop, phone) != (join.host, join.local)
                    || !join.choice.is_some_and(|choice| choice.use_local_identity)
                {
                    return;
                }
                let choice = join.choice.unwrap();
                let has_art = join.local_preview.has_art;
                let has_name = !join.local_preview.name.trim().is_empty();
                if self
                    .edit(move |library| {
                        let prefs = Arc::make_mut(&mut library.social);
                        if !choice.use_local_name {
                            Arc::make_mut(&mut library.listener).username.clear();
                        }
                        let same_peer = prefs.device.as_ref().is_some_and(|state| {
                            state.local == phone && state.peer == desktop
                        });
                        let mut settings = if same_peer {
                            prefs.device.take().unwrap()
                        } else {
                            prefs.collection_edits = None;
                            Settings::default()
                        };
                        settings.local = phone;
                        settings.peer = desktop;
                        settings.confirmed = false;
                        settings.art_from_peer = false;
                        settings.two_way_art = true;
                        settings.name_at = if choice.use_local_name && has_name {
                            sync::now().max(1)
                        } else {
                            0
                        };
                        settings.art_at = if choice.use_local_art && has_art {
                            sync::now().max(1)
                        } else {
                            0
                        };
                        prefs.device = Some(settings);
                        Ok(())
                    })
                    .is_some()
                {
                    self.social.device = Device {
                        qr_generation: generation.wrapping_add(1),
                        ..Device::default()
                    };
                    self.start_social(cx);
                    self.publish_social();
                }
                cx.notify();
            }
            Body::Device(Wire::Offer {
                desktop,
                phone,
                mut secret,
                two_way_art,
                host_has_art,
                host_has_name,
            }) => {
                let keys = SecretKey::from_slice(&secret).map(Keys::new);
                secret.fill(0);
                let Ok(keys) = keys else { return };
                if (desktop, phone) != (join.host, join.local) || keys.public_key() != sender {
                    return;
                }
                let choice = join.choice;
                let local_has_art = join.local_preview.has_art;
                let local_has_name = !join.local_preview.name.trim().is_empty();
                let use_local_name = choice.map_or(
                    !host_has_name && local_has_name,
                    |choice| choice.use_local_name,
                );
                let use_local_art = choice.map_or(
                    two_way_art && !host_has_art && local_has_art,
                    |choice| choice.use_local_art,
                );
                let Ok(identity) = protect(keys.secret_key().as_secret_bytes(), true) else {
                    self.feedback = "Couldn’t save your Friends identity.".into();
                    cx.notify();
                    return;
                };
                let prefs = &self.library.data.social;
                let matches_identity = self.social.key == Some(sender)
                    || protect(&prefs.identity, false).is_ok_and(|mut plain| {
                        let matches = plain == keys.secret_key().as_secret_bytes();
                        plain.fill(0);
                        matches
                    });
                if self
                    .edit(move |library| {
                        let prefs = Arc::make_mut(&mut library.social);
                        if !matches_identity {
                            prefs.contacts.clear();
                            prefs.shares = Default::default();
                            prefs.device_unlinks = Default::default();
                        }
                        prefs.identity = identity;
                        prefs.enabled = true;
                        if two_way_art && !use_local_name {
                            Arc::make_mut(&mut library.listener).username.clear();
                        }
                        let same_peer = matches_identity
                            && prefs.device.as_ref().is_some_and(|state| {
                                state.local == phone
                                    && state.peer == desktop
                                    && (state.art_from_peer || state.two_way_art)
                            });
                        let mut settings = if same_peer {
                            prefs.device.take().unwrap()
                        } else {
                            prefs.collection_edits = None;
                            Settings::default()
                        };
                        settings.local = phone;
                        settings.peer = desktop;
                        settings.confirmed = false;
                        settings.art_from_peer = !two_way_art;
                        settings.two_way_art = two_way_art;
                        settings.name_at = if use_local_name && local_has_name {
                            sync::now().max(1)
                        } else {
                            0
                        };
                        settings.art_at = if two_way_art && use_local_art {
                            sync::now().max(1)
                        } else {
                            0
                        };
                        prefs.device = Some(settings);
                        Ok(())
                    })
                    .is_some()
                {
                    if !matches_identity {
                        self.stop_social();
                    } else {
                        self.social.device = Device {
                            qr_generation: generation.wrapping_add(1),
                            ..Device::default()
                        };
                    }
                    self.start_social(cx);
                    self.publish_social();
                }
                cx.notify();
            }
            _ => {}
        }
    }

    fn link_phone(&mut self, peer: PublicKey, phone: u64, cx: &mut Context<Self>) {
        if !self.library.data.social.enabled {
            self.set_social_enabled(true, cx);
        }
        let desktop = self
            .library
            .data
            .social
            .device
            .as_ref()
            .map_or_else(|| fastrand::u64(1..), |state| state.local);
        if let Ok(offer) = build_offer(
            &self.library.data.social.identity,
            desktop,
            phone,
            false,
            true,
            true,
        ) {
            self.social.device.pending = Some((sync::now(), peer, offer));
            self.social.device.pending_choice = None;
            self.social.device.hint =
                Some("Waiting for your phone. Keep its Sync devices screen open.");
            self.publish_social();
            cx.notify();
            self.close_device_sync();
            self.show_action_notice("Waiting for your phone…", cx);
        } else {
            self.social.device.hint =
                Some("Couldn’t open your Friends identity. Check the Friends setting.");
            cx.notify();
        }
    }

    pub(super) fn refresh_device(&mut self, cx: &mut Context<Self>) {
        if (self.social.device.qr.is_some() || self.social.device.join.is_some())
            && !matches!(self.dialog, Some(Dialog::DeviceSync))
        {
            self.stop_device_qr();
        }
        if let Some(qr) = self.social.device.qr.as_mut()
            && qr.stage != QrPairingStage::Expired
            && sync::now().saturating_sub(qr.created) >= sync::PAIR_TTL
        {
            qr.stage = QrPairingStage::Expired;
            qr.service = None;
            qr.reader = None;
            cx.notify();
        }
        if self
            .social
            .device
            .pending
            .as_ref()
            .is_some_and(|(at, _, _)| sync::now().saturating_sub(*at) >= sync::PAIR_TTL)
        {
            self.social.device.pending = None;
            self.social.device.hint = Some("The code expired. Open Device Sync to try again.");
            cx.notify();
        }
        if self.library.data.social.device.is_some()
            && self.library.data.social.collection_edits.is_none()
        {
            self.edit(|_| Ok(()));
        }
        let Some(state) = self
            .library
            .data
            .social
            .device
            .as_ref()
            .filter(|state| state.confirmed)
        else {
            return;
        };
        let device = &mut self.social.device;
        if device.work.is_some()
            || device
                .built
                .is_some_and(|at| at.elapsed() < Duration::from_secs(12))
        {
            return;
        }
        let library = self.library.data.clone();
        let state = state.clone();
        let collections = device.collections;
        let generation = self.social.generation;
        device.work = Some(cx.spawn(async move |entity, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { snapshot(&library, &state, collections) })
                .await;
            let _ = entity.update(cx, |desk, cx| {
                if desk.social.generation != generation {
                    return;
                }
                let device = &mut desk.social.device;
                device.work.take();
                device.built = Some(Instant::now());
                match result {
                    Ok((snapshot, collection_too_large)) => {
                        device.sync.update(snapshot);
                        const COLLECTION_ERROR: &str =
                            "Your playlists and liked songs are too large to sync.";
                        if collection_too_large {
                            device.hint = Some(COLLECTION_ERROR);
                            cx.notify();
                        } else if device.hint == Some(COLLECTION_ERROR) {
                            device.hint = None;
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        device.hint =
                            Some("Couldn’t prepare your profile or listening history for sync.");
                        cx.notify();
                    }
                }
                desk.publish_social();
            });
        }));
    }

    pub(super) fn publish_device(&mut self, outbox: &mut relay::Outbox, now: u64) {
        let Some(key) = self.social.key else { return };
        outbox.extend(
            self.library
                .data
                .social
                .device_unlinks
                .frames(now)
                .map(|(at, message)| {
                    (
                        key,
                        Arc::new(Packet {
                            at,
                            body: Body::Device(message),
                        }),
                    )
                }),
        );
        if let Some((at, peer, message)) = &self.social.device.pending
            && now.saturating_sub(*at) < sync::PAIR_TTL
        {
            outbox.push((
                *peer,
                Arc::new(Packet {
                    at: *at,
                    body: Body::Device(message.clone()),
                }),
            ));
        }
        self.publish_device_playback(outbox, key, now);
        if let Some(state) = self
            .library
            .data
            .social
            .device
            .as_ref()
            .filter(|state| state.local != 0 && state.peer != 0)
        {
            outbox.push((
                key,
                Arc::new(Packet {
                    at: now / sync::MINUTE * sync::MINUTE,
                    body: Body::Device(Wire::Ready {
                        from: state.local,
                        to: state.peer,
                        themes: false,
                        collections: true,
                        platform: Some(DevicePlatform::CURRENT),
                    }),
                }),
            ));
            if !state.confirmed {
                return;
            }
            outbox.extend(self.social.device.sync.frames(state).into_iter().map(
                |(at, message)| {
                    (
                        key,
                        Arc::new(Packet {
                            at,
                            body: Body::Device(message),
                        }),
                    )
                },
            ));
        }
    }

    fn remote_playback_locked(&self) -> bool {
        self.social.playback_locked() || self.social.is_following()
    }

    fn publish_device_playback(&mut self, outbox: &mut relay::Outbox, key: PublicKey, now: u64) {
        let Some(pair) = self
            .library
            .data
            .social
            .device
            .as_ref()
            .filter(|pair| pair.confirmed)
        else {
            return;
        };
        if !self.social.device.watch_at.is_some_and(|(_, received)| {
            received.elapsed() < Duration::from_millis(sync::PLAYBACK_LEASE)
        }) {
            self.social.device.playback = None;
            self.social.device.playback_session = None;
            self.social.device.last_command = None;
            return;
        }
        let track = self.state.track.as_ref();
        let duration_ms =
            ((self.state.duration.max(0.) * 1000.) as u64).min(super::MAX_DURATION_MS);
        let state = Playback {
            track: track.map(|track| {
                (
                    super::label(&track.title, 144),
                    super::label(&track.artist, 112),
                )
            }),
            playing: self.state.can_pause(),
            video: track.and_then(|track| super::SharedTrack::new(track).video),
            track_key: track.map_or(0, |track| sync::track_key(&track.id)),
            duration_ms,
            position_ms: ((self.elapsed().max(0.) * 1000.) as u64).min(duration_ms),
            buffering: self.state.can_pause() && !self.state.playing,
            shuffle: self.shuffle != ShuffleMode::Off,
            repeat: match self.repeat {
                Repeat::Off => 0,
                Repeat::One => 1,
                Repeat::All => 2,
            },
            locked: self.remote_playback_locked(),
            volume: (self.volume * 100.).round() as u8,
            command: self
                .social
                .device
                .last_command
                .map(|(_, id, accepted)| (id, accepted)),
        };
        let device = &mut self.social.device;
        let session = *device
            .playback_session
            .get_or_insert_with(|| fastrand::u64(1..));
        if device.playback.as_ref().is_none_or(|packet| {
            let age = now.saturating_sub(packet.at);
            age >= sync::PLAYBACK_REFRESH
                || !matches!(&packet.body, Body::Device(Wire::Playback { state: old, .. }) if !state.changed(old, age))
        }) {
            device.playback = Some(Arc::new(Packet {
                at: device.playback.as_ref().map_or(now, |previous| now.max(previous.at + 1)),
                body: Body::Device(Wire::Playback { from: pair.local, to: pair.peer, session, state }),
            }));
        }
        if let Some(packet) = &device.playback {
            outbox.push((key, packet.clone()));
        }
    }

    fn remote_command(&mut self, at: u64, session: u64, id: u64, action: PlaybackAction) {
        let device = &self.social.device;
        let Some((watch_remote, watch_received)) = device.watch_at else {
            return;
        };
        if device.playback_session != Some(session)
            || watch_received.elapsed() >= Duration::from_millis(sync::PLAYBACK_LEASE)
            || !command_fresh_relative(at, watch_remote, watch_received.elapsed())
            || device
                .last_command
                .is_some_and(|(previous, previous_id, _)| (at, id) <= (previous, previous_id))
        {
            return;
        }
        let accepted = !self.remote_playback_locked()
            && !matches!(action, PlaybackAction::Seek { track_key, .. }
                if !self.state.track.as_ref().is_some_and(|track| sync::track_key(&track.id) == track_key));
        self.social.device.last_command = Some((at, id, accepted));
        if !accepted {
            return;
        }
        match action {
            PlaybackAction::Play if self.state.track.is_none() || self.state.status == "Ended" => {
                self.toggle()
            }
            PlaybackAction::Play | PlaybackAction::Pause => {
                let _ = self
                    .player
                    .send(Message::SetPlaying(matches!(action, PlaybackAction::Play)));
            }
            PlaybackAction::Previous => self.previous(),
            PlaybackAction::Next => self.next(false),
            PlaybackAction::VolumeDown => self.change_volume(self.volume - 0.1),
            PlaybackAction::VolumeUp => self.change_volume(self.volume + 0.1),
            PlaybackAction::Shuffle => self.toggle_shuffle(),
            PlaybackAction::Repeat => self.cycle_repeat(),
            PlaybackAction::Seek { position_ms, .. } => self.seek_to(position_ms as f64 / 1000.),
        }
    }

    pub(super) fn receive_device(
        &mut self,
        peer: PublicKey,
        at: u64,
        message: Wire,
        cx: &mut Context<Self>,
    ) {
        if Some(peer) != self.social.key {
            return;
        }
        if let Wire::Ready {
            from,
            to,
            themes,
            collections,
            platform,
        } = message
        {
            self.device_ready(from, to, themes, collections, platform, cx);
            return;
        }
        if let Wire::Unlink { from, .. } = message {
            if self
                .library
                .data
                .social
                .device
                .as_ref()
                .is_some_and(|state| message.addressed_to(state))
            {
                self.clear_device_link(from, false, cx);
            }
            return;
        }
        let Some(state) = self
            .library
            .data
            .social
            .device
            .as_ref()
            .filter(|state| state.confirmed && message.addressed_to(state))
        else {
            return;
        };
        if message.is_playback() {
            if state.confirmed {
                match message {
                    Wire::WatchPlayback { .. } => {
                        let device = &mut self.social.device;
                        if device.watch_at.is_none_or(|(previous, received)| {
                            received.elapsed() >= Duration::from_millis(sync::PLAYBACK_LEASE)
                                || at > previous
                        }) {
                            let stale = device.watch_at.is_some_and(|(_, received)| {
                                received.elapsed() >= Duration::from_millis(sync::PLAYBACK_LEASE)
                            });
                            device.watch_at = Some((at, Instant::now()));
                            if stale {
                                device.playback = None;
                            }
                        }
                    }
                    Wire::ControlPlayback {
                        session,
                        id,
                        action,
                        ..
                    } => self.remote_command(at, session, id, action),
                    _ => {}
                }
                cx.notify();
            }
            return;
        }
        let origin = state.peer;
        let art_from_peer = state.art_from_peer;
        let two_way_art = state.two_way_art;
        let Some((section, version, bytes)) = self.social.device.sync.receive(state, at, message)
        else {
            return;
        };
        let own_key = self.social.key;
        let result = self.edit(move |library| {
            let mut collection_changed = false;
            match section {
                Section::NAME => {
                    let (at, name): (u64, String) = sync::decode(&bytes)?;
                    let preferences = Arc::make_mut(&mut library.social);
                    let state = preferences.device.as_mut().unwrap();
                    if name.len() <= 1024
                        && at <= sync::now().saturating_add(sync::MINUTE)
                        && (at, name.as_str()) > (state.name_at, library.listener.username.as_str())
                    {
                        Arc::make_mut(&mut library.listener).username = name;
                        state.name_at = at;
                    }
                }
                Section::FRIENDS => {
                    let contacts: BTreeMap<PublicKey, Contact> = sync::decode(&bytes)?;
                    let preferences = Arc::make_mut(&mut library.social);
                    for (peer, remote) in contacts
                        .into_iter()
                        .filter(|(peer, _)| Some(*peer) != own_key)
                        .take(128)
                    {
                        if let Some(contact) = preferences.make_contact(peer) {
                            contact.merge(remote);
                        }
                    }
                }
                Section::ART if art_from_peer || two_way_art => {
                    let art: Art = sync::decode(&bytes)?;
                    let preferences = Arc::make_mut(&mut library.social);
                    let state = preferences.device.as_mut().unwrap();
                    if art_from_peer || art.at > state.art_at {
                        let avatar = STANDARD.decode(&art.avatar)?;
                        let banner = STANDARD.decode(&art.banner)?;
                        let listener = Arc::make_mut(&mut library.listener);
                        listener.avatar = avatar.into();
                        listener.banner_style = Some(if banner.is_empty() {
                            ListenerBanner::Default
                        } else {
                            ListenerBanner::Uploaded
                        });
                        listener.banner = banner.into();
                        listener.banner_position =
                            Some(art.position.map(|p| f32::from(p.min(10_000)) / 10_000.));
                        state.art_at = art.at;
                    }
                }
                Section::ART => {}
                Section::COLLECTION => {
                    collection_changed = library.merge_collection(sync::decode(&bytes)?)?
                }
                week => {
                    let history: History = sync::decode(&bytes)?;
                    anyhow::ensure!(
                        history.valid(week),
                        "Invalid listening history from linked device"
                    );
                    import_history(library, origin, week, history);
                }
            }
            Arc::make_mut(&mut library.social)
                .device
                .as_mut()
                .unwrap()
                .received
                .insert(section, version);
            Ok(collection_changed)
        });
        if let Some(collection_changed) = result {
            if collection_changed {
                self.liked_ids = self
                    .library
                    .data
                    .liked
                    .iter()
                    .map(|track| track.id.clone())
                    .collect();
                if let crate::core::app::Page::Playlist(id) = self.page
                    && !self
                        .library
                        .data
                        .playlists
                        .iter()
                        .any(|playlist| playlist.id == id)
                {
                    self.navigate(crate::core::app::Page::Playlists);
                }
            }
            if section.range().is_some() {
                self.listener_view.invalidate();
            }
            if section == Section::ART && (art_from_peer || two_way_art) {
                self.clear_profile_avatar();
                self.clear_profile_banner();
            }
            if section == Section::FRIENDS {
                let revoked: Vec<_> = self
                    .social
                    .presence
                    .keys()
                    .copied()
                    .filter(|peer| {
                        !self
                            .library
                            .data
                            .social
                            .contacts
                            .get(peer)
                            .is_some_and(Contact::mutual)
                    })
                    .collect();
                for peer in revoked {
                    self.drop_friend_session(peer);
                }
            }
            let state = self.library.data.social.device.as_ref().unwrap();
            self.social.device.sync.committed(state, section, version);
            cx.notify();
        }
    }

    fn device_ready(
        &mut self,
        from: u64,
        to: u64,
        themes: bool,
        collections: bool,
        platform: Option<DevicePlatform>,
        cx: &mut Context<Self>,
    ) {
        let pending = self.social.device.pending.as_ref().is_some_and(|(issued, _, offer)| {
            sync::now().saturating_sub(*issued) < sync::PAIR_TTL
                && matches!(offer, Wire::Offer { desktop, phone, .. } if (*desktop, *phone) == (to, from))
        });
        let state = self
            .library
            .data
            .social
            .device
            .as_ref()
            .filter(|state| (state.peer, state.local) == (from, to));
        if !pending && state.is_none() {
            return;
        }
        let linked = pending || state.is_some_and(|state| !state.confirmed);
        let new_themes = themes && state.is_some_and(|state| !state.themes_requested);
        let new_platform =
            platform.is_some() && state.is_some_and(|state| state.peer_platform != platform);
        let pending_choice = self.social.device.pending_choice;
        if (linked || new_themes || new_platform)
            && self
                .edit(|library| {
                    let prefs = Arc::make_mut(&mut library.social);
                    if pending
                        && prefs.device.as_ref().is_none_or(|state| {
                            (state.peer, state.local) != (from, to) || state.art_from_peer
                        })
                    {
                        prefs.collection_edits = None;
                        let (two_way_art, keep_host_name, keep_host_art) =
                            pending_choice.unwrap_or((false, true, true));
                        if two_way_art && !keep_host_name {
                            Arc::make_mut(&mut library.listener).username.clear();
                        }
                        prefs.device = Some(Settings {
                            local: to,
                            peer: from,
                            two_way_art,
                            name_at: if keep_host_name
                                && !library.listener.username.trim().is_empty()
                            {
                                sync::now().max(1)
                            } else {
                                0
                            },
                            art_at: if two_way_art && keep_host_art {
                                sync::now().max(1)
                            } else {
                                0
                            },
                            ..Settings::default()
                        });
                    }
                    let state = prefs.device.as_mut().unwrap();
                    state.confirmed = true;
                    state.themes_requested |= themes;
                    if platform.is_some() {
                        state.peer_platform = platform;
                    }
                    Ok(())
                })
                .is_none()
        {
            return;
        }
        if pending {
            self.social.device = Device {
                qr_generation: self.social.device.qr_generation.wrapping_add(1),
                ..Device::default()
            };
        } else if linked {
            self.social.device.qr = None;
            self.social.device.join = None;
        }
        let device = &mut self.social.device;
        let new_collections = collections && !device.collections;
        device.collections |= collections;
        if linked || new_themes || new_collections {
            device.work = None;
            device.built = None;
            self.refresh_device(cx);
            self.publish_social();
            cx.notify();
        }
        if new_platform {
            cx.notify();
        }
        if linked && matches!(self.dialog, Some(Dialog::DeviceSync)) {
            self.close_device_sync();
            self.show_action_notice("Device linked. Sync is on.", cx);
        }
    }
}

/// Checks whether a remote playback command timestamp is fresh relative to
/// the watcher's latest heartbeat clock baseline.
fn command_fresh_relative(at: u64, watch_remote: u64, watch_elapsed: Duration) -> bool {
    let elapsed_ms = u64::try_from(watch_elapsed.as_millis()).unwrap_or(u64::MAX);
    let estimated_peer_now = watch_remote.saturating_add(elapsed_ms);
    at <= estimated_peer_now.saturating_add(sync::PLAYBACK_LEASE)
        && estimated_peer_now.saturating_sub(at) < sync::COMMAND_TTL
}

fn import_history(library: &mut Library, origin: u64, section: Section, history: History) {
    let range = section.range().unwrap();
    let listener = Arc::make_mut(&mut library.listener);
    listener.listens.retain(|listen| {
        listen.origin != origin || !range.contains(&listen.played_at.saturating_mul(1000))
    });
    listener
        .playback_time
        .retain(|span| span.origin != origin || !range.contains(&span.start_ms));
    for (id, track) in history.tracks {
        listener.tracks.entry(id).or_insert(track);
    }
    listener
        .listens
        .extend(history.listens.into_iter().map(|(id, at)| Listen {
            track_id: id.into(),
            played_at: at / 1000,
            origin,
        }));
    listener.listens.sort_by_key(|listen| listen.played_at);
    let mut seen = std::collections::HashSet::new();
    let mut recent = Vec::new();
    for track in listener
        .listens
        .iter()
        .rev()
        .filter_map(|listen| listener.tracks.get(listen.track_id.as_ref()))
        .chain(library.recent.iter())
    {
        if seen.insert(track.id.as_str()) {
            recent.push(track.clone());
        }
        if recent.len() == 100 {
            break;
        }
    }
    library.recent = recent.into();
    listener.playback_time.extend(history.spans.into_iter().map(
        |(id, start_ms, end_ms, played_ms)| PlaybackSpan {
            track_id: id.into(),
            start_ms,
            end_ms,
            played_ms,
            origin,
        },
    ));
}

#[cfg(test)]
mod tests {
    use crate::device_sync::*;
    use crate::social::{Body, Packet};
    use crate::transport;
    use nostr::prelude::{Keys, SecretKey};
    use std::collections::BTreeMap;

    #[test]
    fn simultaneous_listens_remain_separate_without_duplicating_on_resync() {
        use super::import_history;
        use crate::library::{Library, Listen, PlaybackSpan, catalog::TrackData};

        let start = 1_800_000_000_000;
        let elapsed = 60_000;
        let end = start + elapsed;
        let track = TrackData {
            id: "concurrent".into(),
            ..TrackData::default()
        }
        .into();
        let mut library = Library::default();
        let desktop = std::sync::Arc::make_mut(&mut library.listener);
        desktop.tracks.insert("concurrent".into(), track);
        desktop.listens.push(Listen {
            track_id: "concurrent".into(),
            played_at: end / 1000,
            origin: 0,
        });
        desktop.playback_time.push(PlaybackSpan {
            track_id: "concurrent".into(),
            start_ms: start,
            end_ms: end,
            played_ms: elapsed,
            origin: 0,
        });
        let phone = History {
            tracks: BTreeMap::from([("concurrent".into(), desktop.tracks["concurrent"].clone())]),
            listens: vec![("concurrent".into(), end)],
            spans: vec![("concurrent".into(), start, end, elapsed)],
        };
        let week = Section::history(start);
        import_history(&mut library, 42, week, phone.clone());
        import_history(&mut library, 42, week, phone);
        assert_eq!(library.listener.listens.len(), 2);
        assert_eq!(
            library
                .listener
                .playback_time
                .iter()
                .map(|span| span.time_between(start, end))
                .sum::<u64>(),
            2 * elapsed
        );
    }

    #[test]
    fn paired_devices_resume_an_encrypted_transfer_after_receiver_restart() {
        let account = Keys::generate();
        let pairing = Keys::generate();
        let (peer, phone) = pairing_peer(&pairing_code(&pairing, 42)).unwrap();
        assert_eq!(peer, pairing.public_key());
        let offer = Packet {
            at: now(),
            body: Body::Device(Wire::Offer {
                desktop: 7,
                phone,
                secret: account.secret_key().as_secret_bytes().try_into().unwrap(),
                two_way_art: false,
                host_has_art: false,
                host_has_name: false,
            }),
        };
        let event = transport::wrap(&account, peer, &offer).unwrap();
        assert!(transport::unwrap::<Packet>(&Keys::generate(), &event).is_none());
        let (sender, received) = transport::unwrap::<Packet>(&pairing, &event).unwrap();
        let Body::Device(Wire::Offer {
            desktop,
            phone,
            secret,
            ..
        }) = received.body
        else {
            panic!("expected an offer");
        };
        assert_eq!(
            Keys::new(SecretKey::from_slice(&secret).unwrap()).public_key(),
            sender
        );
        let source = Settings {
            local: desktop,
            peer: phone,
            ..Settings::default()
        };
        let mut target = Settings {
            local: phone,
            peer: desktop,
            ..Settings::default()
        };
        let bytes = vec![0x42; 30_000];
        let mut tx = Sync::default();
        let mut rx = Sync::default();
        tx.update(BTreeMap::from([(Section::ART, bytes.clone())]));
        let (at, first) = tx.frames(&source).remove(0);
        let packet = Packet {
            at,
            body: Body::Device(first),
        };
        let event = transport::wrap(&account, account.public_key(), &packet).unwrap();
        let (_, packet) = transport::unwrap::<Packet>(&account, &event).unwrap();
        let Body::Device(wire) = packet.body else {
            unreachable!()
        };
        assert!(!wire.addressed_to(&source));
        assert!(wire.addressed_to(&target));
        assert!(rx.receive(&target, at, wire).is_none());
        for (at, ack) in rx.frames(&target) {
            tx.receive(&source, at, ack);
        }

        rx = Sync::default();
        for (at, wire) in tx.frames(&source).into_iter().rev() {
            assert!(rx.receive(&target, at, wire).is_none());
        }
        for (at, ack) in rx.frames(&target) {
            tx.receive(&source, at, ack);
        }
        let mut completed = None;
        for (at, wire) in tx.frames(&source).into_iter().rev() {
            completed = rx.receive(&target, at, wire).or(completed);
        }
        let (section, version, received) = completed.unwrap();
        assert!(received == bytes);
        target.received.insert(section, version);
        rx.committed(&target, section, version);
        for (at, ack) in rx.frames(&target) {
            tx.receive(&source, at, ack);
        }
        assert!(tx.frames(&source).is_empty());
    }

    #[test]
    fn qr_pairing_roundtrip_delivers_offer_only_for_matching_token() {
        let account = Keys::generate();
        let desktop_pairing = Keys::generate();
        let phone_pairing = Keys::generate();
        let token = [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0];
        let code = qr_pairing_code(&desktop_pairing.public_key(), 77, token);
        let qr = qrcode::QrCode::new(code.as_bytes()).unwrap();
        assert!(qr.width() >= 21);

        let (peer, desktop, parsed_token) = qr_pairing_peer(&code).unwrap();
        assert_eq!(peer, desktop_pairing.public_key());
        assert_eq!(desktop, 77);
        assert!(token_matches(&token, &parsed_token));
        assert!(!token_matches(&token, &[0; 8]));
        assert!(qr_pairing_peer("sona-pair:invalid").is_none());
        assert!(
            qr_pairing_peer(&qr_pairing_code(&desktop_pairing.public_key(), 0, token)).is_none()
        );

        let request = Packet {
            at: now(),
            body: Body::Device(Wire::PairRequest {
                desktop,
                phone: 88,
                token: parsed_token,
                preview: None,
            }),
        };
        let wrapped = transport::wrap(&phone_pairing, peer, &request).unwrap();
        assert!(transport::unwrap::<Packet>(&Keys::generate(), &wrapped).is_none());
        let (phone_sender, unpacked) =
            transport::unwrap::<Packet>(&desktop_pairing, &wrapped).unwrap();
        assert_eq!(phone_sender, phone_pairing.public_key());
        let Body::Device(Wire::PairRequest {
            desktop: req_desktop,
            phone: req_phone,
            token: req_token,
            ..
        }) = unpacked.body
        else {
            panic!("expected PairRequest");
        };
        assert_eq!(req_desktop, 77);
        assert_eq!(req_phone, 88);
        assert!(token_matches(&token, &req_token));

        let offer = Packet {
            at: now(),
            body: Body::Device(Wire::Offer {
                desktop: req_desktop,
                phone: req_phone,
                secret: account.secret_key().as_secret_bytes().try_into().unwrap(),
                two_way_art: false,
                host_has_art: false,
                host_has_name: false,
            }),
        };
        let offer_event = transport::wrap(&account, phone_sender, &offer).unwrap();
        assert!(transport::unwrap::<Packet>(&desktop_pairing, &offer_event).is_none());
        let (offer_sender, unpacked_offer) =
            transport::unwrap::<Packet>(&phone_pairing, &offer_event).unwrap();
        assert_eq!(offer_sender, account.public_key());
        assert!(matches!(
            unpacked_offer.body,
            Body::Device(Wire::Offer {
                desktop: 77,
                phone: 88,
                ..
            })
        ));
    }

    #[test]
    fn playback_wire_tolerates_clock_skew_and_rejects_expired_commands() {
        let account = Keys::generate();
        let current = now();
        let watch = Wire::WatchPlayback { from: 1, to: 2 };
        let playback = Wire::Playback {
            from: 2,
            to: 1,
            session: 9,
            state: Playback::default(),
        };
        let command = Wire::ControlPlayback {
            from: 1,
            to: 2,
            session: 9,
            id: 42,
            action: PlaybackAction::Pause,
        };

        for wire in [&watch, &playback, &command] {
            assert!(wire.valid(current.saturating_sub(45_000), current));
            assert!(wire.valid(current.saturating_add(45_000), current));
            assert!(!wire.valid(current.saturating_add(PLAYBACK_CLOCK_SKEW + 1), current));
        }

        assert!(command.valid(
            current.saturating_sub(COMMAND_TTL + PLAYBACK_CLOCK_SKEW - 1),
            current
        ));
        assert!(!command.valid(
            current.saturating_sub(COMMAND_TTL + PLAYBACK_CLOCK_SKEW),
            current
        ));
        assert!(watch.valid(
            current.saturating_sub(PLAYBACK_LEASE + PLAYBACK_CLOCK_SKEW - 1),
            current
        ));
        assert!(!watch.valid(
            current.saturating_sub(PLAYBACK_LEASE + PLAYBACK_CLOCK_SKEW),
            current
        ));
        assert!(!playback.valid(
            current.saturating_sub(PLAYBACK_LEASE + PLAYBACK_CLOCK_SKEW),
            current
        ));

        assert!(command_is_fresh(
            current.saturating_sub(COMMAND_TTL - 1),
            current
        ));
        assert!(!command_is_fresh(
            current.saturating_sub(COMMAND_TTL),
            current
        ));
        assert!(command_is_fresh(current.saturating_add(5_000), current));
        assert!(!command_is_fresh(current.saturating_add(5_001), current));

        let skewed = Packet {
            at: current.saturating_sub(30_000),
            body: Body::Device(command),
        };
        let wrapped = transport::wrap(&account, account.public_key(), &skewed).unwrap();
        let (_, unpacked) = transport::unwrap::<Packet>(&account, &wrapped).unwrap();
        assert!(matches!(
            unpacked.body,
            Body::Device(Wire::ControlPlayback { id: 42, .. })
        ));
    }

    #[test]
    fn relative_command_freshness_tracks_watcher_heartbeat_across_clock_skew() {
        use std::time::Duration;

        let watch_remote = 1_000_000;
        assert!(super::command_fresh_relative(
            watch_remote + 3_000,
            watch_remote,
            Duration::from_millis(4_000)
        ));
        assert!(super::command_fresh_relative(
            watch_remote + 5_000,
            watch_remote,
            Duration::ZERO
        ));
        assert!(!super::command_fresh_relative(
            watch_remote,
            watch_remote,
            Duration::from_millis(COMMAND_TTL)
        ));
        assert!(!super::command_fresh_relative(
            watch_remote + PLAYBACK_LEASE + 1,
            watch_remote,
            Duration::ZERO
        ));
    }

    #[test]
    fn computer_to_computer_pairing_and_two_way_sync_converge() {
        use super::{import_history, snapshot};
        use crate::library::{
            Library, Listen, ListenerBanner, PlaybackSpan, Playlist, PlaylistCover,
            catalog::TrackData,
        };
        use crate::social::protect;
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let song = |id: &str, title: &str| {
            crate::library::catalog::Track::from(TrackData {
                id: id.into(),
                title: title.into(),
                artist: "Artist".into(),
                duration: 180,
                ..TrackData::default()
            })
        };

        // Computer A (e.g. Windows PC) generates the pairing code and owns artwork & Friends identity.
        let pc_account = Keys::generate();
        let pc_ephemeral = Keys::generate();
        let pc_device_id = 101u64;
        let mut token = [0u8; 8];
        fastrand::fill(&mut token);
        let pairing_code = qr_pairing_code(&pc_ephemeral.public_key(), pc_device_id, token);

        // Computer B (e.g. Mac) parses the pairing code and sends PairRequest.
        let (peer_pub, host_id, parsed_token) = qr_pairing_peer(&pairing_code).unwrap();
        assert_eq!(peer_pub, pc_ephemeral.public_key());
        assert_eq!(host_id, pc_device_id);
        let mac_ephemeral = Keys::generate();
        let mac_device_id = 202u64;
        let pair_req = Packet {
            at: now(),
            body: Body::Device(Wire::PairRequest {
                desktop: host_id,
                phone: mac_device_id,
                token: parsed_token,
                preview: None,
            }),
        };
        let req_event = transport::wrap(&mac_ephemeral, peer_pub, &pair_req).unwrap();
        let (req_sender, req_packet) =
            transport::unwrap::<Packet>(&pc_ephemeral, &req_event).unwrap();
        assert_eq!(req_sender, mac_ephemeral.public_key());
        let Body::Device(Wire::PairRequest {
            desktop,
            phone,
            token: recv_token,
            ..
        }) = req_packet.body
        else {
            panic!("expected PairRequest");
        };
        assert!(token_matches(&token, &recv_token));
        assert_ne!(phone, desktop);

        // Computer A seals its Friends identity inside Offer.
        let sealed_pc_id = protect(pc_account.secret_key().as_secret_bytes(), true).unwrap();
        let offer = super::build_offer(&sealed_pc_id, desktop, phone, true, true, true).unwrap();
        let offer_event = transport::wrap(
            &pc_account,
            req_sender,
            &Packet {
                at: now(),
                body: Body::Device(offer),
            },
        )
        .unwrap();
        let (offer_sender, offer_packet) =
            transport::unwrap::<Packet>(&mac_ephemeral, &offer_event).unwrap();
        assert_eq!(offer_sender, pc_account.public_key());
        let Body::Device(Wire::Offer {
            desktop: off_desktop,
            phone: off_phone,
            secret,
            two_way_art,
            ..
        }) = offer_packet.body
        else {
            panic!("expected Offer");
        };
        assert!(two_way_art);
        assert_eq!((off_desktop, off_phone), (pc_device_id, mac_device_id));
        let mac_account = Keys::new(SecretKey::from_slice(&secret).unwrap());
        assert_eq!(mac_account.public_key(), pc_account.public_key());

        // Both computers initialize their libraries before syncing.
        let mut pc_lib = Library::default();
        std::sync::Arc::make_mut(&mut pc_lib.listener).username = "PC Listener".into();
        std::sync::Arc::make_mut(&mut pc_lib.listener).avatar = vec![1, 2, 3, 4].into();
        std::sync::Arc::make_mut(&mut pc_lib.listener).banner = vec![5, 6, 7].into();
        std::sync::Arc::make_mut(&mut pc_lib.listener).banner_style =
            Some(ListenerBanner::Uploaded);
        pc_lib.liked = vec![song("pc-song", "PC Song")].into();
        pc_lib.playlists = vec![Playlist {
            id: 1,
            sync_id: 0,
            name: "PC Mix".into(),
            tracks: vec![song("pc-song", "PC Song")].into(),
            favorite: true,
            cover: PlaylistCover::new(vec![9, 8, 7]),
        }]
        .into();
        let t0 = 1_800_000_000_000u64;
        {
            let l = std::sync::Arc::make_mut(&mut pc_lib.listener);
            let tr = song("pc-song", "PC Song");
            l.tracks.insert("pc-song".into(), tr);
            l.listens.push(Listen {
                track_id: "pc-song".into(),
                played_at: t0 / 1000,
                origin: 0,
            });
            l.playback_time.push(PlaybackSpan {
                track_id: "pc-song".into(),
                start_ms: t0,
                end_ms: t0 + 45_000,
                played_ms: 45_000,
                origin: 0,
            });
        }
        std::sync::Arc::make_mut(&mut pc_lib.social).device = Some(Settings {
            local: pc_device_id,
            peer: mac_device_id,
            confirmed: true,
            name_at: now(),
            art_from_peer: false,
            ..Settings::default()
        });
        pc_lib.capture_collection_edits(false);

        let mut mac_lib = Library::default();
        std::sync::Arc::make_mut(&mut mac_lib.listener).avatar = vec![99, 98].into();
        mac_lib.liked = vec![song("mac-song", "Mac Song")].into();
        mac_lib.playlists = vec![Playlist {
            id: 1,
            sync_id: 0,
            name: "Mac Mix".into(),
            tracks: vec![song("mac-song", "Mac Song")].into(),
            favorite: false,
            cover: PlaylistCover::default(),
        }]
        .into();
        {
            let l = std::sync::Arc::make_mut(&mut mac_lib.listener);
            let tr = song("mac-song", "Mac Song");
            l.tracks.insert("mac-song".into(), tr);
            l.listens.push(Listen {
                track_id: "mac-song".into(),
                played_at: (t0 + 60_000) / 1000,
                origin: 0,
            });
            l.playback_time.push(PlaybackSpan {
                track_id: "mac-song".into(),
                start_ms: t0 + 60_000,
                end_ms: t0 + 120_000,
                played_ms: 60_000,
                origin: 0,
            });
        }
        std::sync::Arc::make_mut(&mut mac_lib.social).device = Some(Settings {
            local: mac_device_id,
            peer: pc_device_id,
            confirmed: true,
            art_from_peer: true,
            ..Settings::default()
        });
        mac_lib.capture_collection_edits(false);

        // Exchange Ready { collections: true } and verify snapshot/Sync roundtrip over transport.
        let ready_from_mac = Packet {
            at: now(),
            body: Body::Device(Wire::Ready {
                from: mac_device_id,
                to: pc_device_id,
                themes: false,
                collections: true,
                platform: Some(DevicePlatform::Mac),
            }),
        };
        let ready_event =
            transport::wrap(&mac_account, pc_account.public_key(), &ready_from_mac).unwrap();
        let (_, ready_unwrapped) =
            transport::unwrap::<Packet>(&pc_account, &ready_event).unwrap();
        assert!(matches!(
            ready_unwrapped.body,
            Body::Device(Wire::Ready {
                collections: true,
                platform: Some(DevicePlatform::Mac),
                ..
            })
        ));

        let mut pc_sync = Sync::default();
        let mut mac_sync = Sync::default();
        let apply_section = |lib: &mut Library, origin: u64, section: Section, bytes: Vec<u8>| {
            match section {
                Section::NAME => {
                    let (at, name): (u64, String) = decode(&bytes).unwrap();
                    let state = std::sync::Arc::make_mut(&mut lib.social)
                        .device
                        .as_mut()
                        .unwrap();
                    if (at, name.as_str()) > (state.name_at, lib.listener.username.as_str()) {
                        std::sync::Arc::make_mut(&mut lib.listener).username = name;
                        state.name_at = at;
                    }
                }
                Section::ART => {
                    if lib
                        .social
                        .device
                        .as_ref()
                        .is_some_and(|s| s.art_from_peer)
                    {
                        let art: Art = decode(&bytes).unwrap();
                        let listener = std::sync::Arc::make_mut(&mut lib.listener);
                        listener.avatar = STANDARD.decode(&art.avatar).unwrap().into();
                        let banner = STANDARD.decode(&art.banner).unwrap();
                        listener.banner_style = Some(if banner.is_empty() {
                            ListenerBanner::Default
                        } else {
                            ListenerBanner::Uploaded
                        });
                        listener.banner = banner.into();
                    }
                }
                Section::FRIENDS => {}
                Section::COLLECTION => {
                    lib.merge_collection(decode(&bytes).unwrap()).unwrap();
                }
                week => {
                    let history: History = decode(&bytes).unwrap();
                    assert!(history.valid(week));
                    import_history(lib, origin, week, history);
                }
            }
        };

        let exchange = |a_lib: &mut Library,
                        a_sync: &mut Sync,
                        b_lib: &mut Library,
                        b_sync: &mut Sync| {
            let (a_snap, a_big) = snapshot(a_lib, a_lib.social.device.as_ref().unwrap(), true).unwrap();
            assert!(!a_big);
            a_sync.update(a_snap);
            let (b_snap, b_big) = snapshot(b_lib, b_lib.social.device.as_ref().unwrap(), true).unwrap();
            assert!(!b_big);
            b_sync.update(b_snap);

            for _ in 0..4 {
                for (at, wire) in a_sync.frames(a_lib.social.device.as_ref().unwrap()) {
                    let pkt = Packet {
                        at,
                        body: Body::Device(wire),
                    };
                    let ev = transport::wrap(&pc_account, pc_account.public_key(), &pkt).unwrap();
                    let (_, unpacked) = transport::unwrap::<Packet>(&mac_account, &ev).unwrap();
                    let Body::Device(wire) = unpacked.body else {
                        unreachable!()
                    };
                    let b_state = b_lib.social.device.as_ref().unwrap().clone();
                    if let Some((sec, ver, bytes)) = b_sync.receive(&b_state, unpacked.at, wire) {
                        apply_section(b_lib, b_state.peer, sec, bytes);
                        let b_state = std::sync::Arc::make_mut(&mut b_lib.social)
                            .device
                            .as_mut()
                            .unwrap();
                        b_state.received.insert(sec, ver);
                        b_sync.committed(b_state, sec, ver);
                    }
                }
                for (at, wire) in b_sync.frames(b_lib.social.device.as_ref().unwrap()) {
                    let b_state = b_lib.social.device.as_ref().unwrap();
                    let _ = wire.addressed_to(a_lib.social.device.as_ref().unwrap());
                    let a_state = a_lib.social.device.as_ref().unwrap().clone();
                    if let Some((sec, ver, bytes)) = a_sync.receive(&a_state, at, wire) {
                        apply_section(a_lib, b_state.local, sec, bytes);
                        let a_state = std::sync::Arc::make_mut(&mut a_lib.social)
                            .device
                            .as_mut()
                            .unwrap();
                        a_state.received.insert(sec, ver);
                        a_sync.committed(a_state, sec, ver);
                    }
                }
            }
        };

        exchange(&mut pc_lib, &mut pc_sync, &mut mac_lib, &mut mac_sync);

        // Both PC and Mac converged on name, PC's artwork, liked songs, playlists, and combined history.
        assert_eq!(pc_lib.listener.username, "PC Listener");
        assert_eq!(mac_lib.listener.username, "PC Listener");
        assert_eq!(mac_lib.listener.avatar.bytes().as_ref(), &[1, 2, 3, 4]);
        assert_eq!(mac_lib.listener.banner.bytes().as_ref(), &[5, 6, 7]);
        assert_eq!(pc_lib.liked.len(), 2);
        assert_eq!(mac_lib.liked.len(), 2);
        assert_eq!(*pc_lib.liked, *mac_lib.liked);
        assert_eq!(pc_lib.playlists.len(), 2);
        assert_eq!(mac_lib.playlists.len(), 2);
        assert_eq!(pc_lib.listener.listens.len(), 2);
        assert_eq!(mac_lib.listener.listens.len(), 2);

        // Subsequent two-way edit & deletion on Mac syncs back to PC cleanly.
        mac_lib.liked.retain(|t| t.id != "pc-song");
        let pc_mix_sync_id = pc_lib.playlists[0].sync_id;
        mac_lib
            .playlists
            .iter_mut()
            .find(|p| p.sync_id == pc_mix_sync_id)
            .unwrap()
            .name = "Renamed on Mac".into();
        mac_lib.capture_collection_edits(true);

        exchange(&mut pc_lib, &mut pc_sync, &mut mac_lib, &mut mac_sync);
        assert_eq!(pc_lib.liked.len(), 1);
        assert_eq!(pc_lib.liked[0].id, "mac-song");
        assert_eq!(*pc_lib.liked, *mac_lib.liked);
        assert_eq!(
            pc_lib
                .playlists
                .iter()
                .find(|p| p.sync_id == pc_mix_sync_id)
                .unwrap()
                .name,
            "Renamed on Mac"
        );
    }

    #[test]
    fn conflicting_profiles_exchange_preview_and_honor_user_choice_and_two_way_art() {
        use super::{local_profile_preview, profiles_conflict, snapshot};
        use crate::library::{Library, ListenerBanner};
        use crate::social::{Approval, Contact};

        let pc_key = Keys::generate();
        let mac_key = Keys::generate();

        let mut pc_lib = Library::default();
        std::sync::Arc::make_mut(&mut pc_lib.listener).username = "PC User".into();
        std::sync::Arc::make_mut(&mut pc_lib.listener).avatar = vec![10, 20, 30].into();
        std::sync::Arc::make_mut(&mut pc_lib.social).contacts.insert(
            Keys::generate().public_key(),
            Contact {
                local: Some(Approval {
                    at: 1,
                    approved: true,
                    name: "PC".into(),
                }),
                remote: Some(Approval {
                    at: 2,
                    approved: true,
                    name: "Friend 1".into(),
                }),
                ..Contact::default()
            },
        );

        let mut mac_lib = Library::default();
        std::sync::Arc::make_mut(&mut mac_lib.listener).username = "Mac User".into();
        std::sync::Arc::make_mut(&mut mac_lib.listener).avatar = vec![40, 50, 60].into();
        std::sync::Arc::make_mut(&mut mac_lib.listener).banner = vec![70, 80, 90].into();
        std::sync::Arc::make_mut(&mut mac_lib.listener).banner_style =
            Some(ListenerBanner::Uploaded);
        std::sync::Arc::make_mut(&mut mac_lib.social).contacts.insert(
            Keys::generate().public_key(),
            Contact {
                local: Some(Approval {
                    at: 1,
                    approved: true,
                    name: "Mac".into(),
                }),
                remote: Some(Approval {
                    at: 2,
                    approved: true,
                    name: "Friend 2".into(),
                }),
                ..Contact::default()
            },
        );

        let pc_preview = local_profile_preview(&pc_lib, Some(pc_key.public_key()));
        let mac_preview = local_profile_preview(&mac_lib, Some(mac_key.public_key()));
        assert!(pc_preview.valid());
        assert!(mac_preview.valid());
        assert!(profiles_conflict(&pc_preview, &mac_preview));

        // Fresh device on one side does NOT trigger a conflict chooser.
        let fresh_preview = local_profile_preview(&Library::default(), None);
        assert!(!profiles_conflict(&pc_preview, &fresh_preview));

        // Simulate PairRequest -> PairPreview -> PairAccept (choose Mac's identity + PC's name + Mac's art).
        let pc_eph = Keys::generate();
        let mac_eph = Keys::generate();
        let token = [1, 2, 3, 4, 5, 6, 7, 8];
        let req = Packet {
            at: now(),
            body: Body::Device(Wire::PairRequest {
                desktop: 11,
                phone: 22,
                token,
                preview: Some(mac_preview.clone()),
            }),
        };
        let req_ev = transport::wrap(&mac_eph, pc_eph.public_key(), &req).unwrap();
        let (_, req_unpacked) = transport::unwrap::<Packet>(&pc_eph, &req_ev).unwrap();
        assert!(req_unpacked.valid());

        let preview_pkt = Packet {
            at: now(),
            body: Body::Device(Wire::PairPreview {
                desktop: 11,
                phone: 22,
                preview: pc_preview.clone(),
            }),
        };
        let preview_ev = transport::wrap(&pc_eph, mac_eph.public_key(), &preview_pkt).unwrap();
        let (_, preview_unpacked) = transport::unwrap::<Packet>(&mac_eph, &preview_ev).unwrap();
        assert!(preview_unpacked.valid());

        let accept_pkt = Packet {
            at: now(),
            body: Body::Device(Wire::PairAccept {
                desktop: 11,
                phone: 22,
                token,
                secret: Some(mac_key.secret_key().as_secret_bytes().try_into().unwrap()),
                keep_host_name: true,
                keep_host_art: false,
            }),
        };
        let accept_ev = transport::wrap(&mac_eph, pc_eph.public_key(), &accept_pkt).unwrap();
        let (_, accept_unpacked) = transport::unwrap::<Packet>(&pc_eph, &accept_ev).unwrap();
        assert!(accept_unpacked.valid());

        // Apply two-way art choice: Mac owns initial art (`art_at > 0`), PC has `art_at == 0`.
        let t1 = now();
        std::sync::Arc::make_mut(&mut pc_lib.social).device = Some(Settings {
            local: 11,
            peer: 22,
            confirmed: true,
            two_way_art: true,
            name_at: t1,
            art_at: 0,
            ..Settings::default()
        });
        std::sync::Arc::make_mut(&mut mac_lib.listener).username.clear();
        std::sync::Arc::make_mut(&mut mac_lib.social).device = Some(Settings {
            local: 22,
            peer: 11,
            confirmed: true,
            two_way_art: true,
            name_at: 0,
            art_at: t1,
            ..Settings::default()
        });

        let (pc_snap, _) = snapshot(&pc_lib, pc_lib.social.device.as_ref().unwrap(), true).unwrap();
        assert!(!pc_snap.contains_key(&Section::ART));
        let (mac_snap, _) =
            snapshot(&mac_lib, mac_lib.social.device.as_ref().unwrap(), true).unwrap();
        assert!(mac_snap.contains_key(&Section::ART));
        let mac_art: Art = decode(&mac_snap[&Section::ART]).unwrap();
        assert_eq!(mac_art.at, t1);

        // Later, PC updates its artwork and touches `art_at`: now PC's art syncs back to Mac!
        std::sync::Arc::make_mut(&mut pc_lib.listener).avatar = vec![1, 1, 1].into();
        std::sync::Arc::make_mut(&mut pc_lib.social).touch_device_art();
        let (pc_snap2, _) =
            snapshot(&pc_lib, pc_lib.social.device.as_ref().unwrap(), true).unwrap();
        let pc_art2: Art = decode(&pc_snap2[&Section::ART]).unwrap();
        // `now()` has millisecond resolution, so a same-millisecond touch keeps
        // the timestamp equal to `t1` rather than strictly greater.
        assert!(pc_art2.at >= t1);
    }
}

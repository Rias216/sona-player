use super::{Body, Contact, Desk, Packet, PublicKey, SecretKey, protect, relay};
use crate::{
    core::app::Dialog,
    device_sync::{self as sync, Art, History, Playback, PlaybackAction, Section, Settings, Wire},
    library::{Library, Listen, ListenerBanner, PlaybackSpan, Repeat, ShuffleMode},
    playback::player::Message,
    transport,
};
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui::{Context, Task};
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
    service: Option<transport::Service<Packet>>,
    reader: Option<Task<()>>,
}

pub(crate) struct DeviceQrView<'a> {
    pub width: usize,
    pub modules: &'a [bool],
    pub stage: QrPairingStage,
    pub remaining_secs: u64,
}

#[derive(Default)]
pub(super) struct Device {
    sync: sync::Sync,
    pending: Option<(u64, PublicKey, Wire)>,
    qr: Option<QrPairing>,
    qr_generation: u64,
    ready: Option<u64>,
    watch_at: Option<(u64, Instant)>,
    playback_session: Option<u64>,
    playback: Option<Arc<Packet>>,
    last_command: Option<(u64, u64, bool)>,
    work: Option<Task<()>>,
    built: Option<Instant>,
    pub hint: Option<&'static str>,
}

impl super::Preferences {
    pub(crate) fn touch_device_name(&mut self) {
        if let Some(device) = &mut self.device {
            device.name_at = sync::now().max(device.name_at.saturating_add(1));
        }
    }
}

fn snapshot(library: &Library, name_at: u64) -> Result<BTreeMap<Section, Vec<u8>>> {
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
    };
    let mut snapshot = BTreeMap::new();
    snapshot.insert(Section::NAME, sync::encode(&(name_at, &own.username))?);
    snapshot.insert(Section::ART, sync::encode(&art)?);
    let contacts = &library.social.contacts;
    snapshot.insert(Section::FRIENDS, sync::encode(contacts)?);
    if library
        .social
        .device
        .as_ref()
        .is_some_and(|device| device.themes_requested)
    {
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
    Ok(snapshot)
}

fn build_offer(identity: &[u8], desktop: u64, phone: u64) -> Result<Wire> {
    let mut plain = protect(identity, false)?;
    let secret = SecretKey::from_slice(&plain);
    plain.fill(0);
    Ok(Wire::Offer {
        desktop,
        phone,
        secret: secret?.as_secret_bytes().try_into()?,
    })
}

impl Desk {
    pub(crate) fn device_status(&self) -> &'static str {
        if let Some(hint) = self.social.device.hint {
            return hint;
        }
        match &self.library.data.social.device {
            Some(state) if state.confirmed && !self.library.data.social.enabled => {
                "Sync is paused while Friends is off."
            }
            Some(state) if state.confirmed && self.social.connected => "Phone linked. Sync is on.",
            Some(state) if state.confirmed => "Phone linked. Connecting to relays…",
            _ => "Scan a QR code with your phone or paste a device code.",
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

    pub(crate) fn open_device_sync(&mut self, cx: &mut Context<Self>) {
        self.start_device_qr(cx);
        if self.social.device.qr.is_some() {
            self.feedback.clear();
            self.dialog = Some(Dialog::DeviceSync);
            cx.notify();
        }
    }

    pub(crate) fn close_device_sync(&mut self) {
        self.stop_device_qr();
        if matches!(self.dialog, Some(Dialog::DeviceSync)) {
            self.dialog = None;
            self.feedback.clear();
        }
    }

    pub(crate) fn stop_device_qr(&mut self) {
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
                    QrPairingStage::Handshaking | QrPairingStage::Expired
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
                    || phone == 0
                    || !sync::token_matches(&qr.token, &token)
                    || qr.claimed.is_some_and(|claimed| claimed != (peer, phone))
                {
                    return;
                }
                qr.claimed = Some((peer, phone));
                match build_offer(&self.library.data.social.identity, desktop, phone) {
                    Ok(offer) => {
                        self.social.device.pending = Some((sync::now(), peer, offer));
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

    pub(crate) fn link_phone(&mut self, cx: &mut Context<Self>) -> bool {
        let peer = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .and_then(|code| sync::pairing_peer(&code));
        let Some((peer, phone)) = peer else {
            self.social.device.hint = Some("Copy the current device code from your phone first.");
            cx.notify();
            return false;
        };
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
        if let Ok(offer) = build_offer(&self.library.data.social.identity, desktop, phone) {
            self.social.device.pending = Some((sync::now(), peer, offer));
            self.social.device.hint =
                Some("Waiting for your phone. Keep its Sync devices screen open.");
            self.publish_social();
            cx.notify();
            true
        } else {
            self.social.device.hint =
                Some("Couldn’t open your Friends identity. Check the Friends setting.");
            cx.notify();
            false
        }
    }

    pub(super) fn refresh_device(&mut self, cx: &mut Context<Self>) {
        if self.social.device.qr.is_some() && !matches!(self.dialog, Some(Dialog::DeviceSync)) {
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
            self.social.device.hint = Some("The code expired. Create a new code on your phone.");
            cx.notify();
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
        let name_at = state.name_at;
        let generation = self.social.generation;
        device.work = Some(cx.spawn(async move |entity, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { snapshot(&library, name_at) })
                .await;
            let _ = entity.update(cx, |desk, cx| {
                if desk.social.generation != generation {
                    return;
                }
                let device = &mut desk.social.device;
                device.work.take();
                device.built = Some(Instant::now());
                match result {
                    Ok(snapshot) => device.sync.update(snapshot),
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
            .filter(|state| state.confirmed)
        {
            if let Some(at) = self
                .social
                .device
                .ready
                .filter(|at| now.saturating_sub(*at) < sync::PAIR_TTL)
            {
                outbox.push((
                    key,
                    Arc::new(Packet {
                        at,
                        body: Body::Device(Wire::Ready {
                            from: state.local,
                            to: state.peer,
                            themes: false,
                        }),
                    }),
                ));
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
        if let Wire::Ready { from, to, themes } = message {
            if self.social.device.pending.as_ref().is_some_and(|(issued, _, offer)| {
                sync::now().saturating_sub(*issued) < sync::PAIR_TTL
                    && matches!(offer, Wire::Offer { desktop, phone, .. } if (*desktop, *phone) == (to, from))
            }) && self.edit(|library| {
                let preferences = Arc::make_mut(&mut library.social);
                preferences.device = Some(Settings {
                    local: to,
                    peer: from,
                    confirmed: true,
                    themes_requested: themes,
                    name_at: if library.listener.username.is_empty() { 0 } else { sync::now() },
                    ..Settings::default()
                });
                Ok(())
            }).is_some() {
                let qr_generation = self.social.device.qr_generation.wrapping_add(1);
                self.social.device = Device {
                    ready: Some(sync::now()),
                    qr_generation,
                    ..Device::default()
                };
                if matches!(self.dialog, Some(Dialog::DeviceSync)) {
                    self.dialog = None;
                    self.feedback.clear();
                    self.show_action_notice("Phone linked. Sync is on.", cx);
                }
                self.refresh_device(cx);
                cx.notify();
            } else if themes && self.library.data.social.device.as_ref().is_some_and(|state| {
                state.confirmed && state.peer == from && state.local == to && !state.themes_requested
            }) && self.edit(|library| {
                if let Some(state) = Arc::make_mut(&mut library.social).device.as_mut() {
                    state.themes_requested = true;
                }
                Ok(())
            }).is_some() {
                self.social.device.built = None;
                self.refresh_device(cx);
                cx.notify();
            }
            return;
        }
        let Some(state) = self
            .library
            .data
            .social
            .device
            .as_ref()
            .filter(|state| message.addressed_to(state))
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
        let Some((section, version, bytes)) = self.social.device.sync.receive(state, at, message)
        else {
            return;
        };
        let own_key = self.social.key;
        let result = self.edit(move |library| {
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
                Section::ART => {}
                week => {
                    let history: History = sync::decode(&bytes)?;
                    anyhow::ensure!(history.valid(week), "Invalid listening history from phone");
                    import_history(library, origin, week, history);
                }
            }
            Arc::make_mut(&mut library.social)
                .device
                .as_mut()
                .unwrap()
                .received
                .insert(section, version);
            Ok(())
        });
        if result.is_some() {
            if section.range().is_some() {
                self.listener_view.invalidate();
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
            }),
        };
        let event = transport::wrap(&account, peer, &offer).unwrap();
        assert!(transport::unwrap::<Packet>(&Keys::generate(), &event).is_none());
        let (sender, received) = transport::unwrap::<Packet>(&pairing, &event).unwrap();
        let Body::Device(Wire::Offer {
            desktop,
            phone,
            secret,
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
}

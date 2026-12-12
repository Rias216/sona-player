use super::{Sona, caption, icon, palette, pill, title};
use crate::{
    catalog::TrackData,
    device_sync::{
        self as sync, Art, DevicePlatform, History, Playback, PlaybackAction, Section, Settings,
        Wire,
    },
    friend_profile::{self, Approval, Contact, Profile, ProfileUpdate, Ranking, SharedTrack},
    history,
    media::Snapshot,
    social::{self, Body, Packet, TOPICS},
    transport::{self, EventUpdate},
};
use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui::{prelude::*, *};
use nostr::prelude::{FromBech32, Keys, PublicKey, RelayUrl, SecretKey, ToBech32};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

const REFRESH: Duration = Duration::from_secs(12);

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct SavedDevice {
    identity: String,
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "sync::Unlinks::is_empty")]
    unlinks: sync::Unlinks,
    art: Arc<Art>,
    #[serde(default)]
    pub(super) themes: Option<Arc<sync::Themes>>,
    pub(crate) history: BTreeMap<Section, Arc<History>>,
    pub(super) contacts: BTreeMap<PublicKey, Contact>,
    #[serde(default)]
    pub(super) shares: social::Shares,
    #[serde(default = "friends_enabled")]
    pub(super) friends: bool,
}

impl SavedDevice {
    fn peer_platform(&self) -> DevicePlatform {
        self.settings
            .peer_platform
            .unwrap_or(DevicePlatform::Computer)
    }
}

fn friends_enabled() -> bool {
    true
}

#[derive(Default)]
pub(super) struct Device {
    service: Option<transport::Service<Packet>>,
    reader: Option<Task<()>>,
    tick: Option<Task<()>>,
    work: Option<Task<()>>,
    pairing: Option<(u64, u64, Keys)>,
    qr_target: Option<(PublicKey, u64, [u8; 8])>,
    manual_open: bool,
    pub(super) account: Option<PublicKey>,
    pub(super) connected: bool,
    hint: Option<SharedString>,
    sync: sync::Sync,
    collections: bool,
    profile: Option<(u64, Arc<Profile>)>,
    art_banner: Option<Arc<Image>>,
    art_avatar: Option<Arc<Image>>,
    pc_watch: Option<Task<()>>,
    pc_watch_at: u64,
    pc_playback: Option<PcPlayback>,
    target: Option<PlaybackTarget>,
    picker_open: bool,
    pc_command: Option<(u64, Arc<Packet>)>,
    pc_command_at: u64,
    pc_feedback: Option<&'static str>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PlaybackTarget {
    #[default]
    Phone,
    Pc,
}

struct PcPlayback {
    at: u64,
    received: Instant,
    session: u64,
    state: Playback,
    snapshot: Snapshot,
}

impl PcPlayback {
    fn new(at: u64, session: u64, state: Playback) -> Self {
        let queue = state
            .track
            .as_ref()
            .map(|(title, artist)| {
                let video = state.video.as_deref();
                TrackData {
                    id: video.map(str::to_owned).unwrap_or_else(|| {
                        format!("pc-{:016x}", sync::track_key(&format!("{title}\n{artist}")))
                    }),
                    title: title.clone(),
                    artist: artist.clone(),
                    duration: (state.duration_ms / 1000) as u32,
                    thumbnail: video.map_or_else(String::new, |id| {
                        format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")
                    }),
                    ..TrackData::default()
                }
                .into()
            })
            .into_iter()
            .collect();
        let received = Instant::now();
        let snapshot = Snapshot {
            queue,
            position: state.position_at(0),
            duration: state.duration_ms,
            playing: state.playing && !state.buffering,
            buffering: state.buffering,
            wants_play: state.playing,
            shuffle: state.shuffle,
            repeat: state.repeat,
            sampled_at: Some(received),
            ..Snapshot::default()
        };
        Self {
            at,
            received,
            session,
            state,
            snapshot,
        }
    }
}

#[cfg(target_os = "ios")]
use crate::ios::protected_identity;
#[cfg(target_os = "android")]
fn protected_identity(value: &str, encrypt: bool) -> Result<String> {
    use gpui_mobile::android::jni as platform;
    use jni::objects::{JString, JValue};
    let identity = platform::with_env(|env| {
        let activity = platform::activity(env)?;
        let value = env.new_string(value).map_err(|error| error.to_string())?;
        let output = env
            .call_method(
                &activity,
                jni::jni_str!("protectSyncIdentity"),
                jni::jni_sig!("(Ljava/lang/String;Z)Ljava/lang/String;"),
                &[JValue::Object(value.as_ref()), JValue::Bool(encrypt)],
            )
            .and_then(|value| value.l())
            .map_err(|error| error.to_string())?;
        JString::cast_local(env, output)
            .and_then(|value| value.try_to_string(env))
            .map_err(|error| error.to_string())
    })
    .map_err(anyhow::Error::msg)?;
    ensure!(!identity.is_empty(), "Could not open the Android Keystore");
    Ok(identity)
}

fn saved_keys(identity: &str) -> Result<Keys> {
    let payload = protected_identity(identity, false)?;
    let mut plain = STANDARD.decode(payload)?;
    let secret = SecretKey::from_slice(&plain);
    plain.fill(0);
    Ok(Keys::new(secret?))
}

#[cfg(target_os = "ios")]
fn copy_pairing_code(keys: &Keys, phone: u64) -> bool {
    crate::ios::copy_code(&sync::pairing_code(keys, phone))
}
#[cfg(target_os = "android")]
fn copy_pairing_code(keys: &Keys, phone: u64) -> bool {
    use gpui_mobile::android::jni as platform;
    use jni::objects::JValue;
    let code = sync::pairing_code(keys, phone);
    platform::with_env(|env| {
        let activity = platform::activity(env)?;
        let code = env.new_string(code).map_err(|error| error.to_string())?;
        env.call_method(
            &activity,
            jni::jni_str!("copyDeviceCode"),
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(code.as_ref())],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    })
    .is_ok()
}

fn image_data(encoded: &str) -> Option<Arc<Image>> {
    let bytes = STANDARD.decode(encoded).ok()?;
    let format = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Gif => ImageFormat::Gif,
        _ => return None,
    };
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

impl Sona {
    fn start_device_service(
        &mut self,
        keys: Keys,
        pairing: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let account = keys.public_key();
        let (sender, inbox) = async_channel::unbounded();
        let relays = transport::RELAYS
            .into_iter()
            .map(RelayUrl::parse)
            .collect::<Result<Vec<_>, _>>()?;
        let topics = if pairing { &TOPICS[..1] } else { TOPICS };
        let service = transport::Service::start(keys, sender, |event| event, topics, relays)?;
        self.device.service = Some(service);
        self.device.account = (!pairing).then_some(account);
        self.device.connected = false;
        self.device.reader = Some(cx.spawn(async move |entity, cx| {
            while let Ok(event) = inbox.recv().await {
                if entity
                    .update(cx, |this, cx| this.receive_device(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        self.device_tick(cx);
        self.watch_pc(cx);
        Ok(())
    }

    pub(super) fn resume_device(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = &self.saved.device else {
            return;
        };
        let identity = saved.identity.clone();
        if self.saved.collection_edits.is_none() {
            self.capture_collection_edits();
            if self.saved.collection_edits.is_some() && !self.save_confirmed() {
                self.saved.collection_edits = None;
            }
        }
        let result =
            saved_keys(&identity).and_then(|keys| self.start_device_service(keys, false, cx));
        if result.is_err() {
            self.device.hint =
                Some("Couldn’t open your Friends identity. Link this phone again.".into());
        }
        self.update_device_art();
    }

    pub(super) fn start_qr_scan(&mut self, cx: &mut Context<Self>) {
        if self.library_path.is_none() {
            self.device.hint = Some("Your library is unavailable.".into());
            cx.notify();
            return;
        }
        self.device.hint = None;
        if crate::media::open_device_scanner().is_err() {
            self.device.hint = Some("Could not open the QR scanner.".into());
            self.device.manual_open = true;
        }
        cx.notify();
    }

    pub(super) fn device_scan_failed(&mut self, reason: String, cx: &mut Context<Self>) {
        self.device.hint = Some(reason.into());
        self.device.manual_open = true;
        cx.notify();
    }

    pub(super) fn pair_from_qr(&mut self, code: &str, cx: &mut Context<Self>) {
        let Some((pc_peer, desktop, token)) = sync::qr_pairing_peer(code) else {
            self.device.hint = Some("That’s not a valid Sona pairing code.".into());
            cx.notify();
            return;
        };
        if self.library_path.is_none() {
            self.device.hint = Some("Your library is unavailable.".into());
            cx.notify();
            return;
        }
        let keys = Keys::generate();
        self.device.hint = None;
        let phone = self
            .saved
            .device
            .as_ref()
            .map_or_else(|| fastrand::u64(1..), |saved| saved.settings.local);
        self.device.pairing = Some((sync::now(), phone, keys.clone()));
        self.device.qr_target = Some((pc_peer, desktop, token));
        if self.start_device_service(keys, true, cx).is_err() {
            self.device.pairing = None;
            self.device.qr_target = None;
            self.device.hint = Some("Couldn’t connect to the sync relays.".into());
        }
        cx.notify();
    }

    fn paste_pc_code(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "ios")]
        let code = crate::ios::read_code();
        #[cfg(target_os = "android")]
        let code = {
        use gpui_mobile::android::jni as platform;
        use jni::objects::JString;

        platform::with_env(|env| {
            let activity = platform::activity(env)?;
            let value = env
                .call_method(
                    &activity,
                    jni::jni_str!("readDeviceCode"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .and_then(|value| value.l())
                .map_err(|error| error.to_string())?;
            JString::cast_local(env, value)
                .and_then(|value| value.try_to_string(env))
                .map_err(|error| error.to_string())
        })};

        if let Ok(code) = code
            && !code.trim().is_empty()
        {
            self.pair_from_qr(&code, cx);
        } else {
            self.device.hint = Some("Copy the pairing code from your PC first.".into());
            cx.notify();
        }
    }

    fn create_device_code(&mut self, cx: &mut Context<Self>) {
        if self.library_path.is_none() {
            self.device.hint = Some("Your library is unavailable.".into());
            cx.notify();
            return;
        }
        let keys = Keys::generate();
        self.device.hint = None;
        self.device.qr_target = None;
        let phone = self
            .saved
            .device
            .as_ref()
            .map_or_else(|| fastrand::u64(1..), |saved| saved.settings.local);
        self.device.pairing = Some((sync::now(), phone, keys.clone()));
        if self.start_device_service(keys, true, cx).is_err() {
            self.device.pairing = None;
            self.device.hint = Some("Couldn’t connect to the sync relays.".into());
        }
        cx.notify();
    }

    fn cancel_device_code(&mut self, cx: &mut Context<Self>) {
        self.device.pairing = None;
        self.device.qr_target = None;
        self.device.service = None;
        self.device.reader = None;
        self.device.tick = None;
        self.device.work = None;
        self.resume_device(cx);
        cx.notify();
    }

    fn clear_device_link(&mut self, peer: u64, notify_peer: bool, cx: &mut Context<Self>) -> bool {
        let previous_track = self.display_track_id();
        let Some(saved) = self
            .saved
            .device
            .as_mut()
            .filter(|saved| saved.settings.peer == peer && peer != 0)
        else {
            return false;
        };
        let previous = saved.clone();
        let previous_edits = self.saved.collection_edits.take();
        if notify_peer {
            saved.unlinks.record(&saved.settings, sync::now());
        }
        saved.settings = Settings {
            local: fastrand::u64(1..),
            ..Settings::default()
        };
        if !self.save_confirmed() {
            self.saved.device = Some(previous);
            self.saved.collection_edits = previous_edits;
            cx.notify();
            return false;
        }
        self.device.sync = sync::Sync::default();
        self.device.work = None;
        self.device.collections = false;
        self.device.hint = None;
        self.select_phone_playback();
        self.update_pc_watch(cx);
        self.display_playback_changed(previous_track, cx);
        self.message = Some("Device unlinked".into());
        cx.notify();
        true
    }

    fn accept_device_code(
        &mut self,
        peer: PublicKey,
        at: u64,
        message: Wire,
        cx: &mut Context<Self>,
    ) {
        let Wire::Offer {
            desktop,
            phone,
            mut secret,
            ..
        } = message
        else {
            return;
        };
        let Some((created, id, _)) = &self.device.pairing else {
            return;
        };
        if phone != *id
            || self
                .device
                .qr_target
                .is_some_and(|(_, expected_desktop, _)| desktop != expected_desktop)
            || at.saturating_add(sync::MINUTE) < *created
            || sync::now().saturating_sub(*created) >= sync::PAIR_TTL
        {
            return;
        }
        let candidate = SecretKey::from_slice(&secret);
        secret.fill(0);
        let Ok(candidate) = candidate else { return };
        let keys = Keys::new(candidate);
        if peer != keys.public_key() {
            return;
        }
        let Ok(identity) =
            protected_identity(&STANDARD.encode(keys.secret_key().as_secret_bytes()), true)
        else {
            self.device.hint = Some("Couldn’t save your Friends identity.".into());
            cx.notify();
            return;
        };
        let previous = self.saved.device.clone();
        let mut saved = previous
            .as_ref()
            .filter(|saved| saved_keys(&saved.identity).is_ok_and(|old| old.public_key() == peer))
            .cloned()
            .unwrap_or_else(|| SavedDevice {
                identity: String::new(),
                settings: Settings::default(),
                unlinks: sync::Unlinks::default(),
                art: Arc::default(),
                themes: None,
                history: BTreeMap::new(),
                contacts: BTreeMap::new(),
                shares: social::Shares::default(),
                friends: true,
            });
        if saved.settings.peer != desktop {
            saved.settings = Settings::default();
            saved.themes = None;
        }
        saved.identity = identity;
        saved.settings.local = phone;
        saved.settings.peer = desktop;
        saved.settings.confirmed = false;
        self.saved.device = Some(saved);
        let previous_edits = self.saved.collection_edits.clone();
        self.capture_collection_edits();
        if !self.save_confirmed() {
            self.saved.device = previous;
            self.saved.collection_edits = previous_edits;
            self.device.hint = Some("Couldn’t save the device connection.".into());
            cx.notify();
            return;
        }
        self.device = Device::default();
        self.resume_device(cx);
        self.refresh_profile(cx);
        cx.notify();
    }

    fn device_tick(&mut self, cx: &mut Context<Self>) {
        if let Some((at, _, _)) = &self.device.pairing {
            if sync::now().saturating_sub(*at) >= sync::PAIR_TTL {
                self.device.hint = Some(
                    if self.device.qr_target.is_some() {
                        "Connection timed out. Scan the QR code again."
                    } else {
                        "This code expired. Create a new code to try again."
                    }
                    .into(),
                );
                self.cancel_device_code(cx);
                return;
            }
        } else if self
            .device
            .service
            .as_ref()
            .is_some_and(|service| service.stopped())
        {
            self.resume_device(cx);
            return;
        }
        self.publish_device();
        if self.device.account.is_some()
            && self.device.work.is_none()
            && let (Some(directory), Some(saved)) = (self.directory.clone(), &self.saved.device)
        {
            let name = self.saved.listener_name.clone();
            let name_at = saved.settings.name_at;
            let art = self.profile_art();
            let contacts = saved.contacts.clone();
            let remote = saved.history.values().cloned().collect::<Vec<_>>();
            let liked = self.saved.liked.len();
            let collection = self
                .saved
                .collection_edits
                .as_ref()
                .filter(|_| self.device.collections)
                .map(|edits| {
                    (
                        edits.clone(),
                        self.saved.liked.clone(),
                        self.saved.playlists.clone(),
                    )
                });
            let playlists = self
                .saved
                .playlists
                .iter()
                .take(12)
                .map(|p| (friend_profile::label(&p.name, 96), p.tracks.len()))
                .collect::<Vec<_>>();
            let playlist_count = self.saved.playlists.len();
            let task = cx.background_spawn(async move {
                let mut values = BTreeMap::new();
                values.insert(Section::NAME, sync::encode(&(name_at, &name))?);
                values.insert(Section::FRIENDS, sync::encode(&contacts)?);
                let mut collection_too_large = false;
                if let Some((edits, liked, playlists)) = collection {
                    match sync::encode(&edits.snapshot(&liked, &playlists)) {
                        Ok(bytes) => {
                            values.insert(Section::COLLECTION, bytes);
                        }
                        Err(_) => collection_too_large = true,
                    }
                }
                for (week, data) in history::sync_history(&directory) {
                    values.insert(week, sync::encode(&data)?);
                }
                if !contacts.values().any(Contact::mutual) {
                    return Ok((values, None, collection_too_large));
                }
                let overviews = history::synced_overviews(
                    &directory,
                    remote.iter().map(Arc::as_ref),
                    [Some(7), Some(30), None],
                );
                let recent = overviews[2]
                    .recent_times
                    .iter()
                    .map(|(track, at)| (SharedTrack::new(track), *at / 1000))
                    .collect::<Vec<_>>();
                let profile = Profile {
                    name: friend_profile::listener_name(&name),
                    avatar: friend_profile::image_preview(
                        &STANDARD.decode(&art.avatar).unwrap_or_default(),
                        56,
                        56,
                        [0.5; 2],
                        2400,
                    ),
                    banner: friend_profile::image_preview(
                        &STANDARD.decode(&art.banner).unwrap_or_default(),
                        232,
                        66,
                        art.position.map(|p| f32::from(p) / 10_000.),
                        5600,
                    ),
                    periods: overviews.map(|stats| Ranking {
                        echoes: stats.plays as usize,
                        unique_tracks: stats.unique_tracks,
                        unique_artists: stats.unique_artists,
                        seconds: stats.elapsed_ms / 1000,
                        tracks: stats
                            .top_tracks
                            .into_iter()
                            .take(6)
                            .map(|(track, count)| (SharedTrack::new(&track), count as usize))
                            .collect(),
                        artists: stats
                            .top_artists
                            .into_iter()
                            .take(6)
                            .map(|(name, count)| (friend_profile::label(&name, 96), count as usize))
                            .collect(),
                        ..Ranking::default()
                    }),
                    last: recent.first().map(|(track, _)| track.clone()),
                    history: recent,
                    liked,
                    playlist_count,
                    playlists,
                    ..Profile::default()
                }
                .fit();
                Ok::<_, anyhow::Error>((values, Some(profile), collection_too_large))
            });
            self.device.work = Some(cx.spawn(async move |entity, cx| {
                let result = task.await;
                let _ = entity.update(cx, |this, cx| {
                    this.device.work.take();
                    if let Ok((values, profile, collection_too_large)) = result {
                        this.device.sync.update(values);
                        const COLLECTION_ERROR: &str =
                            "Your playlists and liked songs are too large to sync.";
                        if collection_too_large {
                            this.device.hint = Some(COLLECTION_ERROR.into());
                            cx.notify();
                        } else if this.device.hint.as_deref() == Some(COLLECTION_ERROR) {
                            this.device.hint = None;
                            cx.notify();
                        }
                        let now = sync::now();
                        if let Some(profile) = profile
                            && this.device.profile.as_ref().is_none_or(|(at, old)| {
                                **old != profile || now.saturating_sub(*at) >= 30 * sync::MINUTE
                            })
                        {
                            this.device.profile = Some((now, Arc::new(profile)));
                        }
                        this.publish_device();
                    } else {
                        this.device.hint =
                            Some("Couldn’t prepare your listening history for sync.".into());
                        cx.notify();
                    }
                });
            }));
        }
        self.device.tick = Some(cx.spawn(async move |entity, cx| {
            cx.background_executor().timer(REFRESH).await;
            let _ = entity.update(cx, |this, cx| this.device_tick(cx));
        }));
    }

    pub(super) fn publish_device(&mut self) {
        if let (Some((created, phone, _)), Some((pc_peer, desktop, token)), Some(service)) = (
            &self.device.pairing,
            self.device.qr_target,
            self.device.service.as_ref(),
        ) {
            let outbox = vec![(
                pc_peer,
                Arc::new(Packet {
                    at: *created,
                    body: Body::Device(Wire::PairRequest {
                        desktop,
                        phone: *phone,
                        token,
                        preview: None,
                    }),
                }),
            )];
            service.outbox.send_replace(outbox);
            return;
        }
        let (Some(saved), Some(key), Some(service)) = (
            &self.saved.device,
            self.device.account,
            self.device.service.as_ref(),
        ) else {
            return;
        };
        let now = sync::now();
        let state = &saved.settings;
        let mut outbox: Vec<_> = saved
            .unlinks
            .frames(now)
            .map(|(at, message)| {
                (
                    key,
                    Arc::new(Packet {
                        at,
                        body: Body::Device(message),
                    }),
                )
            })
            .collect();
        if state.peer != 0 {
            outbox.extend(
                self.device
                    .sync
                    .frames(state)
                    .into_iter()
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
            outbox.push((
                key,
                Arc::new(Packet {
                    at: now / sync::MINUTE * sync::MINUTE,
                    body: Body::Device(Wire::Ready {
                        from: state.local,
                        to: state.peer,
                        themes: !state.confirmed || saved.themes.is_none(),
                        collections: true,
                        platform: Some(DevicePlatform::CURRENT),
                    }),
                }),
            ));
            if now.saturating_sub(self.device.pc_watch_at) < sync::PLAYBACK_LEASE {
                outbox.push((
                    key,
                    Arc::new(Packet {
                        at: self.device.pc_watch_at,
                        body: Body::Device(Wire::WatchPlayback {
                            from: state.local,
                            to: state.peer,
                        }),
                    }),
                ));
            }
            if let Some((_, packet)) = &self.device.pc_command
                && sync::command_is_fresh(packet.at, now)
            {
                outbox.push((key, packet.clone()));
            }
        }
        if saved.friends {
            for (&peer, contact) in &saved.contacts {
                if let Some(action) = &contact.local {
                    outbox.push((
                        peer,
                        Arc::new(Packet {
                            at: action
                                .at
                                .max(now / (12 * 60 * sync::MINUTE) * (12 * 60 * sync::MINUTE)),
                            body: Body::Contact(action.clone()),
                        }),
                    ));
                }
                if let Some(consent) = contact.profile_consent()
                    && let Some((at, profile)) = &self.device.profile
                {
                    outbox.push((
                        peer,
                        Arc::new(Packet {
                            at: (*at).max(consent.sender),
                            body: Body::Profile(ProfileUpdate {
                                profile: profile.clone(),
                                consent: Some(consent),
                            }),
                        }),
                    ));
                }
            }
            social::publish_shares(&saved.shares, &saved.contacts, &mut outbox);
            self.room.publish(
                key,
                friend_profile::listener_name(&self.saved.listener_name),
                &self.playback,
                self.saved.recent.first(),
                &saved.contacts,
                &mut outbox,
            );
        }
        service.outbox.send_replace(outbox);
    }

    fn receive_device(&mut self, event: EventUpdate<Packet>, cx: &mut Context<Self>) {
        let (peer, packet) = match event {
            EventUpdate::Connected(connected) => {
                self.device.connected = connected;
                if connected && self.device.account.is_some() {
                    self.update_pc_watch(cx);
                } else {
                    cx.notify();
                }
                return;
            }
            EventUpdate::Incoming(peer, packet) => (peer, packet),
            EventUpdate::ShareAccepted(peer, id) => {
                if let Some(saved) = &mut self.saved.device
                    && social::share_accepted(&mut saved.shares, peer, id)
                {
                    self.message = Some("Share sent".into());
                    self.save(cx);
                    cx.notify();
                }
                return;
            }
        };
        if self.device.pairing.is_some() {
            if let Body::Device(message) = packet.body {
                self.accept_device_code(peer, packet.at, message, cx);
            }
            return;
        }
        let Some(saved) = self.saved.device.as_mut() else {
            return;
        };
        match packet.body {
            Body::Live(live)
                if saved.friends && saved.contacts.get(&peer).is_some_and(Contact::mutual) =>
            {
                self.room.receive_live(peer, packet.at, live);
            }
            Body::Session(message) if saved.friends => {
                if self.room.receive_session(peer, packet.at, message) {
                    self.leave_room("The listening room ended", cx);
                    return;
                }
                self.drive_room(cx);
            }
            Body::Share(part) if saved.friends => {
                let unread =
                    self.pages.last().map(|entry| entry.page) != Some(super::Page::Notifications);
                if let Some(message) = self.share_inbox.receive(
                    &mut saved.shares,
                    &saved.contacts,
                    peer,
                    packet.at,
                    part,
                    unread,
                ) {
                    if unread {
                        self.message = Some(message);
                    }
                    self.save(cx);
                }
            }
            Body::Device(message) => {
                if saved.settings.peer == 0
                    || Some(peer) != self.device.account
                    || !message.addressed_to(&saved.settings)
                {
                    return;
                }
                if let Wire::Unlink { from, .. } = message {
                    self.clear_device_link(from, false, cx);
                    return;
                }
                if let Wire::Ready {
                    collections,
                    platform,
                    ..
                } = message
                {
                    let new_platform =
                        platform.is_some() && saved.settings.peer_platform != platform;
                    if !saved.settings.confirmed || new_platform {
                        let confirmed = saved.settings.confirmed;
                        let peer_platform = saved.settings.peer_platform;
                        saved.settings.confirmed = true;
                        if let Some(platform) = platform {
                            saved.settings.peer_platform = Some(platform);
                        }
                        if !self.save_confirmed() {
                            let settings = &mut self.saved.device.as_mut().unwrap().settings;
                            settings.confirmed = confirmed;
                            settings.peer_platform = peer_platform;
                        }
                        cx.notify();
                    }
                    if collections && !self.device.collections {
                        self.device.collections = true;
                        self.device.work = None;
                        self.device_tick(cx);
                    }
                    return;
                }
                if message.is_playback() {
                    if let Wire::Playback { session, state, .. } = message {
                        self.receive_pc_playback(packet.at, session, state, cx);
                    }
                    return;
                }
                let Some((section, version, bytes)) =
                    self.device
                        .sync
                        .receive(&saved.settings, packet.at, message)
                else {
                    self.publish_device();
                    return;
                };
                let previous = saved.clone();
                let previous_name = self.saved.listener_name.clone();
                let previous_collection = (section == Section::COLLECTION).then(|| {
                    (
                        self.saved.collection_edits.clone(),
                        self.saved.liked.clone(),
                        self.saved.playlists.clone(),
                    )
                });
                let mut collection_changed = false;
                let applied = (|| -> Result<()> {
                    match section {
                        Section::NAME => {
                            let (at, name): (u64, String) = sync::decode(&bytes)?;
                            if name.len() <= 1024
                                && at <= sync::now().saturating_add(sync::MINUTE)
                                && (at, name.as_str())
                                    > (saved.settings.name_at, self.saved.listener_name.as_str())
                            {
                                self.saved.listener_name = name;
                                saved.settings.name_at = at;
                            }
                        }
                        Section::FRIENDS => {
                            let contacts: BTreeMap<PublicKey, Contact> = sync::decode(&bytes)?;
                            for (friend, incoming) in contacts
                                .into_iter()
                                .filter(|(friend, _)| *friend != peer)
                                .take(128)
                            {
                                if let Some(contact) = contact_mut(&mut saved.contacts, friend) {
                                    contact.merge(incoming);
                                }
                            }
                        }
                        Section::ART => saved.art = Arc::new(sync::decode(&bytes)?),
                        Section::COLLECTION => {
                            let incoming = sync::decode(&bytes)?;
                            let needs_capture = self.saved.collection_edits.is_none();
                            let edits = self
                                .saved
                                .collection_edits
                                .get_or_insert_with(Default::default);
                            let edits = Arc::make_mut(edits);
                            if needs_capture {
                                edits.capture(
                                    saved.settings.local,
                                    &self.saved.liked,
                                    &self.saved.playlists,
                                );
                            }
                            collection_changed = edits.merge(
                                &mut self.saved.liked,
                                &mut self.saved.playlists,
                                incoming,
                            )?;
                        }
                        Section::THEMES => {
                            let themes: sync::Themes = sync::decode(&bytes)?;
                            ensure!(themes.valid(), "Invalid Windows themes");
                            saved.themes = Some(Arc::new(themes));
                        }
                        week => {
                            let history: History = sync::decode(&bytes)?;
                            ensure!(history.valid(week), "Invalid listening history from PC");
                            saved.history.insert(week, Arc::new(history));
                        }
                    }
                    saved.settings.confirmed = true;
                    saved.settings.received.insert(section, version);
                    Ok(())
                })();
                if applied.is_ok() && self.save_confirmed() {
                    let state = &self.saved.device.as_ref().unwrap().settings;
                    self.device.sync.committed(state, section, version);
                    if section == Section::ART {
                        self.update_device_art();
                    }
                    if section.range().is_some() {
                        self.refresh_profile(cx);
                    }
                    if collection_changed {
                        self.pages.retain(|entry| match entry.page {
                            super::Page::Playlist(id)
                            | super::Page::PlaylistEdit(Some(id))
                            | super::Page::PlaylistDelete(id) => self
                                .saved
                                .playlists
                                .iter()
                                .any(|playlist| playlist.id == id),
                            _ => true,
                        });
                        self.update_back();
                        self.refresh_discovery(cx);
                    }
                } else {
                    self.saved.device = Some(previous);
                    self.saved.listener_name = previous_name;
                    if let Some((edits, liked, playlists)) = previous_collection {
                        self.saved.collection_edits = edits;
                        self.saved.liked = liked;
                        self.saved.playlists = playlists;
                    }
                }
            }
            Body::Contact(action) if saved.friends => {
                if let Some(contact) = contact_mut(&mut saved.contacts, peer)
                    && contact.remote.as_ref().is_none_or(|old| action.at > old.at)
                {
                    if !action.approved {
                        contact.local = None;
                        contact.profile = None;
                    }
                    contact.remote = Some(action);
                    contact.dismissed = false;
                    self.save(cx);
                }
            }
            Body::Profile(update) if saved.friends => {
                if let Some(contact) = saved.contacts.get_mut(&peer)
                    && contact.accepts_profile(packet.at, &update)
                {
                    contact.receive_profile(packet.at, update);
                    self.save(cx);
                }
            }
            _ => (),
        }
        self.publish_device();
        cx.notify();
    }

    fn watch_pc(&mut self, cx: &mut Context<Self>) {
        if self.device.pc_watch.is_none() {
            self.update_pc_watch(cx);
        }
    }

    fn update_pc_watch(&mut self, cx: &mut Context<Self>) {
        self.device.pc_watch.take();
        if self.device.account.is_none()
            || self
                .saved
                .device
                .as_ref()
                .is_none_or(|saved| saved.settings.peer == 0)
        {
            self.device.pc_playback = None;
            self.device.pc_command = None;
            self.device.pc_feedback = None;
            self.device.pc_watch_at = 0;
            self.publish_device();
            return;
        }
        let now = sync::now();
        self.device.pc_watch_at = now.max(self.device.pc_watch_at.saturating_add(1));
        if self
            .device
            .pc_command
            .as_ref()
            .is_some_and(|(_, packet)| !sync::command_is_fresh(packet.at, now))
        {
            self.device.pc_command = None;
            self.device.pc_feedback = Some("PC didn’t confirm the command.");
        }
        self.refresh_playback_clock(cx);
        self.publish_device();
        cx.notify();
        self.device.pc_watch = Some(cx.spawn(async move |entity, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(sync::PLAYBACK_REFRESH))
                .await;
            let _ = entity.update(cx, |this, cx| this.update_pc_watch(cx));
        }));
    }

    fn send_pc_command(&mut self, action: PlaybackAction, cx: &mut Context<Self>) {
        let (Some(playback), Some(saved)) = (self.current_pc_playback(), &self.saved.device) else {
            return;
        };
        if playback.state.locked || self.device.pc_command.is_some() {
            return;
        }
        let session = playback.session;
        let state = &saved.settings;
        let id = fastrand::u64(1..);
        let at = sync::now().max(self.device.pc_command_at.saturating_add(1));
        self.device.pc_command_at = at;
        self.device.pc_command = Some((
            id,
            Arc::new(Packet {
                at,
                body: Body::Device(Wire::ControlPlayback {
                    from: state.local,
                    to: state.peer,
                    session,
                    id,
                    action,
                }),
            }),
        ));
        self.device.pc_feedback = None;
        self.publish_device();
        cx.notify();
    }

    fn receive_pc_playback(
        &mut self,
        at: u64,
        session: u64,
        state: Playback,
        cx: &mut Context<Self>,
    ) {
        if self.device.pc_playback.as_ref().is_some_and(|previous| {
            previous.at >= at
                && (previous.session == session
                    || previous.received.elapsed() < Duration::from_millis(sync::PLAYBACK_LEASE))
        }) {
            return;
        }
        let previous = self.display_track_id();
        if let Some((id, _)) = self.device.pc_command.as_ref()
            && let Some((acknowledged, accepted)) = state.command
            && *id == acknowledged
        {
            self.device.pc_command = None;
            self.device.pc_feedback = (!accepted).then_some(if state.locked {
                "Listen Together controls playback on the PC."
            } else {
                "The track changed on the PC."
            });
            self.publish_device();
        }
        self.device.pc_playback = Some(PcPlayback::new(at, session, state));
        self.display_playback_changed(previous, cx);
        cx.notify();
    }

    fn current_pc_playback(&self) -> Option<&PcPlayback> {
        self.device.connected.then_some(())?;
        self.device.pc_playback.as_ref().filter(|playback| {
            playback.received.elapsed() < Duration::from_millis(sync::PLAYBACK_LEASE)
        })
    }

    pub(super) fn playback_target(&self) -> PlaybackTarget {
        if self.room.active() {
            return PlaybackTarget::Phone;
        }
        match self.device.target {
            Some(PlaybackTarget::Pc) if self.current_pc_playback().is_some() => PlaybackTarget::Pc,
            None if !self.playback.playing && !self.playback.wants_play && self.pc_is_playing() => {
                PlaybackTarget::Pc
            }
            _ => PlaybackTarget::Phone,
        }
    }

    fn pc_is_playing(&self) -> bool {
        self.current_pc_playback()
            .is_some_and(|playback| playback.state.playing && playback.snapshot.track().is_some())
    }

    pub(super) fn select_phone_playback(&mut self) {
        self.device.target = Some(PlaybackTarget::Phone);
        self.device.picker_open = false;
    }

    pub(super) fn player_snapshot(&self) -> Option<&Snapshot> {
        self.snapshot_for(self.playback_target())
    }

    pub(super) fn mini_playback_target(&self) -> PlaybackTarget {
        if self.room.active() {
            return PlaybackTarget::Phone;
        }
        match self.playback_target() {
            PlaybackTarget::Phone if self.playback.track().is_none() && self.pc_is_playing() => {
                PlaybackTarget::Pc
            }
            PlaybackTarget::Pc if self.player_snapshot().and_then(Snapshot::track).is_none() => {
                PlaybackTarget::Phone
            }
            target => target,
        }
    }

    pub(super) fn snapshot_for(&self, target: PlaybackTarget) -> Option<&Snapshot> {
        match target {
            PlaybackTarget::Phone => Some(&self.playback),
            PlaybackTarget::Pc => self
                .current_pc_playback()
                .map(|playback| &playback.snapshot),
        }
    }

    pub(super) fn select_playback_target(
        &mut self,
        target: PlaybackTarget,
        cx: &mut Context<Self>,
    ) {
        if target == PlaybackTarget::Pc && self.current_pc_playback().is_none() {
            return;
        }
        let previous = self.display_track_id();
        self.device.target = Some(target);
        self.device.picker_open = false;
        self.display_playback_changed(previous, cx);
        cx.notify();
    }

    pub(super) fn close_playback_picker(&mut self) -> bool {
        std::mem::take(&mut self.device.picker_open)
    }

    pub(super) fn playback_command(
        &mut self,
        target: PlaybackTarget,
        command: &str,
        value: u64,
        cx: &mut Context<Self>,
    ) {
        if target == PlaybackTarget::Phone {
            if self.room.locked(self.device.account) {
                self.message = Some("The room DJ controls playback".into());
                cx.notify();
                return;
            }
            if !self.cycle_phone_mode(command, cx) {
                self.command(command, value);
            }
            return;
        }
        let Some(playback) = self.current_pc_playback() else {
            return;
        };
        let action = match command {
            "toggle" if playback.state.playing => PlaybackAction::Pause,
            "toggle" => PlaybackAction::Play,
            "previous" => PlaybackAction::Previous,
            "next" => PlaybackAction::Next,
            "shuffle" => PlaybackAction::Shuffle,
            "repeat" => PlaybackAction::Repeat,
            "seek" if playback.state.track_key != 0 && playback.state.duration_ms > 0 => {
                PlaybackAction::Seek {
                    position_ms: value.min(playback.state.duration_ms),
                    track_key: playback.state.track_key,
                }
            }
            _ => return,
        };
        self.send_pc_command(action, cx);
    }

    pub(super) fn playback_controls_available(&self) -> bool {
        if self.playback_target() == PlaybackTarget::Phone {
            !self.room.locked(self.device.account)
        } else {
            self.current_pc_playback()
                .is_some_and(|playback| !playback.state.locked)
        }
    }

    pub(super) fn playback_device_button(
        &self,
        compact: bool,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        if self.room.active() {
            return None;
        }
        let saved = self
            .saved
            .device
            .as_ref()
            .filter(|saved| saved.settings.confirmed)?;
        let target = self.playback_target();
        let label = match target {
            PlaybackTarget::Phone => "This phone",
            PlaybackTarget::Pc => saved.peer_platform().label(),
        };
        let button = if compact {
            super::control("playback-device", "icons/speaker-on.svg", palette().accent)
        } else {
            pill(
                "playback-device",
                label,
                "icons/speaker-on.svg",
                target == PlaybackTarget::Pc,
            )
        };
        Some(button.on_click(cx.listener(|this, _, _, cx| {
            crate::media::haptic(0);
            this.device.picker_open = true;
            cx.notify();
        })))
    }

    pub(super) fn playback_device_feedback(&self) -> Option<&'static str> {
        self.device
            .pc_feedback
            .filter(|_| self.playback_target() == PlaybackTarget::Pc)
    }

    pub(super) fn playback_devices(&self, cx: &Context<Self>) -> Option<Div> {
        let button = self.playback_device_button(false, cx)?;
        Some(
            div()
                .flex()
                .flex_none()
                .flex_col()
                .gap_2()
                .child(button.self_start())
                .children(self.playback_device_feedback().map(caption)),
        )
    }

    pub(super) fn playback_device_picker(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.device.picker_open || self.room.active() {
            return None;
        }
        let target = self.playback_target();
        let pc = self.current_pc_playback();
        let pc_status = pc.map_or_else(
            || "Unavailable".to_owned(),
            |playback| {
                if playback.state.locked {
                    "Listen Together controls playback".to_owned()
                } else if let Some(track) = playback.snapshot.track() {
                    let status = if playback.state.playing {
                        "Playing"
                    } else {
                        "Paused"
                    };
                    format!("{status} · {}", track.title)
                } else {
                    "Available".to_owned()
                }
            },
        );
        let phone_status = self.playback.track().map_or_else(
            || "Play music on this device".to_owned(),
            |track| track.title.clone(),
        );
        let platform = self
            .saved
            .device
            .as_ref()
            .map_or(DevicePlatform::Computer, SavedDevice::peer_platform);
        let choices = [
            (
                PlaybackTarget::Phone,
                "This phone",
                DevicePlatform::CURRENT,
                phone_status,
                true,
            ),
            (
                PlaybackTarget::Pc,
                platform.label(),
                platform,
                pc_status,
                pc.is_some(),
            ),
        ];
        let mut list = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette().outline))
            .bg(rgb(palette().surface))
            .children(
                choices.map(|(candidate, name, platform, status, available)| {
                    div()
                        .id(name)
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_h(px(56.))
                        .px_2()
                        .opacity(if available { 1. } else { 0.6 })
                        .rounded_md()
                        .when(target == candidate, |row| row.bg(rgb(palette().background)))
                        .child(super::emblem(
                            super::icons::device_icon(platform),
                            34.,
                            false,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(title(name, 14.))
                                .child(caption(status).truncate()),
                        )
                        .when(target == candidate, |row| {
                            row.child(icon("icons/check.svg", palette().accent, 16.))
                        })
                        .when(available, |row| {
                            row.on_click(cx.listener(move |this, _, _, cx| {
                                crate::media::haptic(0);
                                this.select_playback_target(candidate, cx)
                            }))
                        })
                }),
            );
        if target == PlaybackTarget::Pc
            && let Some(pc) = pc.filter(|playback| !playback.state.locked)
        {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .child(caption(format!("PC volume {}%", pc.state.volume)).flex_1())
                    .children(
                        [
                            ("pc-quieter", "Quieter", PlaybackAction::VolumeDown),
                            ("pc-louder", "Louder", PlaybackAction::VolumeUp),
                        ]
                        .map(|(id, label, action)| {
                            pill(id, label, "icons/speaker-on.svg", false)
                                .px_2()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send_pc_command(action, cx)
                                }))
                        }),
                    ),
            );
        }
        let panel = super::surface()
            .id("device-picker-panel")
            .occlude()
            .w_full()
            .max_w(px(520.))
            .mx_auto()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(palette().chrome))
            .child(
                div()
                    .pl_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(super::section_title("Playback device"))
                    .child(
                        super::control("close-device-picker", "icons/close.svg", palette().muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_playback_picker();
                                cx.notify();
                            })),
                    ),
            )
            .child(list)
            .into_any_element();
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .justify_end()
                .child(
                    div()
                        .id("device-picker-backdrop")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x00000080))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_playback_picker();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .p_3()
                        .child(if self.saved.reduce_motion {
                            panel
                        } else {
                            super::motion::sheet_enter("device-picker-enter", false, panel)
                        }),
                ),
        )
    }

    fn profile_art(&self) -> Art {
        let mut art = self
            .saved
            .device
            .as_ref()
            .map_or_else(Art::default, |saved| (*saved.art).clone());
        if let Some(local) = &self.saved.local_art {
            if !local.avatar.is_empty() {
                art.avatar.clone_from(&local.avatar);
            }
            if !local.banner.is_empty() {
                art.banner.clone_from(&local.banner);
                art.position = local.position;
            }
        }
        art
    }

    pub(super) fn update_device_art(&mut self) {
        let art = self.profile_art();
        self.device.art_banner = if self
            .saved
            .local_art
            .as_ref()
            .is_some_and(|local| !local.banner.is_empty())
        {
            image_data(&art.banner)
        } else {
            let bytes = STANDARD.decode(&art.banner).unwrap_or_default();
            let preview = friend_profile::image_preview(
                &bytes,
                1080,
                480,
                art.position.map(|p| f32::from(p) / 10_000.),
                250_000,
            );
            image_data(&preview).or_else(|| image_data(&art.banner))
        };
        self.device.art_avatar = image_data(&art.avatar);
    }

    pub(super) fn device_banner(&self) -> Option<Img> {
        Some(
            img(self.device.art_banner.clone()?)
                .size_full()
                .object_fit(ObjectFit::Cover),
        )
    }

    pub(super) fn device_avatar(&self) -> Option<Img> {
        Some(
            img(self.device.art_avatar.clone()?)
                .size_full()
                .rounded_full()
                .object_fit(ObjectFit::Cover),
        )
    }

    pub(super) fn device_view(&self, cx: &Context<Self>) -> AnyElement {
        let saved = self
            .saved
            .device
            .as_ref()
            .filter(|saved| saved.settings.peer != 0);
        let linked = saved.map(|saved| {
            let platform = saved.peer_platform();
            let peer = saved.settings.peer;
            super::surface()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .child(super::section_title("Linked devices"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(super::emblem(
                            super::icons::device_icon(platform),
                            42.,
                            false,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(title(platform.label(), 16.))
                                .child(caption(if !saved.settings.confirmed {
                                    "Waiting for confirmation"
                                } else if self.device.connected {
                                    "Linked"
                                } else {
                                    "Linked · reconnecting to sync relays"
                                })),
                        )
                        .when(self.device.pairing.is_none(), |row| {
                            row.child(
                                pill("unlink-device", "Unlink", "icons/trash.svg", false).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.open(super::Page::UnlinkDevice(peer));
                                        cx.notify();
                                    }),
                                ),
                            )
                        }),
                )
        });
        let status: SharedString = self.device.hint.clone().unwrap_or_else(|| {
            if self.device.qr_target.is_some() {
                if self.device.connected {
                    "Connected to relays. Finishing the device link…"
                } else {
                    "Connecting to your computer…"
                }
            } else if self.device.pairing.is_some() {
                "Waiting for your computer…"
            } else {
                match saved {
                    Some(_) => "A new pairing replaces this device link.",
                    None => {
                        "On your computer, open Settings → Integrations → Device Sync, select Link device, and scan the QR code."
                    }
                }
            }
            .into()
        });
        let mut panel = super::surface()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(super::emblem("icons/link.svg", 44., false))
                    .child(title(
                        if saved.is_some() {
                            "Link again"
                        } else {
                            "Link a computer"
                        },
                        20.,
                    )),
            )
            .child(caption(status));
        if let Some((_, phone, keys)) = &self.device.pairing {
            if self.device.qr_target.is_some() {
                panel = panel.child(
                    pill("cancel-device", "Cancel", "icons/close.svg", false)
                        .self_start()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.device.hint = None;
                            this.cancel_device_code(cx);
                        })),
                );
            } else {
                let code = sync::pairing_code(keys, *phone);
                let (first, second) = code.split_at(code.len() / 2);
                panel = panel
                    .child(caption("On your computer, open Settings → Integrations → Device Sync → Link device, then choose Paste pairing code. This private code expires after five minutes."))
                    .child(title(format!("{first}\n{second}"), 13.))
                    .child(pill("copy-device", "Copy device code", "icons/copy.svg", true).self_start()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some((_, phone, keys)) = &this.device.pairing {
                                this.device.hint = Some(if copy_pairing_code(keys, *phone) {
                                    "Device code copied."
                                } else {
                                    "Couldn’t copy the device code."
                                }.into());
                                cx.notify();
                            }
                        })))
                    .child(pill("cancel-device", "Cancel", "icons/close.svg", false).self_start()
                        .on_click(cx.listener(|this, _, _, cx| { this.device.hint = None; this.cancel_device_code(cx); })));
            }
        } else {
            panel = panel
                .child(
                    pill(
                        "scan-device-qr",
                        if saved.is_some() {
                            "Scan QR to link again"
                        } else {
                            "Scan QR code"
                        },
                        "icons/qr-code.svg",
                        true,
                    )
                    .self_start()
                    .on_click(cx.listener(|this, _, _, cx| this.start_qr_scan(cx))),
                )
                .child(
                    pill(
                        "toggle-manual-sync",
                        if self.device.manual_open {
                            "Hide code options"
                        } else {
                            "Use code instead"
                        },
                        "icons/link.svg",
                        false,
                    )
                    .self_start()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.device.manual_open = !this.device.manual_open;
                        cx.notify();
                    })),
                )
                .when(self.device.manual_open, |column| {
                    column.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_3()
                            .rounded_lg()
                            .bg(rgb(palette().surface))
                            .border_1()
                            .border_color(rgb(palette().outline))
                            .child(caption(
                                "Paste the pairing code copied from your PC, or create a code on this phone.",
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        pill(
                                            "paste-pc-code",
                                            "Paste PC code",
                                            "icons/clipboard.svg",
                                            false,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.paste_pc_code(cx)
                                        })),
                                    )
                                    .child(
                                        pill(
                                            "new-device",
                                            if saved.is_some() {
                                                "Create new code"
                                            } else {
                                                "Create device code"
                                            },
                                            "icons/link.svg",
                                            false,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.create_device_code(cx)
                                        })),
                                    ),
                            ),
                    )
                });
        }
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(linked)
            .child(panel)
            .into_any_element()
    }

    pub(super) fn unlink_device_view(&self, peer: u64, cx: &Context<Self>) -> AnyElement {
        let platform = self
            .saved
            .device
            .as_ref()
            .filter(|saved| saved.settings.peer == peer)
            .map(SavedDevice::peer_platform);
        super::surface()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .when_some(platform, |panel, platform| panel
                .child(super::emblem(super::icons::device_icon(platform), 44., false))
                .child(title(format!("Unlink {}?", platform.label()), 20.)))
            .child(caption(if platform.is_some() {
                "Sync with this device will stop. Both devices keep their libraries and listening history."
            } else {
                "This device is already unlinked."
            }))
            .child(div().flex().flex_wrap().gap_2()
                .child(pill("cancel-unlink-device", "Cancel", "icons/back.svg", false)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.back();
                        cx.notify();
                    })))
                .when(platform.is_some(), |row| row.child(
                    pill("confirm-unlink-device", "Unlink", "icons/trash.svg", true)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.clear_device_link(peer, true, cx) {
                                this.back();
                                cx.notify();
                            }
                        })),
                )))
            .into_any_element()
    }

    pub(super) fn set_friends(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled && self.saved.device.is_none() {
            let keys = Keys::generate();
            let Ok(identity) =
                protected_identity(&STANDARD.encode(keys.secret_key().as_secret_bytes()), true)
            else {
                self.message = Some("Could not save your Friends identity".into());
                cx.notify();
                return;
            };
            self.saved.device = Some(SavedDevice {
                identity,
                settings: Settings {
                    local: fastrand::u64(1..),
                    ..Settings::default()
                },
                unlinks: sync::Unlinks::default(),
                art: Arc::default(),
                themes: None,
                history: BTreeMap::new(),
                contacts: BTreeMap::new(),
                shares: social::Shares::default(),
                friends: true,
            });
            if !self.save_confirmed() {
                self.saved.device = None;
                cx.notify();
                return;
            }
            self.resume_device(cx);
        } else if let Some(saved) = &mut self.saved.device {
            saved.friends = enabled;
            self.save(cx);
            if enabled {
                self.resume_device(cx);
            } else {
                self.leave_room("Friends paused", cx);
            }
        }
        self.publish_device();
        cx.notify();
    }

    pub(super) fn friends_view(&self, cx: &Context<Self>) -> AnyElement {
        let Some(saved) = self.saved.device.as_ref().filter(|saved| saved.friends) else {
            return super::surface()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .child(super::emblem("icons/person.svg", 48., false))
                .child(caption(
                    "Exchange friend codes, share songs, and listen together.",
                ))
                .child(
                    pill("enable-friends", "Enable Friends", "icons/person.svg", true)
                        .self_start()
                        .on_click(cx.listener(|this, _, _, cx| this.set_friends(true, cx))),
                )
                .into_any_element();
        };
        let mut friends = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.shortcut("Listen Together", "icons/radio.svg", super::Page::Room, cx))
            .child(self.shortcut(
                "Notifications",
                "icons/bell.svg",
                super::Page::Notifications,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        pill("copy-friend", "Copy friend code", "icons/copy.svg", false).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Some(code) =
                                    this.device.account.and_then(|key| key.to_bech32().ok())
                                {
                                    cx.write_to_clipboard(ClipboardItem::new_string(format!(
                                        "sona:{code}"
                                    )));
                                }
                            }),
                        ),
                    )
                    .child(
                        pill(
                            "paste-friend",
                            "Paste friend code",
                            "icons/person.svg",
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(key) = cx
                                .read_from_clipboard()
                                .and_then(|clip| clip.text())
                                .and_then(|text| {
                                    PublicKey::from_bech32(text.trim().strip_prefix("sona:")?).ok()
                                })
                            {
                                this.update_friend(key, true, cx);
                            }
                        })),
                    ),
            );
        if saved.contacts.values().all(|contact| !contact.visible()) {
            friends = friends.child(caption("Your friends and pending requests appear here."));
        }
        friends
            .children(
                saved
                    .contacts
                    .iter()
                    .filter(|(_, contact)| contact.visible())
                    .map(|(&peer, contact)| {
                        let summary = if contact.mutual() {
                            "Friend"
                        } else if contact.requested() {
                            "Friend request"
                        } else {
                            "Request sent"
                        };
                        let mut heading = div().flex().items_center().gap_2();
                        if let Some(image) = contact
                            .profile
                            .as_ref()
                            .and_then(|(_, profile)| image_data(&profile.avatar))
                        {
                            heading = heading.child(
                                img(image)
                                    .size(px(44.))
                                    .rounded_full()
                                    .object_fit(ObjectFit::Cover),
                            );
                        }
                        let mut card = div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_3()
                            .rounded_lg()
                            .bg(rgb(palette().surface))
                            .child(
                                heading.child(
                                    div()
                                        .child(title(contact.name().to_owned(), 18.))
                                        .child(caption(summary)),
                                ),
                            );
                        if let Some((_, profile)) = &contact.profile {
                            if let Some(image) = image_data(&profile.banner) {
                                card = card.child(
                                    img(image)
                                        .w_full()
                                        .h(px(90.))
                                        .rounded_md()
                                        .object_fit(ObjectFit::Cover),
                                );
                            }
                            card = card.child(caption(format!(
                                "{} plays all time",
                                profile.periods[2].echoes
                            )));
                            if let Some(track) = &profile.last {
                                card = card.child(caption(format!(
                                    "Last played · {} · {}",
                                    track.title, track.artist
                                )));
                            }
                        }
                        if contact.requested() && !contact.approved() {
                            card = card.child(
                                pill(
                                    (
                                        "accept-friend",
                                        peer.as_bytes()[..8]
                                            .try_into()
                                            .map(u64::from_be_bytes)
                                            .unwrap(),
                                    ),
                                    "Accept",
                                    "icons/check.svg",
                                    true,
                                )
                                .self_start()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.update_friend(peer, true, cx),
                                )),
                            );
                        }
                        card.child(
                            pill(
                                (
                                    "remove-friend",
                                    peer.as_bytes()[..8]
                                        .try_into()
                                        .map(u64::from_be_bytes)
                                        .unwrap(),
                                ),
                                if contact.mutual() {
                                    "Remove"
                                } else {
                                    "Dismiss"
                                },
                                "icons/close.svg",
                                false,
                            )
                            .self_start()
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.update_friend(peer, false, cx),
                            )),
                        )
                    }),
            )
            .into_any_element()
    }

    fn update_friend(&mut self, peer: PublicKey, approved: bool, cx: &mut Context<Self>) {
        if self.device.account.is_none_or(|key| key == peer) {
            return;
        }
        let Some(saved) = &mut self.saved.device else {
            return;
        };
        if let Some(contact) = contact_mut(&mut saved.contacts, peer) {
            let now = sync::now();
            let at = contact
                .local
                .as_ref()
                .map_or(now, |action| now.max(action.at.saturating_add(1)));
            contact.local = Some(Approval {
                at,
                approved,
                name: friend_profile::listener_name(&self.saved.listener_name),
            });
            contact.dismissed = !approved;
            if !approved {
                contact.profile = None;
            }
            self.save(cx);
            self.publish_device();
            cx.notify();
        }
    }
}

fn contact_mut(
    contacts: &mut BTreeMap<PublicKey, Contact>,
    peer: PublicKey,
) -> Option<&mut Contact> {
    if !contacts.contains_key(&peer) && contacts.len() >= 128 {
        let oldest = contacts
            .iter()
            .filter(|(_, contact)| !contact.visible())
            .min_by_key(|(_, contact)| contact.local.as_ref().map_or(0, |action| action.at))
            .map(|(key, _)| *key)?;
        contacts.remove(&oldest);
    }
    Some(contacts.entry(peer).or_default())
}

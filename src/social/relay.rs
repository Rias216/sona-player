use super::{Body, NetworkEvent, Packet, Topic, unix_time_ms};
use crate::player::Event as UiEvent;
use anyhow::{Result, ensure};
use futures_util::{
    StreamExt,
    future::{AbortHandle, Abortable},
    stream::FuturesUnordered,
};
use nostr::{
    nips::{
        nip44,
        nip59::{GiftWrapBuilder, GiftWrapSealBuilder, UnwrappedGift},
    },
    prelude::*,
};
use nostr_sdk::prelude::{Client, ClientNotification};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{Instant, interval, timeout},
};

const RELAYS: [&str; 3] = ["wss://relay.damus.io", "wss://nos.lol", "wss://nostr.mom"];
const SONA_MESSAGE: Kind = Kind::Custom(9178);
pub(super) const MAX_PAYLOAD: usize = 22_000;

pub(super) type Outbox = Vec<(PublicKey, Arc<Packet>)>;

pub(super) struct Service {
    pub outbox: watch::Sender<Outbox>,
    task: JoinHandle<()>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::social::session::{Frame, GuestLink, HostLink, Message};
    use crate::social::{Approval, Body, Live, Profile, ProfileUpdate, RoomSignal, SharedTrack};

    async fn connected(ui: &async_channel::Receiver<UiEvent>) {
        while let Ok(event) = ui.recv().await {
            if matches!(event, UiEvent::Social(_, NetworkEvent::Connected(true))) {
                return;
            }
        }
        panic!("relay service closed");
    }

    async fn receive_session(ui: &async_channel::Receiver<UiEvent>) -> (PublicKey, u64, Message) {
        while let Ok(event) = ui.recv().await {
            if let UiEvent::Social(
                _,
                NetworkEvent::Incoming(
                    sender,
                    Packet {
                        at,
                        body: Body::Session(message),
                    },
                ),
            ) = event
            {
                return (sender, at, message);
            }
        }
        panic!("relay service closed");
    }

    fn send_session(service: &Service, peer: PublicKey, message: Message) {
        service.outbox.send_replace(vec![(
            peer,
            Arc::new(Packet {
                at: unix_time_ms(),
                body: Body::Session(message),
            }),
        )]);
    }

    fn live_packet() -> Packet {
        Packet {
            at: unix_time_ms(),
            body: Body::Live(Live {
                room: RoomSignal::Host(17),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn friend_payload_requires_the_recipient_and_a_valid_signature() {
        let host = Keys::generate();
        let guest = Keys::generate();
        let mut event = wrap(&host, guest.public_key(), &live_packet()).unwrap();
        let (sender, packet) = unwrap(&guest, &event).expect("guest can read the invite");
        assert_eq!(sender, host.public_key());
        assert!(matches!(
            packet.body,
            Body::Live(Live {
                room: RoomSignal::Host(17),
                ..
            })
        ));
        assert!(unwrap(&Keys::generate(), &event).is_none());
        event.content.push('a');
        assert!(unwrap(&guest, &event).is_none());
        let mut old = live_packet();
        old.at -= 100_000;
        let expired = wrap(&host, guest.public_key(), &old).unwrap();
        assert!(unwrap(&guest, &expired).is_none());
    }

    #[test]
    #[ignore = "uses the public Friends relays"]
    fn public_relays_deliver_between_two_sona_clients() {
        let host = Keys::generate();
        let guest = Keys::generate();
        let host_key = host.public_key();
        let guest_key = guest.public_key();
        let (host_events, host_ui) = async_channel::unbounded();
        let (guest_events, guest_ui) = async_channel::unbounded();
        let first = Service::start(host.clone(), host_events, 0).unwrap();
        let runtime = crate::net::NetClient::shared().unwrap();
        runtime.runtime().block_on(async {
            timeout(Duration::from_secs(30), async {
                let writer = Client::default();
                for url in RELAYS {
                    writer.add_relay(url).await.unwrap();
                }
                writer.connect().and_wait(Duration::from_secs(5)).await;
                let now = unix_time_ms();
                let mut profile = Profile {
                    name: "Synthetic listener".into(),
                    ..Default::default()
                };
                let track = SharedTrack {
                    title: "Test song".repeat(15),
                    artist: "Test artist".repeat(10),
                    ..Default::default()
                };
                profile.avatar = "a".repeat(2400);
                profile.banner = "b".repeat(5600);
                for ranking in &mut profile.periods {
                    ranking.tracks = vec![(track.clone(), 1); 6];
                }
                profile.history = vec![(track, now / 1000); 12];
                for body in [
                    Body::Contact(Approval {
                        at: now,
                        approved: true,
                        name: profile.name.clone(),
                    }),
                    Body::Profile(ProfileUpdate {
                        profile: Arc::new(profile),
                        consent: None,
                    }),
                ] {
                    let event = wrap(&host, guest_key, &Packet { at: now, body }).unwrap();
                    let ack = writer.send_event(&event).to(RELAYS).await.unwrap();
                    assert!(!ack.success.is_empty(), "relay accepted stored packet");
                }

                let _second = Service::start(guest, guest_events, 0).unwrap();
                connected(&host_ui).await;
                let mut received = std::collections::HashSet::new();
                while received.len() < 3 {
                    match guest_ui.recv().await.unwrap() {
                        UiEvent::Social(_, NetworkEvent::Connected(true)) => {
                            first
                                .outbox
                                .send_replace(vec![(guest_key, Arc::new(live_packet()))]);
                        }
                        UiEvent::Social(_, NetworkEvent::Incoming(sender, packet)) => {
                            assert_eq!(sender, host_key);
                            received.insert(packet.topic());
                        }
                        _ => (),
                    }
                }
            })
            .await
            .expect("public relay handshake and live delivery");
        });
    }

    #[test]
    #[ignore = "uses public relays to exercise the shared fallback route"]
    fn magnet_room_on_common_relay_rejoins_and_follows_the_current_dj() {
        const HOST_RELAYS: &[&str] = &["wss://relay.damus.io", "wss://nos.lol"];
        const GUEST_RELAYS: &[&str] = &["wss://nos.lol", "wss://nostr.mom"];
        let host = Keys::generate();
        let guest = Keys::generate();
        let guest_key = guest.public_key();
        let (host_events, host_ui) = async_channel::unbounded();
        let (guest_events, guest_ui) = async_channel::unbounded();
        let host_service = Service::start_on(host.clone(), host_events, 0, HOST_RELAYS).unwrap();
        let guest_service =
            Service::start_on(guest.clone(), guest_events.clone(), 0, GUEST_RELAYS).unwrap();
        let mut host_room = HostLink::new(host.public_key(), 42);
        let mut guest_room =
            GuestLink::new(crate::social::Magnet::parse(&host_room.magnet.uri()).unwrap());

        crate::net::NetClient::shared()
            .unwrap()
            .runtime()
            .block_on(async {
                timeout(Duration::from_secs(45), async {
                    tokio::join!(connected(&host_ui), connected(&guest_ui));
                    send_session(
                        &guest_service,
                        host.public_key(),
                        guest_room
                            .guest_message(true, "Test listener".into())
                            .timed(guest_room.echo()),
                    );
                    let (peer, at, message) = receive_session(&host_ui).await;
                    host_room.receive(peer, at, message, unix_time_ms());
                    assert!(host_room.has_guest(guest_key, unix_time_ms()));

                    let mut playback = Live {
                        track: Some(SharedTrack {
                            title: "Test audio".into(),
                            ..Default::default()
                        }),
                        duration_ms: 120_000,
                        ..Default::default()
                    };
                    let magnet = host_room.magnet;
                    let echo = host_room.echo(guest_key);
                    let host_frame = |playback| {
                        magnet
                            .host_message("Test host".into(), playback, None)
                            .timed(echo)
                    };
                    send_session(&host_service, guest_key, host_frame(Some(playback.clone())));
                    let (peer, at, message) = receive_session(&guest_ui).await;
                    assert!(matches!(
                        guest_room.frame(peer, at, message, unix_time_ms()),
                        Frame::Playback
                    ));
                    assert!(!guest_room.playback.as_ref().unwrap().live.playing);

                    drop(guest_service);
                    let returned = Service::start_on(guest, guest_events, 1, GUEST_RELAYS).unwrap();
                    connected(&guest_ui).await;
                    send_session(
                        &returned,
                        host.public_key(),
                        guest_room
                            .guest_message(true, "Test listener".into())
                            .timed(guest_room.echo()),
                    );
                    let (peer, at, message) = receive_session(&host_ui).await;
                    host_room.receive(peer, at, message, unix_time_ms());
                    assert!(host_room.has_guest(guest_key, unix_time_ms()));

                    playback.playing = true;
                    playback.position_ms = 25_000;
                    send_session(&host_service, guest_key, host_frame(Some(playback.clone())));
                    let (peer, at, message) = receive_session(&guest_ui).await;
                    assert!(matches!(
                        guest_room.frame(peer, at, message, unix_time_ms()),
                        Frame::Playback
                    ));
                    let resumed = &guest_room.playback.as_ref().unwrap().live;
                    assert!(resumed.playing);
                    assert_eq!(resumed.position_ms, 25_000);

                    let switch_latency = timeout(Duration::from_secs(5), async {
                        let mut started = Instant::now();
                        for index in 0..10 {
                            playback.track.as_mut().unwrap().title = format!("Burst track {index}");
                            playback.position_ms = index * 1_000;
                            started = Instant::now();
                            send_session(
                                &host_service,
                                guest_key,
                                host_frame(Some(playback.clone())),
                            );
                            if index < 9 {
                                tokio::time::sleep(Duration::from_millis(45)).await;
                            }
                        }
                        let final_title = playback.track.as_ref().unwrap().title.as_str();
                        loop {
                            let (peer, at, message) = receive_session(&guest_ui).await;
                            if matches!(
                                guest_room.frame(peer, at, message, unix_time_ms()),
                                Frame::Playback
                            ) && guest_room
                                .playback
                                .as_ref()
                                .unwrap()
                                .live
                                .track
                                .as_ref()
                                .is_some_and(|track| track.title == final_title)
                            {
                                assert_eq!(
                                    guest_room.playback.as_ref().unwrap().live.position_ms,
                                    9_000
                                );
                                break started.elapsed();
                            }
                        }
                    })
                    .await
                    .expect("latest track should arrive after a rapid switch burst");
                    eprintln!("Latest switch received through public relay in {switch_latency:?}");

                    playback.playing = false;
                    playback.track.as_mut().unwrap().title = "Next track".into();
                    playback.position_ms = 0;
                    send_session(&host_service, guest_key, host_frame(Some(playback)));
                    let (peer, at, message) = receive_session(&guest_ui).await;
                    assert!(matches!(
                        guest_room.frame(peer, at, message, unix_time_ms()),
                        Frame::Playback
                    ));
                    let paused = &guest_room.playback.as_ref().unwrap().live;
                    assert!(!paused.playing);
                    assert_eq!(paused.track.as_ref().unwrap().title, "Next track");

                    assert!(host_room.pass(guest_key, unix_time_ms()));
                    let stage = host_room.stage("Test host".into(), unix_time_ms());
                    let new_turn = magnet.host_message(
                        "Test host".into(),
                        Some(Live::default()),
                        Some(stage),
                    );
                    send_session(&host_service, guest_key, new_turn);
                    let (peer, at, message) = receive_session(&guest_ui).await;
                    assert!(matches!(
                        guest_room.frame(peer, at, message, unix_time_ms()),
                        Frame::Playback
                    ));
                    let turn = guest_room.stage.as_ref().unwrap().turn;
                    assert_eq!(turn.dj, guest_key);
                    assert!(guest_room.playback.as_ref().unwrap().live.track.is_none());

                    let song = Live {
                        track: Some(SharedTrack {
                            title: "Guest selection".into(),
                            ..Default::default()
                        }),
                        playing: true,
                        duration_ms: 60_000,
                        ..Default::default()
                    };
                    send_session(
                        &returned,
                        host.public_key(),
                        guest_room.dj_message("Test listener".into(), turn, song),
                    );
                    let (peer, at, message) = receive_session(&host_ui).await;
                    host_room.receive(peer, at, message, unix_time_ms());
                    let guest_playback = &host_room.playback.as_ref().unwrap().live;
                    assert!(guest_playback.playing);
                    assert_eq!(
                        guest_playback.track.as_ref().unwrap().title,
                        "Guest selection"
                    );

                    send_session(&host_service, guest_key, host_frame(None));
                    let (peer, at, message) = receive_session(&guest_ui).await;
                    assert!(matches!(
                        guest_room.frame(peer, at, message, unix_time_ms()),
                        Frame::Closed
                    ));
                    send_session(
                        &returned,
                        host.public_key(),
                        guest_room.guest_message(false, "Test listener".into()),
                    );
                    let (peer, at, message) = receive_session(&host_ui).await;
                    host_room.receive(peer, at, message, unix_time_ms());
                    assert!(!host_room.has_guest(guest_key, unix_time_ms()));
                    assert_eq!(host_room.turn.dj, host.public_key());
                })
                .await
                .expect("magnet handshake and playback through the common relay");
            });
    }
}

impl Service {
    pub fn start(keys: Keys, ui: async_channel::Sender<UiEvent>, generation: u64) -> Result<Self> {
        Self::start_on(keys, ui, generation, &RELAYS)
    }

    fn start_on(
        keys: Keys,
        ui: async_channel::Sender<UiEvent>,
        generation: u64,
        relays: &'static [&'static str],
    ) -> Result<Self> {
        let benchmark =
            cfg!(feature = "profiling") && std::env::args_os().any(|arg| arg == "--benchmark");
        let proxy = if benchmark {
            std::env::var_os("SONA_BENCH_RELAY_PROXY")
                .map(|value| {
                    let address: std::net::SocketAddr = value.to_string_lossy().parse()?;
                    ensure!(
                        address.ip().is_loopback(),
                        "Benchmark relay proxy must be local"
                    );
                    Ok(address)
                })
                .transpose()?
        } else {
            None
        };
        // Isolate a common relay when comparing different test routes.
        let relays = if benchmark
            && let Some(value) = std::env::var_os("SONA_BENCH_RELAY")
        {
            let relay = RelayUrl::parse(&value.to_string_lossy())?;
            ensure!(
                relay.as_str().starts_with("wss://"),
                "Benchmark relay must use TLS"
            );
            vec![relay]
        } else {
            relays
                .iter()
                .copied()
                .map(RelayUrl::parse)
                .collect::<Result<Vec<_>, _>>()?
        };
        let (outbox, rx) = watch::channel(Vec::new());
        let task = crate::net::NetClient::shared()?
            .runtime()
            .spawn(run(keys, ui, generation, rx, relays, proxy));
        Ok(Self { outbox, task })
    }

    pub fn stopped(&self) -> bool {
        self.task.is_finished()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) fn wrap(keys: &Keys, peer: PublicKey, packet: &Packet) -> Result<Event> {
    let topic = packet.topic();
    let body = serde_json::to_string(packet)?;
    ensure!(body.len() <= MAX_PAYLOAD, "Sona message is too large");
    let rumor = EventBuilder::new(SONA_MESSAGE, body)
        .tag(Tag::public_key(peer))
        .finalize_unsigned(keys.public_key());
    let tag = Tag::hashtag(topic.tag());
    if !topic.is_live() {
        return Ok(GiftWrapBuilder::new(peer, rumor)
            .extra_tags([tag])
            .expiration(Duration::from_secs(30 * 86_400))
            .finalize(keys)?);
    }

    // Keep live packets short-lived on relays. The sender's seal and identity
    // remain encrypted inside a gift wrap signed with a one-time key.
    let seal = GiftWrapSealBuilder::new(rumor, peer).finalize(keys)?;
    let temporary = Keys::generate();
    let content = nip44::encrypt(
        temporary.secret_key(),
        &peer,
        seal.as_json(),
        nip44::Version::V2,
    )?;
    Ok(EventBuilder::new(Kind::GiftWrap, content)
        .tags([
            tag,
            Tag::public_key(peer),
            Tag::expiration(Timestamp::from_secs(unix_time_ms() / 1000 + 100)),
        ])
        .finalize(&temporary)?)
}

pub(super) fn unwrap(keys: &Keys, event: &Event) -> Option<(PublicKey, Packet)> {
    if event.content.len() > 59_000
        || event.is_expired()
        || !event.tags.public_keys().any(|key| key == keys.public_key())
    {
        return None;
    }
    let gift = UnwrappedGift::from_gift_wrap(keys, event).ok()?;
    if gift.sender == keys.public_key()
        || gift.rumor.kind != SONA_MESSAGE
        || !gift
            .rumor
            .tags
            .public_keys()
            .any(|key| key == keys.public_key())
        || gift.rumor.content.len() > MAX_PAYLOAD
    {
        return None;
    }
    let packet: Packet = serde_json::from_str(&gift.rumor.content).ok()?;
    if !event.tags.hashtags().any(|tag| tag == packet.topic().tag()) || !packet.valid() {
        return None;
    }
    Some((gift.sender, packet))
}

struct Delivery {
    stamp: u64,
    attempted: Instant,
    accepted: HashSet<RelayUrl>,
    share_event: Option<Arc<Event>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DeliveryKey {
    peer: PublicKey,
    topic: Topic,
    part: Option<ShareDelivery>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ShareDelivery {
    id: u64,
    index: u8,
    count: u8,
}

impl DeliveryKey {
    fn new(peer: PublicKey, packet: &Packet) -> Self {
        Self {
            peer,
            topic: packet.topic(),
            part: match &packet.body {
                Body::Share(part) => Some(ShareDelivery {
                    id: part.id,
                    index: part.index,
                    count: part.count,
                }),
                _ => None,
            },
        }
    }
}

async fn run(
    keys: Keys,
    ui: async_channel::Sender<UiEvent>,
    generation: u64,
    mut outbox: watch::Receiver<Outbox>,
    relays: Vec<RelayUrl>,
    proxy: Option<std::net::SocketAddr>,
) {
    let builder = Client::builder().verify_subscriptions(true);
    let builder = if let Some(address) = proxy {
        builder.proxy(nostr_sdk::prelude::Proxy::all(address))
    } else {
        builder
    };
    let client = builder.build();
    let mut notifications = client.notifications();
    let subscription = SubscriptionId::new("sona-inbox-v1");
    let filters: Vec<_> = [Topic::Contact, Topic::Profile, Topic::Live, Topic::Share]
        .into_iter()
        .map(|topic| {
            Filter::new()
                .kind(Kind::GiftWrap)
                .pubkey(keys.public_key())
                .hashtag(topic.tag())
                .limit(match topic {
                    Topic::Live => 0,
                    Topic::Share => 500,
                    _ => 350,
                })
        })
        .collect();
    for relay in &relays {
        let _ = client.add_relay(relay).await;
    }
    client.connect().await;
    let pool = client.relays().await;
    let mut ready = HashMap::new();
    let mut subscribe_attempts = HashMap::new();
    let mut clock = interval(Duration::from_secs(1));
    let mut last_status = None;
    let mut deliveries: HashMap<DeliveryKey, Delivery> = HashMap::new();
    let mut completed_shares = HashSet::new();
    let mut sends = FuturesUnordered::new();
    let mut pending: HashMap<DeliveryKey, (u64, AbortHandle)> = HashMap::new();
    loop {
        tokio::select! {
            changed = outbox.changed() => {
                if changed.is_err() { break; }
            }
            notification = notifications.next() => match notification {
                Some(ClientNotification::Event { event, .. }) => {
                    if let Some((peer, packet)) = unwrap(&keys, &event) {
                        let _ = ui.try_send(UiEvent::Social(generation, NetworkEvent::Incoming(peer, packet)));
                    }
                    continue;
                }
                Some(ClientNotification::Message { relay_url, message }) => {
                    match *message {
                        RelayMessage::EndOfStoredEvents(id) if id.as_ref() == &subscription => {
                            if let Some(relay) = pool.get(&relay_url) {
                                let connection = relay.stats().success();
                                if ready.insert(relay_url.clone(), connection) != Some(connection) {
                                    for (key, delivery) in &mut deliveries {
                                        if key.part.is_none() {
                                            delivery.accepted.remove(&relay_url);
                                        }
                                    }
                                }
                            }
                        }
                        RelayMessage::Closed { subscription_id, .. } if subscription_id.as_ref() == &subscription => {
                            ready.remove(&relay_url);
                        }
                        _ => {}
                    }
                }
                Some(_) => continue,
                None => break,
            },
            Some((key, stamp, accepted)) = sends.next() => {
                if pending.get(&key).is_some_and(|(active, _)| *active == stamp) {
                    pending.remove(&key);
                    if let Some(delivery) = deliveries.get_mut(&key)
                        && delivery.stamp == stamp
                    {
                        delivery.accepted.extend(accepted);
                    }
                }
            }
            _ = clock.tick() => {
                if outbox.has_changed().is_err() || ui.is_closed() {
                    break;
                }
                ready.retain(|url, connection| pool.get(url).is_some_and(|relay| {
                    relay.status().is_connected() && relay.stats().success() == *connection
                }));
                for (url, relay) in &pool {
                    if !relay.status().is_connected() || ready.contains_key(url) {
                        continue;
                    }
                    let connection = relay.stats().success();
                    if subscribe_attempts.get(url).is_some_and(|&(previous, at): &(usize, Instant)| {
                        previous == connection && at.elapsed() < Duration::from_secs(8)
                    }) {
                        continue;
                    }
                    // A socket can connect before its initial REQ arrives. Retry that
                    // relay until its inbox is ready, including after a dropped socket.
                    subscribe_attempts.insert(url.clone(), (connection, Instant::now()));
                    let _ = relay.unsubscribe(&subscription).await;
                    let _ = relay.subscribe(filters.clone()).with_id(subscription.clone()).await;
                }
                let status = !ready.is_empty();
                if last_status != Some(status)
                    && ui.try_send(UiEvent::Social(generation, NetworkEvent::Connected(status))).is_ok()
                {
                    last_status = Some(status);
                }
            }
        }
        if ready.is_empty() {
            continue;
        }
        let now = Instant::now();
        let mut snapshot = outbox.borrow_and_update().clone();
        let active = snapshot
            .iter()
            .map(|(peer, packet)| DeliveryKey::new(*peer, packet))
            .collect::<HashSet<_>>();
        completed_shares.retain(|key| active.contains(key));
        pending.retain(|key, (_, task)| {
            let keep = active.contains(key);
            if !keep {
                task.abort();
            }
            keep
        });
        deliveries.retain(|key, delivery| {
            if key.part.is_none() {
                delivery.accepted.retain(|url| ready.contains_key(url));
            }
            active.contains(key)
        });
        for &key in &active {
            let Some(part) = key.part.filter(|part| part.index == 0) else {
                continue;
            };
            if completed_shares.contains(&key) {
                continue;
            }
            let accepted = deliveries.get(&key).is_some_and(|first| {
                first.accepted.iter().any(|url| {
                    (1..part.count).all(|index| {
                        deliveries
                            .get(&DeliveryKey {
                                part: Some(ShareDelivery { index, ..part }),
                                ..key
                            })
                            .is_some_and(|part| part.accepted.contains(url))
                    })
                })
            });
            if accepted
                && ui
                    .try_send(UiEvent::Social(
                        generation,
                        NetworkEvent::ShareAccepted(key.peer, part.id),
                    ))
                    .is_ok()
            {
                completed_shares.insert(key);
            }
        }
        snapshot.sort_by_key(|(peer, packet)| {
            (
                packet.topic() != Topic::Session,
                deliveries
                    .get(&DeliveryKey::new(*peer, packet))
                    .map(|delivery| delivery.attempted),
            )
        });
        let mut ordinary = pending
            .keys()
            .filter(|key| key.topic != Topic::Session && key.part.is_none())
            .count();
        let mut shares = pending.keys().filter(|key| key.part.is_some()).count();
        let mut room = pending.len() - ordinary - shares;
        let keys = &keys;
        let client = &client;
        for (peer, packet) in snapshot {
            let key = DeliveryKey::new(peer, &packet);
            if let Some(part) = key.part
                && completed_shares.contains(&DeliveryKey {
                    part: Some(ShareDelivery { index: 0, ..part }),
                    ..key
                })
            {
                continue;
            }
            let stamp = packet.at();
            let is_room = key.topic == Topic::Session;
            // Room snapshots must be able to overtake a slow ACK for an older snapshot.
            let (in_flight, limit, retry) = if is_room {
                (&mut room, 96, Duration::from_millis(750))
            } else if key.part.is_some() {
                (&mut shares, 4, Duration::from_secs(5))
            } else {
                (&mut ordinary, 12, Duration::from_secs(5))
            };
            let previous = deliveries
                .get(&key)
                .filter(|delivery| delivery.stamp == stamp);
            let sending = pending.get(&key);
            if (*in_flight >= limit && sending.is_none())
                || sending.is_some_and(|(active, _)| !is_room || *active == stamp)
                || previous.is_some_and(|delivery| now.duration_since(delivery.attempted) < retry)
                || !packet.valid()
            {
                continue;
            }
            let targets: Vec<_> = ready
                .keys()
                .filter(|url| previous.is_none_or(|delivery| !delivery.accepted.contains(*url)))
                .cloned()
                .collect();
            if targets.is_empty() {
                continue;
            }
            let delivery = deliveries
                .entry(key)
                .and_modify(|previous| {
                    if previous.stamp != stamp {
                        previous.stamp = stamp;
                        previous.accepted.clear();
                        previous.share_event = None;
                    }
                    previous.attempted = now;
                })
                .or_insert_with(|| Delivery {
                    stamp,
                    attempted: now,
                    accepted: HashSet::new(),
                    share_event: None,
                });
            let share_event = if key.part.is_some() {
                if delivery.share_event.is_none() {
                    delivery.share_event = wrap(keys, peer, &packet).ok().map(Arc::new);
                }
                delivery.share_event.clone()
            } else {
                None
            };
            let (abort, registration) = AbortHandle::new_pair();
            if let Some((_, older)) = pending.insert(key, (stamp, abort)) {
                older.abort();
            } else {
                *in_flight += 1;
            }
            sends.push(async move {
                let accepted: Vec<RelayUrl> = Abortable::new(
                    async {
                        let event =
                            share_event.map_or_else(|| wrap(keys, peer, &packet).map(Arc::new), Ok);
                        match event {
                            Ok(event) => timeout(
                                Duration::from_secs(6),
                                client
                                    .send_event(&event)
                                    .to(targets)
                                    .ok_timeout(Duration::from_secs(3))
                                    .authentication_timeout(Duration::from_secs(2)),
                            )
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .map(|output| output.success.into_keys().collect())
                            .unwrap_or_default(),
                            Err(_) => Vec::new(),
                        }
                    },
                    registration,
                )
                .await
                .unwrap_or_default();
                (key, stamp, accepted)
            });
        }
    }
}

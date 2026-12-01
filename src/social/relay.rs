use super::{NetworkEvent, Packet, Topic, unix_time_ms};
use crate::player::Event as UiEvent;
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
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
    use crate::social::{Approval, Body, Live, Profile, RoomSignal, SharedTrack};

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
                    Body::Profile(Arc::new(profile)),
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
                        guest_room.guest_message(true, "Test listener".into()),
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
                    let host_frame =
                        |playback| magnet.host_message("Test host".into(), playback, None);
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
                        guest_room.guest_message(true, "Test listener".into()),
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
        let proxy =
            if cfg!(feature = "profiling") && std::env::args_os().any(|arg| arg == "--benchmark") {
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

fn wrap(keys: &Keys, peer: PublicKey, packet: &Packet) -> Result<Event> {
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

fn unwrap(keys: &Keys, event: &Event) -> Option<(PublicKey, Packet)> {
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
}

async fn run(
    keys: Keys,
    ui: async_channel::Sender<UiEvent>,
    generation: u64,
    outbox: watch::Receiver<Outbox>,
    relays: &'static [&'static str],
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
    let filters: Vec<_> = [Topic::Contact, Topic::Profile, Topic::Live]
        .into_iter()
        .map(|topic| {
            Filter::new()
                .kind(Kind::GiftWrap)
                .pubkey(keys.public_key())
                .hashtag(topic.tag())
                .limit(if topic == Topic::Live { 0 } else { 350 })
        })
        .collect();
    for &relay in relays {
        let _ = client.add_relay(relay).await;
    }
    client.connect().await;
    let pool = client.relays().await;
    let mut ready = HashMap::new();
    let mut subscribe_attempts = HashMap::new();
    let mut clock = interval(Duration::from_secs(1));
    let mut last_status = None;
    let mut deliveries: HashMap<(PublicKey, Topic), Delivery> = HashMap::new();
    let mut sends = FuturesUnordered::new();
    loop {
        tokio::select! {
            notification = notifications.next() => match notification {
                Some(ClientNotification::Event { event, .. }) => {
                    if let Some((peer, packet)) = unwrap(&keys, &event) {
                        let _ = ui.try_send(UiEvent::Social(generation, NetworkEvent::Incoming(peer, packet)));
                    }
                }
                Some(ClientNotification::Message { relay_url, message }) => {
                    match *message {
                        RelayMessage::EndOfStoredEvents(id) if id.as_ref() == &subscription => {
                            if let Some(relay) = pool.get(&relay_url) {
                                let connection = relay.stats().success();
                                if ready.insert(relay_url.clone(), connection) != Some(connection) {
                                    for delivery in deliveries.values_mut() {
                                        delivery.accepted.remove(&relay_url);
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
                Some(_) => (),
                None => break,
            },
            Some((key, stamp, accepted)) = sends.next() => {
                let delivery = deliveries.entry(key).or_insert_with(|| Delivery {
                    stamp, attempted: Instant::now(), accepted: HashSet::new(),
                });
                if delivery.stamp != stamp {
                    delivery.stamp = stamp;
                    delivery.accepted.clear();
                }
                delivery.attempted = Instant::now();
                delivery.accepted.extend(accepted);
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
                if !status || !sends.is_empty() {
                    continue;
                }

                let now = Instant::now();
                let mut snapshot = outbox.borrow().clone();
                deliveries.retain(|&(peer, topic), delivery| {
                    delivery.accepted.retain(|url| ready.contains_key(url));
                    snapshot.iter().any(|(key, packet)| *key == peer && packet.topic() == topic)
                });
                snapshot.sort_by_key(|(peer, packet)| (
                    packet.topic() != Topic::Session,
                    deliveries.get(&(*peer, packet.topic())).map(|delivery| delivery.attempted),
                ));
                let keys = &keys;
                let client = &client;
                for (peer, packet) in snapshot {
                    let key = (peer, packet.topic());
                    let stamp = packet.at();
                    let previous = deliveries.get(&key).filter(|delivery| delivery.stamp == stamp);
                    if !packet.valid()
                        || previous.is_some_and(|delivery| now.duration_since(delivery.attempted).as_secs() < 5)
                    {
                        continue;
                    }
                    let targets: Vec<_> = ready.keys()
                        .filter(|url| previous.is_none_or(|delivery| !delivery.accepted.contains(*url)))
                        .cloned()
                        .collect();
                    if targets.is_empty() {
                        continue;
                    }
                    sends.push(async move {
                        let accepted: Vec<RelayUrl> = match wrap(keys, peer, &packet) {
                            Ok(event) => timeout(
                                Duration::from_secs(6),
                                client.send_event(&event).to(targets)
                                    .ok_timeout(Duration::from_secs(3))
                                    .authentication_timeout(Duration::from_secs(2)),
                            ).await.ok().and_then(Result::ok)
                                .map(|output| output.success.into_keys().collect())
                                .unwrap_or_default(),
                            Err(_) => Vec::new(),
                        };
                        (key, stamp, accepted)
                    });
                    if sends.len() == 12 {
                        break;
                    }
                }
            }
        }
    }
}

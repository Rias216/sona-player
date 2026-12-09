use anyhow::{Result, ensure};
use futures_util::{
    StreamExt,
    future::{AbortHandle, AbortRegistration, Abortable, BoxFuture},
    stream::FuturesUnordered,
};
use nostr::{
    nips::{
        nip44,
        nip59::{GiftWrapBuilder, GiftWrapSealBuilder, UnwrappedGift},
    },
    prelude::*,
};
use nostr_sdk::prelude::{Client, ClientNotification, SignerAuthenticator};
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

pub(crate) const RELAYS: [&str; 6] = [
    "wss://offchain.pub",
    "wss://nostr-01.yakihonne.com",
    "wss://relay.nostr.wirednet.jp",
    "wss://nostr.data.haus",
    "wss://relay.snort.social",
    "wss://relay.damus.io",
];
const SONA_MESSAGE: Kind = Kind::Custom(9178);
pub(crate) const MAX_PAYLOAD: usize = 22_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Lane {
    Ordinary,
    Realtime,
    Share,
    Sync,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Part {
    pub id: u64,
    pub index: u16,
    pub count: u16,
}

pub(crate) trait RelayPacket:
    serde::Serialize + serde::de::DeserializeOwned + Send + Sync + 'static
{
    fn at(&self) -> u64;
    fn tag(&self) -> &'static str;
    fn valid(&self) -> bool;
    fn lane(&self) -> Lane {
        Lane::Ordinary
    }
    fn part(&self) -> Option<Part> {
        None
    }
    fn live(&self) -> bool {
        false
    }
    fn allow_self(&self) -> bool {
        false
    }
    fn lifetime(&self) -> Duration {
        Duration::from_secs(30 * 86_400)
    }
}

pub(crate) enum EventUpdate<P> {
    Connected(bool),
    Incoming(PublicKey, P),
    ShareAccepted(PublicKey, u64),
}

pub(crate) type Outbox<P> = Vec<(PublicKey, Arc<P>)>;

pub(crate) struct Service<P> {
    pub outbox: watch::Sender<Outbox<P>>,
    task: JoinHandle<()>,
}

impl<P: RelayPacket> Service<P> {
    pub fn start<E: Send + 'static>(
        keys: Keys,
        ui: async_channel::Sender<E>,
        event_for: impl Fn(EventUpdate<P>) -> E + Send + 'static,
        topics: &'static [(&'static str, usize)],
        relays: Vec<RelayUrl>,
    ) -> Result<Self> {
        let (outbox, rx) = watch::channel(Vec::new());
        let task = crate::core::network::NetClient::shared()?
            .runtime()
            .spawn(run(keys, ui, event_for, rx, topics, relays));
        Ok(Self { outbox, task })
    }

    pub fn stopped(&self) -> bool {
        self.task.is_finished()
    }
}

impl<P> Drop for Service<P> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) fn wrap<P: RelayPacket>(keys: &Keys, peer: PublicKey, packet: &P) -> Result<Event> {
    let topic = packet.tag();
    let body = serde_json::to_string(packet)?;
    ensure!(body.len() <= MAX_PAYLOAD, "Sona message is too large");
    let rumor = EventBuilder::new(SONA_MESSAGE, body)
        .tag(Tag::public_key(peer))
        .finalize_unsigned(keys.public_key());
    let tag = Tag::hashtag(topic);
    let lifetime = packet.lifetime();
    let short_expiry = (lifetime <= Duration::from_secs(2 * 86_400))
        .then(|| Timestamp::from_secs(packet.at() / 1000) + lifetime);
    if !packet.live() {
        let builder = GiftWrapBuilder::new(peer, rumor).extra_tags([tag]);
        // NIP-59 backdates gift wraps by up to two days. Short-lived packets
        // need an absolute expiry based on the time inside the encrypted packet.
        let builder = if let Some(expiry) = short_expiry {
            builder.extra_tags([Tag::expiration(expiry)])
        } else {
            builder.expiration(lifetime)
        };
        return Ok(builder.finalize(keys)?);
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
    // Live GiftWraps are not backdated, so use local time with a generous
    // margin to survive client/relay clock skew without storing them long-term.
    let live_expiry = Timestamp::now() + lifetime.max(Duration::from_secs(300));
    Ok(EventBuilder::new(Kind::GiftWrap, content)
        .tags([tag, Tag::public_key(peer), Tag::expiration(live_expiry)])
        .finalize(&temporary)?)
}

pub(crate) fn unwrap<P: RelayPacket>(keys: &Keys, event: &Event) -> Option<(PublicKey, P)> {
    if event.content.len() > 59_000
        || event.is_expired()
        || !event.tags.public_keys().any(|key| key == keys.public_key())
    {
        return None;
    }
    let gift = UnwrappedGift::from_gift_wrap(keys, event).ok()?;
    if gift.rumor.kind != SONA_MESSAGE
        || !gift
            .rumor
            .tags
            .public_keys()
            .any(|key| key == keys.public_key())
        || gift.rumor.content.len() > MAX_PAYLOAD
    {
        return None;
    }
    let packet: P = serde_json::from_str(&gift.rumor.content).ok()?;
    if (gift.sender == keys.public_key() && !packet.allow_self())
        || !event.tags.hashtags().any(|tag| tag == packet.tag())
        || !packet.valid()
    {
        return None;
    }
    Some((gift.sender, packet))
}

struct Delivery {
    stamp: u64,
    attempted: HashMap<RelayUrl, Instant>,
    accepted: HashSet<RelayUrl>,
    share_event: Option<Arc<Event>>,
}

struct RelayWrite {
    failures: u32,
    blocked_until: Instant,
    hard_reject: bool,
}

fn is_hard_relay_rejection(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "banned",
        "rate-limit",
        "rate limit",
        "too many",
        "blocked",
        "restricted",
        "payment",
        "auth-required",
        "not allowed",
        "policy",
        "pow",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn write_cooldown(failures: u32, hard: bool) -> Duration {
    let shift = failures.saturating_sub(1);
    if hard {
        Duration::from_secs(60u64 << shift.min(3))
    } else {
        Duration::from_secs(4u64 << shift.min(3))
    }
}

fn subscribe_cooldown(failures: u32) -> Duration {
    Duration::from_secs(8u64 << failures.min(5))
}

/// Sends a single wrapped event to one relay under an abortable timeout,
/// returning either `Ok(())` or the relay's rejection/timeout reason.
async fn send_to_relay(
    client: Client,
    url: RelayUrl,
    event: Arc<Event>,
    key: DeliveryKey,
    stamp: u64,
    registration: AbortRegistration,
) -> (DeliveryKey, u64, RelayUrl, Result<(), String>) {
    let outcome = Abortable::new(
        async {
            match timeout(
                Duration::from_secs(5),
                client
                    .send_event(&event)
                    .to([url.clone()])
                    .ok_timeout(Duration::from_secs(3))
                    .authentication_timeout(Duration::from_secs(2)),
            )
            .await
            {
                Ok(Ok(output)) => {
                    if !output.success.is_empty() {
                        Ok(())
                    } else {
                        Err(output.failed.into_values().next().unwrap_or_default())
                    }
                }
                Ok(Err(error)) => Err(error.to_string()),
                Err(_) => Err("send timeout".to_owned()),
            }
        },
        registration,
    )
    .await
    .unwrap_or_else(|_| Err("aborted".to_owned()));
    (key, stamp, url, outcome)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DeliveryKey {
    peer: PublicKey,
    tag: &'static str,
    lane: Lane,
    part: Option<Part>,
}

impl DeliveryKey {
    fn new(peer: PublicKey, packet: &impl RelayPacket) -> Self {
        Self {
            peer,
            tag: packet.tag(),
            lane: packet.lane(),
            part: packet.part(),
        }
    }
}

async fn run<P: RelayPacket, E: Send + 'static>(
    keys: Keys,
    ui: async_channel::Sender<E>,
    event_for: impl Fn(EventUpdate<P>) -> E,
    mut outbox: watch::Receiver<Outbox<P>>,
    topics: &'static [(&'static str, usize)],
    relays: Vec<RelayUrl>,
) {
    let client = Client::builder()
        .authenticator(SignerAuthenticator::new(keys.clone()))
        .verify_subscriptions(true)
        .build();
    let mut notifications = client.notifications();
    let subscription = SubscriptionId::new("sona-inbox-v1");
    let filters: Vec<_> = topics
        .iter()
        .map(|&(tag, limit)| {
            Filter::new()
                .kind(Kind::GiftWrap)
                .pubkey(keys.public_key())
                .hashtag(tag)
                .limit(limit)
        })
        .collect();
    for relay in &relays {
        let _ = client.add_relay(relay).await;
    }
    client.connect().await;
    let pool = client.relays().await;
    let mut ready = HashMap::new();
    let mut subscribe_attempts: HashMap<RelayUrl, (usize, u32, Instant)> = HashMap::new();
    let mut write_backoff: HashMap<RelayUrl, RelayWrite> = HashMap::new();
    let mut clock = interval(Duration::from_millis(500));
    let mut last_status = None;
    let mut deliveries: HashMap<DeliveryKey, Delivery> = HashMap::new();
    let mut completed_shares = HashSet::new();
    let mut sends: FuturesUnordered<
        BoxFuture<'static, (DeliveryKey, u64, RelayUrl, Result<(), String>)>,
    > = FuturesUnordered::new();
    let mut pending: HashMap<(DeliveryKey, RelayUrl), (u64, AbortHandle)> = HashMap::new();
    loop {
        tokio::select! {
            changed = outbox.changed() => {
                if changed.is_err() { break; }
            }
            notification = notifications.next() => match notification {
                Some(ClientNotification::Event { event, .. }) => {
                    if let Some((peer, packet)) = unwrap::<P>(&keys, &event) {
                        let _ = ui.try_send(event_for(EventUpdate::Incoming(peer, packet)));
                    }
                    continue;
                }
                Some(ClientNotification::Message { relay_url, message }) => {
                    match *message {
                        RelayMessage::EndOfStoredEvents(id) if id.as_ref() == &subscription => {
                            if let Some(relay) = pool.get(&relay_url) {
                                let connection = relay.stats().success();
                                subscribe_attempts.remove(&relay_url);
                                if ready.insert(relay_url.clone(), connection) != Some(connection) {
                                    for (key, delivery) in &mut deliveries {
                                        if key.lane != Lane::Share {
                                            delivery.accepted.remove(&relay_url);
                                            delivery.attempted.remove(&relay_url);
                                        }
                                    }
                                }
                            }
                        }
                        RelayMessage::Closed { subscription_id, message } if subscription_id.as_ref() == &subscription => {
                            ready.remove(&relay_url);
                            let hard = is_hard_relay_rejection(&message);
                            subscribe_attempts
                                .entry(relay_url)
                                .and_modify(|(_, failures, at)| {
                                    *failures = if hard { (*failures).max(2) } else { *failures }.saturating_add(1);
                                    *at = Instant::now();
                                })
                                .or_insert_with(|| (0, if hard { 3 } else { 1 }, Instant::now()));
                        }
                        _ => {}
                    }
                }
                Some(_) => continue,
                None => break,
            },
            Some((key, stamp, url, outcome)) = sends.next() => {
                if pending.get(&(key, url.clone())).is_some_and(|(active, _)| *active == stamp) {
                    pending.remove(&(key, url.clone()));
                    match outcome {
                        Ok(()) => {
                            write_backoff.remove(&url);
                            if let Some(delivery) = deliveries.get_mut(&key)
                                && delivery.stamp == stamp
                            {
                                delivery.accepted.insert(url);
                            }
                        }
                        Err(err) => {
                            let now = Instant::now();
                            let hard = is_hard_relay_rejection(&err);
                            write_backoff
                                .entry(url)
                                .and_modify(|state| {
                                    state.failures = state.failures.saturating_add(1);
                                    state.hard_reject |= hard;
                                    state.blocked_until = now + write_cooldown(state.failures, state.hard_reject);
                                })
                                .or_insert_with(|| RelayWrite {
                                    failures: 1,
                                    blocked_until: now + write_cooldown(1, hard),
                                    hard_reject: hard,
                                });
                        }
                    }
                }
            }
            _ = clock.tick() => {
                if outbox.has_changed().is_err() || ui.is_closed() {
                    break;
                }
                let now = Instant::now();
                write_backoff.retain(|_, state| now < state.blocked_until);
                ready.retain(|url, connection| pool.get(url).is_some_and(|relay| {
                    relay.status().is_connected() && relay.stats().success() == *connection
                }));
                for (url, relay) in &pool {
                    if !relay.status().is_connected() || ready.contains_key(url) {
                        continue;
                    }
                    let connection = relay.stats().success();
                    if subscribe_attempts.get(url).is_some_and(|&(previous, failures, at)| {
                        let cooldown = if previous == connection {
                            subscribe_cooldown(failures)
                        } else {
                            subscribe_cooldown(failures.saturating_sub(1))
                        };
                        at.elapsed() < cooldown
                    }) {
                        continue;
                    }
                    let same_connection = subscribe_attempts
                        .get(url)
                        .is_some_and(|&(previous, _, _)| previous == connection);
                    let failures = subscribe_attempts
                        .get(url)
                        .map_or(0, |&(_, failures, _)| failures);
                    // A socket can connect before its initial REQ arrives. Retry that
                    // relay until its inbox is ready, including after a dropped socket.
                    subscribe_attempts.insert(url.clone(), (connection, failures, now));
                    if same_connection {
                        let _ = relay.unsubscribe(&subscription).await;
                    }
                    let _ = relay.subscribe(filters.clone()).with_id(subscription.clone()).await;
                }
            }
        }
        let now = Instant::now();
        write_backoff.retain(|_, state| now < state.blocked_until);
        let status = ready.keys().any(|url| {
            write_backoff
                .get(url)
                .is_none_or(|state| !state.hard_reject)
        });
        if last_status != Some(status)
            && ui.try_send(event_for(EventUpdate::Connected(status))).is_ok()
        {
            last_status = Some(status);
        }
        if ready.is_empty() {
            continue;
        }
        let mut snapshot = outbox.borrow_and_update().clone();
        let active = snapshot
            .iter()
            .map(|(peer, packet)| DeliveryKey::new(*peer, packet.as_ref()))
            .collect::<HashSet<_>>();
        completed_shares.retain(|key| active.contains(key));
        pending.retain(|(key, _), (_, task)| {
            let keep = active.contains(key);
            if !keep {
                task.abort();
            }
            keep
        });
        deliveries.retain(|key, delivery| {
            if key.lane != Lane::Share {
                delivery.accepted.retain(|url| ready.contains_key(url));
            }
            delivery.attempted.retain(|url, _| ready.contains_key(url));
            active.contains(key)
        });
        for &key in &active {
            let Some(part) = key
                .part
                .filter(|part| key.lane == Lane::Share && part.index == 0)
            else {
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
                                part: Some(Part { index, ..part }),
                                ..key
                            })
                            .is_some_and(|part| part.accepted.contains(url))
                    })
                })
            });
            if accepted
                && ui
                    .try_send(event_for(EventUpdate::ShareAccepted(key.peer, part.id)))
                    .is_ok()
            {
                completed_shares.insert(key);
            }
        }
        snapshot.sort_by_key(|(peer, packet)| {
            let key = DeliveryKey::new(*peer, packet.as_ref());
            (
                packet.lane() != Lane::Realtime,
                deliveries
                    .get(&key)
                    .and_then(|delivery| delivery.attempted.values().min().copied()),
            )
        });
        let mut active_keys: HashSet<DeliveryKey> = pending.keys().map(|(key, _)| *key).collect();
        let mut ordinary = active_keys
            .iter()
            .filter(|key| matches!(key.lane, Lane::Ordinary | Lane::Sync))
            .count();
        let mut shares = active_keys.iter().filter(|key| key.lane == Lane::Share).count();
        let mut realtime = active_keys.len() - ordinary - shares;
        let keys = &keys;
        let client = &client;
        for (peer, packet) in snapshot {
            let key = DeliveryKey::new(peer, packet.as_ref());
            if key.lane == Lane::Share
                && let Some(part) = key.part
                && completed_shares.contains(&DeliveryKey {
                    part: Some(Part { index: 0, ..part }),
                    ..key
                })
            {
                continue;
            }
            let stamp = packet.at();
            let is_realtime = key.lane == Lane::Realtime;
            // Live updates must be able to overtake a slow ACK for an older snapshot.
            let (in_flight, limit, retry) = if is_realtime {
                (&mut realtime, 96, Duration::from_millis(750))
            } else if key.lane == Lane::Share {
                (&mut shares, 4, Duration::from_secs(5))
            } else {
                (&mut ordinary, 12, Duration::from_secs(5))
            };
            let already_active = active_keys.contains(&key);
            if (!already_active && *in_flight >= limit) || !packet.valid() {
                continue;
            }
            let previous = deliveries
                .get(&key)
                .filter(|delivery| delivery.stamp == stamp);
            let targets: Vec<_> = ready
                .keys()
                .filter(|url| {
                    !write_backoff.contains_key(*url)
                        && previous.is_none_or(|delivery| {
                            !delivery.accepted.contains(*url)
                                && delivery
                                    .attempted
                                    .get(*url)
                                    .is_none_or(|at| now.duration_since(*at) >= retry)
                        })
                        && pending
                            .get(&(key, (*url).clone()))
                            .is_none_or(|(active, _)| is_realtime && *active != stamp)
                })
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
                        previous.attempted.clear();
                        previous.accepted.clear();
                        previous.share_event = None;
                    }
                })
                .or_insert_with(|| Delivery {
                    stamp,
                    attempted: HashMap::new(),
                    accepted: HashSet::new(),
                    share_event: None,
                });
            let event = if key.lane == Lane::Share {
                if delivery.share_event.is_none() {
                    delivery.share_event = wrap(keys, peer, packet.as_ref()).ok().map(Arc::new);
                }
                delivery.share_event.clone()
            } else {
                wrap(keys, peer, packet.as_ref()).ok().map(Arc::new)
            };
            let Some(event) = event else {
                continue;
            };
            if active_keys.insert(key) {
                *in_flight += 1;
            }
            for url in targets {
                delivery.attempted.insert(url.clone(), now);
                let (abort, registration) = AbortHandle::new_pair();
                if let Some((_, older)) = pending.insert((key, url.clone()), (stamp, abort)) {
                    older.abort();
                }
                sends.push(Box::pin(send_to_relay(
                    client.clone(),
                    url,
                    event.clone(),
                    key,
                    stamp,
                    registration,
                )));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Serialize, Deserialize)]
    struct LiveTestPacket {
        at: u64,
    }

    impl RelayPacket for LiveTestPacket {
        fn at(&self) -> u64 {
            self.at
        }

        fn tag(&self) -> &'static str {
            "sona-test-live"
        }

        fn lane(&self) -> Lane {
            Lane::Realtime
        }

        fn live(&self) -> bool {
            true
        }

        fn lifetime(&self) -> Duration {
            Duration::from_secs(8)
        }

        fn valid(&self) -> bool {
            true
        }
    }

    #[test]
    fn hard_relay_rejections_and_backoff_durations_scale_sensibly() {
        for rejected in [
            "banned: too many rate-limit violations",
            "ERROR: auth-required: requested filter requires authentication",
            "blocked by relay policy",
            "pow: difficulty 16 required",
            "restricted: write access denied",
        ] {
            assert!(is_hard_relay_rejection(rejected), "{rejected}");
        }
        for transient in ["", "send timeout", "aborted", "connection reset by peer"] {
            assert!(!is_hard_relay_rejection(transient), "{transient}");
        }

        assert_eq!(write_cooldown(1, false), Duration::from_secs(4));
        assert_eq!(write_cooldown(2, false), Duration::from_secs(8));
        assert_eq!(write_cooldown(5, false), Duration::from_secs(32));
        assert_eq!(write_cooldown(1, true), Duration::from_secs(60));
        assert_eq!(write_cooldown(2, true), Duration::from_secs(120));
        assert_eq!(write_cooldown(5, true), Duration::from_secs(480));

        assert_eq!(subscribe_cooldown(0), Duration::from_secs(8));
        assert_eq!(subscribe_cooldown(2), Duration::from_secs(32));
        assert_eq!(subscribe_cooldown(10), Duration::from_secs(256));
    }

    #[test]
    fn live_wrap_gives_gift_wrap_a_clock_skew_safe_expiration() {
        let sender = Keys::generate();
        let receiver = Keys::generate();
        let now_ms = Timestamp::now().as_secs().saturating_mul(1000);
        let packet = LiveTestPacket {
            at: now_ms.saturating_sub(45_000),
        };
        let event = wrap(&sender, receiver.public_key(), &packet).unwrap();
        assert!(!event.is_expired());
        let expiry = event.tags.expiration().unwrap();
        assert!(expiry.as_secs() >= Timestamp::now().as_secs() + 250);
        let (from, unwrapped) = unwrap::<LiveTestPacket>(&receiver, &event).unwrap();
        assert_eq!(from, sender.public_key());
        assert_eq!(unwrapped.at, packet.at);
    }
}

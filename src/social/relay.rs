use super::wire::{Packet, TOPICS, Topic};
use crate::{playback::player::Event as UiEvent, transport};
use anyhow::Result;
use nostr::prelude::*;
#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
use crate::library::unix_time_ms;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
pub(super) use transport::MAX_PAYLOAD;
use transport::RELAYS;

pub(super) type Outbox = transport::Outbox<Packet>;
pub(super) struct Service(transport::Service<Packet>);

impl std::ops::Deref for Service {
    type Target = transport::Service<Packet>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(test)]
pub(super) fn wrap(keys: &Keys, peer: PublicKey, packet: &Packet) -> Result<Event> {
    transport::wrap(keys, peer, packet)
}
#[cfg(test)]
pub(super) fn unwrap(keys: &Keys, event: &Event) -> Option<(PublicKey, Packet)> {
    transport::unwrap(keys, event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_sync::{Playback, PlaybackAction, Wire};
    use crate::social::session::{Frame, GuestLink, HostLink, Message};
    use crate::social::{
        Approval, Body, Live, NetworkEvent, Profile, ProfileUpdate, RoomSignal, SharedTrack,
    };
    use nostr_sdk::prelude::Client;
    use tokio::time::{Instant, timeout};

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
        let runtime = crate::core::network::NetClient::shared().unwrap();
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
                let (phone_events, phone_ui) = async_channel::unbounded();
                let phone = Service::start(host, phone_events, 0).unwrap();
                connected(&phone_ui).await;
                first.outbox.send_replace(vec![(
                    host_key,
                    Arc::new(Packet {
                        at: unix_time_ms(),
                        body: Body::Device(crate::device_sync::Wire::Ready {
                            from: 7,
                            to: 42,
                            themes: false,
                            collections: false,
                            platform: None,
                        }),
                    }),
                )]);
                loop {
                    if let UiEvent::Social(_, NetworkEvent::Incoming(sender, packet)) =
                        phone_ui.recv().await.unwrap()
                        && matches!(
                            packet.body,
                            Body::Device(crate::device_sync::Wire::Ready {
                                from: 7,
                                to: 42,
                                ..
                            })
                        )
                    {
                        assert_eq!(sender, host_key);
                        break;
                    }
                }
                phone.outbox.send_replace(vec![(
                    host_key,
                    Arc::new(Packet {
                        at: unix_time_ms(),
                        body: Body::Device(Wire::ControlPlayback {
                            from: 42,
                            to: 7,
                            session: 11,
                            id: 21,
                            action: PlaybackAction::Seek {
                                position_ms: 30_000,
                                track_key: 5,
                            },
                        }),
                    }),
                )]);
                loop {
                    if let UiEvent::Social(_, NetworkEvent::Incoming(sender, packet)) =
                        host_ui.recv().await.unwrap()
                        && matches!(
                            packet.body,
                            Body::Device(Wire::ControlPlayback {
                                from: 42,
                                to: 7,
                                session: 11,
                                id: 21,
                                action: PlaybackAction::Seek {
                                    position_ms: 30_000,
                                    track_key: 5
                                },
                            })
                        )
                    {
                        assert_eq!(sender, host_key);
                        break;
                    }
                }
                first.outbox.send_replace(vec![(
                    host_key,
                    Arc::new(Packet {
                        at: unix_time_ms(),
                        body: Body::Device(Wire::Playback {
                            from: 7,
                            to: 42,
                            session: 11,
                            state: Playback {
                                track: Some(("Test track".into(), "Test artist".into())),
                                video: Some("dQw4w9WgXcQ".into()),
                                track_key: 5,
                                position_ms: 30_000,
                                duration_ms: 120_000,
                                playing: true,
                                locked: false,
                                volume: 60,
                                command: Some((21, true)),
                                ..Playback::default()
                            },
                        }),
                    }),
                )]);
                loop {
                    if let UiEvent::Social(_, NetworkEvent::Incoming(sender, packet)) =
                        phone_ui.recv().await.unwrap()
                        && matches!(
                            packet.body,
                            Body::Device(Wire::Playback {
                                state: Playback {
                                    command: Some((21, true)),
                                    track_key: 5,
                                    position_ms: 30_000,
                                    ..
                                },
                                ..
                            })
                        )
                    {
                        assert_eq!(sender, host_key);
                        break;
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

        crate::core::network::NetClient::shared()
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
                    let new_turn =
                        magnet.host_message("Test host".into(), Some(Live::default()), Some(stage));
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

    pub(super) fn start_pairing(
        keys: Keys,
        ui: async_channel::Sender<crate::social::NetworkEvent>,
    ) -> Result<transport::Service<Packet>> {
        const PAIRING_TOPICS: &[(&str, usize)] = &[(Topic::Device.tag(), 50)];
        let relays = Self::parse_relays(&RELAYS)?;
        transport::Service::start(keys, ui, |event| event, PAIRING_TOPICS, relays)
    }

    fn parse_relays(relays: &[&str]) -> Result<Vec<RelayUrl>> {
        Ok(relays
            .iter()
            .copied()
            .map(RelayUrl::parse)
            .collect::<Result<Vec<_>, _>>()?)
    }

    fn start_on(
        keys: Keys,
        ui: async_channel::Sender<UiEvent>,
        generation: u64,
        relays: &'static [&'static str],
    ) -> Result<Self> {
        let relays = Self::parse_relays(relays)?;
        let service = transport::Service::start(
            keys,
            ui,
            move |event| UiEvent::Social(generation, event),
            TOPICS,
            relays,
        )?;
        Ok(Self(service))
    }
}

use super::{Page, Sona, caption, palette, title};
use crate::{
    catalog::Track,
    ranking::{self, Inputs, Mix, MixDiscovery, build_stations, current_day, recommend},
};
use gpui::{prelude::*, *};
use std::collections::HashSet;

pub(super) const STATIONS: [&str; 2] = ["Your Radio", "Discovery Radio"];

pub(super) struct Discovery {
    pub mixes: [Mix; 3],
    pub stations: [Vec<Track>; 2],
    pub transitions: Vec<Track>,
    starters: Vec<Track>,
    requested: HashSet<String>,
    day: u64,
    radio_request: u64,
    genres_running: bool,
    genre_requests: HashSet<String>,
}

impl Default for Discovery {
    fn default() -> Self {
        Self {
            mixes: Default::default(),
            stations: Default::default(),
            transitions: Vec::new(),
            starters: ranking::starter_tracks().unwrap_or_default(),
            requested: HashSet::new(),
            day: 0,
            radio_request: 0,
            genres_running: false,
            genre_requests: HashSet::new(),
        }
    }
}

impl Sona {
    pub(super) fn rebuild_discovery(&mut self) {
        let seeds: HashSet<_> = self
            .saved
            .recent
            .iter()
            .chain(&self.saved.liked)
            .chain(&self.downloads)
            .map(|track| track.id.as_str())
            .collect();
        self.saved
            .taste
            .radio_cache
            .retain(|id, _| seeds.contains(id.as_str()));
        let library = Inputs {
            recent: &self.saved.recent,
            liked: &self.saved.liked,
            taste: &self.saved.taste,
        };
        let discovery = MixDiscovery::default();
        let starters: Vec<_> = self
            .discovery
            .starters
            .iter()
            .chain(&self.downloads)
            .cloned()
            .collect();
        self.discovery.mixes = recommend(library, &starters, &[], &discovery);
        self.discovery.stations =
            build_stations(library, &starters, &[], &discovery, current_day());
        self.update_autoplay();
    }

    pub(super) fn update_autoplay(&self) {
        crate::autoplay::set_library(
            &self.saved.recent,
            &self.saved.liked,
            &self.saved.taste,
            &self.discovery.starters,
            &self.discovery.mixes,
            &self.discovery.stations,
        );
    }

    fn enrich_genres(&mut self, cx: &mut Context<Self>) {
        if self.discovery.genres_running {
            return;
        }
        let artists: Vec<_> = self
            .saved
            .recent
            .iter()
            .chain(&self.saved.liked)
            .flat_map(|track| track.credit_names())
            .filter_map(|artist| {
                let key = ranking::identity(artist);
                (!key.is_empty()
                    && !self.saved.taste.genres.contains_key(&key)
                    && self.discovery.genre_requests.insert(key.clone()))
                .then(|| (artist.to_owned(), key))
            })
            .take(3)
            .collect();
        if artists.is_empty() {
            return;
        }
        self.discovery.genres_running = true;
        let work = cx.background_spawn(async move {
            let mut last_request = None;
            artists
                .into_iter()
                .filter_map(|(artist, key)| {
                    let tags =
                        crate::mix_metadata::artist_genres(&artist, &mut last_request).ok()?;
                    (!tags.is_empty()).then_some((key, tags))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |entity, cx| {
            let tags = work.await;
            let _ = entity.update(cx, |this, cx| {
                this.discovery.genres_running = false;
                if !tags.is_empty() {
                    this.saved.taste.genres.extend(tags);
                    this.rebuild_discovery();
                    this.save(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_discovery(&mut self, cx: &mut Context<Self>) {
        self.rebuild_discovery();
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let day = current_day();
        if self.discovery.day != day {
            self.discovery.day = day;
            self.discovery.requested.clear();
            self.discovery.genre_requests.clear();
        }
        self.enrich_genres(cx);
        let mut seeds = Vec::new();
        for track in self
            .saved
            .liked
            .iter()
            .chain(&self.saved.recent)
            .chain(self.downloads.iter())
        {
            if self.discovery.requested.len() >= 12 {
                break;
            }
            if self.discovery.requested.insert(track.id.clone()) {
                seeds.push(track.clone());
            }
            if seeds.len() == 3 {
                break;
            }
        }
        if seeds.is_empty() {
            return;
        }
        let task = cx.background_spawn(async move {
            seeds
                .into_iter()
                .filter_map(|track| match catalog.radio_for(&track) {
                    Ok(songs) if !songs.is_empty() => Some((track.id.clone(), songs)),
                    Ok(_) => None,
                    Err(error) => {
                        log::info!("Could not enrich discovery station: {error:#}");
                        None
                    }
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |entity, cx| {
            let additions = task.await;
            if additions.is_empty() {
                return;
            }
            let _ = entity.update(cx, |this, cx| {
                if this.discovery.day != day {
                    return;
                }
                for (id, tracks) in additions {
                    let cache = &mut this.saved.taste.radio_cache;
                    if cache.len() >= 32
                        && !cache.contains_key(&id)
                        && let Some(key) = cache.keys().min().cloned()
                    {
                        cache.remove(&key);
                    }
                    cache.insert(id, tracks);
                }
                this.rebuild_discovery();
                this.save(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn song_radio(&mut self, track: Track, cx: &mut Context<Self>) {
        let Some(catalog) = self.catalog.clone() else {
            self.message = Some("Song radio is unavailable".into());
            return;
        };
        self.discovery.radio_request += 1;
        let request = self.discovery.radio_request;
        self.message = Some("Finding similar songs…".into());
        let task = cx.background_spawn(async move {
            let tracks = catalog.radio_for(&track)?;
            let mut ids = HashSet::new();
            Ok::<_, anyhow::Error>(
                std::iter::once(track)
                    .chain(tracks)
                    .filter(|track| ids.insert(track.id.clone()))
                    .collect::<Vec<_>>(),
            )
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |this, cx| {
                if this.discovery.radio_request != request {
                    return;
                }
                match result {
                    Ok(tracks) if tracks.len() > 1 => {
                        this.message = None;
                        this.send_tracks("replace", &tracks, 0);
                        this.open(Page::Queue);
                    }
                    Ok(_) => this.message = Some("No related songs found".into()),
                    Err(error) => this.message = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn discovery_items(
        &self,
        mixes: bool,
    ) -> impl Iterator<Item = (Page, String, String, &[Track])> {
        (0..if mixes { 4 } else { STATIONS.len() }).map(move |index| {
            if !mixes {
                let descriptions = ["From your listening", "Explore new music"];
                return (
                    Page::Station(index),
                    STATIONS[index].to_owned(),
                    descriptions[index].to_owned(),
                    self.discovery.stations[index].as_slice(),
                );
            }
            if index == 3 {
                return (
                    Page::TransitionMix,
                    "Transition Mix".to_owned(),
                    "Familiar songs in a fresh order".to_owned(),
                    self.discovery.transitions.as_slice(),
                );
            }
            let mix = &self.discovery.mixes[index];
            let mut description = Vec::new();
            if let Some(genre) = &mix.genre {
                description.push(genre.clone());
            }
            if let Some(tempo) = mix.tempo {
                description.push(format!("~{tempo} BPM"));
            }
            (
                Page::Mix(index),
                format!("Daily Mix {}", index + 1),
                if description.is_empty() {
                    super::song_count(mix.tracks.len())
                } else {
                    description.join(" · ")
                },
                mix.tracks.as_slice(),
            )
        })
    }

    fn is_current_collection(&self, tracks: &[Track]) -> bool {
        self.playback.track().is_some()
            && self.playback.queue.len() == tracks.len()
            && self
                .playback
                .queue
                .iter()
                .zip(tracks)
                .all(|(a, b)| a.id == b.id)
    }

    pub(super) fn discovery_shelf(&self, cx: &Context<Self>) -> Div {
        let mut entries = self.discovery_items(true).collect::<Vec<_>>();
        let transition = entries.pop();
        entries.extend(self.discovery_items(false));
        entries.extend(transition);
        super::faded_rail("home-discovery", &self.home_rails[4], |rail| {
            rail.children(
                entries
                    .into_iter()
                    .filter(|(page, _, _, tracks)| {
                        *page != Page::TransitionMix || !tracks.is_empty()
                    })
                    .enumerate()
                    .map(|(index, (page, name, subtitle, tracks))| {
                        let active = self.is_current_collection(tracks);
                        let playing = active
                            && (self.playback.playing
                                || self.playback.buffering && self.playback.wants_play);
                        let art = div()
                            .relative()
                            .size_full()
                            .child(super::collection_art(tracks))
                            .when(!tracks.is_empty(), |art| {
                                art.child(
                                    super::shelf_play(("shelf-play", index), playing).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            crate::media::haptic(1);
                                            if this.is_current_collection(this.page_tracks(page)) {
                                                this.playback_command(
                                                    super::PlaybackTarget::Phone,
                                                    "toggle",
                                                    0,
                                                    cx,
                                                );
                                            } else {
                                                this.play_page(page, 0);
                                            }
                                            cx.notify();
                                        }),
                                    ),
                                )
                            });
                        super::home_cover(("home-mix", index), &name, &subtitle, art)
                            .when(active, |card| card.border_color(rgb(palette().wave)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                crate::media::haptic(0);
                                this.open(page);
                                cx.notify();
                            }))
                    }),
            )
        })
    }

    pub(super) fn discovery_index(&self, mixes: bool, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(
                self.discovery_items(mixes)
                    .map(|(page, name, subtitle, tracks)| {
                        let detail = if tracks.is_empty() {
                            caption("Listen to start this mix")
                        } else {
                            caption(format!(
                                "{} · {}",
                                subtitle,
                                super::song_count(tracks.len())
                            ))
                        };
                        let id = name.clone();
                        super::surface()
                            .id(id)
                            .p_2()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(56.))
                                    .rounded_md()
                                    .overflow_hidden()
                                    .flex_none()
                                    .child(super::collection_art(tracks)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(title(name, 16.).truncate())
                                    .child(detail.truncate()),
                            )
                            .when(!tracks.is_empty(), |row| {
                                row.child(
                                    super::control(
                                        "play-discovery",
                                        "icons/play.svg",
                                        palette().accent,
                                    )
                                    .bg(rgb(palette().active))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            crate::media::haptic(1);
                                            this.play_page(page, 0);
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                crate::media::haptic(0);
                                this.open(page);
                                cx.notify();
                            }))
                    }),
            )
    }
}

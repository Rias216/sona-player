pub mod audience;
mod metadata;
mod ranking;

use crate::{
    core::app::Desk,
    library::{
        Library,
        catalog::{Catalog, Track},
    },
    playback::player::Event,
};
use std::thread;

pub use metadata::artist_genres;
use metadata::recording_genre;
pub(crate) use ranking::{
    Mix, MixDiscovery, SessionTaste, Taste, artist_genres_for, current_day, featured_tracks,
    identity, identity_into, starter_tracks,
};

fn inputs(library: &Library) -> ranking::Inputs<'_> {
    ranking::Inputs {
        recent: &library.recent,
        liked: &library.liked,
        taste: &library.taste,
    }
}

pub(crate) fn transition_mix(library: &Library, day: u64) -> Vec<Track> {
    let history = library
        .listener
        .listens
        .iter()
        .map(|listen| (listen.track_id.as_ref(), listen.played_at));
    ranking::transition_mix(
        inputs(library),
        history,
        |id| library.listener.tracks.get(id),
        day,
    )
}

pub fn recommend(
    library: &Library,
    starters: &[Track],
    featured: &[Track],
    discovery: &MixDiscovery,
) -> [Mix; 3] {
    ranking::recommend(inputs(library), starters, featured, discovery)
}

pub fn build_stations(
    library: &Library,
    starters: &[Track],
    featured: &[Track],
    discovery: &MixDiscovery,
    day: u64,
) -> [Vec<Track>; 2] {
    ranking::build_stations(inputs(library), starters, featured, discovery, day)
}

#[allow(clippy::too_many_arguments)]
pub fn build_endless_queue(
    session: &SessionTaste,
    library: &Library,
    discovery: &MixDiscovery,
    playback_cycle: &[Track],
    starters: &[Track],
    featured: &[Track],
    mixes: &[Mix; 3],
    stations: &[Vec<Track>; 2],
    current: Option<&Track>,
    manual_queue: &[Track],
    limit: usize,
) -> Vec<Track> {
    ranking::build_endless_queue(
        session,
        inputs(library),
        discovery,
        playback_cycle,
        starters,
        featured,
        mixes,
        stations,
        current,
        manual_queue,
        limit,
    )
}

pub struct TempoAnalysis {
    channels: usize,
    stride: usize,
    hop: usize,
    observed: usize,
    squares: f32,
    previous: f32,
    onsets: Vec<f32>,
    scratch: Vec<f32>,
    complete: bool,
    attempts: u8,
}

impl TempoAnalysis {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            channels: usize::from(channels).max(1),
            stride: 8,
            hop: (sample_rate as usize / 800).max(1),
            observed: 0,
            squares: 0.,
            previous: 0.,
            onsets: Vec::with_capacity(2400),
            scratch: Vec::with_capacity(2400),
            complete: false,
            attempts: 0,
        }
    }

    pub fn reset_window(&mut self) {
        self.observed = 0;
        self.squares = 0.;
        self.previous = 0.;
        self.onsets.clear();
    }

    pub fn observe(&mut self, pcm: &[f32]) -> Option<f32> {
        if self.complete {
            return None;
        }
        if self.channels == 2 {
            for frame in pcm.chunks_exact(2).step_by(self.stride) {
                self.squares += (frame[0] * frame[0] + frame[1] * frame[1]) * 0.5;
                self.observed += 1;
                if self.observed < self.hop {
                    continue;
                }
                let energy = (self.squares / self.observed as f32).sqrt().ln_1p();
                self.onsets.push((energy - self.previous).max(0.));
                self.previous = energy;
                self.observed = 0;
                self.squares = 0.;
            }
        } else {
            let inv_ch = 1.0 / self.channels as f32;
            for frame in pcm.chunks_exact(self.channels).step_by(self.stride) {
                self.squares += frame.iter().map(|sample| sample * sample).sum::<f32>() * inv_ch;
                self.observed += 1;
                if self.observed < self.hop {
                    continue;
                }
                let energy = (self.squares / self.observed as f32).sqrt().ln_1p();
                self.onsets.push((energy - self.previous).max(0.));
                self.previous = energy;
                self.observed = 0;
                self.squares = 0.;
            }
        }
        if self.onsets.len() < 1800 {
            return None;
        }
        self.attempts += 1;
        let estimate = self.estimate();
        if estimate.is_some() || self.attempts >= 3 {
            self.complete = true;
        } else {
            self.onsets.drain(..900);
        }
        estimate
    }

    fn estimate(&mut self) -> Option<f32> {
        let len = self.onsets.len();
        let mean = self.onsets.iter().sum::<f32>() / len as f32;
        self.scratch.clear();
        self.scratch
            .extend(self.onsets.iter().map(|&onset| (onset - mean).max(0.)));
        let onsets = &self.scratch;
        let norm: f32 = onsets.iter().map(|&onset| onset * onset).sum();
        if norm < 0.0001 {
            return None;
        }
        let inv_norm = 1.0 / norm;
        let correlate = |lag: usize| {
            let n = len - lag;
            let a = &onsets[..n];
            let b = &onsets[lag..lag + n];
            let mut sum = 0.0f32;
            for i in 0..n {
                sum += a[i] * b[i];
            }
            sum * inv_norm
        };
        let mut base = [0.0f32; 105];
        for lag in 29..=103 {
            base[lag] = correlate(lag);
        }
        let mut scores = [0.0f32; 105];
        for lag in 29..=103 {
            let double = lag * 2;
            let c2 = if double <= 103 {
                base[double]
            } else {
                correlate(double)
            };
            scores[lag] = base[lag] + c2 * 0.44;
        }
        let best = (30..=102)
            .filter(|&lag| scores[lag] >= scores[lag - 1] && scores[lag] >= scores[lag + 1])
            .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))?;
        if scores[best] < 0.19 {
            return None;
        }
        let [left, peak, right] = [scores[best - 1], scores[best], scores[best + 1]];
        let shift = if left + right == 2. * peak {
            0.
        } else {
            0.5 * (left - right) / (left - 2. * peak + right)
        };
        Some(6000. / (best as f32 + shift.clamp(-0.5, 0.5)))
    }
}

impl Desk {
    pub fn ensure_daily_mixes(&mut self) {
        let day = current_day();
        if self.daily_day == day {
            return;
        }
        let valid = self.library.data.daily.day == day
            && self
                .library
                .data
                .daily
                .mixes
                .iter()
                .all(|mix| !mix.tracks.is_empty())
            && self
                .library
                .data
                .daily
                .stations
                .iter()
                .all(|station| !station.is_empty());
        if valid {
            self.mixes = self.library.data.daily.mixes.clone();
            self.stations = self.library.data.daily.stations.clone();
            self.daily_day = day;
            return;
        }
        let mixes = recommend(
            &self.library.data,
            &self.starters,
            &self.featured,
            &self.mix_discovery,
        );
        let stations = build_stations(
            &self.library.data,
            &self.starters,
            &self.featured,
            &self.mix_discovery,
            day,
        );
        self.mixes = mixes.clone();
        self.stations = stations.clone();
        self.daily_day = day;
        self.edit(move |library| {
            library.daily = crate::library::DailySnapshot {
                day,
                mixes,
                stations,
            }
            .into();
            Ok(())
        });
    }

    pub fn warm_mix_seeds(&mut self) {
        let seeds: Vec<_> = self
            .library
            .data
            .recent
            .iter()
            .chain(&self.library.data.liked)
            .take(6)
            .cloned()
            .collect();
        for track in seeds {
            if !self.mix_discovery.requested.contains(&track.id)
                && !self.library.data.taste.radio_cache.contains_key(&track.id)
                && !track.artist.is_empty()
            {
                let id = track.id.clone();
                if self.mix_jobs.try_send(MixJob::Radio(track.clone())).is_ok() {
                    self.mix_discovery.requested.insert(id);
                }
            }
            let Some(credit) = track.credits().into_iter().next() else {
                continue;
            };
            let key = identity(&credit.name);
            if self.library.data.taste.genres.contains_key(&key)
                || self.mix_discovery.genre_requests.contains(&key)
            {
                continue;
            }
            if self.mix_jobs.try_send(MixJob::Genre(credit.name)).is_ok() {
                self.mix_discovery.genre_requests.insert(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::catalog::TrackData;

    fn track(id: &str, artist: &str, album: &str, duration: u32) -> Track {
        TrackData {
            id: id.into(),
            title: id.into(),
            artist: artist.into(),
            album: album.into(),
            duration,
            ..Default::default()
        }
        .into()
    }

    #[test]
    fn transition_mix_prefers_familiar_songs_with_unfamiliar_neighbors() {
        let mut library = Library::default();
        let a = track("a", "One", "", 180);
        let b = track("b", "Two", "", 180);
        let c = track("c", "Three", "", 180);
        library.liked.push(a.clone());
        assert!(transition_mix(&library, 1).is_empty());
        library.recent.extend([a, b.clone()]);
        let listener = std::sync::Arc::make_mut(&mut library.listener);
        listener.tracks.insert(c.id.clone(), c);
        listener.listens = [(1_000, "a"), (1_180, "b"), (4_000, "c")]
            .into_iter()
            .map(|(played_at, id)| crate::library::Listen {
                origin: 0,
                played_at,
                track_id: id.into(),
            })
            .collect::<Vec<_>>()
            .into();
        let mut checked = 0;
        for day in 1..=30 {
            let mix = transition_mix(&library, day);
            assert_eq!(mix.len(), 3);
            if mix[0].id != "c" {
                assert_eq!(mix[1].id, "c");
                checked += 1;
            }
            assert_eq!(mix, transition_mix(&library, day));
        }
        assert!(checked > 0);
    }

    #[test]
    fn endless_queue_penalizes_fast_skips_and_favors_full_listens_and_bpm() {
        let mut library = Library::default();
        library
            .taste
            .genres
            .insert("kavinsky".into(), vec!["synthwave".into()]);
        library
            .taste
            .genres
            .insert("the midnight".into(), vec!["synthwave".into()]);
        library
            .taste
            .genres
            .insert("bladee".into(), vec!["cloud rap".into()]);
        library.taste.tempos.insert("seed_synth".into(), 120.0);
        library.taste.tempos.insert("match_bpm".into(), 121.0);
        library.taste.tempos.insert("far_bpm".into(), 172.0);
        library.taste.tempos.insert("skipped".into(), 175.0);

        let seed = track("seed_synth", "Kavinsky", "OutRun", 240);
        let skipped = track("skipped", "Bladee", "Icedancer", 180);
        let match_bpm = track("match_bpm", "The Midnight", "Days of Thunder", 220);
        let far_bpm = track("far_bpm", "Other Artist", "Other Album", 210);

        let mut session = SessionTaste::default();
        session.record_outcome(&seed, 230.0, true);
        session.record_outcome(&skipped, 5.0, false);

        let pool = vec![skipped.clone(), far_bpm.clone(), match_bpm.clone()];
        let discovery = MixDiscovery::default();
        let empty_mixes: [Mix; 3] = Default::default();
        let empty_stations: [Vec<Track>; 2] = Default::default();
        let queue = build_endless_queue(
            &session,
            &library,
            &discovery,
            &pool,
            &[],
            &[],
            &empty_mixes,
            &empty_stations,
            Some(&seed),
            &[],
            10,
        );

        assert!(!queue.iter().any(|t| t.id == "skipped"));
        assert_eq!(queue.first().map(|t| t.id.as_str()), Some("match_bpm"));
    }

    #[test]
    fn endless_queue_follows_a_change_of_mind_without_track_tags() {
        let old = track("old", "First seed", "", 200);
        let new = track("new", "Second seed", "", 200);
        let first = track("first", "First discovery", "", 200);
        let second = track("second", "Second discovery", "", 200);
        let mut discovery = MixDiscovery::default();
        discovery.radio.insert(old.id.clone(), vec![first.clone()]);
        discovery.radio.insert(new.id.clone(), vec![second.clone()]);
        let mut library = Library::default();
        library.taste.radio_cache = discovery.radio.clone().into();
        let next = |session: &SessionTaste| {
            build_endless_queue(
                session,
                &library,
                &discovery,
                &[],
                &[],
                &[],
                &Default::default(),
                &Default::default(),
                None,
                &[],
                1,
            )
            .remove(0)
        };

        for salt in 0..32 {
            let mut session = SessionTaste::default();
            session.record_play(&old, true);
            session.generation = salt;
            assert_eq!(next(&session).id, first.id);
            session.record_play(&new, false);
            assert_eq!(next(&session).id, first.id);
            session.record_play(&new, true);
            assert_eq!(next(&session).id, second.id);
            session.record_outcome(&new, 5., false);
            assert_eq!(next(&session).id, first.id);
        }
    }

    #[test]
    fn daily_stations_are_deterministic_for_same_day() {
        let library = Library::default();
        let starters = vec![
            track("s1", "Bladee", "Icedancer", 130),
            track("s2", "Rumer", "Boys Don't Cry", 200),
        ];
        let featured = vec![
            track("f1", "Kavinsky", "OutRun", 250),
            track("f2", "M83", "Hurry Up", 240),
        ];
        let discovery = MixDiscovery::default();
        let a = build_stations(&library, &starters, &featured, &discovery, 20_500);
        let b = build_stations(&library, &starters, &featured, &discovery, 20_500);
        for (left, right) in a.iter().zip(&b) {
            assert_eq!(
                left.iter().map(|t| &t.id).collect::<Vec<_>>(),
                right.iter().map(|t| &t.id).collect::<Vec<_>>()
            );
        }
    }
}

pub enum MixJob {
    Radio(Track),
    Genre(String),
    RecordingGenre {
        id: String,
        title: String,
        artist: String,
    },
}

pub fn workers(
    catalog: Catalog,
    updates: async_channel::Sender<Event>,
) -> async_channel::Sender<MixJob> {
    let (tx, rx) = async_channel::bounded(20);
    thread::spawn(move || {
        let mut last_request = None;
        while let Ok(job) = rx.recv_blocking() {
            let event = match job {
                MixJob::Radio(track) => {
                    Event::MixRadio(track.id.clone(), catalog.radio_for(&track))
                }
                MixJob::Genre(artist) => {
                    Event::MixGenres(identity(&artist), artist_genres(&artist, &mut last_request))
                }
                MixJob::RecordingGenre { id, title, artist } => {
                    Event::ListenerGenre(id, recording_genre(&title, &artist, &mut last_request))
                }
            };
            if updates.send_blocking(event).is_err() {
                break;
            }
        }
    });
    tx
}

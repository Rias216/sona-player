use crate::{
    Desk,
    catalog::{Catalog, Track},
    library::Library,
    player::Event,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Taste {
    pub plays: HashMap<String, u32>,
    pub tempos: HashMap<String, f32>,
    pub genres: HashMap<String, Vec<String>>,
    pub radio_cache: HashMap<String, Vec<Track>>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Mix {
    pub tracks: Vec<Track>,
    pub genre: Option<String>,
    pub tempo: Option<u16>,
}

pub fn current_day() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / 86_400
}

#[derive(Default)]
pub struct MixDiscovery {
    pub radio: HashMap<String, Vec<Track>>,
    pub requested: HashSet<String>,
    pub genre_requests: HashSet<String>,
}

pub fn identity_into(name: &str, out: &mut String) {
    out.clear();
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else {
        return;
    };
    out.push_str(first);
    for word in words {
        out.push(' ');
        out.push_str(word);
    }
    if out.is_ascii() {
        out.make_ascii_lowercase();
    } else {
        *out = out.to_lowercase();
    }
}

pub fn identity(name: &str) -> String {
    let mut normalized = String::with_capacity(name.len());
    identity_into(name, &mut normalized);
    normalized
}

fn primary(track: &Track) -> String {
    track
        .credit_names()
        .next()
        .map(identity)
        .unwrap_or_default()
}

fn curated_genres(artist: &str) -> &'static [&'static str] {
    match artist {
        "kavinsky" | "the midnight" | "college" | "college & electric youth" => {
            &["synthwave", "electronic"]
        }
        "m83" | "chromatics" | "desire" => &["synth-pop", "electronic", "dream pop"],
        "daft punk" | "daft punk & julian casablancas" | "justice" => {
            &["french house", "electronic", "dance"]
        }
        "beach house" => &["dream pop", "indie pop"],
        "tame impala" => &["psychedelic pop", "indie pop"],
        "bladee" => &["cloud rap", "hip hop"],
        "david s gray" => &["r&b", "pop"],
        "rumer" => &["soul", "pop"],
        _ => &[],
    }
}

struct Candidate<'a> {
    track: &'a Track,
    artist: String,
    genre: Vec<String>,
    bpm: Option<f32>,
    tempo_weight: f32,
    taste: f32,
    radio_seed: Option<&'a str>,
}

fn genre_affinity(a: &[String], b: &[String]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.;
    }
    a.iter()
        .enumerate()
        .map(|(i, tag)| {
            b.iter()
                .position(|other| other == tag)
                .map_or(0., |j| 1. / (1. + (i + j) as f32 * 0.35))
        })
        .sum::<f32>()
        .min(1.5)
}

fn tempo_affinity(a: Option<f32>, b: Option<f32>) -> f32 {
    a.zip(b).map_or(0., |(a, b)| {
        let ratio = (a / b).log2().abs();
        (1. - ratio.min((1. - ratio).abs() + 0.10) * 2.75).max(0.)
    })
}

fn same_album(a: &Candidate<'_>, b: &Candidate<'_>) -> bool {
    if !a.track.album_id.is_empty() && !b.track.album_id.is_empty() {
        return a.track.album_id == b.track.album_id;
    }
    !a.artist.is_empty()
        && a.artist == b.artist
        && !a.track.album.is_empty()
        && a.track.album.eq_ignore_ascii_case(&b.track.album)
}

fn affinity(a: &Candidate<'_>, b: &Candidate<'_>) -> f32 {
    let same_artist = !a.artist.is_empty() && a.artist == b.artist;
    let related = a.radio_seed == Some(b.track.id.as_str())
        || b.radio_seed == Some(a.track.id.as_str())
        || (a.radio_seed.is_some() && a.radio_seed == b.radio_seed);
    3.8 * genre_affinity(&a.genre, &b.genre)
        + 2.0 * a.tempo_weight.min(b.tempo_weight) * tempo_affinity(a.bpm, b.bpm)
        + (if same_artist { 3.0 } else { 0. })
        + (if same_album(a, b) { 0.45 } else { 0. })
        + (if related { 2.4 } else { 0. })
}

pub fn recommend(
    library: &Library,
    starters: &[Track],
    featured: &[Track],
    discovery: &MixDiscovery,
) -> [Mix; 3] {
    profile_scope!("recommend");
    let mut pool = Vec::new();
    let mut seen = HashSet::new();
    let liked: HashSet<_> = library
        .liked
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    let history: HashMap<_, _> = library
        .recent
        .iter()
        .enumerate()
        .map(|(i, track)| (track.id.as_str(), i))
        .collect();
    let mut artist_taste = HashMap::<String, f32>::new();
    let mut genre_taste = HashMap::<String, f32>::new();

    let taste = &library.taste;
    let mut artist_tempos = HashMap::<String, Vec<f32>>::new();
    let mut observed_tempos = HashSet::new();
    for track in library.recent.iter().chain(&library.liked) {
        if let Some(bpm) = taste
            .tempos
            .get(&track.id)
            .copied()
            .filter(|bpm| (40. ..=240.).contains(bpm))
            && observed_tempos.insert(track.id.as_str())
        {
            artist_tempos.entry(primary(track)).or_default().push(bpm);
        }
    }
    for values in artist_tempos.values_mut() {
        values.sort_by(f32::total_cmp);
    }
    let user_weight = |track: &Track| {
        let recent = history
            .get(track.id.as_str())
            .map_or(0., |index| 2.4 / (1. + *index as f32 * 0.11));
        let plays = taste.plays.get(&track.id).copied().unwrap_or(0) as f32;
        recent
            + if liked.contains(track.id.as_str()) {
                4.0
            } else {
                0.
            }
            + ((1. + plays).ln() * 0.75).min(2.5)
    };
    let mut add = |track, radio_seed| {
        let track: &Track = track;
        if !seen.insert(track.id.as_str()) {
            return;
        }
        let artist = primary(track);
        let genre = artist_genres_for(&artist, taste)
            .map(str::to_owned)
            .collect();
        let measured_bpm = taste
            .tempos
            .get(&track.id)
            .copied()
            .filter(|value| (40. ..=240.).contains(value));
        let inferred_bpm = artist_tempos
            .get(&artist)
            .filter(|values| values.len() >= 2)
            .map(|values| values[values.len() / 2]);
        pool.push(Candidate {
            track,
            artist,
            genre,
            bpm: measured_bpm.or(inferred_bpm),
            tempo_weight: if measured_bpm.is_some() { 1. } else { 0.55 },
            taste: user_weight(track),
            radio_seed,
        });
    };
    for track in library.recent.iter().chain(&library.liked) {
        add(track, None);
    }
    let mut sources: Vec<_> = discovery
        .radio
        .iter()
        .chain(&library.taste.radio_cache)
        .collect();
    sources.sort_by_key(|(seed, _)| history.get(seed.as_str()).copied().unwrap_or(usize::MAX));
    for (seed, tracks) in sources {
        for track in tracks.iter().take(30) {
            add(track, Some(seed.as_str()));
        }
    }
    for track in starters.iter().chain(featured) {
        add(track, None);
    }
    for entry in &pool {
        if entry.taste <= 0. {
            continue;
        }
        *artist_taste.entry(entry.artist.clone()).or_default() += entry.taste;
        for (index, genre) in entry.genre.iter().enumerate() {
            *genre_taste.entry(genre.clone()).or_default() += entry.taste / (1. + index as f32);
        }
    }
    for entry in &mut pool {
        let artist = artist_taste
            .get(&entry.artist)
            .copied()
            .unwrap_or_default()
            .ln_1p();
        let genres = entry
            .genre
            .iter()
            .filter_map(|genre| genre_taste.get(genre.as_str()).copied())
            .map(f32::ln_1p)
            .fold(0., f32::max);
        entry.taste += 0.72 * artist + 0.45 * genres;
    }
    let originals = [starters.first(), featured.first(), featured.get(6)];
    let mut anchors: Vec<usize> = Vec::new();
    for fallback in originals {
        let pick = pool
            .iter()
            .enumerate()
            .filter(|(index, _)| !anchors.contains(index))
            .map(|(index, entry)| {
                let overlap = anchors
                    .iter()
                    .map(|index| affinity(entry, &pool[*index]))
                    .fold(0., f32::max);
                let cold = if history.is_empty()
                    && liked.is_empty()
                    && fallback.is_some_and(|track| track.id == entry.track.id)
                {
                    3.
                } else {
                    0.
                };
                (index, entry.taste + cold - overlap * 1.25)
            })
            .max_by(|(a, left), (b, right)| left.total_cmp(right).then_with(|| b.cmp(a)));
        if let Some((index, _)) = pick {
            anchors.push(index);
        }
    }
    let mut mixes: [Mix; 3] = Default::default();
    let mut assigned = vec![false; pool.len()];
    let mut chosen: [Vec<usize>; 3] = Default::default();
    let mut artist_counts: [HashMap<&str, usize>; 3] = Default::default();
    let day = current_day();
    for (slot, &anchor) in anchors.iter().enumerate() {
        assigned[anchor] = true;
        chosen[slot].push(anchor);
        artist_counts[slot].insert(&pool[anchor].artist, 1);
    }
    let affinity_by_mix: Vec<Vec<f32>> = anchors
        .iter()
        .map(|&anchor| {
            pool.iter()
                .map(|entry| affinity(entry, &pool[anchor]))
                .collect()
        })
        .collect();
    let base_scores: Vec<[f32; 3]> = pool
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let random = (crate::key_hash(&entry.track.id)
                .wrapping_add(day.wrapping_mul(0x9e3779b97f4a7c15))
                >> 17)
                % 100;
            let mut scores = [0.; 3];
            for slot in 0..anchors.len() {
                let other = affinity_by_mix
                    .iter()
                    .enumerate()
                    .filter(|(other, _)| *other != slot)
                    .map(|(_, scores)| scores[index])
                    .fold(0., f32::max);
                scores[slot] = affinity_by_mix[slot][index] - other * 0.43
                    + entry.taste * 0.27
                    + random as f32 / 500.;
            }
            scores
        })
        .collect();
    for _ in 0..27 {
        for slot in 0..anchors.len() {
            let last = &pool[*chosen[slot].last().unwrap()];
            let repeat_artist = !last.artist.is_empty()
                && chosen[slot]
                    .iter()
                    .rev()
                    .take_while(|index| pool[**index].artist == last.artist)
                    .count()
                    >= 2;
            let alternative = repeat_artist
                && pool.iter().enumerate().any(|(index, entry)| {
                    !assigned[index]
                        && !entry.artist.is_empty()
                        && entry.artist != last.artist
                        && affinity_by_mix[slot][index] >= 1.75
                });
            let recent = chosen[slot].iter().rev().take(5);
            let next = pool
                .iter()
                .enumerate()
                .filter(|(index, _)| !assigned[*index])
                .filter(|(index, entry)| {
                    !alternative
                        || (entry.artist != last.artist && affinity_by_mix[slot][*index] >= 1.75)
                })
                .map(|(index, entry)| {
                    let artist_repeat = if entry.artist.is_empty() {
                        0.
                    } else {
                        recent
                            .clone()
                            .filter(|index| pool[**index].artist == entry.artist)
                            .count() as f32
                    };
                    let total_artist_repeat = if entry.artist.is_empty() {
                        0.
                    } else {
                        artist_counts[slot]
                            .get(entry.artist.as_str())
                            .copied()
                            .unwrap_or(0) as f32
                    };
                    let album_repeat = recent
                        .clone()
                        .filter(|index| same_album(entry, &pool[**index]))
                        .count() as f32;
                    let score = base_scores[index][slot]
                        - artist_repeat * 0.95
                        - total_artist_repeat * 0.45
                        - album_repeat * 1.48
                        - if !entry.artist.is_empty() && entry.artist == last.artist {
                            2.1
                        } else {
                            0.
                        };
                    (index, score)
                })
                .max_by(|(a, left), (b, right)| left.total_cmp(right).then_with(|| b.cmp(a)));
            if let Some((index, _)) = next {
                chosen[slot].push(index);
                assigned[index] = true;
                *artist_counts[slot].entry(&pool[index].artist).or_default() += 1;
            }
        }
    }
    for (slot, indices) in chosen.into_iter().enumerate() {
        if let Some(anchor) = indices.first().map(|index| &pool[*index]) {
            mixes[slot].genre = anchor.genre.first().cloned();
            let mut tempos: Vec<f32> = indices
                .iter()
                .filter_map(|index| taste.tempos.get(&pool[*index].track.id).copied())
                .collect();
            tempos.sort_by(f32::total_cmp);
            mixes[slot].tempo = tempos.get(tempos.len() / 2).map(|bpm| bpm.round() as u16);
            mixes[slot].tracks = indices
                .into_iter()
                .map(|index| pool[index].track.clone())
                .collect();
        }
    }
    mixes
}

pub fn artist_genres(artist: &str, last_request: &mut Option<Instant>) -> Result<Vec<String>> {
    const MB_UA: &str = concat!(
        "Sona/",
        env!("CARGO_PKG_VERSION"),
        " (https://github.com/Rias216/sona-player)"
    );
    let net = crate::net::NetClient::shared()?;
    let request = |endpoint: &Url, last: &mut Option<Instant>| -> Result<Value> {
        if let Some(previous) = last {
            thread::sleep(Duration::from_millis(1100).saturating_sub(previous.elapsed()));
        }
        *last = Some(Instant::now());
        let raw = net.get_bytes(
            endpoint.as_str(),
            &[("user-agent", MB_UA), ("accept", "application/json")],
            1024 * 1024,
            Duration::from_secs(7),
        )?;
        Ok(serde_json::from_slice(&raw)?)
    };
    let mut endpoint = Url::parse("https://musicbrainz.org/ws/2/artist")?;
    let escaped = artist.replace('\u{005c}', "\\\\").replace('"', "\\\"");
    endpoint
        .query_pairs_mut()
        .append_pair("query", &format!("artist:\"{escaped}\""))
        .append_pair("fmt", "json")
        .append_pair("limit", "5");
    let value = request(&endpoint, last_request)?;
    let key = identity(artist);
    let Some(id) = value["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|result| {
            result["name"]
                .as_str()
                .is_some_and(|name| identity(name) == key)
        })
        .and_then(|result| result["id"].as_str())
    else {
        return Ok(Vec::new());
    };
    let mut lookup = Url::parse(&format!("https://musicbrainz.org/ws/2/artist/{id}"))?;
    lookup
        .query_pairs_mut()
        .append_pair("inc", "genres")
        .append_pair("fmt", "json");
    let value = request(&lookup, last_request)?;
    let mut tags: Vec<_> = value["genres"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry["count"].as_i64()?, identity(entry["name"].as_str()?))))
        .filter(|(count, tag)| *count > 0 && !tag.is_empty())
        .collect();
    tags.sort_by(|a, b| b.cmp(a));
    Ok(tags.into_iter().take(5).map(|(_, name)| name).collect())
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
        profile_scope!("observe");
        if self.complete {
            return None;
        }
        for frame in pcm.chunks_exact(self.channels).step_by(self.stride) {
            self.squares +=
                frame.iter().map(|sample| sample * sample).sum::<f32>() / self.channels as f32;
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
        self.scratch.extend(self.onsets.iter().map(|&onset| (onset - mean).max(0.)));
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
            };
            Ok(())
        });
        self.warm_mix_artists();
    }

    pub fn warm_mix_seeds(&mut self) {
        let seeds: Vec<_> = self
            .library
            .data
            .recent
            .iter()
            .chain(&self.library.data.liked)
            .take(12)
            .cloned()
            .collect();
        for track in seeds.into_iter().take(6) {
            if !self.mix_discovery.requested.contains(&track.id) && !track.artist.is_empty() {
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

fn artist_genres_for<'a>(
    artist: &str,
    taste: &'a Taste,
) -> impl Iterator<Item = &'a str> + use<'a> {
    let stored = taste.genres.get(artist).filter(|tags| !tags.is_empty());
    let curated = if stored.is_none() {
        curated_genres(artist)
    } else {
        &[]
    };
    stored
        .into_iter()
        .flatten()
        .map(String::as_str)
        .chain(curated.iter().copied())
}

fn track_genres(track: &Track, taste: &Taste) -> Vec<String> {
    let artist = primary(track);
    artist_genres_for(&artist, taste)
        .map(str::to_owned)
        .collect()
}

fn daily_jitter(id: &str, salt: u64) -> f32 {
    let mixed =
        (crate::key_hash(id).wrapping_add(salt.wrapping_mul(0x9e3779b97f4a7c15)) >> 17) % 1000;
    mixed as f32 / 1000.
}

pub fn build_stations(
    library: &Library,
    starters: &[Track],
    featured: &[Track],
    discovery: &MixDiscovery,
    day: u64,
) -> [Vec<Track>; 3] {
    profile_scope!("build_stations");
    let mut night_drive = featured.to_vec();
    night_drive.sort_by(|a, b| {
        daily_jitter(&b.id, day.wrapping_add(11))
            .total_cmp(&daily_jitter(&a.id, day.wrapping_add(11)))
    });

    let liked: HashSet<&str> = library.liked.iter().map(|t| t.id.as_str()).collect();
    let recent: HashMap<&str, usize> = library
        .recent
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.as_str(), i))
        .collect();

    let mut artist_affinity = HashMap::<String, f32>::new();
    let mut genre_affinity_map = HashMap::<String, f32>::new();
    let mut taste_bpms = Vec::new();
    for track in library.recent.iter().chain(&library.liked) {
        let recent_w = recent
            .get(track.id.as_str())
            .map_or(0., |i| 2.0 / (1. + *i as f32 * 0.14));
        let like_w = if liked.contains(track.id.as_str()) {
            2.6
        } else {
            0.
        };
        let plays_w = ((1. + library.taste.plays.get(&track.id).copied().unwrap_or(0) as f32).ln()
            * 0.65)
            .min(2.0);
        let w = recent_w + like_w + plays_w;
        if w > 0. {
            let artist = primary(track);
            for (idx, genre) in artist_genres_for(&artist, &library.taste).enumerate() {
                *genre_affinity_map.entry(genre.to_owned()).or_default() +=
                    w / (1. + idx as f32 * 0.5);
            }
            *artist_affinity.entry(artist).or_default() += w;
            if let Some(bpm) = library
                .taste
                .tempos
                .get(&track.id)
                .copied()
                .filter(|v| (40. ..=240.).contains(v))
            {
                taste_bpms.push(bpm);
            }
        }
    }
    taste_bpms.sort_by(f32::total_cmp);
    let center_bpm = taste_bpms.get(taste_bpms.len() / 2).copied();

    let mut pool = Vec::new();
    let mut seen = HashSet::new();
    let mut push_pool = |track, from_radio: bool| {
        let track: &Track = track;
        if seen.insert(track.id.as_str()) {
            pool.push((track, from_radio));
        }
    };
    for track in library.recent.iter().chain(&library.liked) {
        push_pool(track, false);
    }
    for tracks in discovery
        .radio
        .values()
        .chain(library.taste.radio_cache.values())
    {
        for track in tracks.iter().take(24) {
            push_pool(track, true);
        }
    }
    for track in starters.iter().chain(featured) {
        push_pool(track, false);
    }

    struct RadioCandidate<'a> {
        track: &'a Track,
        artist: String,
        fresh: bool,
        scores: [f32; 2],
    }
    let candidates: Vec<_> = pool
        .into_iter()
        .map(|(track, from_radio)| {
            let artist = primary(track);
            let art_score = artist_affinity.get(&artist).copied().unwrap_or(0.).ln_1p();
            let gen_score = artist_genres_for(&artist, &library.taste)
                .filter_map(|genre| genre_affinity_map.get(genre).copied())
                .map(f32::ln_1p)
                .fold(0., f32::max);
            let bpm_score =
                tempo_affinity(library.taste.tempos.get(&track.id).copied(), center_bpm) * 1.4;
            let liked = liked.contains(track.id.as_str());
            let recent = recent.contains_key(track.id.as_str());
            let fresh = !liked && !recent;
            let known = if liked { 1.4 } else { 0. }
                + if recent { 0.8 } else { 0. }
                + if from_radio { 0.6 } else { 0. };
            let personal = known + art_score * 1.1 + gen_score * 0.9 + bpm_score;
            let discovery = if fresh { 3. } else { 0. }
                + if from_radio { 1.6 } else { 0. }
                + gen_score * 1.1
                + bpm_score
                - art_score * 0.35;
            let scores = [
                personal + daily_jitter(&track.id, day.wrapping_add(29)) * 1.1,
                discovery + daily_jitter(&track.id, day.wrapping_add(73)) * 1.1,
            ];
            RadioCandidate {
                track,
                artist,
                fresh,
                scores,
            }
        })
        .collect();
    let select_station = |discovery_only: bool| -> Vec<Track> {
        let mut remaining: Vec<_> = candidates
            .iter()
            .filter(|candidate| !discovery_only || candidate.fresh)
            .collect();
        if remaining.len() < 12 {
            remaining.clear();
            remaining.extend(&candidates);
        }
        let mut chosen: Vec<&RadioCandidate<'_>> = Vec::with_capacity(30);
        while chosen.len() < 30 && !remaining.is_empty() {
            let best_idx = remaining
                .iter()
                .enumerate()
                .map(|(index, candidate)| {
                    let artist = &candidate.artist;
                    let recent_artist = chosen
                        .iter()
                        .rev()
                        .take(4)
                        .filter(|t| !artist.is_empty() && t.artist == *artist)
                        .count() as f32;
                    let same_last = chosen
                        .last()
                        .is_some_and(|last| !artist.is_empty() && last.artist == *artist);
                    let score = candidate.scores[usize::from(discovery_only)]
                        - recent_artist * 1.6
                        - if same_last { 2.8 } else { 0. };
                    (index, score)
                })
                .max_by(|(_, a), (_, b)| a.total_cmp(b))
                .map(|(i, _)| i);
            let Some(idx) = best_idx else {
                break;
            };
            chosen.push(remaining.swap_remove(idx));
        }
        chosen.into_iter().map(|item| item.track.clone()).collect()
    };

    let your_radio = select_station(false);
    let discovery_radio = select_station(true);
    [night_drive, your_radio, discovery_radio]
}

#[derive(Default)]
pub struct SessionTaste {
    artist_scores: HashMap<String, f32>,
    genre_scores: HashMap<String, f32>,
    target_bpm: Option<f32>,
    bpm_weight: f32,
    avoid_bpms: Vec<f32>,
    skipped_fast: HashSet<String>,
    completed: HashSet<String>,
    played_recent: VecDeque<String>,
    positive_seeds: HashSet<String>,
    negative_seeds: HashSet<String>,
    generation: u64,
}

impl SessionTaste {
    fn blend_bpm(&mut self, bpm: f32, weight: f32) {
        if !(40. ..=240.).contains(&bpm) {
            return;
        }
        self.target_bpm = Some(match self.target_bpm {
            Some(prev) => {
                let alpha = (weight / (self.bpm_weight + weight)).clamp(0.18, 0.75);
                prev + (bpm - prev) * alpha
            }
            None => bpm,
        });
        self.bpm_weight = (self.bpm_weight + weight).min(10.);
    }

    pub fn record_play(&mut self, track: &Track) {
        if track.id == "fixture" || track.id.is_empty() {
            return;
        }
        self.played_recent.retain(|id| id != &track.id);
        self.played_recent.push_back(track.id.clone());
        while self.played_recent.len() > 45 {
            self.played_recent.pop_front();
        }
        if !self.skipped_fast.contains(&track.id) {
            self.positive_seeds.insert(track.id.clone());
        }
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn record_outcome(&mut self, track: &Track, listen_secs: f64, ended: bool, taste: &Taste) {
        if track.id == "fixture" || track.id.is_empty() {
            return;
        }
        let duration = f64::from(track.duration);
        let ratio = if duration > 0. {
            listen_secs / duration
        } else {
            0.
        };
        let completed =
            ended || (duration > 0. && ratio >= 0.72) || listen_secs >= 120.0;
        let skipped_fast =
            !ended && listen_secs < 18.0 && (duration <= 0. || duration > 22.0);
        let genres = track_genres(track, taste);
        let bpm = taste
            .tempos
            .get(&track.id)
            .copied()
            .filter(|v| (40. ..=240.).contains(v));

        if completed {
            self.skipped_fast.remove(&track.id);
            self.negative_seeds.remove(&track.id);
            self.completed.insert(track.id.clone());
            self.positive_seeds.insert(track.id.clone());
            for (idx, credit) in track.credits().into_iter().enumerate() {
                let delta = if idx == 0 { 3.0 } else { 1.6 };
                let entry = self.artist_scores.entry(identity(&credit.name)).or_default();
                *entry = (*entry + delta).clamp(-8., 12.);
            }
            for (idx, genre) in genres.into_iter().enumerate() {
                let delta = 2.2 / (1. + idx as f32 * 0.45);
                let entry = self.genre_scores.entry(genre).or_default();
                *entry = (*entry + delta).clamp(-6., 10.);
            }
            if let Some(bpm) = bpm {
                self.blend_bpm(bpm, 2.2);
            }
        } else if skipped_fast {
            self.completed.remove(&track.id);
            self.positive_seeds.remove(&track.id);
            self.skipped_fast.insert(track.id.clone());
            self.negative_seeds.insert(track.id.clone());
            for (idx, credit) in track.credits().into_iter().enumerate() {
                let delta = if idx == 0 { -2.5 } else { -1.2 };
                let entry = self.artist_scores.entry(identity(&credit.name)).or_default();
                *entry = (*entry + delta).clamp(-8., 12.);
            }
            for (idx, genre) in genres.into_iter().enumerate() {
                let delta = -1.1 / (1. + idx as f32 * 0.45);
                let entry = self.genre_scores.entry(genre).or_default();
                *entry = (*entry + delta).clamp(-6., 10.);
            }
            if let Some(bpm) = bpm {
                self.avoid_bpms.push(bpm);
                if self.avoid_bpms.len() > 8 {
                    self.avoid_bpms.remove(0);
                }
            }
        } else if listen_secs >= 18.0 {
            for (idx, credit) in track.credits().into_iter().enumerate() {
                let delta = if idx == 0 { 0.85 } else { 0.45 };
                let entry = self.artist_scores.entry(identity(&credit.name)).or_default();
                *entry = (*entry + delta).clamp(-8., 12.);
            }
            for (idx, genre) in genres.into_iter().enumerate() {
                let delta = 0.55 / (1. + idx as f32 * 0.45);
                let entry = self.genre_scores.entry(genre).or_default();
                *entry = (*entry + delta).clamp(-6., 10.);
            }
            if let Some(bpm) = bpm {
                self.blend_bpm(bpm, 0.8);
            }
        }
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn record_like(&mut self, track: &Track, liked: bool, taste: &Taste) {
        if track.id == "fixture" || track.id.is_empty() {
            return;
        }
        let genres = track_genres(track, taste);
        let bpm = taste
            .tempos
            .get(&track.id)
            .copied()
            .filter(|v| (40. ..=240.).contains(v));
        let mult = if liked { 1. } else { -0.5 };
        if liked {
            self.skipped_fast.remove(&track.id);
            self.negative_seeds.remove(&track.id);
            self.completed.insert(track.id.clone());
            self.positive_seeds.insert(track.id.clone());
            if let Some(bpm) = bpm {
                self.blend_bpm(bpm, 2.5);
            }
        } else {
            self.positive_seeds.remove(&track.id);
        }
        for (idx, credit) in track.credits().into_iter().enumerate() {
            let delta = (if idx == 0 { 3.6 } else { 1.8 }) * mult;
            let entry = self.artist_scores.entry(identity(&credit.name)).or_default();
            *entry = (*entry + delta).clamp(-8., 12.);
        }
        for (idx, genre) in genres.into_iter().enumerate() {
            let delta = (2.6 / (1. + idx as f32 * 0.45)) * mult;
            let entry = self.genre_scores.entry(genre).or_default();
            *entry = (*entry + delta).clamp(-6., 10.);
        }
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn observe_tempo(&mut self, track: &Track, bpm: f32) {
        if !self.skipped_fast.contains(&track.id) {
            self.blend_bpm(bpm, 1.5);
            self.generation = self.generation.wrapping_add(1);
        }
    }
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
    stations: &[Vec<Track>; 3],
    current_id: Option<&str>,
    manual_queue: &[Track],
    limit: usize,
) -> Vec<Track> {
    profile_scope!("build_endless_queue");
    let manual_ids: HashSet<&str> = manual_queue.iter().map(|t| t.id.as_str()).collect();
    let cycle_ids: HashSet<&str> = playback_cycle.iter().map(|t| t.id.as_str()).collect();
    let liked_ids: HashSet<&str> = library.liked.iter().map(|t| t.id.as_str()).collect();
    let recent_ids: HashSet<&str> = library.recent.iter().map(|t| t.id.as_str()).collect();
    let very_recent_played: HashSet<&str> = session
        .played_recent
        .iter()
        .rev()
        .take(5)
        .map(String::as_str)
        .collect();
    let all_recent_played: HashSet<&str> =
        session.played_recent.iter().map(String::as_str).collect();

    struct PoolItem<'a> {
        track: &'a Track,
        from_positive_seed: bool,
        from_negative_seed_only: bool,
    }

    let mut pool_map: HashMap<&str, usize> = HashMap::new();
    let mut pool: Vec<PoolItem<'_>> = Vec::new();
    let mut insert_track = |track, seed: Option<&str>| {
        let track: &Track = track;
        if track.id.is_empty()
            || track.id == "fixture"
            || current_id == Some(track.id.as_str())
            || manual_ids.contains(track.id.as_str())
            || session.skipped_fast.contains(&track.id)
        {
            return;
        }
        let pos = seed.is_some_and(|s| session.positive_seeds.contains(s));
        let neg = seed.is_some_and(|s| session.negative_seeds.contains(s));
        let index = *pool_map.entry(track.id.as_str()).or_insert_with(|| {
            let index = pool.len();
            pool.push(PoolItem {
                track,
                from_positive_seed: false,
                from_negative_seed_only: true,
            });
            index
        });
        pool[index].from_positive_seed |= pos;
        pool[index].from_negative_seed_only &= neg && !pos;
    };

    for track in playback_cycle {
        insert_track(track, None);
    }
    for (seed, tracks) in discovery.radio.iter().chain(&library.taste.radio_cache) {
        for track in tracks {
            insert_track(track, Some(seed.as_str()));
        }
    }
    for track in library
        .liked
        .iter()
        .chain(&library.recent)
        .chain(mixes.iter().flat_map(|mix| &mix.tracks))
        .chain(stations.iter().flatten())
        .chain(featured)
        .chain(starters)
    {
        insert_track(track, None);
    }

    let fresh_count = pool
        .iter()
        .filter(|item| !all_recent_played.contains(item.track.id.as_str()))
        .count();
    let allow_older_played = fresh_count < limit;

    let mut artist_tempos: HashMap<String, f32> = HashMap::new();
    let mut artist_bpm_lists: HashMap<String, Vec<f32>> = HashMap::new();
    for track in library
        .recent
        .iter()
        .chain(&library.liked)
        .chain(playback_cycle)
    {
        if let Some(bpm) = library
            .taste
            .tempos
            .get(&track.id)
            .copied()
            .filter(|v| (40. ..=240.).contains(v))
        {
            artist_bpm_lists
                .entry(primary(track))
                .or_default()
                .push(bpm);
        }
    }
    for (artist, mut vals) in artist_bpm_lists {
        vals.sort_by(f32::total_cmp);
        if let Some(&med) = vals.get(vals.len() / 2) {
            artist_tempos.insert(artist, med);
        }
    }

    struct ScoredTrack<'a> {
        track: &'a Track,
        artist: String,
        score: f32,
    }
    let mut id_scratch = String::with_capacity(64);
    let mut candidates: Vec<_> = pool
        .into_iter()
        .filter(|item| {
            let id = item.track.id.as_str();
            !very_recent_played.contains(id)
                && (allow_older_played || !all_recent_played.contains(id))
        })
        .map(|item| {
            let t = item.track;
            let artist = primary(t);
            let artist_score = t
                .credit_names()
                .filter_map(|name| {
                    identity_into(name, &mut id_scratch);
                    session.artist_scores.get(id_scratch.as_str()).copied()
                })
                .sum::<f32>()
                .clamp(-6., 9.);
            let genre_score = artist_genres_for(&artist, &library.taste)
                .filter_map(|g| session.genre_scores.get(g).copied())
                .sum::<f32>()
                .clamp(-3., 6.);
            let bpm = library
                .taste
                .tempos
                .get(&t.id)
                .copied()
                .or_else(|| artist_tempos.get(&artist).copied());
            let bpm_boost = session
                .target_bpm
                .map_or(0., |target| tempo_affinity(bpm, Some(target)) * 3.2);
            let avoid_penalty = if let Some(cand_bpm) = bpm {
                session
                    .avoid_bpms
                    .iter()
                    .map(|&bad| tempo_affinity(Some(cand_bpm), Some(bad)))
                    .fold(0., f32::max)
                    * 1.4
            } else {
                0.
            };
            let seed_score = if item.from_positive_seed {
                2.3
            } else if item.from_negative_seed_only {
                -2.2
            } else {
                0.
            };
            let context_score = if cycle_ids.contains(t.id.as_str()) {
                1.1
            } else {
                0.
            };
            let lib_score = if liked_ids.contains(t.id.as_str()) {
                0.85
            } else if recent_ids.contains(t.id.as_str()) {
                0.35
            } else {
                0.
            };
            let jitter = daily_jitter(&t.id, session.generation.wrapping_add(37)) * 0.85;
            let score = artist_score + genre_score + bpm_boost - avoid_penalty
                + seed_score
                + context_score
                + lib_score
                + jitter;
            ScoredTrack {
                track: t,
                artist,
                score,
            }
        })
        .collect();

    let mut chosen: Vec<ScoredTrack<'_>> = Vec::with_capacity(limit);
    while chosen.len() < limit && !candidates.is_empty() {
        let best_idx = candidates
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let artist = &item.artist;
                let album = &item.track.album;
                let recent_artist = chosen
                    .iter()
                    .rev()
                    .take(4)
                    .filter(|c| !artist.is_empty() && c.artist == *artist)
                    .count() as f32;
                let same_last = chosen
                    .last()
                    .is_some_and(|c| !artist.is_empty() && c.artist == *artist);
                let recent_album = chosen
                    .iter()
                    .rev()
                    .take(4)
                    .filter(|c| !album.is_empty() && c.track.album.eq_ignore_ascii_case(album))
                    .count() as f32;
                let score = item.score
                    - recent_artist * 2.2
                    - recent_album * 1.4
                    - if same_last { 3.2 } else { 0. };
                (index, score)
            })
            .max_by(|(_, left), (_, right)| left.total_cmp(right))
            .map(|(i, _)| i);
        let Some(idx) = best_idx else {
            break;
        };
        chosen.push(candidates.swap_remove(idx));
    }
    chosen.into_iter().map(|item| item.track.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, artist: &str, album: &str, duration: u32) -> Track {
        Track {
            id: id.into(),
            title: id.into(),
            artist: artist.into(),
            album: album.into(),
            duration,
            ..Default::default()
        }
    }

    #[test]
    fn endless_queue_penalizes_fast_skips_and_favors_full_listens_and_bpm() {
        let mut library = Library::default();
        library.taste.genres.insert("kavinsky".into(), vec!["synthwave".into()]);
        library.taste.genres.insert("the midnight".into(), vec!["synthwave".into()]);
        library.taste.genres.insert("bladee".into(), vec!["cloud rap".into()]);
        library.taste.tempos.insert("seed_synth".into(), 120.0);
        library.taste.tempos.insert("match_bpm".into(), 121.0);
        library.taste.tempos.insert("far_bpm".into(), 172.0);
        library.taste.tempos.insert("skipped".into(), 175.0);

        let seed = track("seed_synth", "Kavinsky", "OutRun", 240);
        let skipped = track("skipped", "Bladee", "Icedancer", 180);
        let match_bpm = track("match_bpm", "The Midnight", "Days of Thunder", 220);
        let far_bpm = track("far_bpm", "Other Artist", "Other Album", 210);

        let mut session = SessionTaste::default();
        session.record_outcome(&seed, 230.0, true, &library.taste);
        session.record_outcome(&skipped, 5.0, false, &library.taste);

        let pool = vec![skipped.clone(), far_bpm.clone(), match_bpm.clone()];
        let discovery = MixDiscovery::default();
        let empty_mixes: [Mix; 3] = Default::default();
        let empty_stations: [Vec<Track>; 3] = Default::default();
        let queue = build_endless_queue(
            &session,
            &library,
            &discovery,
            &pool,
            &[],
            &[],
            &empty_mixes,
            &empty_stations,
            Some("seed_synth"),
            &[],
            10,
        );

        assert!(!queue.iter().any(|t| t.id == "skipped"));
        assert_eq!(queue.first().map(|t| t.id.as_str()), Some("match_bpm"));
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
        assert_eq!(a[0].len(), b[0].len());
        assert_eq!(
            a[1].iter().map(|t| &t.id).collect::<Vec<_>>(),
            b[1].iter().map(|t| &t.id).collect::<Vec<_>>()
        );
        assert_eq!(
            a[2].iter().map(|t| &t.id).collect::<Vec<_>>(),
            b[2].iter().map(|t| &t.id).collect::<Vec<_>>()
        );
    }
}

pub enum MixJob {
    Radio(Track),
    Genre(String),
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
            };
            if updates.send_blocking(event).is_err() {
                break;
            }
        }
    });
    tx
}

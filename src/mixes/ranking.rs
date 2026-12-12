use super::audience;
pub use crate::library::catalog::{identity, identity_into};
use crate::library::{
    Shared,
    catalog::{Track, key_hash},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    pub recent: &'a [Track],
    pub liked: &'a [Track],
    pub taste: &'a Taste,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn featured_tracks() -> serde_json::Result<Vec<Track>> {
    serde_json::from_slice(include_bytes!("../../assets/night-drive.json"))
}

pub(crate) fn starter_tracks() -> serde_json::Result<Vec<Track>> {
    serde_json::from_slice(include_bytes!("../../assets/home-tracks.json"))
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Taste {
    pub plays: Shared<HashMap<String, u32>>,
    pub tempos: Shared<HashMap<String, f32>>,
    pub genres: Shared<HashMap<String, Vec<String>>>,
    pub radio_cache: Shared<HashMap<String, Vec<Track>>>,
    pub audience: Shared<HashMap<String, audience::Matches>>,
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

pub(crate) fn transition_mix<'a>(
    library: Inputs<'a>,
    history: impl DoubleEndedIterator<Item = (&'a str, u64)>,
    track_for: impl Fn(&str) -> Option<&'a Track>,
    day: u64,
) -> Vec<Track> {
    const SIZE: usize = 24;
    const POOL_SIZE: usize = 100;
    let mut heard = HashMap::new();
    let mut pairs = HashMap::new();
    let mut history = history.rev().peekable();
    for _ in 0..4_000 {
        let Some((id, at)) = history.next() else {
            break;
        };
        *heard.entry(id).or_insert(0_u32) += 1;
        if let Some((previous, before)) = history.peek()
            && let Some(gap) = at.checked_sub(*before)
            && gap <= 30 * 60
            && id != *previous
        {
            *pairs.entry((*previous, id)).or_insert(0_u32) += 1;
        }
    }

    let mut seen = HashSet::new();
    let mut candidates: Vec<_> = library
        .liked
        .iter()
        .chain(library.recent.iter())
        .chain(heard.keys().filter_map(|&id| track_for(id)))
        .filter(|track| !track.id.is_empty() && track.id != "fixture" && seen.insert(&track.id))
        .collect();
    let liked: HashSet<_> = library
        .liked
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    candidates.sort_unstable_by_key(|track| {
        let plays = library.taste.plays.get(&track.id).copied().unwrap_or(0);
        let listens = heard.get(track.id.as_str()).copied().unwrap_or(0);
        (
            std::cmp::Reverse(
                plays
                    .max(listens)
                    .saturating_add(u32::from(liked.contains(track.id.as_str()))),
            ),
            &track.id,
        )
    });
    candidates.truncate(POOL_SIZE);
    if candidates.len() < 2 {
        return Vec::new();
    }
    let mut random = fastrand::Rng::with_seed(day);
    let first = random.usize(..candidates.len().min(10));
    let mut pool: Vec<_> = candidates
        .into_iter()
        .map(|track| (track, primary(track), random.u64(..)))
        .collect();
    let (mut current, mut artist, _) = pool.swap_remove(first);
    let mut tracks = vec![current.clone()];
    while !pool.is_empty() && tracks.len() < SIZE {
        let index = pool
            .iter()
            .enumerate()
            .min_by_key(|(_, (next, next_artist, jitter))| {
                let pair = (current.id.as_str(), next.id.as_str());
                let count = pairs.get(&pair).copied().unwrap_or(0)
                    + pairs.get(&(pair.1, pair.0)).copied().unwrap_or(0);
                (count, !artist.is_empty() && artist == *next_artist, *jitter)
            })
            .map(|(index, _)| index)
            .expect("nonempty track pool");
        (current, artist, _) = pool.swap_remove(index);
        tracks.push(current.clone());
    }
    tracks
}

#[derive(Default)]
pub struct MixDiscovery {
    pub radio: HashMap<String, Vec<Track>>,
    pub requested: HashSet<String>,
    pub genre_requests: HashSet<String>,
    pub audience_requests: HashSet<String>,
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
    genre: Vec<&'a str>,
    bpm: Option<f32>,
    tempo_weight: f32,
    taste: f32,
    radio_seed: Option<&'a str>,
}

fn primary_into<'a>(
    track: &'a Track,
    cache: &mut HashMap<&'a str, String>,
    scratch: &mut String,
) -> String {
    if !track.artist_credits.is_empty() {
        let name = track.artist_credits[0].name.as_str();
        if let Some(norm) = cache.get(name) {
            return norm.clone();
        }
        identity_into(name, scratch);
        let owned = scratch.clone();
        cache.insert(name, owned.clone());
        return owned;
    }
    let raw = track.artist.as_str();
    if let Some(norm) = cache.get(raw) {
        return norm.clone();
    }
    let Some(first) = track.credit_names().next() else {
        return String::new();
    };
    identity_into(first, scratch);
    let owned = scratch.clone();
    cache.insert(raw, owned.clone());
    owned
}

fn artist_tempos<'a>(
    tracks: impl Iterator<Item = &'a Track>,
    taste: &Taste,
) -> HashMap<String, Vec<f32>> {
    let mut artist_tempos = HashMap::<String, Vec<f32>>::new();
    let mut observed_tempos = HashSet::new();
    let mut norm_cache = HashMap::new();
    let mut scratch = String::with_capacity(64);
    for track in tracks {
        if let Some(bpm) = taste
            .tempos
            .get(&track.id)
            .copied()
            .filter(|bpm| (40. ..=240.).contains(bpm))
            && observed_tempos.insert(track.id.as_str())
        {
            let artist = primary_into(track, &mut norm_cache, &mut scratch);
            artist_tempos.entry(artist).or_default().push(bpm);
        }
    }
    for values in artist_tempos.values_mut() {
        values.sort_by(f32::total_cmp);
    }
    artist_tempos
}

impl<'a> Candidate<'a> {
    fn new_cached(
        track: &'a Track,
        taste: &'a Taste,
        artist_tempos: &HashMap<String, Vec<f32>>,
        norm_cache: &mut HashMap<&'a str, String>,
        scratch: &mut String,
    ) -> Self {
        let artist = primary_into(track, norm_cache, scratch);
        let genre = artist_genres_for(&artist, taste).collect();
        let measured_bpm = taste
            .tempos
            .get(&track.id)
            .copied()
            .filter(|value| (40. ..=240.).contains(value));
        let inferred_bpm = artist_tempos
            .get(&artist)
            .filter(|_| !artist.is_empty())
            .filter(|values| values.len() >= 2)
            .map(|values| values[values.len() / 2]);
        Self {
            track,
            artist,
            genre,
            bpm: measured_bpm.or(inferred_bpm),
            tempo_weight: if measured_bpm.is_some() { 1. } else { 0.55 },
            taste: 0.,
            radio_seed: None,
        }
    }

    fn new(track: &'a Track, taste: &'a Taste, artist_tempos: &HashMap<String, Vec<f32>>) -> Self {
        let artist = primary(track);
        let genre = artist_genres_for(&artist, taste).collect();
        let measured_bpm = taste
            .tempos
            .get(&track.id)
            .copied()
            .filter(|value| (40. ..=240.).contains(value));
        let inferred_bpm = artist_tempos
            .get(&artist)
            .filter(|_| !artist.is_empty())
            .filter(|values| values.len() >= 2)
            .map(|values| values[values.len() / 2]);
        Self {
            track,
            artist,
            genre,
            bpm: measured_bpm.or(inferred_bpm),
            tempo_weight: if measured_bpm.is_some() { 1. } else { 0.55 },
            taste: 0.,
            radio_seed: None,
        }
    }
    fn with_tags(mut self, tags: &HashMap<&str, &'a Vec<String>>) -> Self {
        if let Some(recording) = tags.get(self.track.id.as_str()) {
            let mut genre: Vec<&'a str> = recording.iter().map(String::as_str).collect();
            for tag in self.genre.drain(..) {
                if !genre.contains(&tag) {
                    genre.push(tag);
                }
            }
            self.genre = genre;
        }
        self
    }
}

fn genre_affinity(a: &[&str], b: &[&str]) -> f32 {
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
    library: Inputs<'_>,
    starters: &[Track],
    featured: &[Track],
    discovery: &MixDiscovery,
) -> [Mix; 3] {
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
    let mut artist_taste = HashMap::<u64, f32>::new();
    let mut genre_taste = HashMap::<&str, f32>::new();

    let taste = library.taste;
    let artist_tempos = artist_tempos(library.recent.iter().chain(library.liked), taste);
    let mut norm_cache = HashMap::new();
    let mut scratch = String::with_capacity(64);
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
        let mut candidate =
            Candidate::new_cached(track, taste, &artist_tempos, &mut norm_cache, &mut scratch);
        candidate.taste = user_weight(track);
        candidate.radio_seed = radio_seed;
        pool.push(candidate);
    };
    for track in library.recent.iter().chain(library.liked) {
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
        *artist_taste.entry(key_hash(&entry.artist)).or_default() += entry.taste;
        for (index, genre) in entry.genre.iter().enumerate() {
            *genre_taste.entry(*genre).or_default() += entry.taste / (1. + index as f32);
        }
    }
    for entry in &mut pool {
        let artist = artist_taste
            .get(&key_hash(&entry.artist))
            .copied()
            .unwrap_or_default()
            .ln_1p();
        let genres = entry
            .genre
            .iter()
            .filter_map(|genre| genre_taste.get(*genre).copied())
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
    let mut artist_ids_map: HashMap<&str, u32> = HashMap::with_capacity(pool.len() / 2 + 1);
    let mut next_artist_id = 1u32;
    let pool_artist_id: Vec<u32> = pool
        .iter()
        .map(|entry| {
            if entry.artist.is_empty() {
                0
            } else {
                *artist_ids_map
                    .entry(entry.artist.as_str())
                    .or_insert_with(|| {
                        let id = next_artist_id;
                        next_artist_id += 1;
                        id
                    })
            }
        })
        .collect();
    let mut artist_counts: [Vec<u16>; 3] =
        std::array::from_fn(|_| vec![0u16; next_artist_id as usize]);
    let day = current_day();
    for (slot, &anchor) in anchors.iter().enumerate() {
        assigned[anchor] = true;
        chosen[slot].push(anchor);
        let aid = pool_artist_id[anchor] as usize;
        if aid != 0 {
            artist_counts[slot][aid] = 1;
        }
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
            let random = (key_hash(&entry.track.id)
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
            let last_idx = *chosen[slot].last().unwrap();
            let last_aid = pool_artist_id[last_idx];
            let repeat_artist = last_aid != 0
                && chosen[slot]
                    .iter()
                    .rev()
                    .take_while(|index| pool_artist_id[**index] == last_aid)
                    .count()
                    >= 2;
            let alternative = repeat_artist
                && pool.iter().enumerate().any(|(index, _)| {
                    !assigned[index]
                        && pool_artist_id[index] != 0
                        && pool_artist_id[index] != last_aid
                        && affinity_by_mix[slot][index] >= 1.75
                });
            let mut recent_buf = [0usize; 5];
            let mut recent_len = 0usize;
            for &idx in chosen[slot].iter().rev().take(5) {
                recent_buf[recent_len] = idx;
                recent_len += 1;
            }
            let recent_slice = &recent_buf[..recent_len];
            let counts_for_slot = &artist_counts[slot];
            let mix_aff = &affinity_by_mix[slot];
            let mut best: Option<(usize, f32)> = None;
            for (index, entry) in pool.iter().enumerate() {
                if assigned[index] {
                    continue;
                }
                let aid = pool_artist_id[index];
                if alternative && (aid == last_aid || mix_aff[index] < 1.75) {
                    continue;
                }
                let mut artist_repeat = 0usize;
                let mut album_repeat = 0usize;
                for &r_idx in recent_slice {
                    if aid != 0 && pool_artist_id[r_idx] == aid {
                        artist_repeat += 1;
                    }
                    if same_album(entry, &pool[r_idx]) {
                        album_repeat += 1;
                    }
                }
                let total_artist_repeat = if aid == 0 {
                    0.
                } else {
                    f32::from(counts_for_slot[aid as usize])
                };
                let score = base_scores[index][slot]
                    - (artist_repeat as f32) * 0.95
                    - total_artist_repeat * 0.45
                    - (album_repeat as f32) * 1.48
                    - if aid != 0 && aid == last_aid { 2.1 } else { 0. };
                if best.is_none_or(|(best_i, best_s)| {
                    matches!(
                        score.total_cmp(&best_s),
                        std::cmp::Ordering::Greater
                            | std::cmp::Ordering::Equal if index < best_i
                    )
                }) {
                    best = Some((index, score));
                }
            }
            if let Some((index, _)) = best {
                chosen[slot].push(index);
                assigned[index] = true;
                let aid = pool_artist_id[index] as usize;
                if aid != 0 {
                    artist_counts[slot][aid] += 1;
                }
            }
        }
    }
    for (slot, indices) in chosen.into_iter().enumerate() {
        if let Some(anchor) = indices.first().map(|index| &pool[*index]) {
            mixes[slot].genre = anchor.genre.first().map(|tag| (*tag).to_owned());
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

pub(crate) fn artist_genres_for<'a>(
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

fn daily_jitter(id: &str, salt: u64) -> f32 {
    let mixed = (key_hash(id).wrapping_add(salt.wrapping_mul(0x9e3779b97f4a7c15)) >> 17) % 1000;
    mixed as f32 / 1000.
}

pub fn build_stations(
    library: Inputs<'_>,
    starters: &[Track],
    featured: &[Track],
    discovery: &MixDiscovery,
    day: u64,
) -> [Vec<Track>; 2] {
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
    let mut norm_cache = HashMap::new();
    let mut scratch = String::with_capacity(64);
    for track in library.recent.iter().chain(library.liked) {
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
            let artist = primary_into(track, &mut norm_cache, &mut scratch);
            for (idx, genre) in artist_genres_for(&artist, library.taste).enumerate() {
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
    for track in library.recent.iter().chain(library.liked) {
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
            let artist = primary_into(track, &mut norm_cache, &mut scratch);
            let art_score = artist_affinity.get(&artist).copied().unwrap_or(0.).ln_1p();
            let gen_score = artist_genres_for(&artist, library.taste)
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
    [your_radio, discovery_radio]
}

#[derive(Clone, Default)]
pub struct SessionTaste {
    // One vote per recording. The newest intent comes first, including explicit choices
    // that have no genre or tempo metadata yet.
    feedback: VecDeque<(Track, f32, Instant)>,
    played_recent: VecDeque<Track>,
    pub(super) generation: u64,
}

impl SessionTaste {
    fn signal(&mut self, track: &Track, strength: f32) {
        if track.id.is_empty() || track.id == "fixture" {
            return;
        }
        self.feedback
            .retain(|(previous, ..)| previous.id != track.id);
        self.feedback
            .push_front((track.clone(), strength, Instant::now()));
        self.feedback.truncate(8);
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn record_play(&mut self, track: &Track, selected: bool) {
        if track.id == "fixture" || track.id.is_empty() {
            return;
        }
        if self.played_recent.is_empty() {
            self.generation = fastrand::u64(..);
        }
        self.played_recent
            .retain(|previous| previous.id != track.id);
        self.played_recent.push_back(track.clone());
        while self.played_recent.len() > 45 {
            self.played_recent.pop_front();
        }
        if selected {
            self.signal(track, 1.25);
        }
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn record_outcome(&mut self, track: &Track, listen_secs: f64, ended: bool) {
        let duration = f64::from(track.duration);
        if ended || (duration > 0. && listen_secs >= duration * 0.72) || listen_secs >= 120. {
            self.signal(track, 1.);
        } else if listen_secs < 18. && (duration <= 0. || duration > 22.) {
            self.signal(track, -0.9);
        } else if listen_secs >= 18. {
            self.signal(track, 0.35);
        }
    }

    pub fn record_like(&mut self, track: &Track, liked: bool) {
        if liked {
            self.signal(track, 1.5);
        } else {
            self.feedback
                .retain(|(previous, ..)| previous.id != track.id);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_endless_queue(
    session: &SessionTaste,
    library: Inputs<'_>,
    discovery: &MixDiscovery,
    playback_cycle: &[Track],
    starters: &[Track],
    featured: &[Track],
    mixes: &[Mix; 3],
    stations: &[Vec<Track>],
    current: Option<&Track>,
    manual_queue: &[Track],
    limit: usize,
) -> Vec<Track> {
    let manual_ids: HashSet<&str> = manual_queue.iter().map(|t| t.id.as_str()).collect();
    let cycle_ids: HashSet<&str> = playback_cycle.iter().map(|t| t.id.as_str()).collect();
    let liked_ids: HashSet<&str> = library.liked.iter().map(|t| t.id.as_str()).collect();
    let recent_ids: HashSet<&str> = library.recent.iter().map(|t| t.id.as_str()).collect();
    let play_age: HashMap<_, _> = session
        .played_recent
        .iter()
        .rev()
        .enumerate()
        .map(|(age, track)| (track.id.as_str(), age))
        .collect();
    let current_id = current.map(|track| track.id.as_str());

    let taste = library.taste;
    let tempos = artist_tempos(
        library
            .recent
            .iter()
            .chain(library.liked)
            .chain(playback_cycle),
        taste,
    );
    let mut recording_tags = HashMap::new();
    for data in taste.audience.values() {
        for (id, tags) in &data.tags {
            // A recording can be discovered through several seeds.
            recording_tags.entry(id.as_str()).or_insert(tags);
        }
    }
    let mut seeds = HashMap::new();
    let mut anchors = Vec::new();
    let mut recency = 1.;
    let now = Instant::now();
    for (track, strength, when) in &session.feedback {
        // After a break, yesterday's skips and discoveries should carry little influence.
        let half_hours = now.duration_since(*when).as_secs_f32() / 1800.;
        let weight = strength * recency * (-half_hours).exp2();
        if weight.abs() < 0.02 {
            continue;
        }
        seeds.insert(track.id.as_str(), weight);
        anchors.push((
            Candidate::new(track, taste, &tempos).with_tags(&recording_tags),
            weight,
        ));
        recency *= 0.45;
    }

    let mut pool: HashMap<&str, (&Track, f32)> = HashMap::new();
    let mut insert_track = |track, radio_weight: f32| {
        let track: &Track = track;
        if track.id.is_empty()
            || track.id == "fixture"
            || current_id == Some(track.id.as_str())
            || manual_ids.contains(track.id.as_str())
            || seeds
                .get(track.id.as_str())
                .is_some_and(|weight| *weight < 0.)
        {
            return;
        }
        let entry = pool.entry(track.id.as_str()).or_insert((track, 0.));
        entry.1 += radio_weight;
    };

    for track in playback_cycle {
        insert_track(track, 0.);
    }
    // Live radio supersedes its cached copy. Agreement across distinct recent
    // seeds is evidence even for a new artist with no known tags or measured BPM.
    for (seed, tracks) in discovery.radio.iter().chain(
        taste
            .radio_cache
            .iter()
            .filter(|(id, _)| !discovery.radio.contains_key(*id)),
    ) {
        // Skipping several songs from the same radio should cool that whole
        // direction, even when those artists have no tags or tempo data.
        let related_feedback: f32 = tracks
            .iter()
            .enumerate()
            .filter_map(|(rank, t)| {
                seeds
                    .get(t.id.as_str())
                    .map(|weight| weight / (1. + rank as f32 * 0.08))
            })
            .sum();
        let weight = seeds.get(seed.as_str()).copied().unwrap_or_default()
            + 0.5 * related_feedback.clamp(-2., 2.);
        for (rank, track) in tracks.iter().enumerate() {
            insert_track(track, weight / (1. + rank as f32 * 0.08));
        }
    }
    let mut fan_artists = HashMap::<&str, f32>::new();
    for (seed, weight) in &seeds {
        if let Some(data) = taste.audience.get(*seed) {
            for (rank, artist) in data.artists.iter().enumerate() {
                *fan_artists.entry(artist).or_default() += weight / (1. + rank as f32 * 0.18);
            }
            for (rank, track) in data.recordings.iter().enumerate() {
                insert_track(track, 1.45 * weight / (1. + rank as f32 * 0.18));
            }
            for track in &data.artist_tracks {
                insert_track(track, 0.);
            }
        }
    }
    for track in library
        .liked
        .iter()
        .chain(library.recent)
        .chain(mixes.iter().flat_map(|mix| &mix.tracks))
        .chain(stations.iter().flatten())
        .chain(featured)
        .chain(starters)
    {
        insert_track(track, 0.);
    }

    let mut tag_counts = HashMap::<&str, usize>::new();
    let mut tagged = 0;
    let mut norm_cache = HashMap::new();
    let mut scratch = String::with_capacity(64);
    let pool: Vec<_> = pool
        .into_values()
        .map(|(track, weight)| {
            let item = Candidate::new_cached(track, taste, &tempos, &mut norm_cache, &mut scratch)
                .with_tags(&recording_tags);
            if !item.genre.is_empty() {
                tagged += 1;
                for &tag in &item.genre {
                    *tag_counts.entry(tag).or_default() += 1;
                }
            }
            (item, weight)
        })
        .collect();
    let mut candidates: Vec<_> = pool
        .into_iter()
        .map(|(mut candidate, radio_weight)| {
            let t = candidate.track;
            let mut mood_score = 0.;
            for (anchor, weight) in &anchors {
                let artist_match =
                    !candidate.artist.is_empty() && candidate.artist == anchor.artist;
                // A shared niche tag distinguishes two songs more than a tag
                // carried by almost everything in this particular pool.
                let genres = anchor
                    .genre
                    .iter()
                    .enumerate()
                    .filter(|(_, tag)| candidate.genre.contains(tag))
                    .map(|(rank, tag)| {
                        let count = tag_counts.get(*tag).copied().unwrap_or(0);
                        let rarity = ((tagged + 1) as f32 / (count + 1) as f32).log2().min(3.);
                        (0.55 + 0.5 * rarity) / (1. + rank as f32 * 0.25)
                    })
                    .sum::<f32>()
                    .min(2.5);
                let tempo = candidate.tempo_weight.min(anchor.tempo_weight)
                    * tempo_affinity(candidate.bpm, anchor.bpm);
                mood_score +=
                    weight * (3. * genres + 1.2 * tempo + if artist_match { 2. } else { 0. });
            }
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
            let jitter = fastrand::Rng::with_seed(key_hash(&t.id) ^ session.generation).f32();
            let age = play_age.get(t.id.as_str()).copied();
            let repeat_cost = age.map_or(0., |age| 4. / (1. + age as f32 * 0.12));
            candidate.taste = mood_score
                + 5. * t
                    .credit_names()
                    .filter_map(|name| fan_artists.get(identity(name).as_str()).copied())
                    .fold(0., |score: f32, weight| {
                        if weight.abs() > score.abs() {
                            weight
                        } else {
                            score
                        }
                    })
                    .clamp(-2., 2.)
                + 5. * radio_weight.clamp(-2., 2.)
                + context_score
                + lib_score
                + jitter
                - repeat_cost;
            // Reuse the oldest of the last five only when the pool is exhausted.
            let freshness = age.unwrap_or(5).min(5);
            (freshness, candidate)
        })
        .collect();

    // Seed the transition window with the tracks that actually precede autoplay.
    let mut window: VecDeque<_> = manual_queue
        .iter()
        .rev()
        .chain(current)
        .chain(
            session
                .played_recent
                .iter()
                .rev()
                .filter(|t| Some(t.id.as_str()) != current_id),
        )
        .take(4)
        .map(|t| Candidate::new(t, taste, &tempos))
        .collect();
    let mut queue = Vec::with_capacity(limit.min(candidates.len()));
    while queue.len() < limit && !candidates.is_empty() {
        let best = candidates
            .iter()
            .enumerate()
            .map(|(index, (age, item))| {
                let mut score = item.taste;
                if let Some(last) = window.front().filter(|last| {
                    seeds
                        .get(last.track.id.as_str())
                        .is_none_or(|weight| *weight >= 0.)
                }) {
                    score += genre_affinity(&last.genre, &item.genre)
                        + 1.5
                            * last.tempo_weight.min(item.tempo_weight)
                            * tempo_affinity(last.bpm, item.bpm);
                }
                for (prior, weight) in window.iter().zip([1., 0.55, 0.3, 0.15]) {
                    if !item.artist.is_empty() && prior.artist == item.artist {
                        score -= 6. * weight;
                    }
                    if same_album(prior, item) {
                        score -= 2. * weight;
                    }
                }
                (index, *age, score, item.track.id.as_str())
            })
            .max_by(|a, b| {
                a.1.cmp(&b.1)
                    .then_with(|| a.2.total_cmp(&b.2))
                    .then_with(|| a.3.cmp(b.3))
            });
        let Some((index, ..)) = best else { break };
        let (_, next) = candidates.swap_remove(index);
        queue.push(next.track.clone());
        window.push_front(next);
        window.truncate(4);
    }
    queue
}

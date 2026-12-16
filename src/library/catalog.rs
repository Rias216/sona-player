use crate::core::network::NetClient;
use crate::library::index::FollowedArtist;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ops::{Deref, DerefMut},
    sync::{Arc, Mutex},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use url::Url;

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Track(Arc<TrackData>);

#[derive(Default)]
struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0 ^ 0xcbf29ce484222325;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
        self.0 = h;
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517cc1b727220a95);
    }
}

type FastHashSet<T> = HashSet<T, std::hash::BuildHasherDefault<FastHasher>>;

thread_local! {
    static LIBRARY_TRACKS: RefCell<Option<FastHashSet<Arc<TrackData>>>> = const { RefCell::new(None) };
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub struct TrackData {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub artist_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artist_credits: Vec<ArtistCredit>,
    #[serde(default)]
    pub album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album_id: String,
    #[serde(default)]
    pub duration: u32,
    #[serde(default)]
    pub thumbnail: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub struct ArtistCredit {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub browse_id: String,
}

#[derive(Default)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub artists: Vec<RelatedArtist>,
    pub albums: Vec<AlbumHit>,
    rankable: bool,
    order: Option<[SearchSection; 3]>,
}

pub(crate) struct SearchPreferences<'a> {
    pub liked: &'a [Track],
    pub recent: &'a [Track],
    pub followed: &'a [FollowedArtist],
    pub plays: &'a HashMap<String, u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchSection {
    Songs,
    Artists,
    Albums,
}

impl SearchSection {
    pub const ALL: [Self; 3] = [Self::Songs, Self::Artists, Self::Albums];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Songs => "Songs",
            Self::Artists => "Artists",
            Self::Albums => "Albums",
        }
    }
}

impl SearchResults {
    pub fn sections(&self) -> [SearchSection; 3] {
        self.order.unwrap_or(SearchSection::ALL)
    }

    pub fn count(&self, section: SearchSection) -> usize {
        match section {
            SearchSection::Songs => self.tracks.len(),
            SearchSection::Artists => self.artists.len(),
            SearchSection::Albums => self.albums.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.artists.is_empty() && self.albums.is_empty()
    }

    pub(crate) fn rank(&mut self, query: &str, preferences: SearchPreferences<'_>) {
        let query = search_text(query);
        if !self.rankable || query.is_empty() {
            return;
        }
        let liked_ids: HashSet<_> = preferences
            .liked
            .iter()
            .map(|track| track.id.as_str())
            .collect();
        let liked_albums: HashSet<_> = preferences
            .liked
            .iter()
            .map(|track| track.album_id.as_str())
            .collect();
        let recent_ids: HashSet<_> = preferences
            .recent
            .iter()
            .map(|track| track.id.as_str())
            .collect();
        let mut artist_affinity = HashMap::<String, u32>::new();
        for (tracks, weight) in [(preferences.liked, 2), (preferences.recent, 1)] {
            for track in tracks {
                for credit in track.credits_cow().iter() {
                    let affinity = artist_affinity.entry(identity(&credit.name)).or_default();
                    *affinity = (*affinity + weight).min(8);
                }
            }
        }
        for artist in preferences.followed {
            *artist_affinity.entry(identity(&artist.name)).or_default() += 8;
        }
        let artist_score = |name: &str| {
            artist_affinity
                .get(&identity(name))
                .copied()
                .unwrap_or_default()
        };
        let songs = rank_search_matches(&mut self.tracks, |track| {
            let mut relevance = search_relevance(&query, &track.title, &track.artist);
            let mut affinity = artist_score(&track.artist);
            for credit in track.credits_cow().iter() {
                relevance = relevance.max(search_relevance(&query, &track.title, &credit.name));
                affinity = affinity.max(artist_score(&credit.name));
            }
            affinity += u32::from(liked_ids.contains(track.id.as_str())) * 24;
            affinity += u32::from(recent_ids.contains(track.id.as_str())) * 2;
            affinity += preferences
                .plays
                .get(&track.id)
                .copied()
                .unwrap_or_default()
                .min(8);
            (relevance, affinity)
        });
        let artists = rank_search_matches(&mut self.artists, |artist| {
            (
                search_relevance(&query, &artist.name, ""),
                artist_score(&artist.name),
            )
        });
        let albums = rank_search_matches(&mut self.albums, |album| {
            let affinity = artist_score(&album.artist)
                + u32::from(liked_albums.contains(album.release.browse_id.as_str())) * 16;
            (
                search_relevance(&query, &album.release.title, &album.artist),
                affinity,
            )
        });
        let mut order = SearchSection::ALL;
        order.sort_by_key(|section| {
            let relevance = match section {
                SearchSection::Songs => songs,
                SearchSection::Artists => artists,
                SearchSection::Albums => albums,
            };
            Reverse((self.count(*section) > 0, relevance))
        });
        self.order = Some(order);
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum SearchRelevance {
    #[default]
    Related,
    Words,
    Phrase,
    Prefix,
    WithArtistPrefix,
    WithArtist,
    Exact,
}

fn rank_search_matches<T>(
    items: &mut [T],
    score: impl Fn(&T) -> (SearchRelevance, u32),
) -> (SearchRelevance, bool, u32) {
    let score = |item: &T| {
        let (relevance, affinity) = score(item);
        (
            relevance,
            if relevance == SearchRelevance::Related {
                0
            } else {
                affinity
            },
        )
    };
    let first = items.first().map(|item| score(item).0);
    items.sort_by_cached_key(|item| Reverse(score(item)));
    let (best, affinity) = items.first().map_or_else(Default::default, score);
    (best, first == Some(best), affinity)
}

fn search_text(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut space = false;
    for ch in text.nfkd().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            if space && !result.is_empty() {
                result.push(' ');
            }
            result.push(ch);
            space = false;
        } else if !is_combining_mark(ch) && !matches!(ch, '\'' | '’') {
            space = true;
        }
    }
    result
}

fn search_relevance(query: &str, name: &str, artist: &str) -> SearchRelevance {
    use SearchRelevance::*;

    let name = search_text(name);
    if name.is_empty() {
        return Related;
    }
    if name == query {
        return Exact;
    }
    let artist = search_text(artist);
    if !artist.is_empty() {
        let trailing_artist = query
            .strip_prefix(name.as_str())
            .and_then(|rest| rest.strip_prefix(" by ").or_else(|| rest.strip_prefix(' ')));
        let trailing_title = query
            .strip_prefix(artist.as_str())
            .and_then(|rest| rest.strip_prefix(' '));
        if trailing_artist == Some(artist.as_str()) || trailing_title == Some(name.as_str()) {
            return WithArtist;
        }
        if trailing_artist.is_some_and(|rest| artist.starts_with(rest))
            || trailing_title.is_some_and(|rest| name.starts_with(rest))
        {
            return WithArtistPrefix;
        }
    }
    if name.starts_with(query) {
        return Prefix;
    }
    if name
        .match_indices(query)
        .any(|(i, _)| name[..i].ends_with(' '))
    {
        return Phrase;
    }
    let title_has = |word| name.split_whitespace().any(|part| part == word);
    if query.split_whitespace().any(title_has)
        && query
            .split_whitespace()
            .all(|word| title_has(word) || artist.split_whitespace().any(|part| part == word))
    {
        return Words;
    }
    Related
}

#[derive(Clone, Debug, Default)]
pub struct ArtistTrack {
    pub track: Track,
    pub plays: String,
}

#[derive(Clone, Debug, Default)]
pub struct ArtistRelease {
    pub browse_id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: String,
}

#[derive(Clone, Debug)]
pub struct AlbumHit {
    pub release: ArtistRelease,
    pub artist: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct RelatedArtist {
    pub browse_id: String,
    pub name: String,
    pub subtitle: String,
    pub thumbnail: String,
}

#[derive(Clone, Debug, Default)]
pub struct ArtistProfile {
    pub browse_id: String,
    pub name: String,
    pub listeners: String,
    pub banner: String,
    pub avatar: String,
    pub bio: String,
    pub bio_stats: String,
    pub top_tracks: Vec<ArtistTrack>,
    pub albums: Vec<ArtistRelease>,
    pub singles: Vec<ArtistRelease>,
    pub related: Vec<RelatedArtist>,
}

#[derive(Clone, Debug, Default)]
pub struct AlbumDetails {
    pub title: String,
    pub artist: String,
    pub artist_credits: Vec<ArtistCredit>,
    pub subtitle: String,
    pub cover: String,
    pub tracks: Vec<Track>,
}

impl From<TrackData> for Track {
    fn from(data: TrackData) -> Self {
        Self(Arc::new(data))
    }
}

impl<'de> Deserialize<'de> for Track {
    fn deserialize<D: serde::Deserializer<'de>>(data: D) -> Result<Self, D::Error> {
        let data = TrackData::deserialize(data)?;
        Ok(Self(LIBRARY_TRACKS.with_borrow_mut(|tracks| {
            let Some(tracks) = tracks else {
                return Arc::new(data);
            };
            if let Some(track) = tracks.get(&data) {
                return track.clone();
            }
            let track = Arc::new(data);
            tracks.insert(track.clone());
            track
        })))
    }
}

impl Deref for Track {
    type Target = TrackData;

    fn deref(&self) -> &TrackData {
        &self.0
    }
}

impl DerefMut for Track {
    fn deref_mut(&mut self) -> &mut TrackData {
        Arc::make_mut(&mut self.0)
    }
}

impl TrackData {
    pub fn album_release(&self) -> Option<ArtistRelease> {
        (!self.album_id.is_empty() && !self.album.is_empty()).then(|| ArtistRelease {
            browse_id: self.album_id.clone(),
            title: self.album.clone(),
            thumbnail: self.thumbnail.clone(),
            ..Default::default()
        })
    }

    pub fn credits_cow(&self) -> std::borrow::Cow<'_, [ArtistCredit]> {
        if !self.artist_credits.is_empty() {
            return std::borrow::Cow::Borrowed(&self.artist_credits);
        }
        std::borrow::Cow::Owned(self.credits())
    }

    pub fn credits(&self) -> Vec<ArtistCredit> {
        if !self.artist_credits.is_empty() {
            return self.artist_credits.clone();
        }
        self.credit_names()
            .enumerate()
            .map(|(index, name)| ArtistCredit {
                name: name.into(),
                browse_id: if index == 0 {
                    self.artist_id.clone()
                } else {
                    String::new()
                },
            })
            .collect()
    }

    pub fn credit_names(&self) -> impl Iterator<Item = &str> {
        let mut names = self
            .artist
            .split(", ")
            .flat_map(|part| part.split(" feat. "))
            .flat_map(|part| part.split(" ft. "))
            .flat_map(|part| part.split(" featuring "))
            .map(str::trim);
        let first = names.next().filter(|name| !name.is_empty());
        let inferred = self.artist_credits.is_empty() && first.is_some();
        self.artist_credits
            .iter()
            .map(|credit| credit.name.as_str())
            .chain(
                first
                    .into_iter()
                    .chain(names.filter(|name| !name.is_empty()))
                    .take(if inferred { usize::MAX } else { 0 }),
            )
    }
}

impl Track {
    pub(crate) fn with_known_metadata(mut self, previous: &Self) -> Self {
        if self.id != previous.id || &self == previous {
            return self;
        }
        let track = &mut *self;
        let fill = |current: &mut String, known: &String| {
            if current.is_empty() {
                current.clone_from(known);
            }
        };
        if track.title == track.id && !previous.title.is_empty() {
            track.title.clone_from(&previous.title);
        }
        fill(&mut track.title, &previous.title);
        fill(&mut track.artist, &previous.artist);
        if track.artist == previous.artist {
            fill(&mut track.artist_id, &previous.artist_id);
            if track.artist_credits.is_empty() {
                track.artist_credits.clone_from(&previous.artist_credits);
            }
        }
        fill(&mut track.album, &previous.album);
        if track.album == previous.album {
            fill(&mut track.album_id, &previous.album_id);
        }
        fill(&mut track.thumbnail, &previous.thumbnail);
        if track.duration == 0 {
            track.duration = previous.duration;
        }
        self
    }

    /// Shares identical track records for this load and releases the temporary index afterward.
    pub(crate) fn with_shared_metadata<T>(load: impl FnOnce() -> T) -> T {
        struct Restore(Option<FastHashSet<Arc<TrackData>>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                LIBRARY_TRACKS.with_borrow_mut(|tracks| *tracks = self.0.take());
            }
        }
        let _restore = Restore(LIBRARY_TRACKS.replace(Some(FastHashSet::with_capacity_and_hasher(
            512,
            Default::default(),
        ))));
        load()
    }

    pub fn from_link(input: &str) -> Option<Self> {
        let url = Url::parse(input).ok()?;
        let id = match url.host_str()? {
            "music.youtube.com" | "www.youtube.com" | "youtube.com" if url.path() == "/watch" => {
                url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned()
            }
            "youtu.be" => url.path().trim_start_matches('/').to_string(),
            _ => return None,
        };
        if id.len() != 11
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return None;
        }
        Some(
            TrackData {
                title: id.clone(),
                id,
                ..Default::default()
            }
            .into(),
        )
    }
}

fn runs(node: &Value) -> String {
    node["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["text"].as_str())
        .collect()
}

fn pick_thumb(thumbs: Option<&Vec<Value>>, min_width: u64, max_width: Option<u64>) -> String {
    let Some(list) = thumbs else {
        return String::new();
    };
    list.iter()
        .find(|v| {
            let w = v["width"].as_u64().unwrap_or(0);
            w >= min_width && max_width.is_none_or(|max| w <= max)
        })
        .or_else(|| list.last())
        .and_then(|v| v["url"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn browse_id(node: &Value) -> Option<&str> {
    node.pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)
}

fn credit_from_run(run: &Value) -> Option<ArtistCredit> {
    let id = browse_id(run).filter(|id| id.starts_with("UC"))?;
    let name = run["text"].as_str()?.trim();
    (!name.is_empty()).then(|| ArtistCredit {
        name: name.to_owned(),
        browse_id: id.to_owned(),
    })
}

fn parse_track_row(row: &Value) -> Option<(Track, String)> {
    let cols = row["flexColumns"].as_array()?;
    let col_text = |i: usize| {
        cols.get(i)
            .map(|c| &c["musicResponsiveListItemFlexColumnRenderer"]["text"])
            .unwrap_or(&Value::Null)
    };
    let text = |i: usize| runs(col_text(i));
    let id = row
        .pointer("/playlistItemData/videoId")
        .or_else(|| {
            row.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId")
        })
        .and_then(Value::as_str)?;
    let title = text(0);
    if title.is_empty() {
        return None;
    }

    let description = text(1);
    let mut parts = description.split(" • ");
    let first_label = parts.next().unwrap_or_default();
    let artist = if matches!(first_label, "Song" | "Video" | "Single" | "Episode") {
        parts.next().unwrap_or_default()
    } else {
        first_label
    }
    .to_owned();
    let metadata =
        (1..cols.len()).flat_map(|i| col_text(i)["runs"].as_array().into_iter().flatten());
    let mut artists_seen = HashSet::new();
    let artist_credits: Vec<_> = metadata
        .clone()
        .filter_map(credit_from_run)
        .filter(|credit| artists_seen.insert(credit.browse_id.clone()))
        .collect();
    let artist_id = artist_credits
        .first()
        .map(|artist| artist.browse_id.clone())
        .unwrap_or_default();
    let album_run = metadata
        .filter_map(|run| {
            let id = browse_id(run)?;
            id.starts_with("MPRE")
                .then_some((id, run["text"].as_str()?))
        })
        .next();
    let album_id = album_run.map(|(id, _)| id.to_owned()).unwrap_or_default();

    let mut plays = String::new();
    let mut album = parts
        .next()
        .filter(|s| !s.contains(':') && !s.contains("play"))
        .map(str::to_owned)
        .unwrap_or_default();
    for idx in [2usize, 3usize] {
        let col = col_text(idx);
        let value = runs(col);
        if value.is_empty() {
            continue;
        }
        if plays.is_empty() && value.to_ascii_lowercase().contains("play") {
            plays = value;
        } else if album.is_empty()
            && col
                .pointer("/runs/0/navigationEndpoint/browseEndpoint")
                .is_some()
        {
            album = value;
        }
    }
    if let Some((_, name)) = album_run {
        album = name.to_owned();
    }

    let time = row
        .pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text")
        .map(runs)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| description.rsplit(" • ").next().unwrap_or_default().into());
    let duration = time
        .split(':')
        .try_fold(0u32, |n, part| {
            n.checked_mul(60)?.checked_add(part.parse().ok()?)
        })
        .unwrap_or(0);
    let thumbnail = pick_thumb(
        row.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
            .and_then(Value::as_array),
        96,
        None,
    );
    Some((
        TrackData {
            id: id.into(),
            title,
            artist,
            artist_id,
            artist_credits,
            album,
            album_id,
            duration,
            thumbnail,
        }
        .into(),
        plays,
    ))
}

fn find_renderer<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    match value {
        Value::Object(fields) => fields
            .get(name)
            .or_else(|| fields.values().find_map(|child| find_renderer(child, name))),
        Value::Array(items) => items.iter().find_map(|item| find_renderer(item, name)),
        _ => None,
    }
}

fn continuation_token<'a>(page: &'a Value, items: &'a [Value]) -> Option<&'a str> {
    items
        .iter()
        .find_map(|item| {
            item.pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                .and_then(Value::as_str)
        })
        .or_else(|| {
            page.pointer("/continuations/0/nextContinuationData/continuation")
                .and_then(Value::as_str)
        })
}

fn walk(v: &Value, seen: &mut HashSet<String>, out: &mut Vec<Track>) {
    match v {
        Value::Object(obj) => {
            if let Some(row) = obj.get("musicResponsiveListItemRenderer") {
                if let Some((track, _)) = parse_track_row(row)
                    && seen.insert(track.id.clone())
                {
                    out.push(track);
                }
            } else {
                for child in obj.values() {
                    walk(child, seen, out);
                }
            }
        }
        Value::Array(list) => {
            for child in list {
                walk(child, seen, out);
            }
        }
        _ => {}
    }
}

fn walk_radio(value: &Value, seen: &mut HashSet<String>, tracks: &mut Vec<Track>) {
    if tracks.len() >= 32 {
        return;
    }
    if let Some(row) = value.get("playlistPanelVideoRenderer") {
        let id = row["videoId"].as_str().or_else(|| {
            row.pointer("/navigationEndpoint/watchEndpoint/videoId")
                .and_then(Value::as_str)
        });
        let (Some(id), title) = (id, runs(&row["title"])) else {
            return;
        };
        if title.is_empty() || !seen.insert(id.to_owned()) {
            return;
        }
        let byline = &row["longBylineText"];
        let artist_credits: Vec<_> = byline["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|run| {
                Some(ArtistCredit {
                    name: run["text"].as_str()?.trim().into(),
                    browse_id: browse_id(run).filter(|id| id.starts_with("UC"))?.into(),
                })
            })
            .collect();
        let artist = if artist_credits.is_empty() {
            runs(&row["shortBylineText"])
        } else {
            artist_credits
                .iter()
                .map(|artist| artist.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let artist_id = artist_credits
            .first()
            .map_or_else(String::new, |credit| credit.browse_id.clone());
        let album_run = byline["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|run| {
                Some((
                    browse_id(run).filter(|id| id.starts_with("MPRE"))?,
                    run["text"].as_str()?,
                ))
            });
        let (album_id, album) = album_run.unwrap_or_default();
        let duration = runs(&row["lengthText"])
            .split(':')
            .try_fold(0u32, |seconds, part| {
                seconds.checked_mul(60)?.checked_add(part.parse().ok()?)
            })
            .unwrap_or(0);
        tracks.push(
            TrackData {
                id: id.into(),
                title,
                artist,
                artist_id,
                artist_credits,
                album: album.into(),
                album_id: album_id.into(),
                duration,
                thumbnail: pick_thumb(
                    row.pointer("/thumbnail/thumbnails")
                        .and_then(Value::as_array),
                    96,
                    None,
                ),
            }
            .into(),
        );
    } else if let Some(object) = value.as_object() {
        for child in object.values() {
            walk_radio(child, seen, tracks);
        }
    } else if let Some(array) = value.as_array() {
        for child in array {
            walk_radio(child, seen, tracks);
        }
    }
}

fn walk_artist_tracks(v: &Value, seen: &mut HashSet<String>, out: &mut Vec<ArtistTrack>) {
    match v {
        Value::Object(obj) => {
            if let Some(row) = obj.get("musicResponsiveListItemRenderer") {
                if let Some((track, plays)) = parse_track_row(row)
                    && seen.insert(track.id.clone())
                {
                    out.push(ArtistTrack { track, plays });
                }
            } else {
                for child in obj.values() {
                    walk_artist_tracks(child, seen, out);
                }
            }
        }
        Value::Array(list) => {
            for child in list {
                walk_artist_tracks(child, seen, out);
            }
        }
        _ => {}
    }
}

fn walk_artist_hits(v: &Value, out: &mut Vec<RelatedArtist>) {
    match v {
        Value::Object(obj) => {
            for (renderer, title_path) in [
                (
                    "musicResponsiveListItemRenderer",
                    "/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text",
                ),
                ("musicCardShelfRenderer", "/title"),
                ("musicTwoRowItemRenderer", "/title"),
            ] {
                let Some(row) = obj.get(renderer) else {
                    continue;
                };
                let title = row.pointer(title_path).unwrap_or(&Value::Null);
                let Some(id) = browse_id(row)
                    .or_else(|| browse_id(&title["runs"][0]))
                    .filter(|id| id.starts_with("UC"))
                else {
                    continue;
                };
                let name = runs(title);
                if name.is_empty() {
                    continue;
                }
                let thumbnail = pick_thumb(
                    row.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
                        .or_else(|| {
                            row.pointer(
                                "/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails",
                            )
                        })
                        .and_then(Value::as_array),
                    120,
                    None,
                );
                out.push(RelatedArtist {
                    browse_id: id.to_owned(),
                    name,
                    subtitle: "Artist".into(),
                    thumbnail,
                });
            }
            for child in obj.values() {
                walk_artist_hits(child, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                walk_artist_hits(child, out);
            }
        }
        _ => {}
    }
}

fn parse_release(row: &Value, title: &Value, subtitle: &Value) -> Option<ArtistRelease> {
    let id = browse_id(row).or_else(|| browse_id(&title["runs"][0]))?;
    let title = runs(title);
    if title.is_empty() || id.is_empty() {
        return None;
    }
    let thumbnail = pick_thumb(
        row.pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails")
            .or_else(|| row.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails"))
            .and_then(Value::as_array),
        226,
        Some(600),
    );
    Some(ArtistRelease {
        browse_id: id.to_owned(),
        title,
        subtitle: runs(subtitle),
        thumbnail,
    })
}

fn parse_two_row_release(item: &Value) -> Option<ArtistRelease> {
    let row = item.get("musicTwoRowItemRenderer")?;
    parse_release(row, &row["title"], &row["subtitle"])
}

fn walk_album_hits(node: &Value, seen: &mut HashSet<String>, albums: &mut Vec<AlbumHit>) {
    match node {
        Value::Object(fields) => {
            let row = fields
                .get("musicResponsiveListItemRenderer")
                .map(|row| {
                    let columns = &row["flexColumns"];
                    let text =
                        |i: usize| &columns[i]["musicResponsiveListItemFlexColumnRenderer"]["text"];
                    (row, text(0), text(1))
                })
                .or_else(|| {
                    let row = fields
                        .get("musicCardShelfRenderer")
                        .or_else(|| fields.get("musicTwoRowItemRenderer"))?;
                    Some((row, &row["title"], &row["subtitle"]))
                });
            if let Some((row, title, subtitle)) = row
                && let Some(release) = parse_release(row, title, subtitle)
                && release.browse_id.starts_with("MPRE")
                && seen.insert(release.browse_id.clone())
            {
                let mut artist = subtitle["runs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(credit_from_run)
                    .map(|credit| credit.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                if artist.is_empty() {
                    artist = release
                        .subtitle
                        .split(" • ")
                        .find(|part| {
                            !part.is_empty()
                                && !matches!(*part, "Album" | "Single" | "EP")
                                && part.parse::<u16>().is_err()
                        })
                        .unwrap_or_default()
                        .to_owned();
                }
                albums.push(AlbumHit { release, artist });
            }
            for child in fields.values() {
                walk_album_hits(child, seen, albums);
            }
        }
        Value::Array(items) => {
            for item in items {
                walk_album_hits(item, seen, albums);
            }
        }
        _ => {}
    }
}

fn artist_sections(response: &Value) -> &[Value] {
    response
        .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn carousel_header(carousel: &Value) -> &Value {
    &carousel["header"]["musicCarouselShelfBasicHeaderRenderer"]
}

fn artist_release_endpoint<'a>(response: &'a Value, shelf: &str) -> Option<&'a Value> {
    artist_sections(response)
        .iter()
        .filter_map(|section| section.get("musicCarouselShelfRenderer"))
        .map(carousel_header)
        .filter(|header| runs(&header["title"]).eq_ignore_ascii_case(shelf))
        .find_map(|header| {
            header
                .pointer("/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint")
                .or_else(|| header.pointer("/title/runs/0/navigationEndpoint/browseEndpoint"))
                .filter(|endpoint| endpoint["browseId"].as_str().is_some())
        })
}

fn strip_wiki_license(text: &str) -> String {
    text.split("\n\nFrom Wikipedia")
        .next()
        .unwrap_or(text)
        .trim()
        .to_owned()
}

pub fn parse_artist_response(
    res: &Value,
    browse_id: &str,
    fallback_name: &str,
    fallback_avatar: &str,
) -> ArtistProfile {
    let hdr = res["header"]
        .as_object()
        .and_then(|m| m.values().next())
        .unwrap_or(&Value::Null);
    let name = {
        let parsed = runs(&hdr["title"]);
        if parsed.is_empty() {
            fallback_name.to_owned()
        } else {
            parsed
        }
    };
    let monthly = runs(&hdr["monthlyListenerCount"]);
    let subscribers = runs(
        hdr.pointer("/subscriptionButton/subscribeButtonRenderer/subscriberCountText")
            .unwrap_or(&Value::Null),
    );
    let listeners = if !monthly.is_empty() {
        monthly
    } else if !subscribers.is_empty() {
        if subscribers.to_ascii_lowercase().contains("sub") {
            subscribers
        } else {
            format!("{subscribers} subscribers")
        }
    } else {
        String::new()
    };
    let banner = pick_thumb(
        hdr.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
            .and_then(Value::as_array),
        800,
        Some(1500),
    );
    let mut bio = strip_wiki_license(&runs(&hdr["description"]));
    let mut bio_stats = String::new();

    let mut top_tracks = Vec::new();
    let mut albums = Vec::new();
    let mut singles = Vec::new();
    let mut related = Vec::new();

    for sec in artist_sections(res) {
        if let Some(shelf) = sec.get("musicShelfRenderer") {
            let title = runs(&shelf["title"]);
            if title.eq_ignore_ascii_case("Top songs") || top_tracks.is_empty() {
                let mut seen = HashSet::new();
                walk_artist_tracks(&shelf["contents"], &mut seen, &mut top_tracks);
            }
        } else if let Some(carousel) = sec.get("musicCarouselShelfRenderer") {
            let title = runs(&carousel_header(carousel)["title"]);
            let items = carousel["contents"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            match title.as_str() {
                "Albums" => {
                    albums.extend(items.iter().filter_map(parse_two_row_release));
                }
                "Singles & EPs" => {
                    singles.extend(items.iter().filter_map(parse_two_row_release));
                }
                "Fans might also like" => {
                    related.extend(items.iter().take(12).filter_map(parse_two_row_release).map(
                        |release| RelatedArtist {
                            browse_id: release.browse_id,
                            name: release.title,
                            subtitle: release.subtitle,
                            thumbnail: release.thumbnail,
                        },
                    ));
                }
                _ => {}
            }
        } else if let Some(desc) = sec.get("musicDescriptionShelfRenderer") {
            if bio.is_empty() {
                bio = strip_wiki_license(&runs(&desc["description"]));
            }
            if bio_stats.is_empty() {
                bio_stats = runs(&desc["subheader"]);
            }
        }
    }

    let avatar = if !fallback_avatar.is_empty() {
        fallback_avatar.to_owned()
    } else {
        banner.clone()
    };

    ArtistProfile {
        browse_id: browse_id.to_owned(),
        name,
        listeners,
        banner,
        avatar,
        bio,
        bio_stats,
        top_tracks,
        albums,
        singles,
        related,
    }
}

fn find_top_songs_playlist_id(res: &Value) -> Option<String> {
    let sections = res
        .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
        .and_then(Value::as_array)?;
    for sec in sections {
        if let Some(shelf) = sec.get("musicShelfRenderer") {
            let title = runs(&shelf["title"]);
            if title.eq_ignore_ascii_case("Top songs")
                && let Some(id) = shelf
                    .pointer("/bottomEndpoint/browseEndpoint/browseId")
                    .and_then(Value::as_str)
            {
                return Some(id.to_owned());
            }
        }
    }
    None
}

fn album_header(res: &Value) -> Option<&Value> {
    res.pointer("/contents/twoColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/musicResponsiveHeaderRenderer")
        .or_else(|| res.pointer("/header/musicDetailHeaderRenderer"))
}

fn album_thumbnails(header: &Value) -> Option<&Vec<Value>> {
    header
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .or_else(|| {
            header.pointer("/thumbnail/croppedSquareThumbnailRenderer/thumbnail/thumbnails")
        })
        .and_then(Value::as_array)
}

pub fn parse_album_response(
    res: &Value,
    fallback_artist: &str,
    fallback_title: &str,
    fallback_cover: &str,
) -> AlbumDetails {
    let mut title = String::new();
    let mut subtitle = String::new();
    let mut cover = String::new();
    let mut artist_credits = Vec::new();

    if let Some(hdr) = album_header(res) {
        title = runs(&hdr["title"]);
        subtitle = runs(&hdr["subtitle"]);
        let mut artists_seen = HashSet::new();
        artist_credits = [&hdr["straplineTextOne"], &hdr["subtitle"]]
            .into_iter()
            .flat_map(|text| text["runs"].as_array().into_iter().flatten())
            .filter_map(credit_from_run)
            .filter(|credit| artists_seen.insert(credit.browse_id.clone()))
            .collect();
        cover = pick_thumb(album_thumbnails(hdr), 226, Some(600));
    }

    if title.is_empty() {
        title = fallback_title.to_owned();
    }
    if cover.is_empty() {
        cover = fallback_cover.to_owned();
    }

    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    walk(res, &mut seen, &mut tracks);
    let artist = if artist_credits.is_empty() {
        fallback_artist.to_owned()
    } else {
        artist_credits
            .iter()
            .map(|credit| credit.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    for track in &mut tracks {
        if track.artist.is_empty() {
            track.artist = artist.clone();
            track.artist_credits.clone_from(&artist_credits);
            if let Some(credit) = artist_credits.first() {
                track.artist_id.clone_from(&credit.browse_id);
            }
        }
        if track.album.is_empty() {
            track.album = title.clone();
        }
        if track.thumbnail.is_empty() {
            track.thumbnail = cover.clone();
        }
    }

    AlbumDetails {
        title,
        artist,
        artist_credits,
        subtitle,
        cover,
        tracks,
    }
}

#[derive(Clone)]
pub struct Catalog {
    net: NetClient,
    version: Arc<Mutex<Option<Arc<str>>>>,
}

impl Catalog {
    pub fn new(net: NetClient) -> Self {
        Self {
            net,
            version: Arc::new(Mutex::new(None)),
        }
    }

    /// Prefetch the YouTube Music client version and warm the HTTP/2 TLS connection.
    pub fn warm_up(&self) {
        self.net.prewarm_host("music.youtube.com");
        let _ = self.ensure_version();
    }

    fn ensure_version(&self) -> Result<Arc<str>> {
        let mut version = self.version.lock().unwrap();
        if let Some(version) = version.as_ref() {
            return Ok(version.clone());
        }
        let page = self.net.get_text("https://music.youtube.com/?hl=en")?;
        let discovered = Arc::<str>::from(
            page.split("\"INNERTUBE_CLIENT_VERSION\":\"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .filter(|s| s.len() < 64)
                .unwrap_or("1.20251020.01.00"),
        );
        *version = Some(discovered.clone());
        Ok(discovered)
    }

    pub(crate) fn post_innertube(&self, method: &str, body: Value) -> Result<Value> {
        self.post_remix(method, body, None)
    }

    fn post_remix(&self, method: &str, mut body: Value, visitor: Option<&str>) -> Result<Value> {
        let version = self.ensure_version()?;
        self.post_as(method, &mut body, "WEB_REMIX", "67", &version, visitor)
    }

    pub(crate) fn post_innertube_mobile(&self, method: &str, mut body: Value) -> Result<Value> {
        self.post_as(method, &mut body, "ANDROID_MUSIC", "21", "7.21.50", None)
    }

    fn post_as(
        &self,
        method: &str,
        body: &mut Value,
        client: &str,
        client_id: &str,
        version: &str,
        visitor: Option<&str>,
    ) -> Result<Value> {
        body["context"] = json!({
            "client": {
                "clientName": client,
                "clientVersion": version,
                "hl": "en"
            }
        });
        let mut headers = vec![
            ("Origin", "https://music.youtube.com"),
            ("X-Youtube-Client-Name", client_id),
            ("X-Youtube-Client-Version", version),
        ];
        if let Some(visitor) = visitor {
            body["context"]["client"]["visitorData"] = json!(visitor);
            headers.push(("X-Goog-Visitor-Id", visitor));
        }
        let endpoint = format!("https://music.youtube.com/youtubei/v1/{method}?prettyPrint=false");
        let raw = self
            .net
            .post_json(&endpoint, &headers, serde_json::to_vec(&body)?)?;
        let res: Value = serde_json::from_slice(&raw).context("Invalid catalog response")?;
        if res.get("error").is_some() {
            bail!("YouTube Music request was refused");
        }
        Ok(res)
    }

    pub fn search(&self, q: &str) -> Result<SearchResults> {
        if let Some(track) = Track::from_link(q) {
            return Ok(SearchResults {
                tracks: vec![track],
                ..Default::default()
            });
        }
        let playlist = Url::parse(q)
            .ok()
            .filter(|u| {
                matches!(
                    u.host_str(),
                    Some("music.youtube.com" | "www.youtube.com" | "youtube.com")
                ) && u.path() == "/playlist"
            })
            .and_then(|u| {
                u.query_pairs()
                    .find(|(k, _)| k == "list")
                    .map(|(_, id)| id.into_owned())
            });
        let is_playlist = playlist.is_some();
        let (songs, artists, mut albums) = if let Some(id) = playlist {
            (
                self.post_innertube("browse", json!({"browseId": format!("VL{id}")})),
                Vec::new(),
                Vec::new(),
            )
        } else {
            std::thread::scope(|scope| {
                let artists = scope.spawn(|| self.search_artists(q));
                let albums = scope.spawn(|| self.search_albums(q));
                let songs = self.song_search_response(q);
                (
                    songs,
                    artists
                        .join()
                        .expect("artist search worker")
                        .unwrap_or_default(),
                    albums
                        .join()
                        .expect("album search worker")
                        .unwrap_or_default(),
                )
            })
        };
        let mut tracks = Vec::new();
        match songs {
            Ok(songs) => walk(&songs, &mut HashSet::new(), &mut tracks),
            Err(error) if artists.is_empty() && albums.is_empty() => return Err(error),
            Err(_) => {}
        }
        let mut seen: HashSet<_> = albums
            .iter()
            .map(|hit| hit.release.browse_id.clone())
            .collect();
        for track in &tracks {
            if track.album.eq_ignore_ascii_case(q)
                && let Some(release) = track.album_release()
                && seen.insert(release.browse_id.clone())
            {
                albums.push(AlbumHit {
                    release,
                    artist: track.artist.clone(),
                });
            }
        }
        Ok(SearchResults {
            tracks,
            artists,
            albums,
            rankable: !is_playlist,
            ..Default::default()
        })
    }

    fn song_search_response(&self, query: &str) -> Result<Value> {
        self.post_innertube(
            "search",
            json!({"query": query, "params": "EgWKAQIIAWoKEAkQBRAKEAMQBA%3D%3D"}),
        )
    }

    pub fn search_songs(&self, query: &str) -> Result<Vec<Track>> {
        let mut tracks = Vec::new();
        walk(
            &self.song_search_response(query)?,
            &mut HashSet::new(),
            &mut tracks,
        );
        Ok(tracks)
    }

    fn search_albums(&self, query: &str) -> Result<Vec<AlbumHit>> {
        let response = self.post_innertube(
            "search",
            json!({"query": query, "params": "EgWKAQIYAWoKEAkQBRAKEAMQBA%3D%3D"}),
        )?;
        let mut albums = Vec::new();
        walk_album_hits(&response, &mut HashSet::new(), &mut albums);
        Ok(albums)
    }

    pub fn fetch_playlist(
        &self,
        id: &str,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(usize),
    ) -> Result<(String, Vec<Track>, usize)> {
        let unavailable =
            "Could not open the YouTube Music playlist. Check that the link is public.";
        let mut response = self
            .post_innertube("browse", json!({"browseId": format!("VL{id}")}))
            .context(unavailable)?;
        let name = find_renderer(&response["contents"], "musicResponsiveHeaderRenderer")
            .or_else(|| find_renderer(&response["header"], "musicDetailHeaderRenderer"))
            .map(|header| runs(&header["title"]))
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "YouTube Music playlist".into());
        let mut page = find_renderer(&response["contents"], "musicPlaylistShelfRenderer")
            .context(unavailable)?;
        let mut tracks = Vec::new();
        let mut skipped = 0;
        let mut seen_tokens = HashSet::new();

        loop {
            ensure!(!cancelled(), "Playlist import cancelled.");
            let items = page["contents"]
                .as_array()
                .or_else(|| page["continuationItems"].as_array())
                .context("YouTube Music returned an unreadable playlist page.")?;
            for row in items
                .iter()
                .filter_map(|item| item.get("musicResponsiveListItemRenderer"))
            {
                if row["musicItemRendererDisplayPolicy"]
                    != "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT"
                    && let Some((track, _)) = parse_track_row(row)
                {
                    tracks.push(track);
                } else {
                    skipped += 1;
                }
            }
            progress(tracks.len() + skipped);
            let Some(token) = continuation_token(page, items).map(str::to_owned) else {
                break;
            };
            ensure!(
                seen_tokens.insert(token.clone()),
                "YouTube Music repeated a playlist page."
            );
            response = self
                .post_innertube("browse", json!({"continuation": token}))
                .context("Could not load the rest of the YouTube Music playlist.")?;
            page = response
                .pointer("/continuationContents/musicPlaylistShelfContinuation")
                .or_else(|| {
                    response["onResponseReceivedActions"]
                        .as_array()?
                        .iter()
                        .find_map(|action| action.get("appendContinuationItemsAction"))
                })
                .context("YouTube Music returned an unreadable playlist page.")?;
        }
        ensure!(
            !tracks.is_empty(),
            "This YouTube Music playlist has no available songs."
        );
        Ok((name, tracks, skipped))
    }

    pub fn radio_for(&self, track: &Track) -> Result<Vec<Track>> {
        let data = self.post_innertube(
            "next",
            json!({
                "videoId": track.id, "playlistId": format!("RDAMVM{}", track.id),
                "isAudioOnly": true, "enablePersistentPlaylistPanel": true
            }),
        )?;
        let mut tracks = Vec::new();
        let mut seen = HashSet::from([track.id.clone()]);
        walk_radio(&data, &mut seen, &mut tracks);
        Ok(tracks)
    }

    fn search_artists(&self, name: &str) -> Result<Vec<RelatedArtist>> {
        let res = self.post_innertube(
            "search",
            json!({"query": name, "params": "EgWKAQIgAWoKEAkQBRAKEAMQBA%3D%3D"}),
        )?;
        let mut hits = Vec::new();
        walk_artist_hits(&res, &mut hits);
        let mut seen = HashSet::new();
        hits.retain(|artist| seen.insert(artist.browse_id.clone()));
        Ok(hits)
    }

    fn resolve_artist_id(&self, name: &str) -> Result<(String, String)> {
        let trimmed = name.trim();
        let mut candidates = vec![trimmed];
        for sep in [" & ", ", ", " feat.", " ft.", " x "] {
            if let Some((head, _)) = trimmed.split_once(sep) {
                let head = head.trim();
                if !head.is_empty() && !candidates.contains(&head) {
                    candidates.push(head);
                }
            }
        }
        for candidate in candidates {
            let hits = self.search_artists(candidate)?;
            if let Some(artist) = hits
                .iter()
                .find(|artist| artist.name.eq_ignore_ascii_case(candidate))
                .or_else(|| hits.first())
            {
                return Ok((artist.browse_id.clone(), artist.thumbnail.clone()));
            }
        }
        bail!("Could not find artist profile for {trimmed}")
    }

    fn fetch_artist_releases(&self, endpoint: &Value) -> Result<Vec<ArtistRelease>> {
        let mut request = json!({"browseId": endpoint["browseId"]});
        if let Some(params) = endpoint["params"].as_str() {
            request["params"] = json!(params);
        }
        let mut response = self.post_innertube("browse", request)?;
        // Grid continuations are bound to the anonymous visitor of the first page.
        let visitor = response
            .pointer("/responseContext/visitorData")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut releases = Vec::new();
        let mut seen_tokens = HashSet::new();
        loop {
            let page = find_renderer(&response["contents"], "gridRenderer")
                .or_else(|| find_renderer(&response["contents"], "musicCarouselShelfRenderer"))
                .or_else(|| response.pointer("/continuationContents/gridContinuation"))
                .or_else(|| {
                    find_renderer(
                        &response["onResponseReceivedActions"],
                        "appendContinuationItemsAction",
                    )
                })
                .or_else(|| {
                    find_renderer(
                        &response["onResponseReceivedEndpoints"],
                        "appendContinuationItemsAction",
                    )
                });
            let Some(page) = page else { break };
            let Some(items) = page["items"]
                .as_array()
                .or_else(|| page["contents"].as_array())
                .or_else(|| page["continuationItems"].as_array())
            else {
                break;
            };
            releases.extend(
                items
                    .iter()
                    .filter_map(parse_two_row_release)
                    .filter(|release| release.browse_id.starts_with("MPRE")),
            );
            let Some(token) = continuation_token(page, items) else {
                break;
            };
            if !seen_tokens.insert(token.to_owned()) {
                break;
            }
            let Ok(next) =
                self.post_remix("browse", json!({"continuation": token}), visitor.as_deref())
            else {
                break;
            };
            response = next;
        }
        Ok(releases)
    }

    pub fn fetch_artist(&self, name: &str, browse_id: Option<&str>) -> Result<ArtistProfile> {
        let (bid, search_avatar) = match browse_id.filter(|id| id.starts_with("UC")) {
            Some(id) => (id.to_owned(), String::new()),
            None => self.resolve_artist_id(name)?,
        };
        let res = self.post_innertube("browse", json!({"browseId": &bid}))?;
        let mut profile = parse_artist_response(&res, &bid, name, &search_avatar);

        std::thread::scope(|scope| {
            let fetch_releases = |shelf| {
                artist_release_endpoint(&res, shelf)
                    .map(|endpoint| scope.spawn(move || self.fetch_artist_releases(endpoint)))
            };
            let albums = fetch_releases("Albums");
            let singles = fetch_releases("Singles & EPs");
            if let Some(pl_id) = find_top_songs_playlist_id(&res)
                && let Ok(pl_res) = self.post_innertube("browse", json!({"browseId": pl_id}))
            {
                let mut full_tracks = Vec::new();
                walk_artist_tracks(&pl_res, &mut HashSet::new(), &mut full_tracks);
                if !full_tracks.is_empty() {
                    profile.top_tracks = full_tracks;
                }
            }
            for (worker, preview) in [
                (albums, &mut profile.albums),
                (singles, &mut profile.singles),
            ] {
                if let Some(worker) = worker
                    && let Ok(mut releases) = worker.join().expect("artist releases worker")
                {
                    releases.append(preview);
                    *preview = releases;
                }
                let mut seen = HashSet::new();
                preview.retain(|release| seen.insert(release.browse_id.clone()));
            }
        });

        for item in &mut profile.top_tracks {
            if item.track.artist.is_empty() {
                item.track.artist = profile.name.clone();
            }
            if item.track.artist_id.is_empty() {
                item.track.artist_id = bid.clone();
            }
        }

        Ok(profile)
    }

    pub fn fetch_album(
        &self,
        browse_id: &str,
        fallback_artist: &str,
        fallback_title: &str,
        fallback_cover: &str,
    ) -> Result<AlbumDetails> {
        let res = self.post_innertube("browse", json!({"browseId": browse_id}))?;
        let mut details =
            parse_album_response(&res, fallback_artist, fallback_title, fallback_cover);
        for track in &mut details.tracks {
            if track.album_id.is_empty() {
                track.album_id = browse_id.to_owned();
            }
        }
        Ok(details)
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub fn fetch_album_cover(&self, browse_id: &str) -> Result<Option<String>> {
        let response = self.post_innertube("browse", json!({"browseId": browse_id}))?;
        Ok(album_header(&response)
            .and_then(album_thumbnails)
            .into_iter()
            .flatten()
            .filter_map(|thumbnail| {
                let url = thumbnail["url"]
                    .as_str()
                    .filter(|url| url.starts_with("https://"))?;
                let width = thumbnail["width"].as_u64().unwrap_or(0);
                let height = thumbnail["height"].as_u64().unwrap_or(width);
                Some((width.min(height), url))
            })
            .max_by_key(|(size, _)| *size)
            .map(|(_, url)| url.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_from_link_parses_supported_urls_and_rejects_invalid() {
        assert_eq!(
            Track::from_link("https://music.youtube.com/watch?v=5NV6Rdv1a3I").map(|t| t.id.clone()),
            Some("5NV6Rdv1a3I".into())
        );
        assert_eq!(
            Track::from_link("https://www.youtube.com/watch?v=LfgNorryffc&list=PL123")
                .map(|t| t.id.clone()),
            Some("LfgNorryffc".into())
        );
        assert_eq!(
            Track::from_link("https://youtu.be/dX3k_QDnzHE").map(|t| t.id.clone()),
            Some("dX3k_QDnzHE".into())
        );
        assert!(Track::from_link("https://example.com/watch?v=5NV6Rdv1a3I").is_none());
        assert!(Track::from_link("https://music.youtube.com/watch?v=short").is_none());
    }

    #[test]
    fn playing_a_bare_link_preserves_known_title_and_artist_credits() {
        let link = Track::from_link("https://youtu.be/dX3k_QDnzHE").unwrap();
        let prior = Track::from(TrackData {
            id: link.id.clone(),
            title: "Known song".into(),
            artist: "Known artist".into(),
            artist_id: "UC-example".into(),
            artist_credits: vec![ArtistCredit {
                name: "Known artist".into(),
                browse_id: "UC-example".into(),
            }],
            duration: 120,
            ..Default::default()
        });
        assert_eq!(link.clone().with_known_metadata(&prior), prior);
        let mut updated = link;
        updated.title = "An updated title".into();
        updated.artist = "Different credits".into();
        let merged = updated.with_known_metadata(&prior);
        assert_eq!(merged.title, "An updated title");
        assert_eq!(merged.artist, "Different credits");
        assert!(merged.artist_credits.is_empty());
        assert!(merged.artist_id.is_empty());
    }

    #[test]
    fn parses_artist_profile_top_songs_albums_and_related() {
        let payload = json!({
            "header": {
                "musicImmersiveHeaderRenderer": {
                    "title": { "runs": [{ "text": "Bladee" }] },
                    "monthlyListenerCount": { "runs": [{ "text": "3.1M monthly audience" }] },
                    "description": { "runs": [{ "text": "Swedish artist.\n\nFrom Wikipedia (https://example.com)" }] },
                    "thumbnail": {
                        "musicThumbnailRenderer": {
                            "thumbnail": {
                                "thumbnails": [{ "url": "https://img.example/banner.jpg", "width": 1080, "height": 450 }]
                            }
                        }
                    }
                }
            },
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "musicShelfRenderer": {
                                                "title": { "runs": [{ "text": "Top songs" }] },
                                                "bottomEndpoint": { "browseEndpoint": { "browseId": "VLOLAK123" } },
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "hJQjWKq7vrc" },
                                                        "flexColumns": [
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Be Nice 2 Me" }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Bladee", "navigationEndpoint": { "browseEndpoint": { "browseId": "UC5A2Eyd8Li6PCi8iOJUIViQ" } } }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "14M plays" }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Icedancer", "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_123" } } }] } } }
                                                        ],
                                                        "fixedColumns": [
                                                            { "musicResponsiveListItemFixedColumnRenderer": { "text": { "runs": [{ "text": "2:08" }] } } }
                                                        ]
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Albums" }] } } },
                                                "contents": [{
                                                    "musicTwoRowItemRenderer": {
                                                        "title": { "runs": [{ "text": "Cold Visions" }] },
                                                        "subtitle": { "runs": [{ "text": "2024" }] },
                                                        "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_cold" } }
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Fans might also like" }] } } },
                                                "contents": [{
                                                    "musicTwoRowItemRenderer": {
                                                        "title": { "runs": [{ "text": "Ecco2k" }] },
                                                        "subtitle": { "runs": [{ "text": "19.3K subscribers" }] },
                                                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UCpa-Kijnd-SZUjBXYEeX-0Q" } }
                                                    }
                                                }]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });

        let profile = parse_artist_response(&payload, "UC5A2Eyd8Li6PCi8iOJUIViQ", "Bladee", "");
        assert_eq!(profile.name, "Bladee");
        assert_eq!(profile.listeners, "3.1M monthly audience");
        assert_eq!(profile.bio, "Swedish artist.");
        assert_eq!(profile.banner, "https://img.example/banner.jpg");
        assert_eq!(
            find_top_songs_playlist_id(&payload).as_deref(),
            Some("VLOLAK123")
        );
        assert_eq!(profile.top_tracks.len(), 1);
        assert_eq!(profile.top_tracks[0].track.title, "Be Nice 2 Me");
        assert_eq!(profile.top_tracks[0].track.album, "Icedancer");
        assert_eq!(
            profile.top_tracks[0].track.artist_id,
            "UC5A2Eyd8Li6PCi8iOJUIViQ"
        );
        assert_eq!(profile.top_tracks[0].track.duration, 128);
        assert_eq!(profile.top_tracks[0].plays, "14M plays");
        assert_eq!(profile.albums.len(), 1);
        assert_eq!(profile.albums[0].title, "Cold Visions");
        assert_eq!(profile.related.len(), 1);
        assert_eq!(profile.related[0].name, "Ecco2k");
    }
}

pub(crate) fn key_hash(value: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in value.trim().bytes() {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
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

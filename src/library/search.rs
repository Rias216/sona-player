//! Search policy shared by desktop and mobile. Runs on the catalog worker.
use super::{
    Shared,
    catalog::{AlbumHit, RelatedArtist, Track, identity},
    index::FollowedArtist,
};
use anyhow::Result;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Default)]
pub(crate) struct SearchRequest {
    pub query: String,
    pub liked: Shared<Vec<Track>>,
    pub recent: Shared<Vec<Track>>,
    pub downloads: Vec<Track>,
    pub playlists: Vec<Shared<Vec<Track>>>,
    pub followed: Shared<Vec<FollowedArtist>>,
    pub plays: Shared<HashMap<String, u32>>,
}

#[derive(Default)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub artists: Vec<RelatedArtist>,
    pub albums: Vec<AlbumHit>,
    pub library_only: bool,
    order: Option<[SearchSection; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

    pub(crate) fn from_tracks(tracks: Vec<Track>) -> Self {
        Self {
            tracks,
            ..Default::default()
        }
    }

    pub(crate) fn from_catalog(
        tracks: Vec<Track>,
        artists: Vec<RelatedArtist>,
        albums: Vec<AlbumHit>,
    ) -> Self {
        Self {
            tracks,
            artists,
            albums,
            ..Default::default()
        }
    }
}

impl SearchRequest {
    pub(crate) fn target(&self) -> (&str, Option<SearchSection>) {
        let q = self.query.trim();
        if let Some((prefix, rest)) = q.split_once(':')
            && !rest.trim().is_empty()
        {
            let section = match prefix.trim().to_ascii_lowercase().as_str() {
                "artist" => SearchSection::Artists,
                "song" => SearchSection::Songs,
                "album" => SearchSection::Albums,
                _ => return (q, None),
            };
            return (rest.trim(), Some(section));
        }
        (q, None)
    }

    pub(crate) fn needs_mixed_search(&self, results: &SearchResults) -> bool {
        let (text, filter) = self.target();
        if text.chars().count() < 3 {
            return false;
        }
        let query = Query::new(text);
        // Only spend a further round trip when the filtered shelves are weak.
        let strong = |section| match section {
            SearchSection::Artists => results
                .artists
                .iter()
                .any(|a| query.matches(&a.name, "") >= Relevance::Prefix),
            SearchSection::Songs => results
                .tracks
                .iter()
                .any(|t| query.song(t) >= Relevance::Prefix),
            SearchSection::Albums => results
                .albums
                .iter()
                .any(|a| query.matches(&a.release.title, &a.artist) >= Relevance::Prefix),
        };
        !filter.map_or_else(|| SearchSection::ALL.into_iter().any(strong), strong)
    }

    pub(crate) fn finish(&self, remote: Result<SearchResults>) -> Result<SearchResults> {
        let (text, filter) = self.target();
        let query = Query::new(text);
        let (mut results, error) = match remote {
            Ok(results) => (results, None),
            Err(error) => (SearchResults::default(), Some(error)),
        };
        self.enrich(&query, &mut results);
        if let Some(section) = filter {
            if section != SearchSection::Artists {
                results.artists.clear();
            }
            if section != SearchSection::Songs {
                results.tracks.clear();
            }
            if section != SearchSection::Albums {
                results.albums.clear();
            }
        }
        if let Some(error) = error {
            if results.is_empty() {
                return Err(error);
            }
            results.library_only = true;
        }
        self.rank(&query, &mut results);
        Ok(results)
    }

    fn enrich(&self, query: &Query, results: &mut SearchResults) {
        let mut artists: HashSet<_> = results
            .artists
            .iter()
            .map(|a| a.browse_id.clone())
            .collect();
        let mut albums: HashSet<_> = results
            .albums
            .iter()
            .map(|a| a.release.browse_id.clone())
            .collect();
        let mut tracks: HashSet<_> = results.tracks.iter().map(|t| t.id.as_str()).collect();
        let mut add_artist = |name: &str, id: &str, image: &str| {
            if !id.is_empty()
                && !artists.contains(id)
                && query.matches(name, "") > Relevance::Related
            {
                artists.insert(id.to_owned());
                results.artists.push(RelatedArtist {
                    name: name.into(),
                    browse_id: id.into(),
                    thumbnail: image.into(),
                    subtitle: "Artist".into(),
                });
            }
        };
        for artist in self.followed.iter() {
            add_artist(&artist.name, &artist.browse_id, &artist.thumbnail);
        }

        // Credits can be the only link to an artist missing from the artist shelf.
        // Never attach an artist URL by guessing from a display name.
        let mut local = Vec::new();
        let library = self
            .liked
            .iter()
            .chain(self.recent.iter())
            .chain(&self.downloads)
            .chain(self.playlists.iter().flat_map(|list| list.iter()));
        for (is_local, track) in results
            .tracks
            .iter()
            .map(|t| (false, t))
            .chain(library.map(|t| (true, t)))
        {
            for credit in track.credits_cow().iter() {
                add_artist(&credit.name, &credit.browse_id, "");
            }
            if !track.album_id.is_empty()
                && !albums.contains(&track.album_id)
                && query.matches(&track.album, &track.artist) >= Relevance::Words
                && let Some(release) = track.album_release()
            {
                albums.insert(track.album_id.clone());
                results.albums.push(AlbumHit {
                    release,
                    artist: track.artist.clone(),
                });
            }
            if is_local
                && !track.id.is_empty()
                && tracks.insert(&track.id)
                && query.song(track) > Relevance::Related
            {
                local.push(track.clone());
            }
        }
        results.tracks.extend(local);
    }

    fn rank(&self, query: &Query, results: &mut SearchResults) {
        let liked: HashSet<_> = self.liked.iter().map(|t| t.id.as_str()).collect();
        let recent: HashSet<_> = self.recent.iter().map(|t| t.id.as_str()).collect();
        let liked_albums: HashSet<_> = self.liked.iter().map(|t| t.album_id.as_str()).collect();
        let mut affinity = HashMap::<String, u32>::new();
        for (tracks, weight) in [(&self.liked, 2), (&self.recent, 1)] {
            for track in tracks.iter() {
                for name in track.credit_names() {
                    let score = affinity.entry(identity(name)).or_default();
                    *score = (*score + weight).min(8);
                }
            }
        }
        let followed: HashSet<_> = self.followed.iter().map(|a| a.browse_id.as_str()).collect();
        for artist in self.followed.iter() {
            *affinity.entry(identity(&artist.name)).or_default() += 8;
        }
        let artist_score = |name: &str| affinity.get(&identity(name)).copied().unwrap_or_default();
        let songs = rank(&mut results.tracks, |track| {
            let score = track
                .credit_names()
                .map(artist_score)
                .max()
                .unwrap_or_default()
                + u32::from(liked.contains(track.id.as_str())) * 24
                + u32::from(recent.contains(track.id.as_str())) * 2
                + self
                    .plays
                    .get(&track.id)
                    .copied()
                    .unwrap_or_default()
                    .min(8);
            (query.song(track), score)
        });
        let artists = rank(&mut results.artists, |artist| {
            (
                query.matches(&artist.name, ""),
                artist_score(&artist.name)
                    + u32::from(followed.contains(artist.browse_id.as_str())) * 16,
            )
        });
        let albums = rank(&mut results.albums, |album| {
            let score = artist_score(&album.artist)
                + u32::from(liked_albums.contains(album.release.browse_id.as_str())) * 16;
            (query.matches(&album.release.title, &album.artist), score)
        });

        let mut order = SearchSection::ALL;
        order.sort_by_key(|section| {
            let relevance = match section {
                SearchSection::Songs => songs,
                SearchSection::Artists => artists,
                SearchSection::Albums => albums,
            };
            // A literal artist name wins ties with eponymous songs and albums.
            let artist = *section == SearchSection::Artists && relevance >= Relevance::Compact;
            Reverse((results.count(*section) > 0, relevance, artist))
        });
        results.order = Some(order);
    }
}

fn rank<T>(items: &mut Vec<T>, score: impl Fn(&T) -> (Relevance, u32)) -> Relevance {
    items.sort_by_cached_key(|item| {
        let (relevance, affinity) = score(item);
        Reverse((
            relevance,
            if relevance == Relevance::Related {
                0
            } else {
                affinity
            },
        ))
    });
    // Bound the rendered list even for a one-letter prefix in a large library.
    items.truncate(50);
    items
        .first()
        .map_or(Relevance::Related, |item| score(item).0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Relevance {
    Related,
    Credit,
    Fuzzy,
    Words,
    Phrase,
    Prefix,
    CombinedPrefix,
    Combined,
    Compact,
    Exact,
    Literal,
}

struct Query {
    literal: String,
    text: String,
    compact: String,
}

impl Query {
    fn new(raw: &str) -> Self {
        let text = normalize(raw);
        Self {
            literal: identity(raw),
            compact: text.replace(' ', ""),
            text,
        }
    }

    fn song(&self, track: &Track) -> Relevance {
        let mut best = self.matches(&track.title, &track.artist);
        for name in track.credit_names().filter(|name| *name != track.artist) {
            best = best.max(self.matches(&track.title, name));
        }
        best
    }

    fn matches(&self, name: &str, artist: &str) -> Relevance {
        use Relevance::*;
        if !self.literal.is_empty() && self.literal == identity(name) {
            return Literal;
        }
        let query = self.text.as_str();
        if query.is_empty() {
            return Related;
        }
        let name = normalize(name);
        if name.is_empty() {
            return Related;
        }
        if name == query {
            return Exact;
        }
        if name.chars().filter(|&c| c != ' ').eq(self.compact.chars()) {
            return Compact;
        }
        let artist = normalize(artist);
        if !artist.is_empty() {
            let after_name = query
                .strip_prefix(&name)
                .and_then(|s| s.strip_prefix(" by ").or_else(|| s.strip_prefix(' ')));
            let after_artist = query
                .strip_prefix(&artist)
                .and_then(|s| s.strip_prefix(' '));
            if after_name == Some(&artist) || after_artist == Some(&name) {
                return Combined;
            }
            if after_name.is_some_and(|s| artist.starts_with(s))
                || after_artist.is_some_and(|s| name.starts_with(s))
            {
                return CombinedPrefix;
            }
        }
        if name.starts_with(query)
            || (self.compact.len() >= 3
                && name
                    .chars()
                    .filter(|&ch| ch != ' ')
                    .take(self.compact.chars().count())
                    .eq(self.compact.chars()))
        {
            return Prefix;
        }
        if name
            .match_indices(query)
            .any(|(i, _)| name[..i].ends_with(' '))
        {
            return Phrase;
        }
        if query == artist {
            return Credit;
        }

        let mut title_hit = false;
        let mut fuzzy = false;
        for word in query.split_whitespace() {
            let exact = |part: &str| part == word;
            if name.split_whitespace().any(exact) {
                title_hit = true;
            } else if artist.split_whitespace().any(exact) {
                continue;
            } else if !fuzzy && word.chars().count() >= 5 {
                let near = |part: &str| one_edit(word, part);
                if name.split_whitespace().any(near) {
                    title_hit = true;
                } else if !artist.split_whitespace().any(near) {
                    return Related;
                }
                fuzzy = true;
            } else {
                return Related;
            }
        }
        if !title_hit {
            Related
        } else if fuzzy {
            Fuzzy
        } else {
            Words
        }
    }
}

pub(crate) fn normalize(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut space = false;
    for ch in text.nfkd().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            if space && !result.is_empty() {
                result.push(' ');
            }
            match ch {
                'ø' => result.push('o'),
                'ł' => result.push('l'),
                'æ' => result.push_str("ae"),
                'œ' => result.push_str("oe"),
                'ß' => result.push_str("ss"),
                _ => result.push(ch),
            }
            space = false;
        } else if !is_combining_mark(ch) && !matches!(ch, '\'' | '’') {
            space = true;
        }
    }
    result
}

// One insertion, deletion, substitution or adjacent transposition, without a
// quadratic edit-distance matrix or slicing through a UTF-8 code point.
fn one_edit(a: &str, b: &str) -> bool {
    let (mut a, mut b) = (a.chars(), b.chars());
    loop {
        let (x, y) = (a.next(), b.next());
        if x != y {
            return a.as_str() == b.as_str()
                || a.clone().eq(y.into_iter().chain(b.clone()))
                || b.clone().eq(x.into_iter().chain(a.clone()))
                || (a.next() == y && b.next() == x && a.as_str() == b.as_str());
        }
        if x.is_none() {
            return true;
        }
    }
}

#[cfg(test)]
#[path = "search_cases.rs"]
mod tests;

use super::catalog::{RelatedArtist, Track};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchHistoryEntry {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Track>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<RelatedArtist>,
}

/// Inserts `entry` at the front of `history` while deduplicating matching items and
/// upgrading any plain-text search entry whose query led to a clicked track or artist.
pub fn push_search_history(history: &mut Vec<SearchHistoryEntry>, mut entry: SearchHistoryEntry) {
    entry.query = entry.query.trim().to_owned();
    if entry.query == "fixture"
        || (entry.query.is_empty() && entry.track.is_none() && entry.artist.is_none())
    {
        return;
    }
    let is_rich = entry.track.is_some() || entry.artist.is_some();
    if !is_rich
        && history.iter().any(|existing| {
            (existing.track.is_some() || existing.artist.is_some())
                && existing.query.eq_ignore_ascii_case(&entry.query)
        })
    {
        // Keep the existing clicked track/artist instead of adding a redundant plain query.
        return;
    }
    history.retain(|existing| {
        if let (Some(a), Some(b)) = (&existing.track, &entry.track) {
            return a.id != b.id;
        }
        if let (Some(a), Some(b)) = (&existing.artist, &entry.artist) {
            if !a.browse_id.is_empty() && !b.browse_id.is_empty() {
                return a.browse_id != b.browse_id;
            }
            return !a.name.eq_ignore_ascii_case(&b.name);
        }
        if existing.track.is_none() && existing.artist.is_none() {
            if !is_rich {
                return !existing.query.eq_ignore_ascii_case(&entry.query);
            }
            if !entry.query.is_empty()
                && (existing.query.eq_ignore_ascii_case(&entry.query)
                    || entry
                        .query
                        .to_ascii_lowercase()
                        .starts_with(&existing.query.to_ascii_lowercase()))
            {
                return false;
            }
            if let Some(artist) = &entry.artist
                && existing.query.eq_ignore_ascii_case(&artist.name)
            {
                return false;
            }
            if let Some(track) = &entry.track
                && existing.query.eq_ignore_ascii_case(&track.title)
            {
                return false;
            }
        }
        true
    });
    history.insert(0, entry);
    history.truncate(12);
}

pub(crate) fn deserialize_search_history<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<SearchHistoryEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawEntry {
        Text(String),
        Rich(SearchHistoryEntry),
    }
    let raw = Vec::<RawEntry>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|entry| match entry {
            RawEntry::Text(query) => {
                let q = query.trim().to_owned();
                (!q.is_empty()).then_some(SearchHistoryEntry {
                    query: q,
                    track: None,
                    artist: None,
                })
            }
            RawEntry::Rich(mut item) => {
                item.query = item.query.trim().to_owned();
                (!item.query.is_empty() || item.track.is_some() || item.artist.is_some())
                    .then_some(item)
            }
        })
        .collect())
}

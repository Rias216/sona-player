use super::catalog::{Track, identity};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
pub struct FollowedArtist {
    pub name: String,
    #[serde(default)]
    pub browse_id: String,
    #[serde(default)]
    pub thumbnail: String,
}

pub(crate) struct ArtistEntry {
    pub(crate) name: String,
    pub(crate) browse_id: Option<String>,
    pub(crate) avatar_url: String,
    pub(crate) cover_track: Option<Track>,
    pub(crate) followed: bool,
}

pub(crate) fn index_artists<'a>(
    followed: &[FollowedArtist],
    tracks: impl Iterator<Item = &'a Track>,
) -> Vec<ArtistEntry> {
    let mut entries = BTreeMap::new();
    for followed in followed {
        let key = followed.name.trim().to_ascii_lowercase();
        if !key.is_empty() {
            entries.insert(
                key,
                ArtistEntry {
                    name: followed.name.clone(),
                    browse_id: (!followed.browse_id.is_empty()).then(|| followed.browse_id.clone()),
                    avatar_url: followed.thumbnail.clone(),
                    cover_track: None,
                    followed: true,
                },
            );
        }
    }
    for track in tracks {
        for credit in track.credits_cow().iter() {
            let key = identity(&credit.name);
            let entry = entries.entry(key).or_insert_with(|| ArtistEntry {
                name: credit.name.clone(),
                browse_id: None,
                avatar_url: String::new(),
                cover_track: None,
                followed: false,
            });
            if entry.browse_id.is_none() && !credit.browse_id.is_empty() {
                entry.browse_id = Some(credit.browse_id.clone());
            }
            if entry.cover_track.is_none() {
                entry.cover_track = Some(track.clone());
            }
        }
    }
    entries.into_values().collect()
}

pub(crate) fn index_albums<'a>(tracks: impl Iterator<Item = &'a Track>) -> Vec<Track> {
    let mut groups = BTreeMap::new();
    for track in tracks.filter(|track| !track.album.is_empty()) {
        groups
            .entry((identity(&track.album), identity(&track.artist)))
            .or_insert(track);
    }
    groups.into_values().cloned().collect()
}

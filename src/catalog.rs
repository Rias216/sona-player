use crate::net::NetClient;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};
use url::Url;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub artist_id: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub duration: u32,
    #[serde(default)]
    pub thumbnail: String,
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

#[derive(Clone, Debug, Default)]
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
    pub subtitle: String,
    pub cover: String,
    pub tracks: Vec<Track>,
}

impl Track {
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
        Some(Self {
            title: id.clone(),
            id,
            ..Default::default()
        })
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

fn extract_artist_id(col: &Value) -> String {
    col.pointer("/runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            r.pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str)
        })
        .find(|id| id.starts_with("UC"))
        .unwrap_or_default()
        .to_owned()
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
    let artist = parts.next().unwrap_or_default().to_owned();
    let artist_id = extract_artist_id(col_text(1));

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
        Track {
            id: id.into(),
            title,
            artist,
            artist_id,
            album,
            duration,
            thumbnail,
        },
        plays,
    ))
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

fn walk_artist_hits(v: &Value, out: &mut Vec<(String, String, String)>) {
    match v {
        Value::Object(obj) => {
            if let Some(row) = obj.get("musicResponsiveListItemRenderer") {
                if let Some(bid) = row
                    .pointer("/navigationEndpoint/browseEndpoint/browseId")
                    .and_then(Value::as_str)
                    .filter(|id| id.starts_with("UC"))
                {
                    let name = row
                        .pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text")
                        .map(runs)
                        .unwrap_or_default();
                    let thumb = pick_thumb(
                        row.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
                            .and_then(Value::as_array),
                        120,
                        None,
                    );
                    if !name.is_empty() {
                        out.push((bid.to_owned(), name, thumb));
                    }
                }
            } else {
                for child in obj.values() {
                    walk_artist_hits(child, out);
                }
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

fn parse_two_row_release(item: &Value) -> Option<(String, String, String, String)> {
    let r = item.get("musicTwoRowItemRenderer")?;
    let title = runs(&r["title"]);
    let browse_id = r
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .or_else(|| r.pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId"))
        .and_then(Value::as_str)?
        .to_owned();
    let subtitle = runs(&r["subtitle"]);
    let thumb = pick_thumb(
        r.pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails")
            .and_then(Value::as_array),
        226,
        Some(600),
    );
    if title.is_empty() || browse_id.is_empty() {
        return None;
    }
    Some((browse_id, title, subtitle, thumb))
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

    let sections = res
        .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut top_tracks = Vec::new();
    let mut albums = Vec::new();
    let mut singles = Vec::new();
    let mut related = Vec::new();

    for sec in sections {
        if let Some(shelf) = sec.get("musicShelfRenderer") {
            let title = runs(&shelf["title"]);
            if title.eq_ignore_ascii_case("Top songs") || top_tracks.is_empty() {
                let mut seen = HashSet::new();
                walk_artist_tracks(&shelf["contents"], &mut seen, &mut top_tracks);
            }
        } else if let Some(carousel) = sec.get("musicCarouselShelfRenderer") {
            let title = runs(
                carousel
                    .pointer("/header/musicCarouselShelfBasicHeaderRenderer/title")
                    .unwrap_or(&Value::Null),
            );
            let items = carousel["contents"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            match title.as_str() {
                "Albums" => {
                    for item in items.iter().take(12) {
                        if let Some((bid, title, subtitle, thumbnail)) = parse_two_row_release(item)
                        {
                            albums.push(ArtistRelease {
                                browse_id: bid,
                                title,
                                subtitle,
                                thumbnail,
                            });
                        }
                    }
                }
                "Singles & EPs" => {
                    for item in items.iter().take(12) {
                        if let Some((bid, title, subtitle, thumbnail)) = parse_two_row_release(item)
                        {
                            singles.push(ArtistRelease {
                                browse_id: bid,
                                title,
                                subtitle,
                                thumbnail,
                            });
                        }
                    }
                }
                "Fans might also like" => {
                    for item in items.iter().take(12) {
                        if let Some((bid, name, subtitle, thumbnail)) = parse_two_row_release(item)
                        {
                            related.push(RelatedArtist {
                                browse_id: bid,
                                name,
                                subtitle,
                                thumbnail,
                            });
                        }
                    }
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

pub fn parse_album_response(
    res: &Value,
    fallback_artist: &str,
    fallback_title: &str,
    fallback_cover: &str,
) -> AlbumDetails {
    let mut title = String::new();
    let mut subtitle = String::new();
    let mut cover = String::new();

    if let Some(hdr) = res
        .pointer("/contents/twoColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/musicResponsiveHeaderRenderer")
        .or_else(|| res.pointer("/header/musicDetailHeaderRenderer"))
    {
        title = runs(&hdr["title"]);
        subtitle = runs(&hdr["subtitle"]);
        cover = pick_thumb(
            hdr.pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
                .or_else(|| hdr.pointer("/thumbnail/croppedSquareThumbnailRenderer/thumbnail/thumbnails"))
                .and_then(Value::as_array),
            226,
            Some(600),
        );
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
    for track in &mut tracks {
        if track.artist.is_empty() {
            track.artist = fallback_artist.to_owned();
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
        artist: fallback_artist.to_owned(),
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

    fn post_innertube(&self, method: &str, mut body: Value) -> Result<Value> {
        let version = self.ensure_version()?;
        body["context"] = json!({
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": version.as_ref(),
                "hl": "en"
            }
        });
        let endpoint = format!("https://music.youtube.com/youtubei/v1/{method}?prettyPrint=false");
        let payload = serde_json::to_vec(&body)?;
        let raw = self.net.post_json(
            &endpoint,
            &[
                ("Origin", "https://music.youtube.com"),
                ("X-Youtube-Client-Name", "67"),
                ("X-Youtube-Client-Version", &version),
            ],
            &payload,
        )?;
        let res: Value = serde_json::from_slice(&raw).context("Invalid catalog response")?;
        if res.get("error").is_some() {
            bail!("YouTube Music request was refused");
        }
        Ok(res)
    }

    pub fn search(&self, q: &str) -> Result<Vec<Track>> {
        if let Some(track) = Track::from_link(q) {
            return Ok(vec![track]);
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
        let (method, body) = if let Some(id) = playlist {
            ("browse", json!({"browseId": format!("VL{id}")}))
        } else {
            (
                "search",
                json!({"query": q, "params": "EgWKAQIIAWoKEAkQBRAKEAMQBA%3D%3D"}),
            )
        };
        let res = self.post_innertube(method, body)?;
        let mut tracks = Vec::new();
        walk(&res, &mut HashSet::new(), &mut tracks);
        Ok(tracks)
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
            let res = self.post_innertube(
                "search",
                json!({"query": candidate, "params": "EgWKAQIgAWoKEAkQBRAKEAMQBA%3D%3D"}),
            )?;
            let mut hits = Vec::new();
            walk_artist_hits(&res, &mut hits);
            if let Some((id, _, thumb)) = hits
                .iter()
                .find(|(_, hit_name, _)| hit_name.eq_ignore_ascii_case(candidate))
                .or_else(|| hits.first())
            {
                return Ok((id.clone(), thumb.clone()));
            }
        }
        bail!("Could not find artist profile for {trimmed}")
    }

    pub fn fetch_artist(&self, name: &str, browse_id: Option<&str>) -> Result<ArtistProfile> {
        let (bid, search_avatar) = match browse_id.filter(|id| id.starts_with("UC")) {
            Some(id) => (id.to_owned(), String::new()),
            None => self.resolve_artist_id(name)?,
        };
        let res = self.post_innertube("browse", json!({"browseId": &bid}))?;
        let mut profile = parse_artist_response(&res, &bid, name, &search_avatar);

        if let Some(pl_id) = find_top_songs_playlist_id(&res)
            && let Ok(pl_res) = self.post_innertube("browse", json!({"browseId": pl_id}))
        {
            let mut full_tracks = Vec::new();
            let mut seen = HashSet::new();
            walk_artist_tracks(&pl_res, &mut seen, &mut full_tracks);
            for item in &mut full_tracks {
                if item.track.artist.is_empty() {
                    item.track.artist = profile.name.clone();
                }
                if item.track.artist_id.is_empty() {
                    item.track.artist_id = bid.clone();
                }
            }
            if !full_tracks.is_empty() {
                profile.top_tracks = full_tracks;
            }
        }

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
        Ok(parse_album_response(
            &res,
            fallback_artist,
            fallback_title,
            fallback_cover,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_from_link_parses_supported_urls_and_rejects_invalid() {
        assert_eq!(
            Track::from_link("https://music.youtube.com/watch?v=5NV6Rdv1a3I").map(|t| t.id),
            Some("5NV6Rdv1a3I".into())
        );
        assert_eq!(
            Track::from_link("https://www.youtube.com/watch?v=LfgNorryffc&list=PL123")
                .map(|t| t.id),
            Some("LfgNorryffc".into())
        );
        assert_eq!(
            Track::from_link("https://youtu.be/dX3k_QDnzHE").map(|t| t.id),
            Some("dX3k_QDnzHE".into())
        );
        assert!(Track::from_link("https://example.com/watch?v=5NV6Rdv1a3I").is_none());
        assert!(Track::from_link("https://music.youtube.com/watch?v=short").is_none());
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

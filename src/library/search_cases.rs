use super::*;
use crate::library::catalog::{ArtistCredit, ArtistRelease, TrackData};

fn artist(id: &str, name: &str) -> RelatedArtist {
    RelatedArtist {
        browse_id: id.into(),
        name: name.into(),
        ..Default::default()
    }
}

fn song(id: &str, title: &str, name: &str) -> Track {
    TrackData {
        id: id.into(),
        title: title.into(),
        artist: name.into(),
        artist_id: format!("UC{name}"),
        ..Default::default()
    }
    .into()
}

#[test]
fn discovery_first_result() {
    use SearchSection::*;
    // Fixed provider order, with plausible but misleading hits before the target.
    let mut guest = song("guest", "Light Years", "Noon");
    guest.artist_credits = vec![
        ArtistCredit {
            name: "Noon".into(),
            browse_id: "UCNoon".into(),
        },
        ArtistCredit {
            name: "Lúa Vale".into(),
            browse_id: "UCguest".into(),
        },
    ];
    let cases = [
        ("vireo", Artists, "UCVireo"),
        ("lua vale", Artists, "UCguest"),
        ("nør ly", Artists, "UCnor"),
        ("norly", Artists, "UCnor"),
        ("faevr", Artists, "UCfaver"),
        ("łuna", Artists, "UCluna"),
        ("$ilo", Artists, "UCsymbol"),
        ("青葉", Artists, "UCjp"),
        ("soft orbit by vireo", Songs, "orbit"),
        ("vireo soft orb", Songs, "orbit"),
        ("orbti soft vireo", Songs, "orbit"),
        ("light years lua vale", Songs, "guest"),
        ("paper kites", Songs, "paper"),
        ("indigo snow", Albums, "MPREindigo"),
        ("marble run", Songs, "local"),
        ("winter atlas", Artists, "UCfollow"),
    ];
    let mut misses = Vec::new();
    for (query, section, id) in cases {
        let results = SearchResults {
            tracks: vec![
                song("popular", "Vireo", "Noon"),
                song("mix", "Soft Orbit (Live)", "Noon"),
                song("orbit", "Soft Orbit", "Vireo"),
                song("paper", "Paper Kites", "Noon"),
                guest.clone(),
            ],
            artists: vec![
                artist("UCpopular", "Vireo Club"),
                artist("UCplain", "Ilo"),
                artist("UCsymbol", "$ilo"),
                artist("UCnor", "NØR.LY"),
                artist("UCfaver", "Faver"),
                artist("UCluna", "Łuna"),
                artist("UCjp", "青葉"),
            ],
            albums: vec![AlbumHit {
                artist: "Vireo".into(),
                release: ArtistRelease {
                    title: "Indigo Snow".into(),
                    browse_id: "MPREindigo".into(),
                    ..Default::default()
                },
            }],
            ..Default::default()
        };
        let local = song("local", "Marble Run", "Winds");
        let followed = FollowedArtist {
            name: "Winter Atlas".into(),
            browse_id: "UCfollow".into(),
            thumbnail: String::new(),
        };
        let results = SearchRequest {
            query: query.into(),
            liked: vec![local].into(),
            followed: vec![followed].into(),
            ..Default::default()
        }
        .finish(Ok(results))
        .unwrap();
        let first = results.sections()[0];
        let first_id = match first {
            Songs => &results.tracks[0].id,
            Artists => &results.artists[0].browse_id,
            Albums => &results.albums[0].release.browse_id,
        };
        if first != section || first_id != id {
            misses.push((query, first_id.clone()));
        }
    }
    assert!(
        misses.is_empty(),
        "{} / {} first, misses {misses:?}",
        cases.len() - misses.len(),
        cases.len()
    );
}

#[test]
fn filters_keep_credit_matches_and_do_not_mix_sections() {
    let tracks = vec![song("id", "Vireo", "Vireo")];
    let request = SearchRequest {
        query: " Artist:  Vireo ".into(),
        ..Default::default()
    };
    assert_eq!(request.target(), ("Vireo", Some(SearchSection::Artists)));
    let hits = request
        .finish(Ok(SearchResults::from_tracks(tracks.clone())))
        .unwrap();
    assert_eq!(hits.artists[0].browse_id, "UCVireo");
    assert!(hits.tracks.is_empty() && hits.albums.is_empty());
    let request = SearchRequest {
        query: "song: Vireo".into(),
        ..Default::default()
    };
    let hits = request
        .finish(Ok(SearchResults::from_tracks(tracks)))
        .unwrap();
    assert_eq!(hits.tracks.len(), 1);
    assert!(hits.artists.is_empty());
}

#[test]
fn library_is_searchable_when_offline_and_deduplicates_by_id() {
    let mut track = song("one", "Rain", "Fjord");
    track.album = "West".into();
    track.album_id = "MPREwest".into();
    let mut request = SearchRequest {
        query: "Fjord".into(),
        downloads: vec![track.clone()],
        playlists: vec![vec![track.clone(), song("two", "Sun", "Fjord")].into()],
        ..Default::default()
    };
    let hits = request.finish(Err(anyhow::anyhow!("offline"))).unwrap();
    assert!(hits.library_only);
    assert_eq!(hits.tracks.len(), 2);
    assert_eq!(hits.artists.len(), 1);
    let hits = request
        .finish(Ok(SearchResults::from_tracks(vec![track])))
        .unwrap();
    assert_eq!(hits.tracks.len(), 2);
    request.query = "album: west".into();
    let hits = request.finish(Err(anyhow::anyhow!("offline"))).unwrap();
    assert_eq!(hits.albums[0].release.browse_id, "MPREwest");
    assert!(hits.tracks.is_empty() && hits.artists.is_empty());
    request.query = "unknown title".into();
    assert!(request.finish(Err(anyhow::anyhow!("offline"))).is_err());
}

#[test]
fn exact_matches_beat_likes_and_unrelated_hits_keep_provider_order() {
    let liked = song("preferred", "Oceans Apart", "Noon");
    let request = SearchRequest {
        query: "Ocean".into(),
        liked: vec![liked.clone()].into(),
        ..Default::default()
    };
    let catalog = SearchResults::from_tracks(vec![
        liked,
        song("other", "Solid", "Day"),
        song("match", "Ocean", "Dawn"),
        song("known", "Orange", "Noon"),
    ]);
    assert!(!request.needs_mixed_search(&catalog));
    assert!(request.needs_mixed_search(&SearchResults::default()));
    let results = request.finish(Ok(catalog)).unwrap();
    let ids: Vec<_> = results.tracks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["match", "preferred", "other", "known"]);
}

#[test]
fn typo_tolerance_is_bounded_and_unicode_safe() {
    for name in ["froest", "foret", "foriest", "foräst"] {
        assert!(one_edit("forest", name));
    }
    assert!(!one_edit("forest", "forces"));
    assert_eq!(Query::new("one").matches("Owe", ""), Relevance::Related);
    assert_eq!(Query::new("faevr").matches("Faver", ""), Relevance::Fuzzy);
    assert_eq!(Query::new("++").matches("++", ""), Relevance::Literal);
    assert_eq!(Query::new("++").matches("Other", ""), Relevance::Related);
}

#[test]
#[ignore = "queries live YouTube Music metadata"]
fn live_artist_search() {
    use crate::{
        core::network::NetClient, library::catalog::Catalog, playback::stream::USER_AGENT,
    };
    let catalog = Catalog::new(NetClient::new(USER_AGENT).unwrap());
    for name in ["Nala Sinephro", "Skee Mask", "Arooj Aftab"] {
        let hits = catalog
            .search(SearchRequest {
                query: name.into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.sections()[0], SearchSection::Artists, "{name}");
        assert_eq!(normalize(&hits.artists[0].name), normalize(name));
        assert!(
            hits.tracks
                .iter()
                .any(|t| t.credit_names().any(|n| normalize(n) == normalize(name))),
            "no song credits for {name}"
        );
    }
}

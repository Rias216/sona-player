#![cfg(any(target_os = "android", target_os = "ios"))]

#[path = "../../src/mixes/audience.rs"]
#[allow(dead_code)]
mod audience;
#[cfg(target_os = "android")]
mod audio;
#[cfg(target_os = "ios")]
use ios as audio;
#[cfg(target_os = "ios")]
#[path = "../../src/mixes/tempo.rs"]
mod mixes;
mod commands;
mod resume;
#[cfg(target_os = "android")]
mod controller;
#[cfg(target_os = "android")]
mod blend;
mod autoplay;
#[cfg(all(target_os = "android", feature = "benchmark"))]
mod benchmark;
#[path = "../../src/social/sync.rs"]
#[allow(dead_code)]
mod device_sync;
#[path = "../../src/playback/dsp.rs"]
#[allow(dead_code)]
mod dsp;
#[path = "../../src/social/profile.rs"]
#[allow(dead_code)]
mod friend_profile;
mod history;
#[path = "../../src/playback/lyrics_data.rs"]
#[allow(dead_code)]
mod lyrics_data;
mod media;
#[path = "../../src/mixes/metadata.rs"]
#[allow(dead_code)]
mod mix_metadata;
#[path = "../../src/mixes/ranking.rs"]
#[allow(dead_code)]
mod ranking;
mod social;
#[path = "../../src/social/transport.rs"]
#[allow(dead_code)]
mod transport;
mod ui;
#[path = "../../src/playback/waveform.rs"]
mod waveform;
mod waveform_sampler;

#[allow(dead_code)]
mod catalog {
    include!("../../src/library/catalog.rs");

    #[derive(Clone, Serialize, Deserialize)]
    pub(crate) struct HomeRelease {
        pub id: String,
        pub title: String,
        pub artist: String,
        pub cover: String,
        pub single: bool,
    }

    impl Catalog {
        pub(crate) fn new_releases(&self) -> Result<Vec<HomeRelease>> {
            let response =
                self.post_innertube("browse", json!({"browseId": "FEmusic_new_releases_albums"}))?;
            let mut albums = Vec::new();
            walk_album_hits(&response["contents"], &mut HashSet::new(), &mut albums);
            let mut counts = [0; 2];
            let mut releases = Vec::new();
            for hit in albums {
                let single = hit.release.subtitle.starts_with("Single");
                let count = &mut counts[usize::from(single)];
                if *count >= 10 || hit.release.thumbnail.is_empty() {
                    continue;
                }
                *count += 1;
                releases.push(HomeRelease {
                    id: hit.release.browse_id,
                    title: hit.release.title,
                    artist: hit.artist,
                    cover: hit.release.thumbnail,
                    single,
                });
            }
            ensure!(!releases.is_empty(), "No new releases available");
            Ok(releases)
        }
    }
}
#[path = "../../src/library/downloads.rs"]
#[rustfmt::skip]
mod downloads;
#[path = "../../src/core/network.rs"]
#[rustfmt::skip]
#[allow(dead_code, unexpected_cfgs, deprecated)]
mod network;
#[path = "../../src/library/playlist_import.rs"]
#[rustfmt::skip]
mod playlist_import;
#[path = "../../src/playback/stream.rs"]
#[rustfmt::skip]
#[allow(dead_code)]
mod stream;

mod core {
    pub(crate) use super::network;
}

mod library;

mod playback;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;

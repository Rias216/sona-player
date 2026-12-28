# Sona architecture

Sona has two Rust entry points. [Desktop](src/main.rs) targets Windows and
macOS. The [mobile crate](android/src/lib.rs) supports Android and iOS. It
includes shared Rust sources by path. A change to a shared module reaches both
builds, while each app owns its UI, lifecycle, and platform integration.

```mermaid
flowchart TD
    Desk["Desktop GPUI · Desk"] --> Search["Search workers"]
    Mobile["Mobile GPUI · Sona"] --> Search
    Search --> Catalog["Catalog · provider requests and parsing"]
    Catalog --> Rank["SearchRequest · merge and rank"]
    Library["Library snapshots and download metadata"] --> Rank
    Rank --> Results["SearchResults · ordered sections"]
    Results --> Desk
    Results --> Mobile

    Desk --> Player["Rust player · Windows, macOS, iOS"]
    Mobile -->|iOS| Player
    Mobile -->|Android| Service["PlaybackService · Media3"]
    Player --> Resolver["Resolver · per-upload cache and in-flight work"]
    Service -->|JNI| Resolver
    Player --> Local["Offline files"]
    Service --> Local
    Resolver --> Sources["Source validation · AAC and HLS"]
    Resolver -->|Unavailable upload| Match["Recording match"]
    Match --> Catalog
    Match -->|Different upload ID| Resolver
    Catalog --> Net["NetClient · HTTP, TLS and connection pools"]
    Sources --> Net
    Resolver --> Stream["ActiveStream or HLS URL"]
    Stream --> Engine["Native decoder, media player or Android bridge"]
    Local --> Engine
```

## Where to make changes

| Concern | Owner | Boundary |
| --- | --- | --- |
| Desktop lifecycle and events | [startup](src/core/app/startup.rs), [Desk](src/core/app.rs), [UI](src/ui) | Starts workers, applies current results, owns navigation, queue and artist page state. |
| Mobile lifecycle | [Mobile UI](android/src/ui.rs), [media adapter](android/src/media.rs), [iOS host](ios) | Owns screens, saved data and system playback controls. |
| Catalog and library | [Catalog](src/library/catalog.rs), [collection](src/library/collection.rs), [downloads](src/library/downloads.rs) | Parses metadata, manages local snapshots and stores offline audio by upload ID. |
| Search relevance | [Search](src/library/search.rs) | Combines remote results and local matches on the worker. Both UIs render the same section order. |
| Playback lifecycle | [Player](src/playback/player.rs), [Android service](android/app/src/main/java/app/sona/player/PlaybackService.java) | Maintains position, playback intent, callbacks and source lifetime. Android passes the queue item metadata through [JNI](android/src/android_media.rs). |
| Stream resolution | [Stream](src/playback/stream.rs), [source selection](src/playback/source.rs), [recording matching](src/playback/recording.rs) | Separates cache and byte transport, provider validation and alternate upload selection. |
| Audio output | [Engine](src/playback/engine.rs), [MP4](src/playback/mp4.rs), [DSP](src/playback/dsp.rs), [Android audio](android/src/audio.rs) | Decodes, processes and outputs audio through native backends or Media3. |
| Discovery and social | [Mixes](src/mixes), [social](src/social) | Generates recommendations and manages profiles, device sync, sharing and listening rooms. |
| Network and updates | [Network](src/core/network.rs), [updates](src/core/update.rs) | Provides shared transport, connection reuse and request timeouts. Desktop update logic lives separately. |

## From a keystroke to a result

1. The UI debounces input and submits a request ID, query and library snapshot
   through a bounded queue. Late results cannot replace a newer query. Local
   preferences remain on the device.
2. Track links and playlist links follow their own paths and keep their order.
   Text queries fetch filtered catalog sections concurrently. The optional
   `artist:`, `song:` and `album:` prefixes narrow the output. Song credits
   can supply a missing artist or album even in a filtered search.
3. For queries of at least three characters without a strong match, the worker
   can make one additional unfiltered request for top cards and mixed results.
   Entries merge by provider ID. A failed catalog request can still return
   matching library entries, marked as library-only.
4. Literal names, normalized names and compact spellings outrank weaker
   matches. Combined title and artist queries work in either order. The
   matcher allows one edit or adjacent transposition in one query word of at
   least five characters. Likes, follows and plays break relevance ties.
   Unrelated results retain provider order. Each text section is capped at
   50 items. Desktop artist pages use case-sensitive provider IDs when known.

## From a play request to audio

1. The player checks offline audio first. Online requests for the same upload
   share in-flight work. The resolver checks memory and disk startup data
   before requesting fresh playback information.
2. The provider must report a playable status and the requested upload ID.
   Transient connection failures and selected server errors get one retry
   during session and player lookup. Sona tries up to two distinct direct
   AAC URLs per response, preferring
   default audio, non-DRC and higher bitrate. It can then open an audio-only
   HLS rendition. An invalid initial MP4 response fails before caching.
3. For a sign-in, age or unavailable response, playback looks up the recording
   using queue metadata and, when needed, public metadata for the exact ID.
   It searches songs first, then mixed results if needed. The normalized title
   and primary artist must match. Conflicting artist IDs disqualify a candidate.
   Known durations must agree within one thirtieth of the original duration,
   clamped to two through six seconds. Missing duration requires matching
   artist IDs. Live and remix labels remain part of the title.
4. At most two distinct alternative IDs are tried. Each must independently
   pass provider validation. A failed candidate cannot start a second search.
   New retry attempts are gated by elapsed time. The queue retains the
   selected ID, while cache entries use the ID of the actual source.
   Downloads, waveform scans and speculative warmups stay tied to the
   requested upload.
5. The Rust player uses generation numbers to ignore obsolete callbacks.
   A rejected cached or expired stream gets one fresh resolve at the current
   playback position. Android uses its own generation and releases stale
   bridge tokens. The bridge exposes byte ranges over loopback for platform
   decoders that need a URL.

## Verification

Run `cargo test --locked` on a desktop host. The standard suite includes a
network smoke test and two playback fixtures that need an audio endpoint.

| Command | What it checks |
| --- | --- |
| `cargo test --locked discovery_first_result` | First section and first ID across 16 fixed queries in [search_cases.rs](src/library/search_cases.rs). |
| `cargo test --locked live_artist_search -- --ignored` | Three live catalog metadata searches and their artist credits. Results can vary by region and catalog availability. |
| `cargo test --locked playback::stream` | Synthetic provider replies, alternate uploads, failed ranges, startup cache and a local HTTP bridge. |
| `cargo check --locked --manifest-path android/Cargo.toml --target aarch64-linux-android` | Shared Rust sources and Android adapters with an Android cross compiler and sysroot configured. |

The fixed query set exercises known failure cases. It does not estimate
population-wide search accuracy. The resolver tests simulate access decisions
and use synthetic audio data. They cannot establish availability of a
particular upload on a listener's account or network.

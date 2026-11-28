# Performance benchmark

Run the Windows profiling build on an interactive desktop with an audio output device. Install Python with `pywin32` and put FFmpeg on PATH. Install `windows-capture>=2,<3`, NumPy and Pillow to enable window captures and pixel comparisons.

```powershell
cargo build --locked --release --target x86_64-pc-windows-msvc --features profiling
python -B benchmark.py target/x86_64-pc-windows-msvc/release/sona.exe --output .bench/profile
```

Keep copies of both profiling executables when comparing builds. Use the same desktop, display mode and power plan throughout. Run the comparisons one at a time. The runner alternates launch order between repetitions and uses fresh app data on each launch. Disk and shader caches are left at the operating system's normal settings.

```powershell
python -B benchmark.py .bench/before.exe .bench/after.exe --output .bench/comparison --repeats 5 --frames 32 --seconds 4
python -B benchmark.py .bench/before.exe .bench/after.exe --output .bench/visual --repeats 1 --capture
python -B benchmark.py .bench/before.exe .bench/after.exe --output .bench/motion --theater fluid-drift fluid-liquid fluid-wave fluid-ripple aurora-liquid prism-ripple orbit-wave motion-no-art --repeats 3 --frames 32 --seconds 4
python -B benchmark.py .bench/before.exe .bench/after.exe --output .bench/live --theater fluid-liquid --live
```

Choose a fresh output directory and set `--tracks` to vary the seeded library and queue size. `--frames` sets the number of redraws to request while testing each page. `--seconds` sets the window for steady-state sampling. The equalizer is enabled for WAV and fragmented AAC playback. Use `--no-eq` for an equalizer-off control. `--theater` accepts several looks in a single invocation, including all eight backdrops and the controls for glow, hidden artwork, static artwork and reduced motion.

After an interruption, rerun the same command with `--resume`. Completed runs with matching settings and executable hashes are reused. Retries keep the unfinished run's data for diagnosis.

The theater runs use bundled cover art and a multitone signal with bass transients and a varying loudness envelope. The fast-motion looks set a six-second motion period, maximum depth, and audio reactivity. They cover the Drift, Liquid, Wave and Ripple morphs at display cadence in both windowed and fullscreen theater. The fullscreen forced-draw phase also measures the artwork-off control at a comparable draw rate. With `--capture`, each fast-motion look saves two fullscreen frames during playback and verifies that the artwork region changes. Paused captures use a fixed seek position for comparing builds.

## Workloads

| Area | Measurements and checks |
| --- | --- |
| Startup and idle | New process, isolated library and downloads, recommendation and station generation, embedded fonts and covers, first acknowledged frame, settled idle |
| Navigation and rendering | Page-open latency and forced redraws across the primary pages, album and artist details, settings tabs, menu and sidebar. Long search, album, queue, liked and playlist collections also get scroll samples. |
| Library and discovery | Like changes verified against the saved file, offline download removal verified on disk, endless queue generation |
| Audio and lyrics | WAV and offline AAC startup and steady playback, minimized playback, seek, pause and resume, mini lyrics, windowed and fullscreen theater, and lyrics appearance controls |
| Live services | With `--live`, run real search, start and sustain streaming, open artist and album details, fetch lyrics, run the theater with the streamed track, and wait for a completed download |

The fixture suite blocks external requests at the network client's connection boundary. Startup still constructs the real player, network client, workers and views. Live runs enable the background services and measure live requests through completion. Their latency depends on server responses, network conditions and cache state. Keep them separate from fixture comparisons.

Playback phases sample the audio engine clock and record reported buffering transitions. The fixture run fails if playback stalls, changes tracks or reports buffering in a steady interval. The runner also checks lyric progression and fullscreen state. `--capture` saves the top, middle and bottom of long lists, key library pages and the paused theater at a fixed seek position. Compare images in separate runs from the timed measurements because capture activity can affect GPU clocks.

## Reading results

- `profile.json` retains per-run samples, phase times, scope deltas, display and viewport, executable hash and assertions. `events.jsonl` contains the app's output. On NVIDIA hosts, `gpu-clocks.csv` logs the driver, performance state and clocks.
- Process CPU time combines Windows user and kernel time across threads. Short phases can quantize to zero milliseconds, so the benchmark also records process cycles. CPU percentages are relative to one logical CPU. Named scopes record completed calls, elapsed time including waits, and thread cycles. Parent scopes include their children, and background calls can complete in a later phase. The engine and framework work outside those scopes remains in the process total. [Microsoft process times](https://learn.microsoft.com/windows/win32/api/processthreadsapi/nf-processthreadsapi-getprocesstimes), [Microsoft process cycle counts](https://learn.microsoft.com/en-us/windows/win32/api/realtimeapiset/nf-realtimeapiset-queryprocesscycletime)
- GPU time is the change in the Windows GPU Engine Running Time counter for Sona's PID. Reports preserve each adapter and engine separately. Engine-ms adds occupied time across engines, which can run concurrently. If the boundary snapshots show missing or reset instances, the raw sample retains available engine deltas and the summary excludes that sample from its GPU totals. [Microsoft WDDM GPU engine overview](https://devblogs.microsoft.com/directx/gpus-in-the-task-manager/)
- UI latency includes IPC, waiting for the display scheduler and submitting the draw. It ends when the app acknowledges the frame on the UI thread. The displayed image can arrive later. Startup uses a separate process launch and the first requested frame acknowledgment. A settle period precedes the steady page and idle measurements.
- `summary.json` contains per-build medians and ranges, per-engine GPU deltas, frame counts and redraw rates, and p50 and nearest-rank p95 response latency. Most UI p95 values pool many frame samples. Startup and single-action p95 values have one sample per launch. Capture comparisons include the percentage of RGB pixels that differ and their mean and maximum channel errors.

## Findings and measured changes

The measurements below used Windows 11, a Ryzen 5 2600 and an RTX 5060 at 1920 × 1080 and 75 Hz. The baseline includes Astra's track-list virtualization and the current Windows compatibility work. Both executables use the same release profile and benchmark probes.

### Playback and navigation

The fixture comparison used three completed before-and-after pairs with 512 tracks, 32 redraws per page and four-second steady intervals. This pass compares the transport, cover and library-index changes. Raw samples are in `.bench/comparison`.

| Workload | CPU ms before → after | GPU engine-ms before → after | Redraws before → after |
| --- | ---: | ---: | ---: |
| WAV playback | 2,265.6 → 218.8 | 263.4 → 53.0 | 300 → 29 |
| Offline AAC playback | 2,031.3 → 328.1 | 221.2 → 50.8 | 301 → 46 |
| Mini lyrics | 2,078.1 → 437.5 | 98.7 → 23.4 | 300 → 33 |
| Minimized playback | 62.5 → 62.5 | 0.0 → 0.0 | 0 → 0 |
| Queue scroll | 390.6 → 312.5 | 22.1 → 22.9 | 32 → 32 |

The transport used to invalidate the entire window whenever playback was active. It now schedules around half-pixel movement of the seek indicator and the next time label or lyric change. Hover, scrubbing and seek corrections retain animated updates. WAV process CPU fell 90.3% and GPU engine time fell 79.9%. The pooled UI p95 across 2,958 samples per build moved from 16.63 to 16.33 ms. Timed local playback advanced with zero reported buffering in the completed intervals.

Album and artist pages were rescanning and normalizing the saved library on each draw. They now reuse the ordered indexes until the library is edited. Artwork lookups reuse completed assets and keep the existing cache eviction policy. Windows process cycles fell 12% for the Artists page and 13% for a stationary Queue across these runs. Short CPU-time buckets were noisy. WASAPI fill and media decoding together accounted for about 50 million scoped cycles during a four-second AAC window in the baseline, compared with about 7.1 billion process cycles.

### Animated theater

The baseline shaped 120 lines and visited 240 lyric canvases across the first two frames of the windowed theater. The windowed follow view now shapes and mounts 11 on open with default settings, and one in one-line mode. It keeps outgoing rows during a nearby line transition and centers a distant seek immediately. Synced lyrics follow the playback clock. Plain lyrics and timing correction retain full text access.

In the moving-artwork captures, more than 94% of the sampled artwork region changed in every one of the tested Fluid cases. Six paused and post-seek screenshot pairs covering default, wrapped and one-line lyrics differed by at most one level in any 8-bit channel. The complete paired motion launches retained approximately 75 draws per second with artwork enabled. Raw motion measurements and images are in `.bench/motion-ab` and `.bench/lyric-visual`.

| Fullscreen, three-second intervals | Matched launches per build | CPU ms before → after | GPU engine-ms before → after |
| --- | ---: | ---: | ---: |
| Fluid with Liquid morph | 1 | 1,000.0 → 562.5 | 64.5 → 70.3 |
| Prism with Ripple morph | 2 | 804.7 → 609.4 | 65.9 → 64.7 |
| Orbit with Wave morph | 2 | 867.2 → 578.1 | 66.6 → 67.8 |

Fullscreen Liquid cost approximately 0.28 GPU engine-ms per forced draw in the baseline. The artwork-off control still used approximately 0.18 engine-ms at a comparable draw rate. This isolates a substantial graphics cost from the artwork and tint passes, with the remaining scene contributing most of the GPU time. The 90% target would require about 0.028 engine-ms per draw for this workload. The current Windows GPUI backend composites the full scene on each draw, including when it can reuse CPU paint commands.

A stationary glyph-view cache lowered fullscreen glyph paints by about one third. Fullscreen process CPU rose from 711 to 797 ms across two paired trials, so the cache was reverted. The 90% target was reached for WAV playback CPU time and remains unmet for sustained GPU work and animated theater CPU time.

# Performance benchmark

Build the Windows release with named profiling scopes, then run the benchmark from an interactive Windows desktop with a working audio output device. Python needs pywin32, and FFmpeg must be on PATH. The optional window captures use windows-capture 2.x.

```powershell
cargo build --locked --release --features profiling
python benchmark.py target/release/sona.exe --output .bench/profile
```

For comparisons, keep copies of the two profiling executables. The runner alternates their order across independent process launches. Each launch gets a fresh temporary library, the same seeded playlists and artwork, a generated 44.1 kHz WAV, and a fragmented AAC download. Both audio paths use the configured equalizer. Sona's ordinary background services run during the measurements. An idle desktop, the same display settings, and the same power mode help keep comparisons repeatable.

```powershell
python benchmark.py .bench/before.exe .bench/after.exe --output .bench/comparison --capture
```

The output directory must have unused run names. Use `--frames` for the number of requested redraws per UI workload, `--seconds` for the playback and idle windows, and `--tracks` for library and queue size. Add `--live` to exercise the external search, artist, streaming and download services. The generated audio and seeded pages can run independently of live service availability. Normal application builds compile out the named probes.

Each run saves raw application events and a JSON profile. Startup runs from process creation through the first frame callback. Page workloads request redraws, and the scrolling workloads also change the scroll position. Playback and idle workloads allow the app to schedule its own frames. The summary shows median total process CPU and GPU engine time across launches and the nearest-rank p95 of command-to-frame-callback latency. This latency includes IPC and display scheduling. The profiler also records the viewport, scroll offset, playback state, executable hash, and individual latency samples.

Process CPU time sums Windows user and kernel time across Sona's threads. GPU engine time is the delta of Windows GPU Engine Running Time for this PID, in milliseconds, retained separately for each adapter and engine. Engines can overlap. CPU scopes count calls, elapsed nanoseconds including waits, and scheduled thread cycles. Parent scopes include child scopes. Scope totals describe completed calls and can span a phase boundary when background jobs finish. The machine-readable results retain each phase and run so that slow samples, idle behavior, and run-to-run variation can be inspected.

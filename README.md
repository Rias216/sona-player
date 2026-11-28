# Sona

Sona is a desktop music player for Windows, built in Rust with GPUI. It plays
streamed YouTube audio, downloaded/local files and a local library, with a
GPU-rendered interface, lyrics, Discord presence and offline downloads.

This repository produces a **portable, self-contained `sona.exe`**: no
installer, application-side DLLs or Visual C++ Redistributable are required.
Windows system DLLs, media components and display/audio drivers remain required.

## Requirements

| Component | Minimum | Notes |
| --- | --- | --- |
| OS | Windows 10 version 1803 (build 17134), x64 | Windows 11 is supported. Older Windows versions are not. |
| CPU | Any x86-64 CPU | The release targets the baseline x86-64 instruction set. Crypto code selects AES/AVX/AVX2 implementations at runtime. |
| GPU | Direct3D 11 feature level 10.1 with compute/structured-buffer support | A usable DXGI-enumerated adapter and supported graphics driver are required. No custom software-rendering fallback is included. |
| Audio | A default WASAPI render endpoint | Bluetooth/USB devices are fine. |
| Codec | Windows Media Foundation AAC decoder | Included with normal Windows 10/11. Windows **N** editions need the [Media Feature Pack](https://support.microsoft.com/windows/media-feature-pack-for-windows-n-editions). |
| Network | Internet access for streaming, search, artwork and lyrics | Downloaded/local playback works offline. |
| Runtime | None | The Visual C++ runtime is linked statically. |

The API compatibility floor is Windows 10 1803; this is not a claim that every
Windows release has been tested. Current local validation uses Windows 11 x64.
Native ARM64, x86, Windows 7/8, Linux, macOS, Wine and Server Core are not
validated distribution targets. The executable is unsigned; Windows
SmartScreen may warn on first launch. Sign the binary with an Authenticode
certificate before public distribution.

## Run

For a normal installation, run `Sona-<version>-win64-setup.exe`. It installs
per user under `%LOCALAPPDATA%\Programs\Sona`, adds a Start Menu shortcut and
an Apps uninstall entry, and offers an optional desktop shortcut. No administrator
rights are requested. Re-running setup uses the same installation identity.
Uninstall preserves library data, downloads and settings in `%LOCALAPPDATA%\Sona`.

For the portable ZIP:

1. Copy the release folder anywhere (for example `C:\Tools\Sona`).
2. Run `sona.exe`.

The application stores its data in:

```
%LOCALAPPDATA%\Sona
```

`library.json` holds playlists, liked/recent tracks, search history and player/UI
preferences. `downloads\` holds offline audio and track metadata, `visitor.json`
and `startup-v1\` hold streaming caches, and `logs\sona.log` holds diagnostics.
Temporary library/download writes and lock files stay beside their data files
in this AppData tree. The executable/installer directory is not used for mutable
user files. Benchmark/test runs use explicit isolated data-directory overrides.

Set `SONA_DATA_DIR` to use a different directory. On first run, an existing
`%LOCALAPPDATA%\MusicDesk\library.json` is migrated automatically. To uninstall,
delete the application folder and `%LOCALAPPDATA%\Sona`; the portable version
creates no installation registry entries or services.

## Compatibility diagnostics

Run the headless self-check before deploying to a new machine:

```powershell
.\sona.exe --compat-check
```

It writes `%LOCALAPPDATA%\Sona\compat-report.json` and prints a JSON report.
Set `SONA_COMPAT_REPORT` to choose another path. Exit code `0` means all
required checks passed.

Useful environment variables:

| Variable | Purpose |
| --- | --- |
| `SONA_DATA_DIR` | Override the application data directory. |
| `SONA_COMPAT_REPORT` | Path for the `--compat-check` JSON report. |
| `SONA_COMPAT_ALLOW_NO_GPU` | Downgrade a missing GPU to a warning (headless CI). |
| `SONA_COMPAT_ALLOW_NO_AUDIO` | Downgrade a missing audio endpoint to a warning (headless CI). |
| `SONA_COMPAT_ALLOW_NO_MEDIA` | Explicitly waive unavailable Media Foundation for N-edition UI tests. |
| `SONA_NO_DIALOG` | Suppress error dialogs; use with automated tests. |

The report covers the Windows build, CPU features, required system DLLs,
loaded VC++ runtimes (the PE import test is authoritative for static CRT), Direct3D adapters, audio endpoint,
Media Foundation availability, TLS initialization, writable data directory and
embedded assets.

Crash and startup errors are written to
`%LOCALAPPDATA%\Sona\logs\sona.log`.

### Common issues

- **No window / graphics error** — install the current display driver from your PC or GPU manufacturer.
  VMs and RDP sessions need a usable enumerated Direct3D adapter.
- **No sound** — make sure Windows has a default playback device. Windows N
  editions also need the Media Feature Pack.
- **Playback fails for one track** — the stream may be region-restricted,
  removed, or use a codec the OS decoder cannot handle.
- **Network errors** — Sona contacts YouTube and its `*.googlevideo.com` media CDN, `i.ytimg.com`, LRCLIB and
  MusicBrainz. A proxy or firewall must allow HTTPS to those hosts.

## Building

Prerequisites:

- Rust 1.97.1 (pinned by `rust-toolchain.toml`) (`x86_64-pc-windows-msvc`).
- Visual Studio 2022 Build Tools with the MSVC C++ workload.
- Windows 10/11 SDK, including `rc.exe` and `fxc.exe`.

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc
```

Build details:

- `.cargo/config.toml` enables the static CRT (`+crt-static`), removing
  `VCRUNTIME140.dll` and the UCRT API-set imports.
- `build.rs` embeds the icon, application manifest and version resource. It
  finds `rc.exe` through `RC`, `WindowsSdkDir`, the standard SDK directories,
  `PATH` or `llvm-rc.exe`. Debug builds can skip resources; release builds fail
  unless `SONA_SKIP_RESOURCES=1` is set.
- The manifest declares Windows 10 compatibility, Per-Monitor V2 DPI,
  `asInvoker` execution and Common-Controls v6.
- `mfplat.dll` (Media Foundation) is delay-loaded and checked before use.
  The UI can open without it; audio playback needs the Media Feature Pack.
- GPUI is the unmodified `gpui = 0.2.2` crate from crates.io, pinned by
  `Cargo.lock`; there is no local fork or source patch. Its Windows ICU DLL
  requirement is satisfied by supported Windows installations.
- GPUI's shader compiler is a build-time dependency only. If `fxc.exe` is not on
  PATH, set `GPUI_FXC_PATH` to the compiler from your installed Windows SDK.
  The published crate also checks SDK 10.0.26100.0's default installation path.

For a profiling build:

```powershell
cargo build --release --features profiling
python benchmark.py target/release/sona.exe --output .bench/profile
```

See `PERFORMANCE.md` for the benchmark methodology.

## Compatibility testing

`scripts/compat-test.ps1` checks the import table, runs `--compat-check`, and
optionally launches and closes the UI:

```powershell
.\scripts\compat-test.ps1 -Launch
```

For a clean-machine test, use Windows Sandbox (Windows 10/11 Pro, Enterprise or
Education). The launcher generates an absolute-path configuration from the checked-in
template, maps the release and scripts read-only, and saves reports to the host:

```powershell
.\scripts\run-sandbox.ps1 -OutDir .compat-sandbox/hardware
# Close the first sandbox before starting a second fresh instance.
.\scripts\run-sandbox.ps1 -Offline -OutDir .compat-sandbox/offline
```

Inspect `test.log`, `exit-code.txt` (must be 0), `imports.json` and
`compat-report.json` in each output directory. Sandbox audio absence is an
explicit waiver. No SDK, Python, FFmpeg, VC++ redistributable or network download
is needed by the test. Run the same `compat-test.ps1 -Launch` on clean VMs to
validate older OS builds; Sandbox uses the host's Windows generation.

Headless CI can run:

```powershell
.\scripts\compat-test.ps1 -AllowNoAudio
```

`-AllowNoMedia` is reserved for the expected missing-codec case on Windows N.
Normal runs fail if the AAC decoder cannot initialize and configure.
The UI launch test requires an interactive desktop and is not suitable for
GitHub-hosted runners.

## Packaging

```powershell
.\scripts\package.ps1 -Zip
# Build both distribution formats using Inno Setup 6.7.4:
.\scripts\package.ps1 -Zip -Installer
```

This builds the release, copies the executable and documentation into
`dist\Sona-<version>-win64\`, collects font and Rust dependency licenses, and
writes `SHA256SUMS.txt`. The executable is the only runtime file required.
The installer embeds that same checked release folder, including third-party
licenses; setup checks prerequisites before installing and preserves audio/graphics quality.
Install Inno Setup 6.7.4 on the build machine or pass `-Iscc <path>`.
Setup has a stable application ID, Windows 10 1803 minimum, x64-compatible
architecture check, upgrade/repair support and an uninstaller. It checks Windows
ICU and Media Foundation components, runs the EXE's graphics/AAC diagnostics
before installation, and permits a temporarily disconnected audio endpoint.
On Windows N without media components, interactive setup offers Microsoft
installation instructions for the Media Feature Pack. This OS feature may need
administrator rights and a restart; rerun setup afterward. Unsupported graphics
requires a manufacturer driver update or compatible hardware. No VC++ or legacy
DirectX redistributable is needed. Missing ICU requires Windows Update/repair. Sign both the
application and setup before public release; the generated files are unsigned.

On a clean Windows snapshot, test installer installation, same-version repair,
shortcuts, installed EXE hash, diagnostics and uninstall/data preservation:

```powershell
.\scripts\installer-test.ps1 -Setup .\dist\Sona-0.1.0-win64-setup.exe `
  -ExpectedExe .\dist\Sona-0.1.0-win64\sona.exe -Launch
```

This test refuses to run over an existing installed Sona and uses a unique test
folder and verifies the normal Start Menu shortcut. Add `-AllowNoAudio` only on images without an audio
endpoint. Upgrades from older published versions require an additional snapshot
test once such versions exist. The portable and installed application share
the default data directory; use `SONA_DATA_DIR` for isolated profiles.

## Portability audit

Sona uses the published GPUI crate without vendored source or compatibility
patches. Static CRT linking, embedded assets, per-user installation and diagnostics
remain in place. Prerequisites are checked instead of maintaining a custom GPUI
backend. Windows, media components and drivers must provide the required APIs.

| Dependency | Distribution behavior |
| --- | --- |
| Rust crates, ring C/assembly, compression, image codecs and SVG renderer | Linked into the EXE. No Python, FFmpeg, yt-dlp, Node, OpenSSL, Vulkan, CUDA or DirectX SDK installation required. Python/FFmpeg are benchmark tools only. |
| `kernel32`, `ntdll`, `advapi32`, `ole32`, `oleaut32`, `shell32`, `user32`, `gdi32`, `comctl32`, `imm32` | Windows loader, threads, COM, shell, controls and windowing. Inbox components; never copy these DLLs beside the EXE. |
| `d3d11`, `dxgi`, `dcomp`, `dwmapi`, `dwrite`, `icuuc` | Windows graphics, compositor and text. GPUI needs DXGI factory 6, Windows ICU, DirectWrite factory 5/in-memory font loading, feature level 10.1 with structured buffers, and multisampled rendering. Device creation alone does not prove UI rendering. |
| `avrt`, audio COM/WinRT services | WASAPI shared-mode audio, default render endpoint, Windows Audio service and working device driver. Low-latency IAudioClient3 is attempted with a legacy fallback. WinRT MediaPlayer handles fallback/local media. |
| `mfplat` plus AAC decoder COM component | Delay-loaded; initialization and AAC-LC configuration are checked by diagnostics. N editions need the Media Feature Pack for functional playback. Local format support follows installed Windows codecs. |
| `bcrypt`, `bcryptprimitives`, `ws2_32`, Windows API-set contracts | Entropy and networking. HTTPS uses rustls/ring and embedded Mozilla roots. Enterprise roots installed only in the Windows trust store are not automatically trusted by Sona's client; that client does not implement proxy auto-discovery. |
| `nvapi64.dll`, `amd_ags_x64.dll` | GPUI optionally probes vendor driver libraries for hardware information. Absence is tolerated; these are not bundled or required to render. |
| Fonts and artwork | All 29 font faces, SVG icons/logo, demo JPEGs, seed JSON and release HLSL bytecode are compiled in. No runtime source-tree or SDK path is used. System fallback fonts remain relevant for CJK, emoji and unsupported glyphs. |

`imports.json` from each compatibility test records the actual direct and delay
imports and executable hash. The test rejects VC++/UCRT imports and unreviewed
non-system DLL names. Windows components can themselves load UCRT or drivers;
their presence in a running process does not establish a direct app dependency.

Baseline x64 code uses SSE2, with no global AVX/AVX2/FMA requirement. Crypto and
image dependencies may contain newer instruction variants selected at runtime.
Packaging rejects Rust flag overrides; repository flags select `target-cpu=x86-64`.
Validate dispatch on an older physical CPU or a full-system VM with AVX/AVX2/FMA
masked. Sandbox commonly exposes host CPU instructions and cannot establish this.

State, downloads, caches and logs use the selected data directory. User-selected
local media paths remain machine-specific. MusicDesk migration copies library
JSON; it does not relocate old media. Compiler paths are build-time only.
No missing literal icon references were found; missing `include_bytes!` assets
fail compilation. Remote artwork and live services still require networking.

The API floor follows upstream GPUI's use of [DXGI factory 6](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_6/nn-dxgi1_6-idxgifactory6),
which requires Windows 10 1803. [Windows ICU](https://learn.microsoft.com/en-us/windows/win32/intl/international-components-for-unicode--icu-)
is supplied by the OS. [Media Feature Pack](https://support.microsoft.com/windows/experience/platform-variants/media-feature-pack-for-windows-n)
is an optional Windows component on N editions. An installer cannot add missing
OS interfaces or make an unsupported GPU driver compatible through a generic
DirectX redistributable.

### Clean-image acceptance matrix

Use a fresh standard-user Windows installation/snapshot for each row, copy only
the package and scripts, leave the app folder read-only, and run PowerShell 5.1
`compat-test.ps1 -Exe <path> -OutDir <unique-results> -Launch`. Retain binary hash,
OS build, reports, display/audio driver versions and console log. Install no
developer tooling or redistributable first.

| Environment | Required acceptance |
| --- | --- |
| Windows 10 1803 x64 VM | API floor: diagnostics and UI pass; use an isolated network or offline snapshot. |
| Windows 10 22H2 and Windows 11 x64 | Hardware diagnostics/UI, Unicode path, 100/150/200% DPI; local/downloaded playback offline; search, stream, download and lyrics online. |
| Fresh Sandbox, vGPU enabled | `run-sandbox.ps1`: imports, AAC probe and isolated EXE UI pass. Missing audio endpoint is explicitly waived. |
| Fresh Sandbox, network disabled, vGPU enabled | `run-sandbox.ps1 -Offline`: fonts, artwork and diagnostics work offline when an adapter is available. |
| Windows N without Media Feature Pack | Setup blocks installation and offers Microsoft instructions. For portable UI-only diagnosis, use `-AllowNoMedia -Launch`. Install the pack, restart, and rerun setup without waivers. |
| AVX/AVX2/FMA-masked VM or older CPU | Diagnostics, image/font rendering, AAC/local playback and TLS work with those instructions unavailable. |
| RDP / virtual display | Open, resize, change DPI, reconnect and play audio; audio redirection needs an endpoint. |

Observe text, artwork, effects and antialiasing; window-lifetime checks do not
certify visual correctness or audible output. Use existing `benchmark.py` and
`PERFORMANCE.md` for generated WAV/AAC playback and performance comparisons on
the same machine, driver and build flags.

Clean Windows 10, N-edition and CPU-masked results remain unverified until run on
those images. The development host has Windows 11 build 26100 and no Sandbox;
host tests are not clean-image certification. Toolchain and lockfile pin source
inputs; record SDK/MSVC versions too. Bit-for-bit builds are not guaranteed.

## Privacy and network use

Sona has no telemetry. It stores library data, caches and logs locally. Network
requests are made to:

- `music.youtube.com` and `www.youtube.com/youtubei/*` for search, metadata and
  streaming;
- `*.googlevideo.com` and playlist-supplied CDN hosts for media delivery;
- `i.ytimg.com` for artwork;
- `lrclib.net` for lyrics;
- `musicbrainz.org` for artist metadata;
- a local loopback HTTP bridge (`127.0.0.1`, ephemeral port) used to hand
  streamed audio to Windows Media Foundation.

Discord Rich Presence is optional and uses the local Discord IPC named pipe.
Sona is not affiliated with YouTube, Discord, LRCLIB or MusicBrainz. Respect
the terms of service of the services you use.

## Licenses

Sona's own source code is not licensed by this document; add the project's
chosen license before publishing source or binaries.

Bundled fonts are licensed under the SIL Open Font License 1.1; license texts
are in `assets/fonts` and in the release's `licenses/fonts` directory. GPUI is
Apache-2.0. Third-party Rust crate licenses are collected by
`scripts/collect-licenses.ps1` into `licenses/`.

The bundled demo artwork is included so the built-in demo content renders
offline. Album artwork may be copyrighted; confirm you have redistribution
rights, or replace `assets/covers` and `assets/home` with licensed artwork,
before publishing a public release.

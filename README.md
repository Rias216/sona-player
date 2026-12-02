# Sona

Sona is a desktop music player for Windows, built in Rust with GPUI. It plays
streamed YouTube audio, downloaded/local files and a local library, with a
GPU-rendered interface, lyrics, Discord presence and offline downloads.

This repository produces a **portable, self-contained `sona.exe`**, with an
optional Windows installer. Windows system DLLs, media components and
display/audio drivers remain required.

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

Double-click `build-and-run.bat` to build and launch Sona. The batch window
prints the full path to `target\x86_64-pc-windows-msvc\release\sona.exe` and
stays open while Sona runs. You can run that executable directly or copy it
to a folder of your choice.

The application stores its data in:

```
%LOCALAPPDATA%\Sona
```

`library.json` holds playlists, liked/recent tracks, search history and player/UI
preferences. `downloads\` holds offline audio and track metadata, `visitor.json`
and `startup-v1\` hold streaming caches, and `logs\sona.log` holds diagnostics.
Temporary library/download writes and lock files stay beside their data files
in this AppData tree. The executable directory is not used for mutable
user files.

Use **+** in **Your Library** to open the playlist pop-out. Choose **New playlist**
or **Import**. To import, paste a public Spotify or YouTube Music playlist link
and select **Import**. The progress bar shows when Sona is loading or matching
tracks. If entries will be skipped, review the count before saving. Select
**Open playlist** to view the saved playlist. Spotify imports match up to 100
entries from Spotify’s public preview against YouTube Music.

## Friends and Listen Together

Turn on **Friends and Listen Together** in **Settings → Integrations**, then
open **Profile → Friends**. Each person enables the feature on their own
device. One person copies their friend code and sends it to the other, who
pastes it in Sona. The first person accepts the request.

Friends can see each other’s current or last played track, recent listens,
listening activity, top tracks, artists and genres, profile images, and
collection summaries. Sona caches the last synced profile so it can still
be viewed while a friend is offline. Turning Friends off stops syncing.

Right-click a song and choose **Send to a friend**. Pick a friend and add an
optional message, image or animated GIF. Your friend can open the share from
**Notifications** and play the song in Sona. Queued shares send when Sona
reconnects.

Choose **Start session** to open a room, or **Invite to listen together** on
a friend’s card or profile. Invite several friends to the same room. The
person holding the baton controls the song, play/pause, and seeking for
everyone. Choose **Open room** to view the listening circle, then select a
listener’s avatar to give them the baton. Playback pauses while they pick
a song. If the DJ leaves, the baton returns to the host. Each person’s
player needs access to the song.

Choose **Share session** to copy a link. Anyone with the link can join while
the room is open. They choose **Join via link**, then **Join session**. Sona
also accepts the link as a launch argument. The link expires when the host
ends the room. Participants can see each other’s session display names and
the room’s playback. Joining by link leaves friend lists and profiles private.

The feature is off by default. Sona stores the Friends identity locally
under the current Windows user and uses multiple public Nostr relays for
end-to-end encrypted updates. You need Internet access and a reachable
relay. Setup requires no account, hosting or port forwarding. Relays
can see connection and recipient metadata. Audio files and the full local
library stay on your device.

## Data location

Set `SONA_DATA_DIR` to use a different directory. On first run, an existing
`%LOCALAPPDATA%\MusicDesk\library.json` is migrated automatically. Remove a
portable copy by deleting its application folder, or remove an installed copy
from Windows Settings. Delete `%LOCALAPPDATA%\Sona` separately if you also want
to remove your library and downloads.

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
- GPUI 0.2.2 is vendored under `vendor/gpui`. Sona's Windows renderer skips
  clearing the swap chain when the first quad paints the entire target with
  an opaque solid color. Supported Windows installations provide the ICU DLL
  GPUI uses.
- GPUI's shader compiler is a build-time dependency only. If `fxc.exe` is not on
  PATH, set `GPUI_FXC_PATH` to the compiler from your installed Windows SDK.
  The published crate also checks SDK 10.0.26100.0's default installation path.

## Building the installer and ZIP

Install Inno Setup 6 and double-click `build-installer-and-zip.bat`. For a
custom compiler location, set `ISCC_PATH` to the full path to `ISCC.exe`.
The batch file builds the release and writes both packages to `dist\`, using
the version in `Cargo.toml`.

- `Sona-<version>-win64-setup.exe` installs Sona for the current user.
- `Sona-<version>-win64.zip` contains `sona.exe` and its accompanying notices
  and license files. Extract the ZIP to use the portable copy.

## Portability audit

Sona vendors GPUI 0.2.2 for a Windows rendering optimization. The application
links the CRT statically and embeds its assets. Windows, media components and
drivers provide the required system APIs.

| Dependency | Distribution behavior |
| --- | --- |
| Rust crates, ring C/assembly, compression, image codecs and SVG renderer | Linked into the EXE. No Python, FFmpeg, yt-dlp, Node, OpenSSL, Vulkan, CUDA or DirectX SDK installation required. |
| `kernel32`, `ntdll`, `advapi32`, `ole32`, `oleaut32`, `shell32`, `user32`, `gdi32`, `comctl32`, `imm32` | Windows loader, threads, COM, shell, controls and windowing. Inbox components; never copy these DLLs beside the EXE. |
| `d3d11`, `dxgi`, `dcomp`, `dwmapi`, `dwrite`, `icuuc` | Windows graphics, compositor and text. GPUI needs DXGI factory 6, Windows ICU, DirectWrite factory 5/in-memory font loading, feature level 10.1 with structured buffers, and multisampled rendering. Device creation alone does not prove UI rendering. |
| `avrt`, audio COM/WinRT services | WASAPI shared-mode audio, default render endpoint, Windows Audio service and working device driver. Low-latency IAudioClient3 is attempted with a legacy fallback. WinRT MediaPlayer handles fallback/local media. |
| `mfplat` plus AAC decoder COM component | Delay-loaded; initialization and AAC-LC configuration are checked by diagnostics. N editions need the Media Feature Pack for functional playback. Local format support follows installed Windows codecs. |
| `bcrypt`, `bcryptprimitives`, `ws2_32`, Windows API-set contracts | Entropy and networking. HTTPS uses rustls/ring and embedded Mozilla roots. Enterprise roots installed only in the Windows trust store are not automatically trusted by Sona's client; that client does not implement proxy auto-discovery. |
| `nvapi64.dll`, `amd_ags_x64.dll` | GPUI optionally probes vendor driver libraries for hardware information. Absence is tolerated; these are not bundled or required to render. |
| Fonts and artwork | All 29 font faces, SVG icons/logo, demo JPEGs, seed JSON and release HLSL bytecode are compiled in. No runtime source-tree or SDK path is used. System fallback fonts remain relevant for CJK, emoji and unsupported glyphs. |

Baseline x64 code uses SSE2, with no global AVX/AVX2/FMA requirement. Crypto and
image dependencies may contain newer instruction variants selected at runtime.
Repository flags select `target-cpu=x86-64`.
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
are in `assets/fonts`. GPUI is
Apache-2.0. Third-party Rust crate licenses are collected by
`scripts/collect-licenses.ps1` into `dist/licenses/`.

The bundled demo artwork is included so the built-in demo content renders
offline. Album artwork may be copyrighted; confirm you have redistribution
rights, or replace `assets/covers` and `assets/home` with licensed artwork,
before publishing a public release.

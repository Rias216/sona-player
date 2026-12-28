<p align="center">
  <img src="assets/logo.svg" alt="" width="90">
</p>

<h1 align="center">Sona</h1>

<p align="center">
  <strong>A native music player for Windows, macOS, and Android with personal mixes, synced lyrics, and shared rooms.</strong><br>
  Stream, build a library you can take offline, and see how you listen.
</p>

<p align="center">
  <a href="#lyrics-theater">Lyrics Theater</a> ·
  <a href="#listening-profiles">Profiles</a> ·
  <a href="#listen-together">Listen Together</a> ·
  <a href="#send-a-song">Song sharing</a> ·
  <a href="#settings-and-themes">Themes</a> ·
  <a href="#quick-start">Quick start</a>
</p>

## Home and discovery

![Sona Home with pinned playlists, personal mixes, radio stations, and recent albums.](assets/screenshots/home.webp)

**Home** puts your playlists, recent albums, and radio stations within
reach. **Daily Mixes** draw on your likes and listening history. Start
**Endless Shuffle** to keep the queue going as you listen and skip, or
open **Discovery Radio** to explore.

Press **Ctrl+K** on Windows or **⌘K** on macOS to find songs, artists, and albums. Use **Your Library → +**
to create a playlist or import a public Spotify or YouTube Music playlist.
The track menu lets you queue a song or save it in **Downloads** for offline
playback.

Search by name, by song and artist in either order, or by a guest artist.
Use `artist: Nala Sinephro`, `song: Soft Orbit`, or `album: Indigo Snow`
to narrow the results. Search also checks likes, recent plays, playlists,
downloads, and followed artists. During a catalog outage, library matches
can still appear. Offline playback still requires a downloaded copy.

If an upload needs sign-in or age verification, Sona automatically looks for
a matching public upload. The original song stays in your queue and history.
If Sona cannot find a confident playable match, it reports the failure.

On Android, use the Search and Library tabs to find music, follow artists, or
review and save an imported playlist. Open Now Playing to manage the queue or
cycle into Endless Shuffle.

## Lyrics Theater

![Lyrics Theater midway through Hozier’s The Parting Glass with synced lyrics over the Aurora backdrop.](assets/screenshots/lyrics-theater.webp)

Press **Ctrl+Shift+L** on Windows or **⌘⇧L** on macOS during playback to open Theater. When synced lyrics
are available, the current line follows the song against a backdrop drawn
from the cover art. Choose another lyric version, adjust timing for the
track, or go full screen.

## Listening profiles

![Profile Overview with weekly activity, an hourly listening heatmap, and a genre breakdown.](assets/screenshots/profiles.webp)

Open your profile from the top bar to see what you listen to and when.
**Overview** brings together listening time, a habit heatmap, genre
breakdowns, rankings, and recent plays. Each card can be reordered or
resized. Switch between 7 days, 30 days, and all time to see how your
listening changes.

## Sync devices

On Windows or macOS, go to **Settings → Integrations → Device Sync** and select
**Link device**. To link two computers, choose **Copy pairing code** on the
first computer and **Paste pairing code** on the second. The second computer
uses the first computer’s Friends identity and profile artwork.

To link Android, open **Profile → Sync devices** and tap **Scan QR code**.
You can also transfer the pairing code manually. Pairing codes expire after
five minutes. Each device syncs with one linked device at a time.

Linked devices share playlists, liked songs, listening history and time, your
display name, desktop profile artwork, and Friends approvals. Update both apps
to sync playlists and liked songs. Collection edits and deletions sync in both
directions when the devices are online. Android also lets you choose local
profile artwork through the system image picker. Both apps use your existing
Friends identity to update profiles for approved friends. Open both apps online
to complete the first sync.

When two devices edit the same playlist before syncing, the latest edit wins.

On Android, open **Now Playing** or **Lyrics Theater** and use the device
picker to switch between your phone and the linked desktop. The player
shows the selected device’s track and controls. When both devices play
independently, each qualified play counts and the profile adds the listening
time from both.

## Listen Together

![A Listen Together session showing the current song, three listeners, and a queue of suggested tracks.](assets/screenshots/listen-together.webp)

Start a room from **Profile → Friends** and invite friends or share the
session link. Sona syncs playback across the room. Listeners can suggest
songs, and the host can pass the DJ baton so someone else can choose what
plays next.

To add friends, enable **Friends and Listen Together** under **Settings → Integrations**
on each device. Exchange a friend code and accept the
request. Friends uses a local identity and encrypted updates over Nostr
relays.

On Android, open **Profile → Friends** to enable Friends and find
**Listen Together**. Start a room, invite an approved friend, or paste a room
link. Use a song’s menu to suggest it to the room or send it to a friend with
a note, highlight, and optional image.

## Send a song

![Send to a friend with a selected highlight from Kavinsky’s Nightcall, a recipient, and a message.](assets/screenshots/send-a-song.webp)

Right-click a track and choose **Send to a friend**. Drag across the
waveform to pick the part you want them to hear, then add a note, image,
or GIF. The recipient can open the song and jump to the highlight from
**Notifications**.

## Settings and themes

![Appearance settings showing the Sona, Dark, and Custom themes, with a saved red accent and violet tint selected.](assets/screenshots/settings-themes.webp)

**Appearance** lets you choose Sona, Dark, or Custom, set your colors,
change the interface font, and arrange the sidebar. **Lyrics Theater**
settings cover typography, backdrop, and motion. In **Audio & EQ**, you
can tune six parametric bands, normalize loudness, or add short transitions
with **Song Blend**.

On Android, the gear opens **Audio & EQ**, **Appearance**, and
**Lyrics Theater** settings. Theme presets and share codes work across
platforms.

*Captured at 1404 × 690 using saved appearance and theater settings.
The gallery uses a sample library and demo listeners.*

## Quick start

Get the [latest Sona release](https://github.com/Rias216/sona-player/releases/latest).

- **Windows x64.** Run the installer, or extract the portable ZIP and open
  `sona.exe`. Press **Ctrl+K** to find a song and start listening.
- **macOS 13 or later.** When Mac downloads are available, choose the
  `macos-arm64.dmg` for Apple Silicon or `macos-x86_64.dmg` for Intel. Open
  the disk image, drag **Sona** to **Applications**, and press **⌘K** to search.
- **Android.** Download the `arm64-v8a.apk` from a release with Android assets and install it on an ARM64 device
  running Android 8.0 or later. Open **Search** to find music.

<details>
<summary>Windows requirements and troubleshooting</summary>

Sona targets x64 Windows 10 version 1803 or later and Windows 11. It
requires a Direct3D 11 adapter at feature level 10.1 or later with
compute and structured-buffer support, a default WASAPI audio device,
and the Windows Media Foundation AAC decoder. Windows N editions need
the Media Feature Pack for audio decoding. Internet access is used for
streaming, search, artwork, lyrics, and Friends.

Run the compatibility check from PowerShell to verify the graphics,
audio, media, and data-directory requirements.

```powershell
.\sona.exe --compat-check
```

The check prints a JSON report and writes it to
`%LOCALAPPDATA%\Sona\compat-report.json`. Set `SONA_COMPAT_REPORT` to
choose another path. A zero exit code means the required checks passed.
Startup and crash diagnostics are in `%LOCALAPPDATA%\Sona\logs\sona.log`.
For a missing graphics adapter or audio endpoint, check your display
driver, Windows audio device, and media components first.

</details>

<details>
<summary>macOS requirements and troubleshooting</summary>

Sona uses Metal for the interface, Core Audio for sound output, Audio Toolbox
for AAC decoding, and AVFoundation for fallback streams. Run the compatibility
check from Terminal after copying Sona to Applications.

```bash
/Applications/Sona.app/Contents/MacOS/sona --compat-check
```

The report is in `~/Library/Application Support/Sona/compat-report.json` and
startup diagnostics are in `~/Library/Application Support/Sona/logs/sona.log`.
Builds with an ad-hoc signature may prompt for approval in Privacy & Security.
[Apple's guide to opening downloaded apps](https://support.apple.com/en-us/102445)

</details>

<details>
<summary>Library storage and network use</summary>

Sona saves playlists, likes, listening history, and preferences in
`library.json` and offline songs in `downloads` under the application data
directory. Windows uses `%LOCALAPPDATA%\Sona` and can migrate `library.json`
from `%LOCALAPPDATA%\MusicDesk` on first run. macOS uses
`~/Library/Application Support/Sona`. Set `SONA_DATA_DIR` to use a different
location. Windows DPAPI and macOS Keychain protect the local Friends identity.

Sona contacts YouTube Music and YouTube media and artwork hosts for
catalog and playback, LRCLIB for lyrics, and MusicBrainz and ListenBrainz
for discovery metadata. Discord Rich Presence uses local Discord IPC.
Friends is opt-in. Paired devices exchange encrypted profile, listening and Friends data.
Offline audio files stay on your device.
Public Nostr relays can see connection and recipient metadata.

</details>

See the [architecture map](ARCHITECTURE.md) for the shared Rust modules,
platform adapters, search ranking, playback recovery, and test commands.

<details>
<summary>Building and packaging from source</summary>

Install the pinned Rust toolchain from `rust-toolchain.toml`, Visual
Studio Build Tools with the MSVC C++ workload, and the Windows SDK with
`rc.exe` and `fxc.exe`. Then build for Windows x64.

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc
```

The executable is written to
`target\x86_64-pc-windows-msvc\release\sona.exe`. Sona uses Rust and
vendored GPUI, embeds its interface assets, and links the Visual C++
runtime statically. `build-and-run.bat` builds and launches Sona from
the checkout.

Run `build-installer-and-zip.bat` to build the installer and portable ZIP.
If Inno Setup 6 is missing, the launcher uses WinGet to install it for the
current user. Without WinGet, install Inno Setup 6 manually.
Set `ISCC_PATH` to point to a custom Inno Setup compiler. To package a
local build with the updater disabled, run `& .\scripts\package.ps1 -UpdateUrl ''`.
These packages go in `dist\unsigned`. [Third-party notices](THIRD_PARTY_NOTICES.md)

On macOS, install Xcode with the Metal compiler, the pinned Rust toolchain, and
PowerShell 7.3 or later. Run the packaging script on the target architecture.

```bash
pwsh -File scripts/package-macos.ps1
```

The script writes an architecture-specific DMG to `dist/`. Build output is in
`target/<target>/release/sona`. Use `-Target x86_64-apple-darwin` or
`-Target aarch64-apple-darwin` to select a Rust target explicitly.

### Desktop releases from GitHub Actions

The [Desktop workflow](.github/workflows/desktop.yml) builds and tests Windows
x64, macOS Intel, and macOS Apple Silicon on native runners. Pushes, pull
requests, and manual runs produce downloadable Actions artifacts. To publish,
update `Cargo.toml` and `Cargo.lock`, then push the matching `v<version>` tag.
If `package.metadata.release-version` is set in `Cargo.toml`, use that label
for the tag. Signed manifests retain the numeric package version for older
installations.
The workflow publishes the Windows installer and portable ZIP alongside both
Mac disk images after the matrix passes.

For Developer ID signing and Apple notarization on tagged runs, configure
`SONA_MACOS_CERTIFICATE_P12` (base64-encoded Developer ID Application certificate
and private key), `SONA_MACOS_CERTIFICATE_PASSWORD`, `SONA_MACOS_APPLE_ID`,
`SONA_MACOS_APP_PASSWORD` (app-specific password), and `SONA_MACOS_TEAM_ID` as
GitHub Actions secrets. When these are absent, macOS packages use an ad-hoc
signature. [Apple's notarization documentation](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)

The workflow runs the compatibility report from the unpacked Windows ZIP and
both mounted disk images. It verifies the Mac binary architecture, the macOS
13.0 deployment target in both the executable and bundle, the bundle signature,
native AAC decoding, and embedded assets. It also checks the Windows installer
when the runner has a compatible Direct3D device. The reports record missing
GPU or audio endpoints, and the workflow skips the playback fixtures that
require an audio endpoint when none is available.

Testing on physical Macs is still needed for interactive rendering and
shortcuts, the system eyedropper, Keychain prompts across upgrades, Gatekeeper
on a clean install, live Discord and phone pairing, audio device switching,
playback latency, and frame pacing. The hosted jobs use macOS 15 and Windows
Server 2022. Startup on macOS 13 and 14 and Windows 10 needs a separate check.

### Publishing in-app updates

Set `SONA_UPDATE_KEY_PKCS8` in GitHub Actions to the base64-encoded PKCS#8
version of the ECDSA P-256 update signing key. Tagged builds embed its public key
and publish signed manifests alongside the packages. Windows uses `latest.json`.
Mac builds use `latest-macos-x86_64.json` and `latest-macos-arm64.json`. Existing
installations verify manifests with the key embedded in their build. Each new
latest release needs to carry the manifests its predecessors use.

For a non-exportable Windows CNG key, package on the original signing machine
from the commit being tagged. Run `scripts/package.ps1` with `-ReleaseTag`
set to the version tag. Create a GitHub Release draft for that tag with the
full commit SHA as its target, and attach the installer, portable ZIP, and
`latest.json`. After the tag's matrix passes, the workflow uses those Windows
files and adds the Mac disk images and any Mac manifests before publishing.

For local Windows packaging, create a CNG release signing key on the first run.

```powershell
& .\scripts\package.ps1 -CreateUpdateKey
```

For subsequent releases, run `build-installer-and-zip.bat` or
`& .\scripts\package.ps1` from the same Windows account. Packaging keeps
the signing key in that account's Windows CNG key store and embeds its
public key in Sona. Installed copies use that key to verify later releases.

When publishing manually, attach the manifest from the same packaging run as
the installer. The manifest points to the exact release tag. Pass `-ReleaseTag`
if a manual release uses a tag other than `v<version>`.

Sona checks the release marked **Latest** on GitHub shortly after launch and
every six hours. It compares the GitHub tag with the installed release label
and verifies the platform download with GitHub's SHA-256 digest. If the build
includes an update public key, it also verifies the release's signed manifest.
If verification data is unavailable, **Notifications** links to the GitHub
release. Otherwise it offers **Download**, shows progress, and lets the user
choose **Restart Sona** after verification on Windows. This works for per-user
installs and portable folders the user can write to. On macOS, choose
**Open Disk Image** after verification and replace the installed app from the
mounted image. Setup logs to `%LOCALAPPDATA%\Sona\logs\update-setup.log` by
default. For a separate release channel, set `SONA_UPDATE_URL` to its manifest
URL and `SONA_UPDATE_KEY_NAME` to its signing key name. Local test feeds can
use `http://127.0.0.1`.

</details>

## Android device benchmarks

Connect an authorized ADB device and install Python 3.11 or later. The
runner uses the Android Gradle wrapper, SDK and NDK, and `cargo-ndk`. It
selects the physical device when exactly one is connected. Use `--serial`
to select a particular device.

```powershell
python scripts/benchmark-android.py --trace
python scripts/benchmark-android.py --suite library --workload extreme --trace
python scripts/benchmark-android.py --baseline-apk .bench/baseline.apk --iterations 3 --trace
```

The optimized APK installs as **Sona Benchmark** with its own library and
playback fixtures. The runner keeps the device awake, sets portrait
orientation for measurements, and restores the device settings afterward.
`--refresh max` requests and verifies the panel's highest refresh rate.
`--backend` and `--present` let you compare rendering configurations.

Use the `core`, `library`, `playback`, or `full` suite with a stock,
realistic, or extreme library. The full suite drives screen transitions,
touch scrolling and flings, IME edits, settings, and offline playback.
Runs save raw SurfaceFlinger presentations, input and UI state timestamps,
and per-scenario distributions under `.bench/`. `--trace-processor`
adds native phase timings from Perfetto. `--screenshots` captures the app
surface for comparison. `--cold-launch` records Android's uninstrumented
Activity launch time.

<p align="center">
  <img src="assets/logo.svg" alt="" width="90">
</p>

<h1 align="center">Sona</h1>

<p align="center">
  <strong>A native music player for Windows and Android with personal mixes, synced lyrics, and shared rooms.</strong><br>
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

Press **Ctrl+K** to find songs, artists, and albums. Use **Your Library → +**
to create a playlist or import a public Spotify or YouTube Music playlist.
The track menu lets you queue a song or save it in **Downloads** for offline
playback.

On Android, use the Search and Library tabs to find music, follow artists, or
review and save an imported playlist. Open Now Playing to manage the queue or
cycle into Endless Shuffle.

## Lyrics Theater

![Lyrics Theater midway through Hozier’s The Parting Glass with synced lyrics over the Aurora backdrop.](assets/screenshots/lyrics-theater.webp)

Press **Ctrl+Shift+L** during playback to open Theater. When synced lyrics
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

## Sync phone and PC

On Windows, open **Settings → Integrations → Sync phone and PC** and
select **Link phone** to display a pairing QR code. On Android, open
**Profile → Sync devices** and tap **Scan QR code** to scan the screen.
You can also copy or paste a manual pairing code if needed. Pairing codes
expire after five minutes.

Linked devices share listening history and time, your display name, Windows
profile artwork, and Friends approvals. Android also lets you choose local
profile artwork through the system image picker. Both apps use your existing
Friends identity to update profiles for approved friends. Open both apps online
to complete the first sync.

On Android, open **Now Playing** or **Lyrics Theater** and use the device
picker to switch between **This phone** and **Windows PC**. The player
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
**Lyrics Theater** settings. Theme presets and share codes work across both
platforms.

*Captured at 1404 × 690 using saved appearance and theater settings.
The gallery uses a sample library and demo listeners.*

## Quick start

Get the [latest Sona release](https://github.com/Rias216/sona-player/releases/latest).

- **Windows x64.** Run the installer, or extract the portable ZIP and open
  `sona.exe`. Press **Ctrl+K** to find a song and start listening.
- **Android.** Download and install the `arm64-v8a.apk` on an ARM64 device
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
<summary>Library storage and network use</summary>

Sona saves playlists, likes, listening history, and preferences in
`%LOCALAPPDATA%\Sona\library.json`. Offline songs live in `downloads`
under that directory. Set `SONA_DATA_DIR` to use a different location.
On first run, Sona can migrate the library JSON from
`%LOCALAPPDATA%\MusicDesk`.

Sona contacts YouTube Music and YouTube media and artwork hosts for
catalog and playback, LRCLIB for lyrics, and MusicBrainz and ListenBrainz
for discovery metadata. Discord Rich Presence uses local Discord IPC.
Friends is opt-in. Paired devices exchange encrypted profile, listening and Friends data.
Offline audio files stay on your device.
Public Nostr relays can see connection and recipient metadata.

</details>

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

Install Inno Setup 6 to package the per-user installer and portable ZIP.
Set `ISCC_PATH` to point to a custom Inno Setup compiler. To package a
local build with the updater disabled, run `& .\scripts\package.ps1 -UpdateUrl ''`.
These packages go in `dist\unsigned`. [Third-party notices](THIRD_PARTY_NOTICES.md)

### Publishing in-app updates

Release builds use the signed `latest.json` asset from the public
[`Rias216/sona-player` GitHub release](https://github.com/Rias216/sona-player/releases/latest).
On the Windows release machine, create the release signing key on the
first packaging run.

```powershell
& .\scripts\package.ps1 -CreateUpdateKey
```

For subsequent releases, run `build-installer-and-zip.bat` or
`& .\scripts\package.ps1` from the same Windows account. Packaging keeps
the signing key in that account's Windows CNG key store and embeds its
public key in Sona. Installed copies use that key to verify later releases.

Increase the version in `Cargo.toml` and keep `Cargo.lock` in sync. Create a
draft GitHub release tagged `v<version>` and attach all three files from
the same packaging run in `dist`.

- `Sona-<version>-win64-setup.exe`
- `Sona-<version>-win64.zip`
- `latest.json`

Publish the draft as the latest stable release. The signed manifest points
to the installer at the exact release tag. If you use a tag such as `1.0.2`,
pass `-ReleaseTag 1.0.2` when packaging. Builds installed before the GitHub
feed was enabled need a one-time manual upgrade using the installer or ZIP.

Sona checks shortly after launch and every six hours. **Notifications** offers
**Download**, shows progress, and lets the user choose **Restart Sona** after
verification. This works for per-user installs and portable folders the user
can write to. Setup logs to `%LOCALAPPDATA%\Sona\logs\update-setup.log` by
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

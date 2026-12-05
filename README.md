<p align="center">
  <img src="assets/logo.svg" alt="" width="90">
</p>

<h1 align="center">Sona</h1>

<p align="center">
  <strong>A Windows music player for discovering, collecting, and sharing music.</strong><br>
  Stream from YouTube Music, save songs for offline listening, and get to know your listening habits.
</p>

![Sona Home with pinned playlists, three Daily Mixes, radio stations, and recent albums while a song plays](assets/screenshots/home.webp)

## Lyrics Theater

Open **Lyrics Theater** with **Ctrl+Shift+L** while a song is playing. When
synced lyrics are available, Sona follows the current line against an
animated, artwork-based backdrop. Pick a lyric version or adjust timing for
a song. **Settings → Lyrics Theater** controls the player-bar lyric preview,
presets, typography, blur, and motion.

![Lyrics Theater playing Amazing Grace with synced lyrics over the Aurora backdrop](assets/screenshots/lyrics-theater.webp)

## Listening Overview

Open your profile from the top bar to see your listens, unique tracks and
artists, and time spent listening. **Overview** puts your activity curve,
hour-by-hour listening habits, genre breakdown, top tracks, top artists, and
recent history on one screen. Switch between 7 days, 30 days, and all time.
Reorder and resize the cards to put the most relevant ones first.

![Profile Overview with listening activity, a habit heatmap, genre breakdown, and track and artist rankings](assets/screenshots/overview.webp)

## Mixes, radio, and your library

**Home** puts playlists, recent favorites, and stations within reach.
**Daily Mixes** draw on your likes and listening history.
**Shuffle Transitions** puts
familiar tracks into sequences you hear less often, and **Endless Shuffle**
keeps the queue going as you listen and skip. Open **Radio** for Night Drive,
a station based on your listening, or Discovery Radio.

![A Daily Mix in the Custom theme with a violet background tint and red accent](assets/screenshots/daily-mix-custom.webp)

Search for a song, artist, or album, then like tracks, follow artists, or
drag songs into order in the queue. Use **Your Library → +** to create a
playlist or import a public Spotify or YouTube Music playlist. Review
matched tracks and any skipped entries before saving. Choose **Download**
from a track’s menu to keep it available in **Downloads** offline.

## Listen Together

Start a room from **Profile → Friends**. Invite friends or send a session
link so others can join while the room is open. Sona keeps playback in
sync, listeners can suggest songs, and the host can pass the DJ baton so
someone else can choose tracks, pause, or seek for the room.

Right-click a track and choose **Send to a friend**. Select a highlight on
the song’s waveform and add a message, image, or GIF. The recipient can
open the share from **Notifications**.

Enable **Friends and Listen Together** in **Settings → Integrations** on
each device. Exchange a friend code and accept the request to share
listening activity and profile summaries. Sona uses a local identity and
end-to-end encrypted updates over Nostr relays.

## Sound and appearance

Use **Audio & EQ** to set a six-band parametric EQ, enable loudness
normalization, and blend track transitions with **Song Blend**. Optional
Discord Rich Presence lives in **Integrations**.

Under **Appearance**, choose **Sona**, **Dark**, or **Custom**. Pick an
accent for Dark or set both the accent and background tint in Custom.
Choose an interface font, collapse the sidebar to icons, or reorder its
shortcuts.

| Dark theme · Audio & EQ | Custom theme · Appearance |
| --- | --- |
| [![Audio and Equalizer settings with a saved coral accent on the Dark theme](assets/screenshots/audio-dark.webp)](assets/screenshots/audio-dark.webp) | [![Appearance settings showing the saved accent and background tint on the Custom theme](assets/screenshots/appearance-custom.webp)](assets/screenshots/appearance-custom.webp) |

*Captured at 1404 × 690 with Figtree, the saved Dark and Custom colors,
and the saved Aurora theater look. The library and listening history show
sample data.*

## Quick start

1. Run the Windows installer, or extract the portable ZIP and open
   `sona.exe`. To launch from a source checkout, use `build-and-run.bat`
   after installing the build tools below.
2. Press **Ctrl+K** to find music. Play a track, then use **Like**,
   **Add to playlist**, or **Download** to save it.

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
Friends is opt-in. The local library and audio files stay on your device.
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
runtime statically.

Install Inno Setup 6 and run `build-installer-and-zip.bat` to build the
per-user installer and portable ZIP under `dist`. Set `ISCC_PATH` to
point to a custom Inno Setup compiler. Bundled dependencies and artwork
credits are documented separately. [Third-party notices](THIRD_PARTY_NOTICES.md)

</details>

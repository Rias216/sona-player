<p align="center">
  <img src="assets/logo.svg" alt="" width="90">
</p>

<h1 align="center">Sona</h1>

<p align="center">
  <strong>A native Windows music player with personal mixes, synced lyrics, and shared rooms.</strong><br>
  Stream, build a library you can take offline, and see how you listen.
</p>

<p align="center">
  <a href="#lyrics-theater">Lyrics Theater</a> ·
  <a href="#listening-profiles">Profiles</a> ·
  <a href="#listen-together">Listen Together</a> ·
  <a href="#send-a-song">Song sharing</a> ·
  <a href="#settings-and-themes">Themes</a> ·
  <a href="#feather-app-lab">Feather App Lab</a> ·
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

*Captured at 1404 × 690 using saved appearance and theater settings.
The gallery uses a sample library and demo listeners.*

## Feather App Lab

Run Sona alongside other Windows apps on a private desktop in
[Feather App Lab](https://github.com/Rias216/feather#test-windows-apps-in-app-lab).

![Feather App Lab desktop with Sona Home and a text editor open side by side.](assets/screenshots/feather-app-lab.webp)

## Quick start

1. Run the Windows installer, or extract the portable ZIP and open
   `sona.exe`. To launch from a source checkout, use `build-and-run.bat`
   after installing the build tools below.
2. Press **Ctrl+K** to find a song and start listening.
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

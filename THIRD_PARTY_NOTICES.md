# Third-party notices

Sona includes or links the following third-party components. This file is a
summary; the license collector writes full license texts under `dist/licenses/`.

## Application framework

**GPUI 0.2.2** — Copyright Zed Industries, Inc. — Apache License 2.0.
Sona vendors the crates.io release with a Windows render-target clear optimization.
Its license is collected into `dist/licenses/gpui-0.2.2` with the other Rust dependency
licenses.

## Fonts

The following fonts are embedded in the executable under the SIL Open Font
License 1.1. The license texts are in `assets/fonts` and must accompany redistributed copies.

| Font | Files |
| --- | --- |
| Inter | `assets/fonts/inter_otf`, `assets/fonts/inter_ttf`, `assets/fonts/OFL-Inter.txt` |
| Roboto | `assets/fonts/Roboto-Variable.ttf`, `assets/fonts/roboto_ttf/` (static instances of the bundled variable font), `assets/fonts/OFL-Roboto.txt` |
| Figtree | `assets/fonts/figtree_ttf`, `OFL.txt` |
| Geist | `assets/fonts/geist_otf`, `OFL.txt` |
| Instrument Sans | `assets/fonts/instrument_ttf`, `OFL.txt` |
| Plus Jakarta Sans | `assets/fonts/jakarta_ttf`, `OFL.txt` |
| Onest | `assets/fonts/onest_ttf`, `OFL.txt` |

SIL Open Font License 1.1: https://openfontlicense.org/

## Rust crates

Sona links many Rust crates under MIT, Apache-2.0, BSD, ISC, Zlib, Unicode and
compatible licenses. The exact set is pinned by `Cargo.lock`. Run

```powershell
.\scripts\collect-licenses.ps1
```

to regenerate `dist/licenses/INDEX.md` and copy each crate's license and notice
files. The index records the SPDX license expression and the files shipped by
each crate.

## Platform components

Sona uses Windows system components (Direct3D 11, DirectComposition, DirectWrite,
WASAPI, Media Foundation, WinRT and Windows cryptographic primitives). These are part of
Windows and are not redistributed with Sona. The Windows SDK is used only at
build time; no SDK files are shipped.

On macOS, Sona links the system AppKit, Metal, Core Audio, Audio Toolbox,
AVFoundation, and Security frameworks. Xcode and its SDK are used at build time.

## Artwork and demo content

The built-in demo tracks and their artwork are included so the interface
renders offline. Album artwork and track metadata may be copyrighted or subject
to service terms; they are not covered by the font or crate licenses above.
Before a public release, confirm you have redistribution rights or replace the
demo assets in `assets/covers`, `assets/home`, `assets/night-drive.jpg` and the
JSON seed files.

Sona is not affiliated with YouTube, Discord, LRCLIB or MusicBrainz.

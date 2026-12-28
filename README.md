<p align="center">
  <img src="assets/logo/256.png" alt="Rova" width="88">
</p>

<h1 align="center">Rova</h1>

<p align="center">
  A fast, native YouTube desktop client for Windows built with Rust.<br>
  No browser tabs, no ads, no tracking — with Ambient Light, SponsorBlock, DeArrow, Return YouTube Dislike, and built-in downloading.
</p>

<p align="center">
  <a href="#screenshots">Screenshots</a> ·
  <a href="#features">Features</a> ·
  <a href="#performance">Performance</a> ·
  <a href="#building">Building</a> ·
  <a href="#contributing">Contributing</a> ·
  <a href="#credits">Credits</a>
</p>

> Forked from [Stream-Tube-Desktop](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop) by **Avaneesh-Inamdar**, extensively fixed, redesigned, and tuned for Windows.

---

## Screenshots

### Home Page
Clean 4-column grid, redesigned full-height sidebar with Material Symbols Rounded icons, and topic filter chips.

![Rova Home Page](assets/showcase/home.png)

### Live Stream & Ambient Light
Real-time **Ambient Light** behind the player alongside a translucent **Live Chat** panel with Top/All filtering.

![Rova Live Stream with Ambient Light](assets/showcase/live-ambient.png)

### Playlist Queue & Ambient Light
Seamless playlist playback with a collapsible queue panel, **Oswald** watch-page titles, and color-matched ambient glow.

![Rova Playlist Queue with Ambient Light](assets/showcase/playlist-ambient.png)

### Low Memory & Borderless PiP
Running a video with Ambient Light **plus** a borderless Picture-in-Picture window on Windows (`i5-1135G7`, `8 GB RAM`):

![Rova RAM Usage and Borderless PiP](assets/showcase/ram-pip.png)

---

## Features

**Ad-Free Native Playback**
- Plays streams directly through **libmpv** — no pre-roll, mid-roll, or overlay ads
- Built-in **SponsorBlock** automatically skips sponsors, intros, outros, and self-promotions
- Built-in **DeArrow** and **Return YouTube Dislike** support
- Optional **Audio only** mode with seamless native **Loop** playback

**Player & Controls**
- **Ambient Light**: real-time blurred color glow around the video player
- **Borderless Picture-in-Picture**: always-on-top floating PiP window with hover-only controls
- **Arrow-key seek pill**: shows directly on the progress bar dot in progress-bar-only mode
- **Media keys**: full Windows Play/Pause and Previous/Next track key support

**Navigation & Profiles**
- **Multi-tab browsing** with independent tab playback and **per-tab search bar state**
- **Multi-account switcher** with manual browser sign-in and isolated watch history, `"On this device"` history, and search history per account (plus **Guest** mode)
- **Dark, light, and system themes** with customizable accent colors and GPU-blurred translucent sidebar

**Downloads & Data**
- Built-in **yt-dlp** + **FFmpeg** download manager (1080p, 4K, MP4, or audio-only) running in the background at below-normal CPU priority, exporting only the final video file into your Downloads folder
- Local **SQLite** storage for history, playlists, Watch Later, and Favorites
- Supports **Google Takeout / NewPipe / FreeTube / OPML** import & export

---

## Building

### Requirements
- **Rust 1.85+** (2024 edition) via [rustup.rs](https://rustup.rs)
- **libmpv**: download `mpv-dev-x86_64` from [shinchiro's mpv builds](https://github.com/shinchiro/mpv-winbuild-cmake/releases) and place `libmpv-2.dll` in `third_party/mpv/`

### Build from source

```powershell
git clone https://github.com/HaiNguyen-09/Rova.git
cd Rova
cargo build --release
```

The standalone executable is built at `target\release\rova.exe` (keep `libmpv-2.dll` next to it).

### Build the Windows installer

Using [Inno Setup 6](https://jrsoftware.org/isinfo.php):

```powershell
ISCC.exe installer\rova.iss
```

The installer is generated at `dist\Rova-1.3-setup.exe`.

---

## My goal in the future

- Fix Download problems
- Make UI easier to use
- Fix more problems.
- Add Linux support (if someone pull request at me - current no notivation)

---

## Contributing

Contributions, bug reports, and pull requests are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

---

## Credits

- Original project: [Stream-Tube-Desktop](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop) by **Avaneesh-Inamdar**
- Powered by [mpv](https://mpv.io), [yt-dlp](https://github.com/yt-dlp/yt-dlp), [FFmpeg](https://ffmpeg.org), [SponsorBlock](https://sponsor.ajay.app), [DeArrow](https://dearrow.ajay.app), [Return YouTube Dislike](https://returnyoutubedislike.com), [GPUI](https://www.gpui.rs), and [Ambient Light](#features)
- Gemini Neon, Gemini Hydrogen, Gemini Helium, Deepseek v4.1 Flash

Independent project; not affiliated with or endorsed by YouTube or Google.

## License

[MIT](LICENSE)

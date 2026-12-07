<p align="center">
  <img src="assets/logo/union.svg" alt="Rova" width="96">
</p>

<h1 align="center">Rova</h1>

<p align="center">
  A fast, native YouTube desktop client for Windows, written in Rust.<br>
  No browser, no ads, no tracking. SponsorBlock, DeArrow, Return YouTube Dislike, and Ambient Light built in.
</p>

<p align="center">
  <a href="#what-it-does">Features</a> ·
  <a href="#performance">Performance</a> ·
  <a href="#building">Building</a> ·
  <a href="#credits">Credits</a>
</p>

> Forked from [Stream-Tube-Desktop](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop) by **Avaneesh-Inamdar**.<br>
> StreamTube Desktop is cool but too much bug so i fixed most of it.<br>
> Built and fixed with **Gemini 4 Neon Medium**.

## Why

Rova brings YouTube to the desktop without keeping a browser tab open, and without ads, autoplaying clutter, or gigabyte-scale Electron memory usage. The UI is GPU-rendered with [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui), typography uses **Google Sans**, and video playback runs directly through **libmpv**.

## What it does

**No ads, anywhere**
- Plays video streams directly through libmpv — no pre-roll, mid-roll, or overlay ads
- No promoted cards or sponsored clutter in feeds, search, or Shorts
- Built-in **SponsorBlock** skips sponsor segments, intros, outros, and self-promotions automatically

**Watching & Player**
- **Ambient Light**: real-time spatial glow behind the player, automatically paused when minimized or occluded to save GPU/CPU
- **Dynamic Aspect Ratio**: Watch page, mini player, and Picture-in-Picture automatically match the video's true ratio (`16:9`, `4:3`, `1:1`, `9:16`) with no forced black bars
- **Picture-in-Picture**: always-on-top PiP window with its own Windows taskbar entry, aspect-locked resizing, and full playback controls
- **Smart Codec Selection**: prefers AV1 up to 1080p and VP9 for 2K+ (customizable in Settings)
- **libmpv Engine**: hardware decoding, 360p to 4K, speed control, equalizer, styled captions, chapters panel, seek-bar heatmap, hover previews, and **Stats for nerds** (`Shift+I`)
- **Tabs & Queue**: multi-tab browsing with independent tab playback, playlists/Mixes as a collapsible queue, and in-app mini player
- **Comments & Details**: Top, Timed, and Newest comment sorting with threaded replies, **DeArrow** titles/thumbnails, and **Return YouTube Dislike** counts

**Your data & Downloads**
- Works locally without an account, or sign in with Google for your Home feed, subscriptions, playlists, and synced watch history
- Local SQLite storage for history, watch later, favorites, and playlists, with Takeout/NewPipe/FreeTube/OPML import & export
- Built-in **yt-dlp** + **FFmpeg** download manager for video and audio in any quality

**Looks the way you like**
- Dark, light, or follow Windows theme with custom accent colors
- Optional borderless video mode, translucent Ambilight-matched title bar and drawer, and smooth scrollbars

## Performance

Rova 1.0 versus `youtube.com` in Microsoft Edge / Firefox on Windows, playing 1080p video (with Ambient Light enabled in Rova):

| | youtube.com in Edge / Firefox | Rova 1.0 (1080p + Ambient Light) |
|---|---|---|
| Processes | 11–12 | **1** |
| RAM, playing 1080p | ~1,193–1,203 MB | **~476 MB** |

## Building

Requirements:
- **Rust 1.85+** (2024 edition) via [rustup.rs](https://rustup.rs)
- **libmpv**: download `mpv-dev-x86_64` from [shinchiro's mpv builds](https://github.com/shinchiro/mpv-winbuild-cmake/releases) and place `libmpv-2.dll` in `third_party/mpv/`

```powershell
git clone https://github.com/HaiNguyen-09/Rova.git
cd Rova
cargo build --release
```

The executable is built at `target\release\rova.exe` (place `libmpv-2.dll` beside it to run standalone).

To package the Windows installer with [Inno Setup 6](https://jrsoftware.org/isinfo.php):

```powershell
ISCC.exe /DAppVersion=1.0 installer\streamtube.iss
```

## Project layout

```text
src/
  api/       Innertube client, stream extraction, sign-in, SponsorBlock/DeArrow/RYD
  player/    libmpv binding, playback controller, player UI, local stream proxy
  ui/        app shell, pages (home, watch, shorts, settings, ...), cards, PiP window
  feed.rs    local subscription feed
  import.rs  Takeout / NewPipe / FreeTube / OPML import
  store.rs   SQLite storage
```

## Credits

- Original project: [Stream-Tube-Desktop](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop) by **Avaneesh-Inamdar**
- AI pair-programming & fixes: **Gemini 4 Neon Medium**
- Powered by [mpv](https://mpv.io), [yt-dlp](https://github.com/yt-dlp/yt-dlp), [SponsorBlock](https://sponsor.ajay.app), [DeArrow](https://dearrow.ajay.app), [Return YouTube Dislike](https://returnyoutubedislike.com), [GPUI](https://www.gpui.rs), and [FFmpeg](https://ffmpeg.org)

Independent project; not affiliated with or endorsed by YouTube or Google.

## License

[MIT](LICENSE)

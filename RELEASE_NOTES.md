# Rova 1.5

Release notes covering changes since the 1.5 beta (`85032be` / `9e88fbb`).

## Added

- **DNS over HTTPS (DoH):** Dedicated **Network** section in Settings with **Default** (system) and **Custom** providers (including Cloudflare and custom URL input), connection verification before reporting status, and connecting/connected toast notifications.
- **Searchable General dropdowns:** Type-to-filter search inside **App language**, **YouTube language**, and **Region** dropdowns with close/diacritic-friendly matching (e.g. typing `vietnam` or `Việt Nam`).
- **Tab bar dock redesign & animations:**
  - Concentric squircle dock (`16px` outer / `6px` padding / `10px` tab), borderless styling, overlaid `22×22` squircle `×` close button with tooltip, and real per-glyph `fade_out` text fading when titles approach/underlap `×` or overflow.
  - Toast-style dock appear/hide animation (`1 ↔ 2` tabs) and `easeOutQuint` add/close tab width animations measured from exact text/rendered widths (no jumping or stretching).
  - Non-live tab hover preview snapshot (`500ms` delay, sidebar/dock hidden during capture).
- **Squircle UI & motion pass:**
  - Squircle styling across buttons, window/nav controls, search bar, cards, hover highlights, tab bar, playlist Play All button, and more-options buttons (keeping channel avatars, badge dots, and toggle knobs circular).
  - Animated zoom-in/out + low-res real-time backdrop blur for context menus, dropdowns, and submenus (with hover-intent delay, safe-triangle handling, and outgoing submenu close animations).
  - Smooth `EaseOutQuad` toggle-switch dot transitions and crossfade outline↔filled icon swaps.
  - Watch player Settings menu slide + fade drill-in/back transitions with balanced padding and a larger `Reset` button.
- **More accent colors:** Expanded the accent color palette to 12 colors tuned for both dark and light themes.
- **Human-readable audio track labels:** Replaced raw codes/default labels (e.g. `Default`, `bn`, `es-US`, RTL `dubbed-auto`) with proper language names and `(auto-dubbed)`.
- **Nested Download & Save to playlist submenus:** Added dedicated submenus with hover-intent delay and a prominent accent download button at the bottom.
- **Low-res backdrop blur optimization:** Downscaled blur target resolution (`vendor/gpui-pre-windows/src/directx_renderer.rs`) to keep menu/overlay animations smooth at 60 FPS on lower-end GPUs/CPUs.

## Fixed

- **Live chat scrolling & scrollbar:** Fixed `nested_scroll_with_bar` and `render_chat` flex height constraints so live chat scrolls properly, displays its scrollbar on hover, and no longer clips the bottom of the panel. Tightened auto-scroll pause threshold to `12px` from the bottom.
- **Live stream loading hang:** Fixed watch pages for live streams getting stuck on skeleton placeholders for Up next, comments, and description.
- **Hold-for-2x playback bug:** Fixed releasing hold-for-2x speed mistakenly pausing the video.
- **Watch page persistence with mini player:** Preserved the loaded watch page state when minimizing to the mini player so restoring it no longer reloads the page.
- **Centered topbar search bar:** Kept the search bar centered in the title bar with the clear (`×`) and search buttons inside, properly aligned suggestions dropdown, and balanced `Remove` button spacing.
- **Topbar navigation & window controls:** Full hitboxes with inner squircle hover highlights and shortcut-free tooltips for Back, Forward, Refresh, Minimize, Maximize, and Close.
- **Card text & layout fixes:** Moved `…` buttons to the bottom-right on Home and Up next cards, raised line height/bottom padding to prevent `"ago"` descender clipping, and fixed watch page horizontal alignment between video, gap, and Up next.
- **Top-clipped side panels:** Removed the negative margin on the secondary watch column so Playlist, Chapters, Up next, and Live chat render cleanly.
- **Menu/dropdown positioning & close loop:** Anchored Settings dropdowns cleanly beneath their trigger buttons and fixed context menus/icon swaps re-triggering animations instead of closing.
- **Tab label shrinking loop:** Computed tab text fade width against the fixed tab width instead of dynamically measured bounds.
- **Watch later menu state:** Context menu now updates to `"Saved to watch later"` with a filled icon after saving.
- **Hardcoded colors & badges:** Replaced remaining hardcoded blue buttons with the active accent color, improved DoH badge contrast in dark/light themes, and clipped Home thumbnail progress bars cleanly to rounded corners.

## Removed / Temporarily Hidden

- **Live chat message input bar (temporarily hidden):** Gated behind `CHAT_SEND_ENABLED = false` in `src/ui/pages/watch.rs` because sending messages currently fails with `HTTP 400: FAILED_PRECONDITION`.
- **Settings cleanup:** Removed the Accent color description text, watch player Settings header divider, and the old dynamic back-button download menu in favor of nested submenus.
- **Search suggestions popup animation:** Removed for instant, snappy search feedback.

## Known Issues & Planned Fixes

- **Sending live chat messages:** Needs extraction of YouTube's actual `sendLiveChatMessageEndpoint.params` token from the live chat response (instead of the hardcoded protobuf) and sending through the compatible client/auth flow, plus friendly error messages for restricted chat modes (subscribers-only, slow mode, members-only).
- **Comment section overhaul:** Still largely untouched and queued for a dedicated review/redesign (layout, styling, replies, sorting, and loading behavior).
- **YouTube account watch history clearing:** Local history clearing works without crashing, but clearing server-side YouTube account watch history is not yet implemented.
- **Discord RPC timestamp drift:** Timestamp rewind/sync edge cases remain to be revisited.
- **Search bar repaint & remaining polish:** Planned visual polish pass for the search bar and live-chat/comments integration.

## Downloads

- **Full installer** (includes `yt-dlp`, `ffmpeg`, `ffprobe`): `Rova-1.5-full-setup.exe`
- **Portable build:** `Rova-1.5-portable.zip`
- **Slim installer:** `Rova-1.5-setup.exe`

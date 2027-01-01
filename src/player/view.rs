//! Video surface + YouTube-style controls.
use super::aspect;
use super::controller::{KeyboardFeedback, Player, CAPTION_MARGIN};
use crate::i18n::{t as translate, tf};
use crate::api::json::format_duration;
use crate::api::services;
use crate::store;
use crate::ui::app::{Route, UiState, navigate};
use crate::ui::{icon, icon_button, pal};
use gpui_kit::*;
use gpui_kit::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn playback_error_message(error: &str) -> String {
    if let Some((_, signed_in_error)) = error.rsplit_once("\nyt-dlp (signed in): ") {
        return if crate::api::streams::verification_requested(signed_in_error) {
            crate::i18n::t("YouTube requested verification again when opening this video with your account.").into()
        } else if signed_in_error == "No playable stream found" {
            crate::i18n::t("No playable stream found").into()
        } else {
            crate::ui::friendly_error(signed_in_error)
        };
    }
    if error == "No playable stream found" {
        return crate::i18n::t("No playable stream found").into();
    }
    let lower = error.to_ascii_lowercase();
    if lower.contains("sign in to confirm") && (lower.contains("not a bot") || lower.contains("your age")) {
        let msg = if crate::incognito::active() {
            "YouTube blocked anonymous playback for this video. Turn off Incognito to play it with your account."
        } else if crate::api::web::connected() {
            "YouTube requested verification before providing a video stream."
        } else {
            "YouTube blocked anonymous playback for this video. Connect “YouTube watch history” in Settings to play it with your account, or try another network."
        };
        return crate::i18n::t(msg).into();
    }
    crate::ui::friendly_error(error)
}

/// Captions are text: past roughly 1080p the extra pixels are invisible but
/// still cost a full frame conversion, so the caption-driven growth stops there.
const CAPTION_MAX_W: f32 = 1920.0;
const CAPTION_MAX_H: f32 = 1080.0;
/// Round the caption render target to whole steps so resizing the window
/// doesn't reallocate the frame every pixel.
const CAPTION_STEP: f32 = 64.0;

/// How many times the video's native size mpv renders at.
///
/// Rendering at the video's size keeps low-resolution playback cheap, but mpv
/// rasterizes subtitles into the same frame: at 144p they are 144p text scaled
/// up with the picture (#364). When captions are visible, grow the target
/// toward the player's on-screen size, capped at 1080p for text, so the
/// subtitles stay sharp without converting a 4K-sized frame for a 144p video.
fn render_scale(vw: f32, vh: f32, aw: f32, ah: f32, crops: bool, captions: bool) -> f32 {
    let max = (3840.0 / vw).min(2160.0 / vh);
    let cap = max.min(1.0);
    let crop = if crops { 1.35 } else { 1.0 };
    let need = (aw / (vw * cap)).max(ah / (vh * cap)) * crop;
    // in eighths, so resizing the window doesn't change the size every frame
    let mut k = cap * ((need * 8.0).ceil() / 8.0).clamp(0.25, 1.0);
    if captions {
        let screen = ((aw / vw).max(ah / vh) * crop)
            .min(max)
            .min((CAPTION_MAX_W / vw).min(CAPTION_MAX_H / vh));
        let target = (vh * screen / CAPTION_STEP).ceil() * CAPTION_STEP;
        k = k.max((target / vh).min(max));
    }
    k
}

#[cfg(test)]
mod playback_error_tests {
    use super::playback_error_message;

    #[::core::prelude::v1::test]
    fn explains_youtube_bot_check_errors() {
        let message = playback_error_message("visionOS: Sign in to confirm you’re not a bot");
        assert!(message.contains("anonymous playback"));
        assert!(message.contains("try another network."));
    }

    #[::core::prelude::v1::test]
    fn explains_incognito_anonymous_playback_errors() {
        let _guard = crate::incognito::TestGuard::enable();
        let message = playback_error_message("visionOS: Sign in to confirm you’re not a bot");
        assert!(message.contains("Turn off Incognito"));
    }

    #[::core::prelude::v1::test]
    fn keeps_unrelated_playback_errors() {
        let error = "Playback error: invalid parameter";
        assert_eq!(playback_error_message(error), error);
    }

    #[::core::prelude::v1::test]
    fn keeps_the_premature_end_notice() {
        let error = "Playback stopped before the end of the video.";
        assert_eq!(playback_error_message(error), error);
    }
}

#[cfg(test)]
mod render_scale_tests {
    use super::render_scale;

    #[::core::prelude::v1::test]
    fn low_resolution_captions_render_at_a_sharp_size() {
        // 144p in a 1200x675 window at 2x: 144p video, but text rasterized at
        // 1080p (rounded up to 64-pixel steps) instead of 144p.
        let k = render_scale(256.0, 144.0, 2400.0, 1350.0, false, true);
        let height = 144.0 * k;
        assert!((height - 1088.0).abs() < 0.001, "{height}");
        // Without captions the frame stays at the video's native size.
        assert_eq!(
            render_scale(256.0, 144.0, 2400.0, 1350.0, false, false),
            1.0
        );
    }

    #[::core::prelude::v1::test]
    fn caption_growth_is_capped_at_1080p() {
        // The cap keeps a 144p video in a 4K-sized player from rendering a 4K frame.
        let k = render_scale(256.0, 144.0, 3840.0, 2160.0, false, true);
        assert!(144.0 * k <= 1088.0 + 0.001, "{k}");
    }

    #[::core::prelude::v1::test]
    fn caption_size_moves_in_64_pixel_steps() {
        let base = render_scale(256.0, 144.0, 640.0, 360.0, false, true);
        let resized = render_scale(256.0, 144.0, 640.0, 361.0, false, true);
        let next = render_scale(256.0, 144.0, 640.0, 385.0, false, true);
        assert_eq!(base, resized);
        assert!((144.0 * base - 384.0).abs() < 0.001, "{base}");
        assert!((144.0 * next - 448.0).abs() < 0.001, "{next}");
    }

    #[::core::prelude::v1::test]
    fn captions_do_not_make_a_large_video_render_larger() {
        let k = render_scale(2560.0, 1440.0, 2400.0, 1350.0, false, true);
        assert!((k - 1.0).abs() < 0.001, "{k}");
    }

    #[::core::prelude::v1::test]
    fn a_small_player_keeps_the_ordinary_render_size() {
        // 1080p in a 640x360 (2x) window: captions must not force a bigger frame.
        let base = render_scale(1920.0, 1080.0, 640.0, 360.0, false, false);
        assert_eq!(
            render_scale(1920.0, 1080.0, 640.0, 360.0, false, true),
            base
        );
    }

    #[::core::prelude::v1::test]
    fn cropping_captions_respects_the_caption_cap() {
        // Auto-crop enlarges the frame by 1.35x, but the caption cap still wins.
        let k = render_scale(256.0, 144.0, 2400.0, 1350.0, true, true);
        assert!(144.0 * k <= 1088.0 + 0.001, "{k}");
    }

    #[::core::prelude::v1::test]
    fn captions_stay_within_the_4k_render_cap() {
        let k = render_scale(7680.0, 4320.0, 3840.0, 2160.0, false, true);
        assert!((k - 0.5).abs() < 0.001, "{k}");
        assert!(7680.0 * k <= 3840.0 + 0.5);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Menu {
    Main,
    Quality,
    Speed,
    Captions,
    Audio,
    Equalizer,
    Ambient,
    /// Subtitles/CC > Options: how captions look
    CaptionOptions,
    CaptionPick(CapField),
}

/// One caption look setting, picked from Subtitles/CC > Options (saved with the settings).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum CapField {
    Font,
    Color,
    Size,
    Opacity,
    Background,
    BgColor,
    BgOpacity,
    Edge,
}

pub struct PlayerView {
    pub(crate) player: Entity<Player>,
    /// Repaints "Stats for nerds" every second while it's open (one task, not one per frame)
    stats_tick: Option<Task<()>>,
    pub mini: bool,
    /// shown in the picture-in-picture window
    pub pip: bool,
    show_remaining: bool,
    menu_scroll: ScrollHandle,
    show_until: Instant,
    hovering: bool,
    menu: Option<Menu>,
    /// the whole player, measured each frame (captions sit above the controls)
    root_bounds: Rc<Cell<Bounds<Pixels>>>,
    settings_btn_bounds: Rc<Cell<Bounds<Pixels>>>,
    menu_bounds: Rc<Cell<Bounds<Pixels>>>,
    menu_closed_at: std::time::Instant,
    menu_zoom: crate::ui::MenuZoom,
    closing_menu: Option<Menu>,
    /// `(outgoing_menu, forward, started_at)` during simultaneous submenu cross-slide.
    menu_slide: Option<(Menu, bool, Instant)>,
    menu_size_from: (f32, f32),
    menu_last_size: (f32, f32),
    cc_swap: (bool, std::time::Instant),
    settings_swap: (bool, std::time::Instant),
    theater_swap: (bool, std::time::Instant),
    seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    vol_bounds: Rc<Cell<Bounds<Pixels>>>,
    hover_frac: Option<f32>,
    drag_seek: Option<f32>,
    /// A press near the seek bar started a seek; the click layer ignores it.
    zone_seek: Option<Instant>,
    drag_vol: bool,
    /// pointer on the volume button/slider: in the narrow (Shorts) frame the slider
    /// only slides out then, like YouTube's
    vol_hover: bool,
    vol_anim: f32,
    vol_anim_at: Instant,
    prev_anim: f32,
    prev_anim_at: Instant,
    seek_anim: Option<(f64, f64, Instant)>,
    last_seek_serial: u64,
    last_shown_time: f64,
    last_click: Option<Instant>,
    /// left button held on the video; after a moment it plays at 2x
    press: Option<Instant>,
    press_boosted: bool,
    last_boost_ended_at: Option<Instant>,
    /// picture-in-picture: where a left press on the video started; moving
    /// from there drags the whole window, like a browser's PiP
    pip_press: Option<Point<Pixels>>,
    /// the last press moved the PiP window, so its release is not a click
    pip_moved: bool,
    /// a window move was just requested; the system echoes it as a press
    pip_move_echo: bool,
    /// the player's area, for placing end-screen cards over the picture
    area: Rc<Cell<Bounds<Pixels>>>,
    /// whether the controls were showing at the last render (see `render`)
    controls_shown: bool,
    amb_bounds: [Rc<Cell<Bounds<Pixels>>>; 4],
    drag_amb: Option<usize>,
    hl_video: Option<String>,
    hl_shown_at: Option<Instant>,
    hl_dismissed: bool,
    hl_tick: Option<Task<()>>,
    hide_task: Option<Task<()>>,
    last_poke: Instant,
    _sub: Subscription,
}

/// Formats raw YouTube audio track names/codes into human-readable localized labels
/// and normalizes `dubbed-auto` suffixes (including RTL order) to `(auto-dubbed)`.
pub(crate) fn format_audio_track_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return translate("Default").to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_auto_dub = lower.contains("dubbed-auto") || lower.contains("auto-dubbed");
    let is_original = lower.contains("original") && !is_auto_dub;

    // Strip dubbed-auto / original markers from either end (handles RTL like "dubbed-auto - עברית").
    let mut base = trimmed
        .replace(" - dubbed-auto", "")
        .replace("dubbed-auto - ", "")
        .replace(" - auto-dubbed", "")
        .replace("auto-dubbed - ", "")
        .replace("(dubbed-auto)", "")
        .replace("(auto-dubbed)", "")
        .replace("dubbed-auto", "")
        .replace("auto-dubbed", "");
    base = base
        .replace(" - original", "")
        .replace("original - ", "")
        .replace("(original)", "")
        .trim()
        .trim_matches(|c: char| c == '-' || c == '·' || c.is_whitespace())
        .to_string();

    let resolved = lookup_audio_language_name(&base);
    let label = if let Some(name) = resolved {
        translate(name).to_string()
    } else if !base.is_empty() {
        base
    } else {
        trimmed.to_string()
    };

    if is_auto_dub {
        format!("{label} ({})", translate("auto-dubbed"))
    } else if is_original {
        format!("{label} ({})", translate("original"))
    } else {
        label
    }
}

fn lookup_audio_language_name(raw: &str) -> Option<&'static str> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // 1. Exact/case-insensitive match on BCP-47 codes in crate::locale::LANGUAGES.
    if let Some((_, name)) = crate::locale::LANGUAGES
        .iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(s))
    {
        return Some(name);
    }
    // 2. Common YouTube audio track codes & native-script display names.
    let lower = s.to_lowercase();
    let alias = match lower.as_str() {
        "en-us" | "english (united states)" | "american english" => Some("English (US)"),
        "en-gb" | "en-uk" | "english (united kingdom)" | "british english" => Some("English (UK)"),
        "en" | "english" => Some("English (US)"),
        "es-us" | "spanish (united states)" => Some("Spanish (US)"),
        "es-mx" => Some("Spanish (Latin America)"),
        "es-es" | "español" | "español (españa)" => Some("Spanish (Spain)"),
        "es-419" | "español (latinoamérica)" | "español (estados unidos)" => Some("Spanish (Latin America)"),
        "pt-br" | "português (brasil)" | "português" => Some("Portuguese (Brazil)"),
        "pt-pt" | "português (portugal)" => Some("Portuguese (Portugal)"),
        "he" | "iw" | "עברית" => Some("Hebrew"),
        "id" | "indonesia" | "bahasa indonesia" => Some("Indonesian"),
        "it" | "italiano" => Some("Italian"),
        "nl" | "nederlands" | "nederlands (nederland)" => Some("Dutch"),
        "pl" | "polski" => Some("Polish"),
        "ru" | "русский" => Some("Russian"),
        "uk" | "українська" => Some("Ukrainian"),
        "de" | "deutsch" | "deutsch (deutschland)" => Some("German"),
        "fr" | "français" | "français (france)" => Some("French"),
        "fr-ca" | "français (canada)" => Some("French (Canada)"),
        "vi" | "tiếng việt" => Some("Vietnamese"),
        "th" | "ไทย" | "ภาษาไทย" => Some("Thai"),
        "ja" | "日本語" => Some("Japanese"),
        "ko" | "한국어" => Some("Korean"),
        "zh" | "zh-cn" | "zh-hans" | "中文" | "中文（简体）" | "中文(简体)" | "简体中文" => Some("Chinese (Simplified)"),
        "zh-tw" | "zh-hant" | "中文（繁體）" | "中文(繁體)" | "繁體中文" => Some("Chinese (Traditional)"),
        "zh-hk" | "中文（香港）" | "中文(香港)" => Some("Chinese (Hong Kong)"),
        "ar" | "العربية" => Some("Arabic"),
        "hi" | "हिन्दी" => Some("Hindi"),
        "bn" | "বাংলা" => Some("Bengali"),
        "pa" | "ਪੰਜਾਬੀ" => Some("Punjabi"),
        "ta" | "தமிழ்" => Some("Tamil"),
        "te" | "తెలుగు" => Some("Telugu"),
        "mr" | "मराठी" => Some("Marathi"),
        "gu" | "ગુજરાતી" => Some("Gujarati"),
        "kn" | "ಕನ್ನಡ" => Some("Kannada"),
        "ml" | "മലയാളം" => Some("Malayalam"),
        "ur" | "اردو" => Some("Urdu"),
        "fa" | "فارسی" => Some("Persian"),
        "tr" | "türkçe" => Some("Turkish"),
        "cs" | "čeština" => Some("Czech"),
        "hu" | "magyar" => Some("Hungarian"),
        "ro" | "română" => Some("Romanian"),
        "sv" | "svenska" => Some("Swedish"),
        "da" | "dansk" => Some("Danish"),
        "no" | "nb" | "norsk" => Some("Norwegian"),
        "fi" | "suomi" => Some("Finnish"),
        "el" | "ελληνικά" => Some("Greek"),
        "bg" | "български" => Some("Bulgarian"),
        "ca" | "català" => Some("Catalan"),
        "hr" | "hrvatski" => Some("Croatian"),
        "sk" | "slovenčina" => Some("Slovak"),
        "sl" | "slovenščina" => Some("Slovenian"),
        "sr" | "srpski" | "српски" => Some("Serbian"),
        "ms" | "melayu" | "bahasa melayu" => Some("Malay"),
        "fil" | "tl" | "filipino" => Some("Filipino"),
        _ => None,
    };
    if alias.is_some() {
        return alias;
    }
    // 3. Base language code fallback (e.g. "fr-BE" -> "fr" -> "French").
    if let Some((base, _)) = s.split_once(['-', '_']) {
        if let Some((_, name)) = crate::locale::LANGUAGES
            .iter()
            .find(|(code, _)| code.eq_ignore_ascii_case(base))
        {
            return Some(name);
        }
    }
    None
}

impl PlayerView {
    pub fn new(player: Entity<Player>, mini: bool, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&player, |_, _, cx| cx.notify());
        Self {
            stats_tick: None,
            player,
            mini,
            pip: false,
            show_remaining: false,
            menu_scroll: ScrollHandle::new(),
            show_until: Instant::now(),
            hovering: false,
            menu: None,
            root_bounds: Rc::new(Cell::new(Bounds::default())),
            settings_btn_bounds: Rc::new(Cell::new(Bounds::default())),
            menu_bounds: Rc::new(Cell::new(Bounds::default())),
            menu_closed_at: std::time::Instant::now() - std::time::Duration::from_secs(5),
            menu_zoom: crate::ui::MenuZoom::closed(),
            closing_menu: None,
            menu_slide: None,
            menu_size_from: (260.0, 240.0),
            menu_last_size: (260.0, 240.0),
            cc_swap: (false, std::time::Instant::now() - std::time::Duration::from_secs(5)),
            settings_swap: (false, std::time::Instant::now() - std::time::Duration::from_secs(5)),
            theater_swap: (false, std::time::Instant::now() - std::time::Duration::from_secs(5)),
            seek_bounds: Rc::new(Cell::new(Bounds::default())),
            vol_bounds: Rc::new(Cell::new(Bounds::default())),
            hover_frac: None,
            drag_seek: None,
            zone_seek: None,
            drag_vol: false,
            vol_hover: false,
            vol_anim: 0.0,
            vol_anim_at: Instant::now(),
            prev_anim: 0.0,
            prev_anim_at: Instant::now(),
            seek_anim: None,
            last_seek_serial: 0,
            last_shown_time: 0.0,
            last_click: None,
            press: None,
            press_boosted: false,
            last_boost_ended_at: None,
            pip_press: None,
            pip_moved: false,
            pip_move_echo: false,
            area: Rc::new(Cell::new(Bounds::default())),
            controls_shown: true,
            amb_bounds: std::array::from_fn(|_| Rc::new(Cell::new(Bounds::default()))),
            drag_amb: None,
            hl_video: None,
            hl_shown_at: None,
            hl_dismissed: false,
            hl_tick: None,
            hide_task: None,
            last_poke: Instant::now() - Duration::from_secs(1),
            _sub: sub,
        }
    }

    fn poke(&mut self, cx: &mut Context<Self>) {
        let hide = Duration::from_secs(4);
        let now = Instant::now();
        self.show_until = now + hide;
        self.player.update(cx, |p, _| {
            if !p.continue_prompt {
                p.last_activity = now;
            }
        });
        let reveal = !self.controls_shown;
        if reveal {
            cx.notify();
        }
        if !reveal && self.last_poke.elapsed() < Duration::from_millis(400) && self.hide_task.is_some() {
            return;
        }
        self.last_poke = now;
        self.hide_task = Some(cx.spawn(async move |this, cx| loop {
            let wait = this
                .update(cx, |v, _| v.show_until.saturating_duration_since(Instant::now()))
                .ok();
            match wait {
                Some(d) if !d.is_zero() => {
                    cx.background_executor().timer(d + Duration::from_millis(50)).await;
                }
                Some(_) => {
                    let _ = this.update(cx, |v, cx| {
                        let paused = v.player.read(cx).paused;
                        if v.hovering && !v.mini && !v.controls_visible(paused) {
                            cx.hide_cursor_until_mouse_moves();
                        }
                        v.hide_task = None;
                        cx.notify();
                    });
                    break;
                }
                None => break,
            }
        }));
    }

    fn frac_in(b: Bounds<Pixels>, x: Pixels) -> f32 {
        let w: f32 = b.size.width.into();
        if w <= 0.0 {
            return 0.0;
        }
        let dx: f32 = (x - b.origin.x).into();
        (dx / w).clamp(0.0, 1.0)
    }

    fn apply_amb_slider(idx: usize, f: f32, player: &Entity<Player>, cx: &mut Context<Self>) {
        match idx {
            0 => {
                let v = (f * 100.0).round() as u32;
                store::update_settings(|s| s.ambilight_blur = v.min(100));
                player.update(cx, |p, _| p.refresh_ambient());
            }
            1 => {
                let v = (f * 1000.0).round() as u32;
                store::update_settings(|s| s.ambilight_spread = v.min(1000));
            }
            2 => {
                let v = (f * 50.0).round() as u32;
                store::update_settings(|s| s.ambilight_fade = v.min(50));
            }
            3 => {
                let v = (20.0 + f * 80.0).round() as u32;
                store::update_settings(|s| s.ambilight_opacity = v.clamp(20, 100));
            }
            _ => return,
        }
        cx.refresh_windows();
    }

    fn controls_visible(&self, _paused: bool) -> bool {
        self.menu.is_some()
            || self.drag_seek.is_some()
            || self.drag_vol
            || self.drag_amb.is_some()
            || (self.hovering && Instant::now() < self.show_until)
    }

    pub fn controls_visible_now(&self, cx: &App) -> bool {
        self.controls_visible(self.player.read(cx).paused)
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.menu.is_none() || self.menu_zoom.is_closing() {
            return false;
        }
        self.closing_menu = self.menu;
        self.menu = None;
        self.menu_slide = None;
        self.menu_zoom.start_close();
        self.menu_closed_at = std::time::Instant::now();
        cx.notify();
        true
    }

    fn navigate_menu(&mut self, next: Menu, forward: bool, cx: &mut Context<Self>) {
        if self.menu == Some(next) {
            return;
        }
        if crate::ui::animations_enabled() {
            self.menu_slide = self.menu.map(|prev| (prev, forward, Instant::now()));
            self.menu_size_from = self.menu_last_size;
        } else {
            self.menu_slide = None;
        }
        self.menu = Some(next);
        self.menu_scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn menu_target_size(&self, menu: Menu, root_size: Size<Pixels>, cx: &App) -> (f32, f32) {
        let bottom_off = if self.pip { 52.0_f32 } else { 64.0_f32 };
        let top_margin = if self.pip { 36.0_f32 } else { 12.0_f32 };
        let max_hf = if root_size.height > px(0.) {
            (f32::from(root_size.height) - bottom_off - top_margin).clamp(64.0, 380.0)
        } else {
            380.0
        };
        let max_menu_w = if matches!(menu, Menu::Ambient) { 332.0_f32 } else { 260.0_f32 };
        let wf = if root_size.width > px(0.) {
            (f32::from(root_size.width) - 24.0).clamp(210.0, max_menu_w)
        } else {
            max_menu_w
        };
        let pl = self.player.read(cx);
        let est_h = match menu {
            Menu::Main => {
                let mut rows = 7usize;
                if pl.audio_tracks().len() > 1 {
                    rows += 1;
                }
                if pl.streams.as_ref().is_some_and(|s| !s.captions.is_empty()) {
                    rows += 1;
                }
                12.0 + rows as f32 * 32.0
            }
            Menu::Quality => 34.0 + 8.0 + (pl.available_qualities().len() + 1) as f32 * 32.0,
            Menu::Speed => 34.0 + 8.0 + 11.0 * 32.0 + 40.0,
            Menu::Captions => {
                let tracks = pl.streams.as_ref().map(|s| s.captions.len()).unwrap_or(0);
                34.0 + 8.0 + (tracks + 2) as f32 * 32.0
            }
            Menu::Audio => 34.0 + 8.0 + pl.audio_tracks().len().max(1) as f32 * 32.0,
            Menu::Equalizer => 34.0 + 8.0 + crate::player::controller::EQ_PRESETS.len() as f32 * 32.0,
            Menu::Ambient => 348.0,
            Menu::CaptionOptions => {
                let bg = store::settings_snapshot().caption_background;
                34.0 + 8.0 + if bg { 7.0 } else { 6.0 } * 40.0
            }
            Menu::CaptionPick(field) => {
                use crate::player::controller::{CAPTION_COLORS, CAPTION_EDGES, CAPTION_FONTS, CAPTION_OPACITIES, CAPTION_SIZES};
                let n = match field {
                    CapField::Font => CAPTION_FONTS.len(),
                    CapField::Color | CapField::BgColor => CAPTION_COLORS.len(),
                    CapField::Size => CAPTION_SIZES.len(),
                    CapField::Opacity | CapField::BgOpacity => CAPTION_OPACITIES.len(),
                    CapField::Background => 2,
                    CapField::Edge => CAPTION_EDGES.len(),
                };
                34.0 + 8.0 + n as f32 * 32.0
            }
        };
        (wf, est_h.min(max_hf))
    }

    pub fn clear_hover(&mut self, cx: &mut Context<Self>) {
        if !self.hovering && self.hover_frac.is_none() && !self.vol_hover && self.menu.is_none() {
            return;
        }
        self.hovering = false;
        self.hover_frac = None;
        self.vol_hover = false;
        self.show_until = Instant::now();
        self.finish_pointer_press(cx);
        cx.notify();
    }

    pub(crate) fn finish_pointer_press(&mut self, cx: &mut Context<Self>) {
        self.press = None;
        if std::mem::take(&mut self.press_boosted) {
            self.last_boost_ended_at = Some(Instant::now());
            self.player.update(cx, |p, _| p.end_boost());
            cx.notify();
        }
    }
}

/// Hides the mouse pointer until it moves again using GPUI's platform layer,
/// so `WM_SETCURSOR` on Windows and Wayland/X11/macOS backends keep it hidden.

/// Saves the aspect mode (a value of `aspect::MODES`) and redraws every player with it.
pub fn set_aspect_mode(value: &str, cx: &mut App) {
    store::update_settings(|s| s.aspect_mode = value.to_string());
    cx.refresh_windows();
}

fn speed_label(s: f64) -> String {
    if (s - 1.0).abs() < 0.001 { translate("Normal").into() } else { format!("{s}") }
}

pub(crate) fn mini_player_radius() -> Rems {
    rems(0.75 * crate::ui::thumbnail_corner_scale())
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::add(&crate::perf::VIEW_RENDERS, 1);
        let p = pal(cx);
        let pl = self.player.read(cx);
        let mini = self.mini;
        if mini && (self.menu.is_some() || self.closing_menu.is_some()) {
            self.menu = None;
            self.closing_menu = None;
            self.menu_zoom = crate::ui::MenuZoom::closed();
        }
        let paused = pl.paused;
        let time = self.drag_seek.map(|f| f as f64 * pl.duration).unwrap_or(pl.time);
        let duration = pl.duration;
        let frame = pl.frame.clone();
        let loading = pl.loading || pl.buffering || pl.show_seeking_spinner();
        let error = pl.error.clone().or(pl.init_error.clone());
        let audio_only = pl.audio_only;
        let video = pl.video.clone();
        let mpv = pl.mpv();
        let vsize = pl.video_size;
        let seek_pill = match pl.keyboard_feedback() {
            Some(KeyboardFeedback::Seek(by)) => Some(by),
            _ => None,
        };
        let seek_bar_only = seek_pill.is_some() && !mini;
        let auto_trim = pl.auto_crop.trim;
        let ui = *cx.global::<UiState>();
        let short_cover = video.as_ref().filter(|_| ui.shorts && !mini && !self.pip && !audio_only && (pl.loading || frame.is_none()) && error.is_none());
        let picture = frame.clone().filter(|_| !audio_only && short_cover.is_none());
        let captions = pl.caption.is_some() && !audio_only;
        let caption_margin_target = {
            let (r, s) = (self.root_bounds.get(), self.seek_bounds.get());
            let rh = f32::from(r.size.height);
            let lift = f32::from(r.origin.y + r.size.height - s.origin.y) + 10.0;
            (rh, lift, s.size.height)
        };
        let (rh, lift, seek_h) = caption_margin_target;
        if seek_bar_only && self.drag_seek.is_none() {
            self.show_until = Instant::now();
        }
        // The pointer goes with the controls while it's over the video. Not only
        // when poke's timer fires: unpausing or closing the menu with the keyboard
        // hides the controls too, without a mouse move to start a timer (#381).
        let shown = self.controls_visible(paused);
        if self.controls_shown && !shown && !mini && (self.hovering || window.is_fullscreen()) {
            cx.hide_cursor_until_mouse_moves();
        }
        self.controls_shown = shown;
        let show = self.controls_visible(paused) || mini && self.hovering;
        // like youtube.com, captions move up over the controls while they show
        // and back down when they hide
        let caption_margin = {
            if (show || seek_bar_only) && !mini && rh > 0.0 && f32::from(seek_h) > 0.0 && lift > 0.0 && lift < rh / 2.0 {
                ((lift * 720.0 / rh).ceil() as u32).max(CAPTION_MARGIN)
            } else {
                CAPTION_MARGIN
            }
        };
        self.player.read(cx).set_caption_margin(caption_margin);
        let scale = window.scale_factor();
        let view = cx.entity().downgrade();
        let settings = store::settings_snapshot();
        let aspect = aspect::Mode::parse(&settings.aspect_mode);
        let full_height = settings.theater_mode
            && settings.theater_full_height
            && !ui.fullscreen
            && !ui.shorts
            && !mini
            && !self.pip;
        let aspect = if full_height { aspect.without_zoom() } else { aspect };

        // ── video surface ──
        // A card's overflow_hidden clips to a rectangle in GPUI, so the player rounds its
        // own corners: all four on the watch page, the top two in the mini player (its
        // title sits below), none when it fills the window.
        let borderless = settings.video_borderless && !self.pip;
        let round_all = !mini && !self.pip && !ui.fullscreen && !ui.windowed && !settings.theater_mode && !borderless;
        // The mini player's video sits inside the card's one-pixel border.
        let radius = if borderless { px(0.) } else if mini { (mini_player_radius().to_pixels(window.rem_size()) - px(1.)).max(px(0.)) } else { px(12.) };
        let corners = if round_all {
            Corners::all(radius)
        } else if mini && !borderless {
            Corners { top_left: radius, top_right: radius, bottom_left: px(0.), bottom_right: px(0.) }
        } else {
            Corners::default()
        };
        let has_picture = picture.is_some();
        let surface = div()
            .absolute()
            .inset_0()
            .when(mini && !borderless, |d| d.rounded_t(radius))
            .when(round_all, |d| d.rounded_xl())
            .when(!has_picture, |d| d.bg(black()))
            .child(
                canvas(
                    move |bounds, _, _| {
                        if let Some(m) = &mpv {
                            // Render at the video's own resolution, or smaller when the
                            // player shows it smaller: every frame is converted, copied and
                            // uploaded, so pixels nobody sees cost CPU, memory and GPU time.
                            // The GPU scales the image for display. A 1440p/4K stream only
                            // renders above 1080p when the player is that large (#370).
                            let (vw, vh) = (vsize.0 as f32, vsize.1 as f32);
                            if vw > 0.0 && vh > 0.0 {
                                let aw = f32::from(bounds.size.width) * scale;
                                let ah = f32::from(bounds.size.height) * scale;
                                // cropping modes enlarge a part of the frame
                                let crops = matches!(aspect, aspect::Mode::Auto | aspect::Mode::Ratio(_));
                                let k = render_scale(vw, vh, aw, ah, crops, captions);
                                let w = (((vw * k / 32.0).round() as u32) * 32).clamp(32, 3840);
                                let h = ((w as f64 * vh as f64) / vw as f64).round().clamp(16.0, 2160.0) as u32;
                                m.set_render_size(w, h);
                            } else {
                                let aw = f32::from(bounds.size.width) * scale;
                                let ah = f32::from(bounds.size.height) * scale;
                                m.set_render_size((aw as u32).min(1280), (ah as u32).min(720));
                            }
                        }
                    },
                    move |bounds, _, window, _| {
                        // the frame, cropped / zoomed for the aspect mode; what falls
                        // outside the player is clipped by paint_image
                        if let Some(f) = picture {
                            let dims = f.size(0);
                            let fsize = (i32::from(dims.width) as f32, i32::from(dims.height) as f32);
                            let (region, fit) = aspect::resolve(aspect, fsize, (vsize.0 as f32, vsize.1 as f32), auto_trim);
                            let layout = aspect::layout((f32::from(bounds.size.width), f32::from(bounds.size.height)), fsize, region, fit);
                            let (x, y, w, h) = layout;
                            let bw = f32::from(bounds.size.width);
                            let bh = f32::from(bounds.size.height);
                            let image = if matches!(fit, aspect::Fit::Contain) && (bw - w).abs() <= 2.5 && (bh - h).abs() <= 2.5 {
                                bounds
                            } else {
                                Bounds::new(bounds.origin + point(px(x), px(y)), size(px(w), px(h)))
                            };
                            let clip = if full_height {
                                let (x, y, w, h) = region.in_frame(layout);
                                let visible = Bounds::new(bounds.origin + point(px(x), px(y)), size(px(w), px(h)));
                                bounds.intersect(&visible)
                            } else {
                                bounds
                            };
                            if image.origin != bounds.origin || image.size != bounds.size {
                                window.paint_quad(fill(bounds, black()).corner_radii(corners));
                            }
                            let _ = window.paint_image(clip, image, corners, f, 0, false);
                        }
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                                let _ = view.update(cx, |view, cx| view.finish_pointer_press(cx));
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .when_some(short_cover, |d, v| {
                d.child(img(SharedString::from(v.thumbnail.clone())).absolute().size_full().object_fit(ObjectFit::Cover))
            })
            .when(audio_only, |d| {
                d.when_some(video.as_ref().map(|v| v.thumbnail.clone()), |d, t| {
                    d.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img(SharedString::from(t)).h(relative(0.7)).rounded_xl().object_fit(ObjectFit::Contain))
                            .child(
                                div()
                                    .absolute()
                                    .top_3()
                                    .left_3()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(hsla(0., 0., 0., 0.6))
                                    .text_xs()
                                    .text_color(white())
                                    .child(icon("headphones").size_4().text_color(white()))
                                    .child(translate("Audio only")),
                            ),
                    )
                })
            });

        let mut root = div()
            .id(if mini { "player-mini" } else { "player-main" })
            .relative()
            .size_full()
            .when(!mini, |d| d.overflow_hidden())
            .when(mini, |d| d.rounded_t(radius))
            .when(round_all, |d| d.rounded_xl())
            .when(self.drag_seek.is_some(), |d| d.cursor_pointer())
            .when(!has_picture, |d| d.bg(black()))
            .child({
                let cell = self.root_bounds.clone();
                canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().size_full()
            })
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                this.hovering = *h;
                if *h {
                    if matches!(this.player.read(cx).keyboard_feedback(), Some(KeyboardFeedback::Seek(_))) {
                        this.player.update(cx, |p, cx| {
                            p.clear_keyboard_feedback();
                            cx.notify();
                        });
                    }
                    this.poke(cx);
                } else {
                    this.hover_frac = None;
                    this.vol_hover = false;
                    this.show_until = Instant::now();
                    this.finish_pointer_press(cx);
                }
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                // the button was let go somewhere we didn't see
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.finish_pointer_press(cx);
                    this.pip_press = None;
                }
                // PiP: dragging the picture moves the window; in the mini player it
                // moves the mini player
                if let Some(origin) = this.pip_press.filter(|_| this.drag_seek.is_none() && !this.drag_vol && this.drag_amb.is_none()) {
                    if (ev.position - origin).magnitude() >= 5. {
                        this.pip_press = None;
                        this.pip_moved = true;
                        if this.mini {
                            crate::ui::app::begin_mini_drag(origin, cx);
                        } else {
                            this.pip_move_echo = true;
                            crate::ui::pip::begin_window_move(window);
                        }
                        return;
                    }
                }
                // a seek or volume drag whose release we missed (something under
                // the pointer kept it) ends here, where the button was last held
                if (this.drag_seek.is_some() || this.drag_vol || this.drag_amb.is_some()) && ev.pressed_button != Some(MouseButton::Left) {
                    this.finish_drag(cx);
                }
                let prev_hover = this.hover_frac;
                let prev_drag = this.drag_seek;
                let mut changed = if let Some(_) = this.drag_seek {
                    let f = Self::frac_in(this.seek_bounds.get(), ev.position.x);
                    this.drag_seek = Some(f);
                    this.hover_frac = Some(f);
                    prev_drag.is_none_or(|p| (p - f).abs() >= 0.001)
                } else if this.drag_vol {
                    let f = Self::frac_in(this.vol_bounds.get(), ev.position.x);
                    this.player.update(cx, |p, _| p.set_volume_live(f as f64 * 100.0));
                    true
                } else if let Some(idx) = this.drag_amb {
                    let f = Self::frac_in(this.amb_bounds[idx].get(), ev.position.x);
                    Self::apply_amb_slider(idx, f, &this.player, cx);
                    true
                } else {
                    let sb = this.seek_bounds.get();
                    let near = ev.position.y >= sb.origin.y - px(12.) && ev.position.y <= sb.origin.y + sb.size.height + px(8.);
                    let next_hover = if near && ev.position.x >= sb.origin.x && ev.position.x <= sb.origin.x + sb.size.width {
                        Some(Self::frac_in(sb, ev.position.x))
                    } else {
                        None
                    };
                    let moved = match (prev_hover, next_hover) {
                        (None, None) => false,
                        (Some(a), Some(b)) => (a - b).abs() >= 0.001,
                        _ => true,
                    };
                    this.hover_frac = next_hover;
                    moved
                };
                if matches!(this.player.read(cx).keyboard_feedback(), Some(KeyboardFeedback::Seek(_))) {
                    this.player.update(cx, |p, cx| {
                        p.clear_keyboard_feedback();
                        cx.notify();
                    });
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
                this.poke(cx);
            }))
            // a press anywhere the seek preview shows (just above/below the
            // thin bar) seeks there, the same as pressing the bar itself
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if this.mini || this.drag_seek.is_some() || this.hover_frac.is_none() {
                        return;
                    }
                    let f = Self::frac_in(this.seek_bounds.get(), ev.position.x);
                    this.drag_seek = Some(f);
                    this.hover_frac = Some(f);
                    this.zone_seek = Some(Instant::now());
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.finish_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.finish_drag(cx)),
            )
            .child(surface);

        // click layer: pause / double-click fullscreen
        root = root.child(
            div()
                .id("click-layer")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        if this.pip {
                            if std::mem::take(&mut this.pip_move_echo) {
                                return;
                            }
                            this.pip_moved = false;
                            this.pip_press = Some(ev.position);
                            return;
                        }
                        if this.mini {
                            // a press that moves drags the mini player (see on_mouse_move)
                            this.pip_moved = false;
                            this.pip_press = Some(ev.position);
                            return;
                        }
                        let at = Instant::now();
                        this.press = Some(at);
                        this.press_boosted = false;
                        let wh = window.window_handle();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(450)).await;
                            let _ = cx.update(|cx| {
                                let active = wh.update(cx, |_, window, _| window.is_window_active()).unwrap_or(false);
                                let _ = this.update(cx, |this, cx| {
                                    if !active || !this.hovering {
                                        if this.press == Some(at) {
                                            this.press = None;
                                        }
                                        return;
                                    }
                                    if this.press == Some(at) && this.drag_seek.is_none() {
                                        this.press_boosted = true;
                                        this.player.update(cx, |p, cx| p.start_boost(cx));
                                        cx.notify();
                                    }
                                });
                            });
                        })
                        .detach();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        if this.mini {
                            return;
                        }
                        cx.stop_propagation();
                        this.menu = None;
                        let items = context_items(&this.player, this.pip, cx);
                        crate::ui::app::open_player_menu(ev.position, items, window, cx);
                    }),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    // the release that ends a press-and-hold, or a PiP window move, isn't a click
                    this.press = None;
                    this.pip_press = None;
                    let just_ended_boost = this.last_boost_ended_at.take().is_some_and(|t| t.elapsed() < Duration::from_millis(300));
                    if std::mem::take(&mut this.press_boosted) || just_ended_boost || std::mem::take(&mut this.pip_moved) {
                        return;
                    }
                    if this.zone_seek.take().map(|t| t.elapsed() < Duration::from_millis(800)).unwrap_or(false) {
                        return;
                    }
                    if this.menu.is_some() || this.menu_closed_at.elapsed() < std::time::Duration::from_millis(400) {
                        this.menu = None;
                        cx.notify();
                        return;
                    }
                    if this.mini {
                        navigate_to_current(this, window, cx);
                        return;
                    }
                    let now = Instant::now();
                    let dbl = this.last_click.map(|t| now.duration_since(t) < Duration::from_millis(300)).unwrap_or(false);
                    this.last_click = Some(now);
                    if dbl && store::settings_snapshot().double_click_fullscreen {
                        crate::ui::app::toggle_fullscreen(window, cx);
                        // undo the pause toggle from the first click, and its bezel
                        this.player.update(cx, |p, cx| {
                            p.toggle_pause(cx);
                            p.clear_keyboard_feedback();
                        });
                    } else {
                        this.player.update(cx, |p, cx| p.toggle_pause_with_feedback(cx));
                    }
                    this.poke(cx);
                })),
        );

        if !mini && !audio_only {
            if let Some(layer) = self.render_endscreen(time, vsize, aspect, full_height, cx) {
                root = root.child(layer);
            }
        }

        // the watch page's menu drawer dims the page; the video is drawn over the
        // page, so it dims itself to match
        if !mini && !self.pip && ui.drawer_open {
            root = root.child(div().absolute().inset_0().with_animation(
                "drawer-dim-in",
                Animation::new(std::time::Duration::from_millis(200)),
                |d, t| d.bg(hsla(0., 0., 0., 0.45 * t)),
            ));
        }

        let player = self.player.read(cx);
        if !mini {
            let big = !self.pip && (ui.fullscreen || ui.windowed);
            let boost = player.boost.map(|before| (before * 2.0).clamp(2.0, 4.0));
            for layer in feedback_layers(player.keyboard_feedback(), player.feedback_serial(), boost, big) {
                root = root.child(layer);
            }
        }

        // loading / error overlays
        if let Some(e) = error {
            let retry_player = self.player.clone();
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .p_6()
                    .when(mini, |d| d.rounded_t(radius))
                    .bg(hsla(0., 0., 0., 0.85))
                    .child(icon("circle-alert").size_10().text_color(white()))
                    .child(div().text_color(white()).text_center().max_w(px(560.)).text_sm().child(playback_error_message(&e)))
                    .when(!mini, |d| {
                        d.child(
                            div().flex().flex_wrap().justify_center().gap_2().child(
                                div()
                                    .id("retry")
                                    .px_4()
                                    .py_2()
                                    .rounded_full()
                                    .bg(white())
                                    .text_color(black())
                                    .text_sm()
                                    .cursor_pointer()
                                    .child(translate("Retry"))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        retry_player.update(cx, |p, cx| {
                                            if let Some(v) = p.video.clone() {
                                                let t = p.time;
                                                p.play(v, Some(t), cx);
                                            }
                                        });
                                    }),
                            ).when_some(video.as_ref(), |buttons, video| {
                                let id = crate::api::http::urlencode(&video.id);
                                let url = format!("https://www.youtube.com/watch?v={id}");
                                buttons.child(
                                    div()
                                        .id("playback-open-youtube")
                                        .px_4()
                                        .py_2()
                                        .rounded_full()
                                        .bg(hsla(0., 0., 1., 0.15))
                                        .text_color(white())
                                        .text_sm()
                                        .cursor_pointer()
                                        .child(translate("Open on YouTube"))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            let _ = open::that_detached(&url);
                                        }),
                                )
                            }),
                        )
                    }),
            );
        } else if loading {
            root = root.child(
                div().absolute().inset_0().flex().items_center().justify_center().child(
                    icon("loader-circle").size_12().text_color(white()).with_animation(
                        "player-spin",
                        Animation::new(Duration::from_millis(900)).repeat(),
                        |svg, d| svg.with_transformation(Transformation::rotate(percentage(d))),
                    ),
                ),
            );
        }

        if mini {
            return root.child(self.render_mini_controls(show, paused, time, duration, radius, cx)).into_any_element();
        }

        if let Some(video) = video.filter(|v| ui.shorts && !self.pip && v.is_short) {
            root = root.child(
                icon_button("sh-download", "download", cx)
                    .absolute()
                    .top_3()
                    .right_3()
                    .bg(p.chip)
                    .occlude()
                    .tooltip(crate::ui::app::text_tooltip(translate("Download")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |ev, window, cx| {
                        cx.stop_propagation();
                        crate::ui::download_menu::open(ev.position(), video.clone(), window, cx);
                    }),
            );
        }

        // SponsorBlock prompt / highlight
        let pl = self.player.read(cx);
        let cur_vid = pl.video.as_ref().map(|v| v.id.clone());
        let prompt = pl.sb_prompt.clone();
        let highlight = pl.highlight().cloned().filter(|h| pl.time < h.start && pl.time < 30.0);
        if let Some(seg) = prompt {
            let pp = self.player.clone();
            let end = seg.end;
            root = root.child(
                div()
                    .id("sb-skip")
                    .absolute()
                    .right_4()
                    .bottom(px(84.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .rounded_md()
                    .bg(hsla(0., 0., 0., 0.75))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.3))
                    .text_color(white())
                    .text_sm()
                    .cursor_pointer()
                    .child(div().size_2().rounded_full().bg(rgb(services::sponsor_category_color(&seg.category))))
                    .child(tf!("Skip {0}", translate(services::sponsor_category_name(&seg.category))))
                    .child(icon("skip-forward").size_4().text_color(white()))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        pp.update(cx, |p, _| p.seek_to(end))
                    }),
            );
        } else if let Some(h) = highlight {
            if self.hl_video != cur_vid {
                self.hl_video = cur_vid;
                self.hl_shown_at = Some(Instant::now());
                self.hl_dismissed = false;
                self.hl_tick = None;
            }
            let elapsed = self.hl_shown_at.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
            let fade_dur = if crate::ui::animations_enabled() { 0.5 } else { 0.0 };
            let total = 3.0 + fade_dur;
            if !self.hl_dismissed && elapsed < total {
                if self.hl_tick.is_none() {
                    self.hl_tick = Some(cx.spawn(async move |this, cx| loop {
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                        let keep = this.update(cx, |v, cx| {
                            let lim = if crate::ui::animations_enabled() { 3.5 } else { 3.0 };
                            let cont = !v.hl_dismissed && v.hl_shown_at.is_some_and(|t| t.elapsed().as_secs_f32() < lim);
                            if !cont {
                                v.hl_tick = None;
                            }
                            cx.notify();
                            cont
                        });
                        if !matches!(keep, Ok(true)) {
                            break;
                        }
                    }));
                }
                let hl_opacity = if elapsed <= 3.0 || fade_dur == 0.0 {
                    1.0
                } else {
                    window.on_next_frame(|w, _| w.refresh());
                    let ft = ((elapsed - 3.0) / fade_dur).clamp(0.0, 1.0);
                    1.0 - ft
                };
                let pp = self.player.clone();
                let start = h.start;
                let rem = (3.0 - elapsed).clamp(0.0, 3.0);
                let secs_left = rem.ceil().clamp(1.0, 3.0) as u32;
                let hl_accent = crate::ui::pal(cx).accent;
                root = root.child(
                    div()
                        .id("sb-hl")
                        .relative()
                        .overflow_hidden()
                        .absolute()
                        .right_4()
                        .bottom(px(84.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl_3()
                        .pr_2()
                        .py_2()
                        .rounded_xl()
                        .opacity(hl_opacity)
                        .bg(hsla(0., 0., 0., 0.78))
                        .text_color(white())
                        .text_sm()
                        .cursor_pointer()
                        .child(icon("sparkles-fill").size_4().text_color(hl_accent))
                        .child(translate("Jump to highlight"))
                        .child(div().text_xs().text_color(hsla(0., 0., 1., 0.72)).child(format!("{secs_left}s")))
                        .child(
                            div()
                                .id("sb-hl-close")
                                .ml_1()
                                .size_5()
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(hsla(0., 0., 1., 0.2)))
                                .child(icon("x").size_3().text_color(hsla(0., 0., 1., 0.8)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.hl_dismissed = true;
                                    this.hl_tick = None;
                                    cx.notify();
                                })),
                        )
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            pp.update(cx, |p, _| p.seek_to(start))
                        }),
                );
            }
        }

        if self.player.read(cx).show_stats {
            root = root.child(self.render_stats(cx));
        }
        if !mini && self.player.read(cx).continue_prompt {
            root = root.child(
                div()
                    .id("continue-playing-overlay")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(hsla(0., 0., 0., 0.55))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_3()
                            .px_6()
                            .py_4()
                            .rounded_xl()
                            .bg(hsla(0., 0., 0.11, 0.94))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(white())
                                    .child(translate("Video paused. Continue playing?")),
                            )
                            .child(
                                div()
                                    .id("continue-playing-yes")
                                    .px_5()
                                    .py_1p5()
                                    .rounded_full()
                                    .bg(p.accent)
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(white())
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(p.accent.opacity(0.85)))
                                    .child(translate("Yes"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.player.update(cx, |p, cx| {
                                            p.note_activity();
                                            if p.eof {
                                                if let Some(pos) = p.queue_pos {
                                                    if pos + 1 < p.queue.len() {
                                                        p.play_queue_index(pos + 1, cx);
                                                        return;
                                                    } else if p.queue_loop != crate::player::controller::QueueLoop::Off && !p.queue.is_empty() {
                                                        if p.queue_loop == crate::player::controller::QueueLoop::Once {
                                                            p.queue_loop = crate::player::controller::QueueLoop::Off;
                                                        }
                                                        p.play_queue_index(0, cx);
                                                        return;
                                                    }
                                                }
                                                p.seek_to(0.0);
                                            }
                                            p.set_paused(false, cx);
                                        });
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
        if !show || seek_bar_only {
            // the controls faded out under a still pointer: no hover-out comes for them
            self.vol_hover = false;
        }
        if show && !seek_bar_only {
            if !self.mini && !self.pip && store::settings_snapshot().show_player_title {
                if let Some(v) = &self.player.read(cx).video {
                    root = root.child(
                        div()
                            .absolute()
                            .top_3()
                            .left_3()
                            .max_w(relative(0.65))
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(hsla(0., 0., 0., 0.55))
                            .text_color(white())
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(v.title.clone()),
                    );
                }
            }
        }
        if show || seek_bar_only {
            root = root.child(self.render_controls(time, duration, ui, seek_pill, seek_bar_only, window, cx));
        }
        if let Some(m) = self.menu.or(self.closing_menu) {
            root = root.child(self.render_menu(m, window, cx));
        }
        let _ = p;
        root.into_any_element()
    }
}

/// Items of the menu shown on right-clicking the video.
impl PlayerView {
    /// YouTube end-screen cards over the video picture (#334).
    fn render_endscreen(
        &self,
        time: f64,
        vsize: (f64, f64),
        mode: aspect::Mode,
        full_height: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use crate::api::types::EndScreenTarget;
        let list = self.player.read(cx).endscreen.clone();
        if list.is_empty() {
            return None;
        }
        let active: Vec<_> = list.iter().enumerate().filter(|(_, e)| time >= e.start_secs && time <= e.end_secs).collect();
        if active.is_empty() {
            return None;
        }
        let area = self.area.get();
        let (aw, ah) = (f32::from(area.size.width), f32::from(area.size.height));
        let video = if vsize.0 > 0.0 && vsize.1 > 0.0 { (vsize.0 as f32, vsize.1 as f32) } else { (16.0, 9.0) };
        let (fsize, trim) = {
            let pl = self.player.read(cx);
            let dims = pl.frame.as_ref().map(|f| f.size(0));
            (dims.map(|d| (i32::from(d.width) as f32, i32::from(d.height) as f32)).unwrap_or(video), pl.auto_crop.trim)
        };
        let (region, fit) = aspect::resolve(mode, fsize, video, trim);
        let layout = aspect::layout((aw, ah), fsize, region, fit);
        let (ox, oy, pw, ph) = aspect::picture_region(fsize, video).in_frame(layout);
        if pw <= 0.0 || ph <= 0.0 {
            return None;
        }
        let (clip_x, clip_y, clip_w, clip_h) = if full_height {
            region.in_frame(layout)
        } else {
            (0.0, 0.0, aw, ah)
        };
        let mut container = div()
            .absolute()
            .when(full_height, |d| d.left(px(clip_x)).top(px(clip_y)).w(px(clip_w)).h(px(clip_h)))
            .when(!full_height, |d| d.inset_0())
            .overflow_hidden();
        for (i, e) in active {
            let x = ox - clip_x + e.left * pw;
            let y = oy - clip_y + e.top * ph;
            let w = (e.width * pw).max(48.0);
            let h = (w / e.aspect_ratio).max(48.0);
            let is_channel = e.style == "CHANNEL";
            let target = e.target.clone();
            let mut card = div()
                .id(("endscreen", i))
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .when(is_channel, |d| d.rounded_full())
                .when(!is_channel, |d| d.rounded_lg())
                .overflow_hidden()
                .border_2()
                .border_color(hsla(0., 0., 1., 0.35))
                .bg(hsla(0., 0., 0., 0.6))
                .shadow_lg()
                .cursor_pointer()
                .hover(|s| s.border_color(hsla(0., 0., 1., 0.85)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    if let Some(t) = &target {
                        let route = match t {
                            EndScreenTarget::Video { id, playlist_id } => Route::Watch {
                                id: id.clone(),
                                playlist: playlist_id.clone(),
                                start: None,
                            },
                            EndScreenTarget::Playlist { id, video_id } => {
                                if let Some(vid) = video_id {
                                    Route::Watch { id: vid.clone(), playlist: Some(id.clone()), start: None }
                                } else {
                                    Route::Playlist(id.clone())
                                }
                            }
                            EndScreenTarget::Channel { id } => Route::Channel(id.clone()),
                        };
                        navigate(route, window, cx);
                    }
                });
            if let Some(url) = &e.image {
                card = card.child(img(url.clone()).size_full().object_fit(ObjectFit::Cover));
            }
            if !e.title.is_empty() && !is_channel {
                card = card.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .px_2()
                        .py_1()
                        .bg(hsla(0., 0., 0., 0.72))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(white())
                        .truncate()
                        .child(e.title.clone()),
                );
            }
            container = container.child(card);
        }
        Some(container.into_any_element())
    }
}

/// How far behind the end of a live stream's window still counts as live.
const LIVE_EDGE_SLACK: f64 = 20.0;

/// The video's right-click menu: youtube.com's items in youtube.com's order,
/// then the app's own actions below a divider.
fn context_items(player: &Entity<Player>, pip: bool, cx: &App) -> Vec<crate::ui::app::MenuItem> {
    use crate::ui::app::MenuItem;
    let pl = player.read(cx);
    let ui = *cx.global::<UiState>();
    let id = pl.video.as_ref().map(|v| v.id.clone()).unwrap_or_default();
    let t = pl.time.max(0.0) as u64;
    let stats = pl.show_stats;
    let live = pl.streams.as_ref().is_some_and(|s| s.is_live) || pl.video.as_ref().is_some_and(|v| v.is_live);
    let debug = {
        let mut lines = vec![format!("Rova {}", env!("CARGO_PKG_VERSION"))];
        lines.extend(pl.stats().into_iter().map(|(k, v)| format!("{k}: {v}")));
        lines.join("\n")
    };
    let mut items = Vec::new();
    // the control bar's Picture-in-Picture button
    if !pip && !ui.shorts {
        items.push(MenuItem::new("picture-in-picture-2", translate("Picture-in-Picture"), |window, cx| {
            crate::ui::app::exit_fullscreen(window, cx);
            crate::ui::pip::open(cx);
        }));
    }
    if !id.is_empty() {
        let id1 = id.clone();
        items.push(MenuItem::new("link", translate("Copy video URL"), move |_, cx| {
            crate::ui::copy_to_clipboard(format!("https://youtu.be/{id1}"), cx);
        }));
        // a live stream has no fixed position to link to
        if !live {
            let id2 = id.clone();
            items.push(MenuItem::new("link", translate("Copy video URL at current time"), move |_, cx| {
                crate::ui::copy_to_clipboard(format!("https://youtu.be/{id2}?t={t}"), cx);
            }));
        }
        let id3 = id.clone();
        items.push(MenuItem::new("code", translate("Copy embed code"), move |_, cx| {
            crate::ui::copy_text_to_clipboard(
                format!(
                    "<iframe width=\"560\" height=\"315\" src=\"https://www.youtube.com/embed/{id3}\" title=\"YouTube video player\" frameborder=\"0\" allow=\"accelerometer; autoplay; clipboard-write; encrypted-media; gyroscope; picture-in-picture; web-share\" referrerpolicy=\"strict-origin-when-cross-origin\" allowfullscreen></iframe>"
                ),
                cx,
            );
        }));
    }
    items.push(MenuItem::new("bug", translate("Copy debug info"), move |_, cx| {
        crate::ui::copy_text_to_clipboard(debug.clone(), cx);
    }));
    {
        let player = player.clone();
        items.push(MenuItem::new("info", translate("Stats for nerds"), move |_, cx| {
            player.update(cx, |p, cx| {
                p.show_stats = !stats;
                cx.notify()
            })
        }).checked(stats));
    }
    // the app's own actions
    let first_extra = items.len();
    {
        let player = player.clone();
        items.push(MenuItem::new("camera", translate("Screenshot"), move |_, cx| player.update(cx, |p, cx| p.screenshot(cx))));
    }
    if let Some(first) = items.get_mut(first_extra) {
        first.divider = true;
    }
    items
}

fn navigate_to_current(this: &mut PlayerView, window: &mut Window, cx: &mut Context<PlayerView>) {
    if let Some(v) = this.player.read(cx).video.clone() {
        let route = if v.is_short && !store::settings_snapshot().shorts_in_player {
            Route::Shorts(Some(v.id))
        } else {
            Route::Watch { id: v.id, playlist: None, start: None }
        };
        navigate(route, window, cx);
    }
}

/// youtube.com's tooltip on a player button: what it does and its key right below in gray.
fn control_tip(label: &'static str, key: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    crate::ui::app::sidebar_tooltip(label, Some(key))
}

/// A speed for display: "2x", "1.25x", "0.5x".
fn speed_text(speed: f64) -> String {
    format!("{}x", (speed * 100.0).round() / 100.0)
}

/// youtube.com's feedback over the video: the round "bezel" in the middle that
/// grows and fades out (play, pause, mute, volume, speed), the box near the top
/// with the volume or speed, the ripple at the side when seeking, and the "2x"
/// pill while the video is held. `big` is the fullscreen size.
fn feedback_layers(feedback: Option<KeyboardFeedback>, _serial: u64, boost: Option<f64>, big: bool) -> Vec<AnyElement> {
    let k = if big { 1.5 } else { 1.0 };
    let mut layers = Vec::new();

    let bezel = match feedback {
        Some(KeyboardFeedback::Play) => Some("play-fill"),
        Some(KeyboardFeedback::Pause) => Some("pause-fill"),
        Some(KeyboardFeedback::Mute(true)) => Some("volume-x"),
        Some(KeyboardFeedback::Mute(false)) => Some("volume-2"),
        Some(KeyboardFeedback::Volume(v)) => Some(if v <= 0.0 { "volume-x" } else if v < 50.0 { "volume-1" } else { "volume-2" }),
        Some(KeyboardFeedback::Speed(_)) => Some("gauge"),
        _ => None,
    };
    if let Some(name) = bezel {
        let (circle, glyph) = (56.0 * k, 28.0 * k);
        layers.push(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(circle))
                        .rounded_full()
                        .bg(hsla(0., 0., 0., 0.55))
                        .child(icon(name).size(px(glyph)).text_color(white())),
                )
                .into_any_element(),
        );
    }

    let text = match feedback {
        Some(KeyboardFeedback::Volume(v)) => Some(tf!("{0}%", v.round())),
        Some(KeyboardFeedback::Speed(speed)) => Some(speed_text(speed)),
        _ => None,
    };
    if let Some(text) = text {
        layers.push(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(relative(0.1))
                .flex()
                .justify_center()
                .child(
                    div()
                        .px(px(20. * k))
                        .py(px(10. * k))
                        .rounded(px(4.))
                        .bg(hsla(0., 0., 0., 0.55))
                        .text_color(white())
                        .text_size(px(22. * k))
                        .font_weight(FontWeight::MEDIUM)
                        .child(text),
                )
                .into_any_element(),
        );
    }

    // pressing and holding the video: "2x" with two arrows, at the top
    if let Some(rate) = boost {
        let arrows = div().flex().items_center().children((0..2u64).map(|i| {
            icon("play-fill")
                .size(px(13. * k))
                .text_color(white())
                .with_animation(("boost-arrow", i), Animation::new(Duration::from_millis(900)).repeat(), move |arrow, t| {
                    arrow.opacity(if (t * 2.0 - i as f32).rem_euclid(2.0) < 1.0 { 1.0 } else { 0.4 })
                })
        }));
        layers.push(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(12. * k))
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6. * k))
                        .px(px(16. * k))
                        .py(px(7. * k))
                        .rounded_full()
                        .bg(hsla(0., 0., 0., 0.6))
                        .text_color(white())
                        .text_size(px(16. * k))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(speed_text(rate))
                        .child(arrows),
                )
                .into_any_element(),
        );
    }
    layers
}

impl PlayerView {
    fn render_mini_controls(&self, show: bool, paused: bool, time: f64, duration: f64, radius: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let frac = if duration > 0.0 { (time / duration) as f32 } else { 0.0 };
        let hover = self.hover_frac.filter(|_| duration > 0.0 && self.hovering);
        let preview_frac = self.drag_seek.or(hover).filter(|_| duration > 0.0);
        let active = self.drag_seek.is_some() || hover.is_some();
        let seek_b = self.seek_bounds.clone();
        let pp = self.player.clone();
        let pp2 = self.player.clone();
        let pp3 = self.player.clone();
        let bar_h = if active { 5. } else { 3. };
        div()
            .absolute()
            .inset_0()
            .rounded_t(radius)
            .when(show, |d| {
                d.bg(hsla(0., 0., 0., 0.4))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_6()
                            .child(
                                div()
                                    .id("mini-prev")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size_9()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                    .active(|s| s.bg(hsla(0., 0., 1., 0.28)))
                                    .child(icon("skip-back").size_6().text_color(white()))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        pp3.update(cx, |p, cx| {
                                            if let Some(i) = p.queue_pos.filter(|i| *i > 0) {
                                                p.play_queue_index(i - 1, cx);
                                            } else {
                                                p.seek_to(0.0);
                                            }
                                        })
                                    }),
                            )
                            .child(
                                div()
                                    .id("mini-play")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size_12()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                    .active(|s| s.bg(hsla(0., 0., 1., 0.28)))
                                    .child(icon(if paused { "play" } else { "pause" }).size_10().text_color(white()))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        pp.update(cx, |p, cx| {
                                            p.toggle_pause(cx);
                                            cx.notify()
                                        })
                                    }),
                            )
                            .child(
                                div()
                                    .id("mini-next")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size_9()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                    .active(|s| s.bg(hsla(0., 0., 1., 0.28)))
                                    .child(icon("skip-forward").size_6().text_color(white()))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        pp2.update(cx, |p, cx| {
                                            if let Some(i) = p.queue_pos.filter(|i| i + 1 < p.queue.len()) {
                                                p.play_queue_index(i + 1, cx);
                                            }
                                        })
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_1()
                            .left_1()
                            .child(
                                div()
                                    .id("mini-expand")
                                    .p_1()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.2)))
                                    .child(icon("maximize-2").size_5().text_color(white()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        navigate_to_current(this, window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div().absolute().top_1().right_1().child(
                            div()
                                .id("mini-close")
                                .p_1()
                                .rounded_full()
                                .cursor_pointer()
                                .hover(|s| s.bg(hsla(0., 0., 1., 0.2)))
                                .child(icon("x").size_5().text_color(white()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.player.update(cx, |p, cx| p.stop(cx));
                                })),
                        ),
                    )
            })
            .when_some(preview_frac, |d, pf| {
                let target_t = (pf as f64 * duration).clamp(0.0, duration);
                let label = format!("{} / {}", format_duration(target_t as u64), format_duration(duration as u64));
                let blur = store::settings_snapshot().sidebar_blur;
                d.child(
                    div()
                        .absolute()
                        .bottom(px(14.))
                        .left(px(8.))
                        .rounded(px(6.))
                        .overflow_hidden()
                        .when(blur, |el| el.child(crate::ui::backdrop_blur_layer(px(6.), hsla(0., 0., 0., 0.52))))
                        .when(!blur, |el| el.bg(hsla(0., 0., 0., 0.78)))
                        .child(
                            div()
                                .relative()
                                .px(px(6.))
                                .py(px(2.))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(white())
                                .child(label),
                        ),
                )
            })
            .child(
                div()
                    .id("mini-seek-wrap")
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .pt(px(10.))
                    .pb_0()
                    .cursor_pointer()
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(bar_h))
                            .bg(hsla(0., 0., 1., 0.25))
                            .child(canvas(move |b, _, _| seek_b.set(b), |_, _, _, _| {}).absolute().size_full())
                            .when_some(hover, |d, hv| d.child(div().absolute().top_0().left_0().h_full().w(relative(hv)).bg(hsla(0., 0., 1., 0.45))))
                            .child(div().absolute().top_0().left_0().h_full().w(relative(frac)).bg(pal(cx).accent))
                            .when(active, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top(px(bar_h / 2. - 5.))
                                        .left(relative(frac))
                                        .ml(px(-5.))
                                        .size(px(10.))
                                        .rounded_full()
                                        .bg(pal(cx).accent),
                                )
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.pip_press = None;
                            let f = Self::frac_in(this.seek_bounds.get(), ev.position.x);
                            this.drag_seek = Some(f);
                            this.hover_frac = Some(f);
                            this.zone_seek = Some(Instant::now());
                            cx.notify();
                        }),
                    )
                    .on_click(|_, _, cx| cx.stop_propagation()),
            )
    }

    fn render_controls(
        &mut self,
        time: f64,
        duration: f64,
        ui: UiState,
        seek_pill: Option<f64>,
        seek_bar_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = pal(cx);
        let pl = self.player.read(cx);
        let paused = pl.paused;
        let volume = pl.volume;
        let muted = pl.muted;
        let segments = pl.segments.clone();
        let chapters = pl.chapters.clone();
        let cache = pl.buffered_ranges();
        let caption_on = pl.caption.is_some();
        let has_captions = pl.streams.as_ref().map(|s| !s.captions.is_empty()).unwrap_or(false);
        let storyboard = pl.storyboard.clone();
        let st = store::settings_snapshot();
        let heatmap = if st.show_heatmap { pl.heatmap.clone() } else { Vec::new() };
        let has_prev = pl.has_previous();
        let has_next = pl.queue_pos.map(|i| i + 1 < pl.queue.len()).unwrap_or(false)
            || crate::player::controller::player(cx) == self.player && crate::ui::app::has_autoplay_next(cx);
        let chapter_title = pl.current_chapter().map(|c| c.title.clone());
        let is_live = pl.streams.as_ref().map(|s| s.is_live).unwrap_or(false);
        let sb_show = store::settings_snapshot().sponsorblock;
        let sb_actions = store::settings_snapshot().sb_actions.clone();
        let fb_serial = pl.feedback_serial();
        let fb_is_seek = matches!(pl.keyboard_feedback(), Some(KeyboardFeedback::Seek(_)));
        if fb_serial != self.last_seek_serial {
            self.last_seek_serial = fb_serial;
            if fb_is_seek && duration > 0.0 && crate::ui::animations_enabled() && self.drag_seek.is_none() {
                self.seek_anim = Some((self.last_shown_time, time, Instant::now()));
            }
        }
        let bar_time = if self.drag_seek.is_some() {
            self.seek_anim = None;
            time
        } else if let Some((from, to, started)) = self.seek_anim {
            let raw = (started.elapsed().as_secs_f32() / 0.25).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - raw).powi(3);
            let shown = from + (to - from) * ease as f64;
            if raw >= 1.0 {
                self.seek_anim = None;
                to
            } else {
                window.on_next_frame(|w, _| w.refresh());
                shown
            }
        } else {
            time
        };
        self.last_shown_time = bar_time;
        let frac = if duration > 0.0 { (bar_time / duration) as f32 } else { 0.0 };
        let hover = self.hover_frac.filter(|_| duration > 0.0 && self.hovering && !seek_bar_only);
        let accent = p.accent;
        let seek_b = self.seek_bounds.clone();
        let vol_b = self.vol_bounds.clone();
        // Narrow frames (the Shorts player) only get the essential buttons.
        let bar_w = f32::from(self.seek_bounds.get().size.width);
        let narrow = bar_w > 0.0 && bar_w < 560.0;
        // volume slider is hidden inside the volume button and slides out on hover (or drag)
        let vol_open = self.vol_hover || self.drag_vol;
        let now = Instant::now();
        let anim_on = crate::ui::animations_enabled();
        let vol_target = if vol_open { 1.0 } else { 0.0 };
        let vol_dt = now.duration_since(self.vol_anim_at).as_secs_f32().clamp(0.0, 0.1);
        self.vol_anim_at = now;
        if !anim_on {
            self.vol_anim = vol_target;
        } else {
            let step = vol_dt / 0.18;
            if self.vol_anim < vol_target {
                self.vol_anim = (self.vol_anim + step).min(vol_target);
            } else if self.vol_anim > vol_target {
                self.vol_anim = (self.vol_anim - step).max(vol_target);
            }
            if (self.vol_anim - vol_target).abs() > 0.001 {
                window.on_next_frame(|w, _| w.refresh());
            }
        }
        let prev_target = if has_prev { 1.0 } else { 0.0 };
        let prev_dt = now.duration_since(self.prev_anim_at).as_secs_f32().clamp(0.0, 0.1);
        self.prev_anim_at = now;
        if !anim_on {
            self.prev_anim = prev_target;
        } else {
            let step = prev_dt / 0.22;
            if self.prev_anim < prev_target {
                self.prev_anim = (self.prev_anim + step).min(prev_target);
            } else if self.prev_anim > prev_target {
                self.prev_anim = (self.prev_anim - step).max(prev_target);
            }
            if (self.prev_anim - prev_target).abs() > 0.001 {
                window.on_next_frame(|w, _| w.refresh());
            }
        }
        let hide_time = narrow && vol_open && bar_w < 400.0;
        let compact = bar_w > 0.0 && bar_w < 760.0;

        // seek bar: one segment per chapter (2px gaps), hovered chapter grows
        let active = hover.is_some() || self.drag_seek.is_some();
        let hover_t = hover.map(|h| h as f64 * duration);
        let spans = chapter_spans(&chapters, duration, store::settings_snapshot().hide_chapters);
        let multi = spans.len() > 1;
        let base_h = if active { 5. } else if seek_bar_only { 4. } else { 3. };
        let sb_spans = visible_sb_spans(&segments, duration, sb_show, &sb_actions);
        let mut bar = div()
            .id("seekbar")
            .relative()
            .w_full()
            .h(px(base_h))
            .cursor_pointer()
            .child(canvas(move |b, _, _| seek_b.set(b), |_, _, _, _| {}).absolute().size_full());
        for (i, (a, b)) in spans.iter().copied().enumerate() {
            let w = b - a;
            let local = |f: f32| ((f - a) / w).clamp(0.0, 1.0);
            let hovered_here = hover.map(|h| h >= a && h < b).unwrap_or(false);
            let h_px = if hovered_here && multi { 9. } else { base_h };
            let seg = div()
                .relative()
                .size_full()
                .overflow_hidden()
                .bg(hsla(0., 0., 1., 0.25))
                .children(cache.iter().filter_map(|&(start, end)| {
                    if duration <= 0.0 { return None }
                    let left = local((start / duration) as f32);
                    let right = local((end / duration) as f32);
                    (right > left).then(|| div().absolute().top_0().left(relative(left)).h_full().w(relative(right - left)).bg(hsla(0., 0., 1., 0.4)))
                }))
                .when_some(hover, |d, hv| d.child(div().absolute().top_0().left_0().h_full().w(relative(local(hv))).bg(hsla(0., 0., 1., 0.5))))
                .child(div().absolute().top_0().left_0().h_full().w(relative(local(frac))).bg(accent))
                // SponsorBlock segments sit above played progress with 0.7 opacity
                // (matching the SponsorBlock extension) so passed segments stay visible
                // while the played bar shows through underneath
                .children(sb_spans.iter().filter_map(|s| {
                    let left = local(s.start);
                    let right = local(s.end);
                    (right > left).then(|| div().absolute().top_0().left(relative(left)).h_full().w(relative(right - left)).bg(sb_segment_bg(s.color)))
                }));
            bar = bar.child(
                div()
                    .absolute()
                    .left(relative(a))
                    .w(relative(w))
                    .bottom(px(-(h_px - base_h) / 2.))
                    .h(px(h_px))
                    .when(multi && i + 1 < spans.len(), |d| d.pr(px(2.)))
                    .child(seg),
            );
        }
        // "Most replayed" smooth curve above the bar while hovering it, like YouTube
        let show_heatmap = active && duration > 0.0 && !heatmap.is_empty();
        if show_heatmap {
            bar = bar.child(render_heatmap(&heatmap, duration, base_h));
        }
        if let Some(delta) = seek_pill.filter(|_| !self.mini) {
            let secs = delta.round() as i64;
            let label = if secs > 0 { format!("+{secs}") } else { format!("{secs}") };
            let pill_h = 32.0_f32;
            let pill_w = if label.len() <= 3 { pill_h } else { pill_h + (label.len() - 3) as f32 * 8.0 };
            bar = bar.child(
                div()
                    .absolute()
                    .top(px(base_h / 2. - pill_h / 2.))
                    .left(relative(frac))
                    .ml(px(-pill_w / 2.))
                    .w(px(pill_w))
                    .h(px(pill_h))
                    .rounded_full()
                    .bg(accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(white())
                    .child(label),
            );
        } else {
            bar = bar.child(
                div()
                    .absolute()
                    .top(px(base_h / 2. - 6.5))
                    .left(relative(frac))
                    .ml(px(-6.5))
                    .size(px(13.))
                    .rounded_full()
                    .bg(accent)
                    .when(!active, |d| d.invisible()),
            );
        }

        // hover preview: storyboard frame, chapter title, SponsorBlock category, time
        let preview = hover.zip(hover_t).map(|(h, t)| {
            let chap = chapters.iter().rev().find(|c| c.start <= t).map(|c| c.title.clone()).filter(|_| multi);
            let sb_labels = hovered_sb_categories(&sb_spans, h);
            let (fw, fh) = storyboard.as_ref().map(|sb| {
                let k = 192.0 / sb.width.max(1) as f32;
                (px(sb.width as f32 * k), px(sb.height as f32 * k))
            }).unwrap_or((px(192.), px(108.)));
            let sb_el = storyboard.as_ref().and_then(|sb| {
                let (url, col, row, sheet_rows) = sb.frame_at(t, duration)?;
                Some(
                    div()
                        .relative()
                        .w(fw)
                        .h(fh)
                        .overflow_hidden()
                        .rounded_lg()
                        .border_2()
                        .border_color(white())
                        .bg(black())
                        .shadow_lg()
                        .child(
                            img(SharedString::from(url))
                                .absolute()
                                .left(-(fw * col as f32))
                                .top(-(fh * row as f32))
                                .w(fw * sb.cols as f32)
                                .h(fh * sheet_rows as f32)
                                .object_fit(ObjectFit::Fill),
                        ),
                )
            });
            let box_w = fw;
            let b = self.seek_bounds.get();
            let half = box_w / 2.;
            let x = (b.size.width * (t / duration.max(0.001)) as f32).max(half).min((b.size.width - half).max(half));
            let pill_bg = hsla(0., 0., 0., 0.78);
            div()
                .absolute()
                .bottom(px(if show_heatmap { 102. } else { 70. }))
                .left(x + px(12.) - half)
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .w(box_w)
                .children(sb_el)
                .when_some(chap, |d, c| {
                    d.child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(pill_bg)
                            .text_xs()
                            .text_color(white())
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .max_w_full()
                            .child(c),
                    )
                })
                .when(!sb_labels.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1()
                            .children(sb_labels.into_iter().map(|(color, name)| {
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_1p5()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(pill_bg)
                                    .whitespace_nowrap()
                                    .child(div().flex_none().size_2().rounded_full().bg(rgb(color)))
                                    .child(div().text_xs().text_color(white()).font_weight(FontWeight::MEDIUM).child(translate(name)))
                            })),
                    )
                })
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .bg(pill_bg)
                        .text_xs()
                        .text_color(white())
                        .font_weight(FontWeight::MEDIUM)
                        .child(format_duration(t as u64)),
                )
        });

        let pp = self.player.clone();
        let ctl_btn_sized = |id: &'static str, name: &str, icon_px: Pixels| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(if compact { px(32.) } else { px(40.) })
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                .child(icon(name).size(icon_px).text_color(white()))
        };
        let ctl_btn = |id: &'static str, name: &str| {
            ctl_btn_sized(id, name, if compact { px(20.) } else { px(24.) })
        };
        let main_icon_sz = if compact { px(16.) } else { px(19.) };
        let vol_icon = if muted || volume <= 0.0 { "volume-x" } else if volume < 50.0 { "volume-1" } else { "volume-2" };
        let vol_frac = if muted { 0.0 } else { (volume / 100.0).min(1.0) as f32 };
        // like youtube.com: a red dot at the live edge, grey behind it; clicking
        // the badge goes back to live (#281)
        let behind_live = is_live && duration > 0.0 && duration - time > LIVE_EDGE_SLACK;
        let time_text: AnyElement = if is_live {
            div()
                .id("c-live")
                .flex()
                .items_center()
                .gap_1p5()
                .px_1()
                .rounded_md()
                .when(behind_live, |d| d.cursor_pointer().hover(|s| s.bg(hsla(0., 0., 1., 0.15))))
                .child(div().size_2().rounded_full().bg(if behind_live { hsla(0., 0., 0.75, 1.) } else { rgb(0xff0000).into() }))
                .child(translate("LIVE").to_string())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if behind_live {
                        this.player.update(cx, |p, cx| {
                            let end = p.duration;
                            p.seek_to(end);
                            cx.notify();
                        });
                    }
                }))
                .into_any_element()
        } else {
            let text = if self.show_remaining && duration > 0.0 {
                let left = (duration - time).max(0.0) as u64;
                format!("-{} / {}", format_duration(left), format_duration(duration as u64))
            } else {
                format!("{} / {}", format_duration(time as u64), format_duration(duration as u64))
            };
            div()
                .id("c-time")
                .flex()
                .items_center()
                .justify_center()
                .h(px(26.))
                .px_2()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.show_remaining = !this.show_remaining;
                    cx.notify();
                }))
                .child(div().line_height(relative(1.0)).pb(px(1.5)).child(text))
                .into_any_element()
        };

        let left = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(ctl_btn_sized("c-play", if paused { "play-fill" } else { "pause-fill" }, main_icon_sz).tooltip(control_tip(if paused { "Play" } else { "Pause" }, "k")).on_click({
                let pp = pp.clone();
                move |_, _, cx| pp.update(cx, |p, cx| { p.toggle_pause(cx); cx.notify() })
            }))
            .when(self.prev_anim > 0.01, |d| {
                let playback = self.player.clone();
                let full_w = if compact { 32. } else { 40. };
                let w = px(full_w * self.prev_anim);
                d.child(
                    div()
                        .flex_none()
                        .w(w)
                        .opacity(self.prev_anim)
                        .when(self.prev_anim < 0.999, |d| d.overflow_hidden())
                        .child(ctl_btn_sized("c-prev", "skip-back", main_icon_sz).tooltip(control_tip("Previous", "SHIFT+p")).on_click(move |_, window, cx| {
                            if crate::player::controller::player(cx) == playback {
                                crate::ui::app::play_previous(window, cx);
                            } else {
                                playback.update(cx, |p, cx| {
                                    if let Some(index) = p.queue_pos.filter(|i| *i > 0) {
                                        p.play_queue_index(index - 1, cx);
                                    }
                                });
                            }
                        })),
                )
            })
            .when(has_next, |d| {
                let playback = self.player.clone();
                d.child(ctl_btn_sized("c-next", "skip-forward", main_icon_sz).tooltip(control_tip("Next", "SHIFT+n")).on_click(move |_, window, cx| {
                    if crate::player::controller::player(cx) == playback {
                        crate::ui::app::play_next(window, cx);
                    } else {
                        playback.update(cx, |p, cx| {
                            if let Some(index) = p.queue_pos.filter(|i| i + 1 < p.queue.len()) {
                                p.play_queue_index(index + 1, cx);
                            }
                        });
                    }
                }))
            })
            .child(
                div()
                    .id("vol-group")
                    .flex()
                    .flex_none()
                    .items_center()
                    .group("vol")
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        if this.vol_hover != *h {
                            this.vol_hover = *h;
                            cx.notify();
                        }
                    }))
                    .child(ctl_btn_sized("c-mute", vol_icon, main_icon_sz).tooltip(control_tip(if muted { "Unmute" } else { "Mute" }, "m")).on_click({
                        let pp = pp.clone();
                        move |_, _, cx| pp.update(cx, |p, cx| { p.toggle_mute(); cx.notify() })
                    }))
                    .when(self.vol_anim > 0.01, |d| {
                        let slider_w = if compact { 44.0 } else { 64.0 };
                        let total_w = slider_w + 16.0;
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .w(px(total_w * self.vol_anim))
                                .opacity(self.vol_anim)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .id("vol-slider")
                                        .relative()
                                        .flex_none()
                                        .w(px(slider_w))
                                        .py_2()
                                        .mx(px(8.))
                                        .cursor_pointer()
                                        .child(canvas(move |b, _, _| vol_b.set(b), |_, _, _, _| {}).absolute().size_full())
                                        .child(
                                            div()
                                                .relative()
                                                .w_full()
                                                .h(px(4.))
                                                .rounded_full()
                                                .bg(hsla(0., 0., 1., 0.3))
                                                .child(div().h_full().rounded_full().w(relative(vol_frac)).bg(white()))
                                                .child(div().absolute().top(px(-4.)).left(relative(vol_frac)).ml(px(-6.)).size(px(12.)).rounded_full().bg(white())),
                                        )
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                                cx.stop_propagation();
                                                this.drag_vol = true;
                                                let f = Self::frac_in(this.vol_bounds.get(), ev.position.x);
                                                this.player.update(cx, |p, _| p.set_volume_live(f as f64 * 100.0));
                                                cx.notify();
                                            }),
                                        ),
                                ),
                        )
                    }),
            )
            .when(!hide_time, |d| {
                d.child(
                    div()
                        .ml_1()
                        .when(narrow, |d| d.min_w_0().truncate())
                        .when(!narrow, |d| d.flex_none().whitespace_nowrap())
                        .text_sm()
                        .text_color(white())
                        .child(time_text),
                )
            })
            .when_some(chapter_title.filter(|_| !narrow && !store::settings_snapshot().hide_chapters), |d, c| {
                d.child(
                    div()
                        .id("c-chapter")
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap_1()
                        .ml_3()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                        .text_sm()
                        .text_color(white())
                        .child(div().flex_none().child("•"))
                        .child(div().min_w_0().max_w(px(260.)).truncate().child(c))
                        .child(icon("chevron-right").size_4().text_color(white()))
                        // opens the chapter list beside the player
                        .on_click(|_, _, cx| {
                            cx.stop_propagation();
                            crate::ui::pages::watch::toggle_chapters(cx);
                        }),
                )
            });

        let icon_sz = if compact { px(20.) } else { px(24.) };
        let menu_open = self.menu.is_some();
        if self.cc_swap.0 != caption_on {
            self.cc_swap = (caption_on, std::time::Instant::now());
        }
        if self.settings_swap.0 != menu_open {
            self.settings_swap = (menu_open, std::time::Instant::now());
        }
        if self.theater_swap.0 != st.theater_mode {
            self.theater_swap = (st.theater_mode, std::time::Instant::now());
        }
        let swap_u = |at: std::time::Instant, window: &mut Window| -> f32 {
            if !crate::ui::animations_enabled() {
                return 1.0;
            }
            let raw = (at.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
            if raw < 1.0 {
                window.on_next_frame(|w, _| w.refresh());
            }
            raw
        };
        let cc_u = swap_u(self.cc_swap.1, window);
        let settings_u = swap_u(self.settings_swap.1, window);
        let theater_u = swap_u(self.theater_swap.1, window);
        let ctl_swap_btn = |id: &'static str, outline: &str, filled_name: &str, is_filled: bool, u: f32| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(if compact { px(32.) } else { px(40.) })
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                .child(crate::ui::icon_swap(outline, filled_name, is_filled, u, icon_sz, white()))
        };

        let right = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            // youtube.com's bar, right side: Subtitles/CC, Settings, Miniplayer,
            // Theater, Fullscreen
            .when(has_captions, |d| {
                d.child(
                    ctl_swap_btn("c-cc", "captions-off", "captions-fill", caption_on, cc_u).tooltip(control_tip("Subtitles/CC", "c")).on_click(cx.listener(|this, _, _, cx| {
                        this.player.update(cx, |p, cx| p.toggle_captions(cx));
                    })),
                )
            })
            .child({
                let sb = self.settings_btn_bounds.clone();
                ctl_swap_btn("c-settings", "settings", "settings-fill", menu_open, settings_u)
                    .relative()
                    .child(canvas(move |b, _, _| sb.set(b), |_, _, _, _| {}).absolute().size_full())
                    .when(!menu_open, |b| b.tooltip(crate::ui::app::text_tooltip(translate("Settings"))))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.menu.is_some() && this.menu_zoom.is_open() {
                            this.close_menu(cx);
                        } else if this.closing_menu.is_some() {
                            // Already closing (e.g. from mouse-down-out on this same click); finish closing.
                            this.menu_closed_at = std::time::Instant::now();
                        } else if this.menu_closed_at.elapsed() >= std::time::Duration::from_millis(220) {
                            this.menu = Some(Menu::Main);
                            this.closing_menu = None;
                            this.menu_slide = None;
                            this.menu_zoom = crate::ui::MenuZoom::open_now();
                            cx.notify();
                        }
                    }))
            })
            .when(!self.pip && !narrow, |d| {
                d.child(ctl_btn("c-pip", "picture-in-picture").tooltip(control_tip("Picture-in-Picture", "i")).on_click(|_, window, cx| {
                    crate::ui::app::exit_fullscreen(window, cx);
                    crate::ui::pip::open(cx);
                }))
            })
            .when(!ui.fullscreen && !self.pip && !narrow, |d| {
                d.child(ctl_swap_btn("c-theater", "rectangle-horizontal", "rectangle-horizontal-fill", st.theater_mode, theater_u).tooltip(control_tip(if st.theater_mode { "Default view" } else { "Theater mode" }, "t")).on_click(|_, _, cx| {
                    crate::ui::app::toggle_theater_mode(cx);
                }))
            })
            .when(!self.pip, |d| {
                d.child(ctl_btn("c-fs", if ui.fullscreen { "minimize" } else { "maximize" }).tooltip(control_tip(if ui.fullscreen { "Exit full screen" } else { "Full screen" }, "f")).on_click(|_, window, cx| {
                    crate::ui::app::toggle_fullscreen(window, cx);
                }))
            });

        let _ = p;
        div()
            .id("player-control-bar")
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                if !*h {
                    // hide on the usual delay from here, not at once
                    this.poke(cx);
                }
                cx.notify();
            }))
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .flex_col()
            .px_3()
            .pt(px(36.))
            // only where the video itself has rounded corners (#377)
            .when(!self.pip && !ui.fullscreen && !ui.windowed && !st.theater_mode && !st.video_borderless, |d| d.rounded_b_xl())
            .when(!seek_bar_only, |d| {
                d.bg(linear_gradient(
                    0.,
                    linear_color_stop(
                        hsla(
                            0.,
                            0.,
                            0.,
                            match store::settings_snapshot().controls_shade.as_str() {
                                "light" => 0.45,
                                "strong" => 0.92,
                                _ => 0.75,
                            },
                        ),
                        0.,
                    ),
                    linear_color_stop(hsla(0., 0., 0., 0.), 1.),
                ))
            })
            .when(!seek_bar_only, |d| d.children(preview))
            .child(
                div()
                    .id("seek-wrap")
                    .pt(px(12.))
                    .pb(px(8.))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let f = Self::frac_in(this.seek_bounds.get(), ev.position.x);
                            this.drag_seek = Some(f);
                            this.hover_frac = Some(f);
                            cx.notify();
                        }),
                    )
                    // the click is the bar's release; it's kept from the pause layer,
                    // so the seek it ends is finished here
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.finish_drag(cx);
                    }))
                    .child(bar),
            )
            .child(
                div()
                    .id("ctl-row")
                    .flex()
                    .items_center()
                    .justify_between()
                    .h_12()
                    .when(seek_bar_only, |d| d.invisible())
                    // keep clicks on the control row from reaching the click-to-pause layer,
                    // and presses from starting its press-and-hold 2x timer: the row eats
                    // the release, so the layer would think the button is still held
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(left)
                    .child(right),
            )
    }

    /// Ends a seek-bar or volume drag: seeks to where the bar was let go.
    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.drag_seek.take() {
            self.player.update(cx, |p, _| {
                let d = p.duration;
                p.seek_interactive(f as f64 * d)
            });
        }
        if std::mem::take(&mut self.drag_vol) {
            self.player.read(cx).save_volume();
        }
        self.drag_amb = None;
        cx.notify();
    }

    /// The "Stats for nerds" panel; refreshes itself every second while open.
    fn render_stats(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.player.read(cx).stats();
        if self.stats_tick.is_none() {
            self.stats_tick = Some(cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_millis(1000)).await;
                let open = this.update(cx, |this, cx| {
                    let open = this.player.read(cx).show_stats;
                    if open {
                        cx.notify();
                    } else {
                        this.stats_tick = None;
                    }
                    open
                });
                if !matches!(open, Ok(true)) {
                    break;
                }
            }));
        }
        let player = self.player.clone();
        div()
            .id("stats")
            .absolute()
            .top_3()
            .left_3()
            .max_w(px(470.))
            .p_3()
            .pr_8()
            .rounded_lg()
            .bg(hsla(0., 0., 0., 0.72))
            .text_xs()
            .text_color(white())
            .occlude()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("stats-close")
                    .absolute()
                    .top_2()
                    .right_2()
                    .size_5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                    .child(icon("x").size_4().text_color(white()))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        player.update(cx, |p, cx| {
                            p.show_stats = false;
                            cx.notify()
                        })
                    }),
            )
            .children(rows.into_iter().enumerate().map(|(i, (k, v))| {
                div()
                    .flex()
                    .gap_3()
                    .child(div().w(px(130.)).flex_none().text_right().font_weight(FontWeight::SEMIBOLD).child(translate(k)))
                    .child(crate::ui::widgets::selectable_text(SharedString::from(format!("stats-v-{i}")), v).flex_1().text_color(hsla(0., 0., 1., 0.85)))
            }))
            .with_animation("stats-in", Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()), |d, t| d.opacity(t))
    }

    fn build_menu_content(
        &self,
        menu: Menu,
        s: f32,
        accent: Hsla,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Stateful<Div>, Option<AnyElement>) {
        let sc = |v: f32| px(v * s);
        let tc = |v: f32| px(v * crate::ui::zoom_text_scale(s));
        let pfx = if closing { "pmc-" } else { "" };
        let mid = |base: &str| SharedString::from(format!("{pfx}{base}"));
        let pl = self.player.read(cx);
        let row = |id: SharedString, icon_name: Option<&str>, label: String, value: Option<String>, active: bool| {
            let has_value = value.is_some();
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(sc(10.))
                .mx(sc(6.))
                .px(sc(10.))
                .h(sc(32.))
                .rounded(sc(8.))
                .flex_none()
                .overflow_hidden()
                .when(!closing, |d| d.cursor_pointer().hover(|st| st.bg(hsla(0., 0., 1., 0.1))))
                .text_size(tc(14.))
                .text_color(white())
                .child(div().w(sc(16.)).flex_none().when_some(icon_name.map(str::to_string), |d, n| d.child(icon(&n).size(sc(16.)).text_color(white()))).when(active && icon_name.is_none(), |d| d.child(icon("check").size(sc(16.)).text_color(white()))))
                .child(if has_value {
                    div().flex_none().whitespace_nowrap().line_height(relative(1.0)).pb(sc(1.)).child(label)
                } else {
                    div().flex_1().min_w_0().whitespace_nowrap().truncate().line_height(relative(1.0)).pb(sc(1.)).child(label)
                })
                .when_some(value, |d, v| {
                    d.child(div().flex_1().min_w_0().whitespace_nowrap().truncate().text_right().line_height(relative(1.0)).pb(sc(1.)).text_color(hsla(0., 0., 1., 0.7)).child(v))
                        .child(icon("chevron-right").size(sc(14.)).flex_none().text_color(white()))
                })
        };
        let header = |title: &str, back: Menu, cx: &mut Context<Self>| {
            div()
                .flex()
                .items_center()
                .gap(sc(4.))
                .px(sc(6.))
                .pt(sc(6.))
                .h(sc(34.))
                .child(
                    div()
                        .id(mid("menu-back"))
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(sc(4.))
                        .px(sc(8.))
                        .h(sc(28.))
                        .rounded(sc(8.))
                        .text_size(tc(14.))
                        .whitespace_nowrap()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(white())
                        .child(icon("chevron-left").size(sc(16.)).flex_none().text_color(white()))
                        .child(div().min_w_0().truncate().line_height(relative(1.0)).pb(sc(1.)).child(translate(title).to_string()))
                        .when(!closing, |d| {
                            d.cursor_pointer()
                                .hover(|st| st.bg(hsla(0., 0., 1., 0.12)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.navigate_menu(back, false, cx);
                                }))
                        }),
                )
        };
        let mut top_header: Option<AnyElement> = None;
        let mut body = div()
            .id(mid("player-menu-body"))
            .flex()
            .flex_col()
            .w_full()
            .when(!closing, |d| d.overflow_y_scroll().track_scroll(&self.menu_scroll))
            .when(closing, |d| d.overflow_hidden())
            .pt(sc(if matches!(menu, Menu::Main) { 6.0 } else { 2.0 }))
            .pb(sc(6.));
        let mut bottom_footer: Option<AnyElement> = None;
        match menu {
            Menu::Main => {
                let q = if pl.audio_only {
                    translate("Audio only").to_string()
                } else {
                    let h = pl.current_height();
                    match (pl.quality, h) {
                        (_, 0) => translate("Auto").into(),
                        (0, h) => format!("{} ({h}p)", translate("Auto")),
                        (_, h) => format!("{h}p"),
                    }
                };
                let caption = pl
                    .caption
                    .and_then(|i| pl.streams.as_ref()?.captions.get(i))
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| translate("Off").into());
                let audio_tracks = pl.audio_tracks();
                let audio_only = pl.audio_only;
                let loop_video = pl.loop_video;
                let autoplay = store::settings_snapshot().autoplay_next;
                let speed = pl.speed;
                let menu_toggle_row = |id: &'static str, icon_name: &'static str, label: &'static str, on: bool| {
                    let sw_id = format!("pm-sw-{id}");
                    div()
                        .id(mid(id))
                        .flex()
                        .items_center()
                        .gap(sc(10.))
                        .mx(sc(6.))
                        .px(sc(10.))
                        .h(sc(32.))
                        .rounded(sc(8.))
                        .flex_none()
                        .when(!closing, |d| d.cursor_pointer().hover(|st| st.bg(hsla(0., 0., 1., 0.1))))
                        .text_size(tc(14.))
                        .text_color(white())
                        .child(div().w(sc(16.)).child(icon(icon_name).size(sc(16.)).text_color(white())))
                        .child(div().flex_1().whitespace_nowrap().line_height(relative(1.0)).pb(sc(1.)).child(translate(label)))
                        .child(
                            div()
                                .relative()
                                .w(sc(36.))
                                .h(sc(20.))
                                .rounded_full()
                                .bg(if on { accent } else { hsla(0., 0., 1., 0.28) })
                                .child(
                                    canvas(
                                        move |_, _, _| {},
                                        move |bounds, _, window, _| {
                                            let dot_x = crate::ui::switch_dot_left(&sw_id, on, 2.0 * s, 18.0 * s, window);
                                            window.paint_quad(fill(
                                                Bounds::new(bounds.origin + point(dot_x, px(2.0 * s)), size(px(16.0 * s), px(16.0 * s))),
                                                white(),
                                            ).corner_radii(Corners::all(px(8.0 * s))));
                                        },
                                    )
                                    .absolute()
                                    .inset_0(),
                                ),
                        )
                };
                body = body
                    .child(
                        menu_toggle_row("m-ao", "headphones", "Audio only", audio_only).when(!closing, |d| {
                            d.on_click(cx.listener(move |t, _, _, cx| {
                                t.player.update(cx, |p, cx| p.set_audio_only(!audio_only, cx));
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        menu_toggle_row("m-loop", "repeat", "Loop", loop_video).when(!closing, |d| {
                            d.on_click(cx.listener(move |t, _, _, cx| {
                                t.player.update(cx, |p, cx| {
                                    p.set_loop(!loop_video);
                                    cx.notify();
                                });
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        menu_toggle_row("m-autoplay", "play", "Autoplay", autoplay).when(!closing, |d| {
                            d.on_click(cx.listener(move |t, _, _, cx| {
                                store::update_settings(|s| s.autoplay_next ^= true);
                                cx.refresh_windows();
                                t.poke(cx);
                            }))
                        }),
                    )
                    .child({
                        let cur = translate(crate::player::controller::eq_label(&store::settings_snapshot().eq_preset)).to_string();
                        row(mid("m-eq"), Some("sliders-horizontal"), translate("Equalizer").into(), Some(cur), false)
                            .when(!closing, |d| d.on_click(cx.listener(|t, _, _, cx| t.navigate_menu(Menu::Equalizer, true, cx))))
                    })
                    .child({
                        let ambient = store::settings_snapshot().ambilight;
                        row(mid("m-amb"), Some(if ambient { "sparkles-fill" } else { "sparkles" }), translate("Ambient light").into(), Some(translate(if ambient { "On" } else { "Off" }).into()), false)
                            .when(!closing, |d| d.on_click(cx.listener(|t, _, _, cx| t.navigate_menu(Menu::Ambient, true, cx))))
                    })
                    .when(audio_tracks.len() > 1, |d| {
                        let cur_raw = pl.audio_track.clone().or_else(|| pl.default_audio_track());
                        let cur = cur_raw
                            .as_deref()
                            .map(format_audio_track_label)
                            .unwrap_or_else(|| translate("Default").into());
                        d.child(
                            row(mid("m-a"), Some("languages"), translate("Audio track").into(), Some(cur), false)
                                .when(!closing, |d| d.on_click(cx.listener(|t, _, _, cx| t.navigate_menu(Menu::Audio, true, cx)))),
                        )
                    })
                    .when(pl.streams.as_ref().map(|s| !s.captions.is_empty()).unwrap_or(false), |d| {
                        d.child(
                            row(mid("m-c"), Some(if pl.caption.is_some() { "captions-fill" } else { "captions-off" }), translate("Subtitles/CC").into(), Some(caption), false)
                                .when(!closing, |d| d.on_click(cx.listener(|t, _, _, cx| t.navigate_menu(Menu::Captions, true, cx)))),
                        )
                    })
                    .child(
                        row(mid("m-s"), Some("gauge"), translate("Playback speed").into(), Some(speed_label(speed)), false)
                            .when(!closing, |d| d.on_click(cx.listener(|t, _, _, cx| t.navigate_menu(Menu::Speed, true, cx)))),
                    )
                    .child(
                        row(mid("m-q"), Some("sliders-horizontal"), translate("Quality").into(), Some(q), false)
                            .when(!closing, |d| d.on_click(cx.listener(|t, _, _, cx| t.navigate_menu(Menu::Quality, true, cx)))),
                    );
            }
            Menu::Quality => {
                let cur = pl.quality;
                let quals = pl.available_qualities();
                let playing = pl.current_height();
                top_header = Some(header("Quality", Menu::Main, cx).flex_none().into_any_element());
                for q in quals {
                    let badge = if q >= 2160 {
                        Some("4K")
                    } else if q >= 1440 {
                        Some("2K")
                    } else if q >= 1080 {
                        Some("Full HD")
                    } else {
                        None
                    };
                    body = body.child(
                        div()
                            .id(mid(&format!("q-{q}")))
                            .flex()
                            .items_center()
                            .gap(sc(10.))
                            .mx(sc(6.))
                            .px(sc(10.))
                            .h(sc(32.))
                            .rounded(sc(8.))
                            .flex_none()
                            .when(!closing, |d| d.cursor_pointer().hover(|st| st.bg(hsla(0., 0., 1., 0.1))))
                            .text_size(tc(14.))
                            .text_color(white())
                            .child(div().w(sc(16.)).flex_none().when(q == cur, |d| d.child(icon("check").size(sc(16.)).text_color(white()))))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(sc(6.))
                                    .flex_1()
                                    .whitespace_nowrap()
                                    .child(div().line_height(relative(1.0)).pb(sc(1.)).child(format!("{q}p")))
                                    .when_some(badge, |d, b| {
                                        d.child(div().text_size(tc(12.)).font_weight(FontWeight::SEMIBOLD).line_height(relative(1.0)).pb(sc(1.)).text_color(accent).child(b))
                                    }),
                            )
                            .when(!closing, |d| {
                                d.on_click(cx.listener(move |t, _, _, cx| {
                                    t.player.update(cx, |p, cx| p.set_quality(q, cx));
                                    cx.notify();
                                }))
                            }),
                    );
                }
                let auto = if cur == 0 && playing > 0 { format!("{} ({playing}p)", translate("Auto")) } else { translate("Auto").to_string() };
                body = body.child(row(mid("q-auto"), None, auto, None, cur == 0).when(!closing, |d| {
                    d.on_click(cx.listener(|t, _, _, cx| {
                        t.player.update(cx, |p, cx| p.set_quality(0, cx));
                        cx.notify();
                    }))
                }));
            }
            Menu::Speed => {
                let cur = pl.speed;
                top_header = Some(header("Playback speed", Menu::Main, cx).flex_none().into_any_element());
                for sp in [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0] {
                    body = body.child(
                        row(mid(&format!("s-{sp}")), None, speed_label(sp), None, (cur - sp).abs() < 0.001).when(!closing, |d| {
                            d.on_click(cx.listener(move |t, _, _, cx| {
                                t.player.update(cx, |p, cx| { p.set_speed(sp); cx.notify() });
                                cx.notify();
                            }))
                        }),
                    );
                }
                bottom_footer = Some(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .py_2()
                        .border_t_1()
                        .border_color(hsla(0., 0., 1., 0.12))
                        .child(
                            div()
                                .id(mid("s-dec"))
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(hsla(0., 0., 1., 0.15))
                                .text_color(white())
                                .child("− 0.05")
                                .when(!closing, |d| {
                                    d.cursor_pointer()
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.25)))
                                        .on_click(cx.listener(|t, _, _, cx| t.player.update(cx, |p, cx| { let s = p.speed; p.set_speed(s - 0.05); cx.notify() })))
                                }),
                        )
                        .child(div().text_color(white()).text_sm().child(format!("{:.2}x", cur)))
                        .child(
                            div()
                                .id(mid("s-inc"))
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(hsla(0., 0., 1., 0.15))
                                .text_color(white())
                                .child("+ 0.05")
                                .when(!closing, |d| {
                                    d.cursor_pointer()
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.25)))
                                        .on_click(cx.listener(|t, _, _, cx| t.player.update(cx, |p, cx| { let s = p.speed; p.set_speed(s + 0.05); cx.notify() })))
                                }),
                        )
                        .into_any_element(),
                );
            }
            Menu::Captions => {
                let cur = pl.caption;
                let tracks = pl.streams.as_ref().map(|s| s.captions.clone()).unwrap_or_default();
                top_header = Some(header("Subtitles/CC", Menu::Main, cx).flex_none().into_any_element());
                body = body
                    .child(
                        row(mid("cap-opts"), Some("settings"), translate("Options").into(), Some(String::new()), false)
                            .when(!closing, |d| d.on_click(cx.listener(|t, _, _, cx| t.navigate_menu(Menu::CaptionOptions, true, cx)))),
                    )
                    .child(
                        row(mid("cap-off"), None, translate("Off").into(), None, cur.is_none()).when(!closing, |d| {
                            d.on_click(cx.listener(|t, _, _, cx| {
                                t.player.update(cx, |p, cx| p.set_caption(None, cx));
                                cx.notify();
                            }))
                        }),
                    );
                for (i, c) in tracks.iter().enumerate() {
                    body = body.child(
                        row(mid(&format!("cap-{i}")), None, format!("{}{}", c.name, if c.auto && !c.name.contains("auto") { translate(" (auto-generated)") } else { "" }), None, cur == Some(i))
                            .when(!closing, |d| {
                                d.on_click(cx.listener(move |t, _, _, cx| {
                                    t.player.update(cx, |p, cx| p.set_caption(Some(i), cx));
                                    cx.notify();
                                }))
                            }),
                    );
                }
            }
            Menu::Audio => {
                let default_raw = pl.default_audio_track();
                let cur = pl.audio_track.clone().or(default_raw);
                let tracks = pl.audio_tracks();
                top_header = Some(header("Audio track", Menu::Main, cx).flex_none().into_any_element());
                for (i, tr) in tracks.into_iter().enumerate() {
                    let active = cur.as_deref() == Some(tr.as_str());
                    let display = format_audio_track_label(&tr);
                    let t2 = tr;
                    body = body.child(
                        row(mid(&format!("at-{i}")), None, display, None, active).when(!closing, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                let t3 = t2.clone();
                                this.player.update(cx, |p, cx| p.set_audio_track(Some(t3), cx));
                                cx.notify();
                            }))
                        }),
                    );
                }
            }
            Menu::Equalizer => {
                let cur = store::settings_snapshot().eq_preset.clone();
                top_header = Some(header("Equalizer", Menu::Main, cx).flex_none().into_any_element());
                for &(value, label, _) in crate::player::controller::EQ_PRESETS {
                    body = body.child(row(mid(&format!("eq-{value}")), None, translate(label).into(), None, cur == value).when(!closing, |d| {
                        d.on_click(cx.listener(move |t, _, _, cx| {
                            t.player.update(cx, |p, cx| {
                                p.set_eq_preset(value);
                                cx.notify();
                            });
                            cx.notify();
                        }))
                    }));
                }
            }
            Menu::Ambient => {
                let st = store::settings_snapshot();
                let mut hdr = header("Ambient light", Menu::Main, cx).justify_between().flex_none();
                hdr = hdr.child(
                    div()
                        .id(mid("amb-reset"))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .px(sc(10.))
                        .h(sc(28.))
                        .rounded(sc(8.))
                        .text_size(tc(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(0., 0., 1., 0.78))
                        .when(!closing, |d| {
                            d.cursor_pointer()
                                .hover(|st| st.bg(hsla(0., 0., 1., 0.14)).text_color(white()))
                                .on_click(cx.listener(|t, _, _, cx| {
                                    cx.stop_propagation();
                                    let d = store::Settings::default();
                                    store::update_settings(|s| {
                                        s.ambilight_blur = d.ambilight_blur;
                                        s.ambilight_spread = d.ambilight_spread;
                                        s.ambilight_fade = d.ambilight_fade;
                                        s.ambilight_opacity = d.ambilight_opacity;
                                        s.ambilight_layouts = d.ambilight_layouts;
                                    });
                                    t.player.update(cx, |p, _| p.refresh_ambient());
                                    cx.refresh_windows();
                                    cx.notify();
                                }))
                        })
                        .child(div().line_height(relative(1.0)).pb(sc(1.)).child(translate("Reset"))),
                );
                top_header = Some(hdr.into_any_element());

                let fade_label = if st.ambilight_fade == 0 {
                    translate("Off").to_string()
                } else {
                    format!("{:.1}s", st.ambilight_fade as f32 * 0.1)
                };
                let spread_pct = ((st.ambilight_spread as f32 / 10.0).round() as u32).min(100);
                let sliders = [
                    (0usize, "Blur", format!("{}%", st.ambilight_blur), (st.ambilight_blur as f32 / 100.0).clamp(0.0, 1.0)),
                    (1usize, "Spread", format!("{spread_pct}%"), (st.ambilight_spread as f32 / 1000.0).clamp(0.0, 1.0)),
                    (2usize, "Fade in duration", fade_label, (st.ambilight_fade as f32 / 50.0).clamp(0.0, 1.0)),
                    (3usize, "Brightness", format!("{}%", st.ambilight_opacity), ((st.ambilight_opacity.saturating_sub(20)) as f32 / 80.0).clamp(0.0, 1.0)),
                ];
                for (idx, label, val_str, frac) in sliders {
                    let cell = self.amb_bounds[idx].clone();
                    body = body.child(
                        div()
                            .px_4()
                            .py_1p5()
                            .flex()
                            .flex_none()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_sm()
                                    .child(div().text_color(white()).child(translate(label)))
                                    .child(div().text_color(hsla(0., 0., 1., 0.72)).child(val_str)),
                            )
                            .child(
                                div()
                                    .id(mid(&format!("amb-sl-{idx}")))
                                    .h_5()
                                    .flex()
                                    .items_center()
                                    .relative()
                                    .when(!closing, |d| {
                                        d.cursor_pointer()
                                            .child(canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().size_full())
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |t, ev: &MouseDownEvent, _, cx| {
                                                    cx.stop_propagation();
                                                    t.drag_amb = Some(idx);
                                                    let f = Self::frac_in(t.amb_bounds[idx].get(), ev.position.x);
                                                    Self::apply_amb_slider(idx, f, &t.player, cx);
                                                    cx.notify();
                                                }),
                                            )
                                    })
                                    .child(
                                        div()
                                            .relative()
                                            .w_full()
                                            .h(px(4.))
                                            .rounded_full()
                                            .bg(hsla(0., 0., 1., 0.25))
                                            .child(div().h_full().rounded_full().w(relative(frac)).bg(accent))
                                            .child(div().absolute().top(px(-4.)).left(relative(frac)).ml(px(-6.)).size(px(12.)).rounded_full().bg(white())),
                                    ),
                            ),
                    );
                }

                body = body
                    .child(
                        div()
                            .px_4()
                            .pt_2()
                            .pb_1()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_sm()
                            .child(div().text_color(white()).child(translate("Enable in layouts")))
                            .child(div().flex().gap_1().children([("all", "All"), ("default", "Default"), ("theater", "Theater")].into_iter().map(|(mode, lbl)| {
                                let active = st.ambilight_layouts == mode;
                                div()
                                    .id(mid(&format!("amb-lay-{mode}")))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(if active { accent.opacity(0.28) } else { hsla(0., 0., 1., 0.08) })
                                    .text_color(if active { accent } else { hsla(0., 0., 1., 0.85) })
                                    .when(!closing, |d| {
                                        d.cursor_pointer()
                                            .hover(|st| st.bg(hsla(0., 0., 1., 0.16)))
                                            .on_click(cx.listener(move |t, _, _, cx| {
                                                store::update_settings(|st| st.ambilight_layouts = mode.into());
                                                t.player.update(cx, |p, _| p.refresh_ambient());
                                                cx.refresh_windows();
                                                cx.notify();
                                            }))
                                    })
                                    .child(div().line_height(relative(1.0)).pb(px(1.)).child(translate(lbl)))
                            }))),
                    )
                    .child(
                        div()
                            .id(mid("amb-toggle-row"))
                            .mt_1()
                            .border_t_1()
                            .border_color(hsla(0., 0., 1., 0.12))
                            .px_4()
                            .h_10()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .text_sm()
                            .text_color(white())
                            .when(!closing, |d| {
                                d.cursor_pointer()
                                    .hover(|st| st.bg(hsla(0., 0., 1., 0.08)))
                                    .on_click(cx.listener(|t, _, _, cx| {
                                        let next = !store::settings_snapshot().ambilight;
                                        store::update_settings(|st| st.ambilight = next);
                                        t.player.update(cx, |p, cx| {
                                            if next {
                                                p.refresh_ambient();
                                            } else {
                                                p.clear_ambient(cx);
                                            }
                                        });
                                        cx.refresh_windows();
                                        cx.notify();
                                    }))
                            })
                            .child(div().line_height(relative(1.0)).pb(px(1.)).child(translate("Enabled")))
                            .child(
                                div()
                                    .relative()
                                    .w(px(36.))
                                    .h(px(20.))
                                    .rounded_full()
                                    .bg(if st.ambilight { accent } else { hsla(0., 0., 1., 0.28) })
                                    .child(
                                        canvas(
                                            move |_, _, _| {},
                                            {
                                                let on = st.ambilight;
                                                move |bounds, _, window, _| {
                                                    let dot_x = crate::ui::switch_dot_left("pm-sw-amb", on, 2.0, 18.0, window);
                                                    window.paint_quad(fill(
                                                        Bounds::new(bounds.origin + point(dot_x, px(2.)), size(px(16.), px(16.))),
                                                        white(),
                                                    ).corner_radii(Corners::all(px(8.))));
                                                }
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    ),
                            ),
                    );
            }
            Menu::CaptionOptions => {
                use crate::player::controller::{CAPTION_COLORS, CAPTION_EDGES, CAPTION_FONTS, CAPTION_OPACITIES, CAPTION_SIZES};
                let st = store::settings_snapshot();
                fn name<T: PartialEq>(list: &[(T, &'static str)], v: &T) -> String {
                    translate(list.iter().find(|(k, _)| k == v).map(|(_, l)| *l).unwrap_or("Custom")).to_string()
                }
                let font = CAPTION_FONTS.iter().find(|(k, _)| *k == st.caption_font).map(|(_, l)| *l).unwrap_or("Roboto");
                let edge = CAPTION_EDGES.iter().find(|(k, _)| *k == st.caption_edge).map(|(_, l)| *l).unwrap_or("Outline and shadow");
                let mut rows = vec![
                    (CapField::Font, "Font family", translate(font).to_string()),
                    (CapField::Color, "Font color", name(CAPTION_COLORS, &st.caption_color)),
                    (CapField::Size, "Font size", name(CAPTION_SIZES, &st.caption_size)),
                    (CapField::Opacity, "Font opacity", name(CAPTION_OPACITIES, &st.caption_opacity)),
                    (CapField::Background, "Background", translate(if st.caption_background { "On" } else { "Off" }).to_string()),
                ];
                if st.caption_background {
                    rows.push((CapField::BgColor, "Background color", name(CAPTION_COLORS, &st.caption_bg_color)));
                    rows.push((CapField::BgOpacity, "Background opacity", name(CAPTION_OPACITIES, &st.caption_bg_opacity)));
                } else {
                    rows.push((CapField::Edge, "Character edge style", translate(edge).to_string()));
                }
                let mut hdr = header("Options", Menu::Captions, cx).justify_between().flex_none();
                hdr = hdr.child(
                    div()
                        .id(mid("co-reset"))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .px(sc(10.))
                        .h(sc(28.))
                        .rounded(sc(8.))
                        .text_size(tc(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(0., 0., 1., 0.78))
                        .when(!closing, |d| {
                            d.cursor_pointer()
                                .hover(|st| st.bg(hsla(0., 0., 1., 0.14)).text_color(white()))
                                .on_click(cx.listener(|t, _, _, cx| {
                                    cx.stop_propagation();
                                    let d = store::Settings::default();
                                    store::update_settings(|s| {
                                        s.caption_font = d.caption_font;
                                        s.caption_color = d.caption_color;
                                        s.caption_size = d.caption_size;
                                        s.caption_opacity = d.caption_opacity;
                                        s.caption_background = d.caption_background;
                                        s.caption_bg_color = d.caption_bg_color;
                                        s.caption_bg_opacity = d.caption_bg_opacity;
                                        s.caption_edge = d.caption_edge;
                                    });
                                    t.player.read(cx).restyle_captions();
                                    cx.notify();
                                }))
                        })
                        .child(div().line_height(relative(1.0)).pb(sc(1.)).child(translate("Reset"))),
                );
                top_header = Some(hdr.into_any_element());
                for (i, (field, label, value)) in rows.into_iter().enumerate() {
                    body = body.child(
                        div()
                            .id(mid(&format!("co-{i}")))
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_4()
                            .h_10()
                            .flex_none()
                            .w_full()
                            .overflow_hidden()
                            .text_sm()
                            .text_color(white())
                            .when(!closing, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                                    .on_click(cx.listener(move |t, _, _, cx| {
                                        t.navigate_menu(Menu::CaptionPick(field), true, cx);
                                    }))
                            })
                            .child(div().flex_none().whitespace_nowrap().line_height(relative(1.0)).pb(px(1.)).child(translate(label).to_string()))
                            .child(div().flex_1().min_w_0().truncate().text_right().line_height(relative(1.0)).pb(px(1.)).text_color(hsla(0., 0., 1., 0.7)).child(value))
                            .child(icon("chevron-right").size_4().flex_none().text_color(white())),
                    );
                }
            }
            Menu::CaptionPick(field) => {
                use crate::player::controller::{CAPTION_COLORS, CAPTION_EDGES, CAPTION_FONTS, CAPTION_OPACITIES, CAPTION_SIZES};
                type Set = Rc<dyn Fn(&mut store::Settings)>;
                fn num(list: &'static [(u32, &'static str)], cur: u32, set: fn(&mut store::Settings, u32)) -> Vec<(&'static str, bool, Set)> {
                    list.iter().map(|&(v, l)| (l, v == cur, Rc::new(move |s: &mut store::Settings| set(s, v)) as Set)).collect()
                }
                fn text(list: &'static [(&'static str, &'static str)], cur: &str, set: fn(&mut store::Settings, &'static str)) -> Vec<(&'static str, bool, Set)> {
                    list.iter().map(|&(v, l)| (l, v == cur, Rc::new(move |s: &mut store::Settings| set(s, v)) as Set)).collect()
                }
                let st = store::settings_snapshot();
                let (title, choices) = match field {
                    CapField::Font => ("Font family", text(CAPTION_FONTS, &st.caption_font, |s, v| s.caption_font = v.into())),
                    CapField::Color => ("Font color", num(CAPTION_COLORS, st.caption_color, |s, v| s.caption_color = v)),
                    CapField::Size => ("Font size", num(CAPTION_SIZES, st.caption_size, |s, v| s.caption_size = v)),
                    CapField::Opacity => ("Font opacity", num(CAPTION_OPACITIES, st.caption_opacity, |s, v| s.caption_opacity = v)),
                    CapField::Background => ("Background", num(&[(0, "Off"), (1, "On")], st.caption_background as u32, |s, v| s.caption_background = v == 1)),
                    CapField::BgColor => ("Background color", num(CAPTION_COLORS, st.caption_bg_color, |s, v| s.caption_bg_color = v)),
                    CapField::BgOpacity => ("Background opacity", num(CAPTION_OPACITIES, st.caption_bg_opacity, |s, v| s.caption_bg_opacity = v)),
                    CapField::Edge => ("Character edge style", text(CAPTION_EDGES, &st.caption_edge, |s, v| s.caption_edge = v.into())),
                };
                top_header = Some(header(title, Menu::CaptionOptions, cx).flex_none().into_any_element());
                for (i, (label, active, set)) in choices.into_iter().enumerate() {
                    body = body.child(row(mid(&format!("cp-{i}")), None, translate(label).into(), None, active).when(!closing, |d| {
                        d.on_click(cx.listener(move |t, _, _, cx| {
                            let set = set.clone();
                            store::update_settings(move |s| set(s));
                            t.player.read(cx).restyle_captions();
                            t.navigate_menu(Menu::CaptionOptions, false, cx);
                        }))
                    }));
                }
            }
        }
        (top_header, body, bottom_footer)
    }

    fn render_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (menu_op, s, done) = self.menu_zoom.sample(window);
        if done {
            self.menu = None;
            self.closing_menu = None;
            self.menu_slide = None;
            return div().id("player-menu-wrap");
        }
        let is_anim = s < 0.999;
        let sc = |v: f32| px(v * s);
        let accent = pal(cx).accent;

        let root_bounds = self.root_bounds.get();
        let root_size = root_bounds.size;
        let bottom_off = if self.pip { 52.0_f32 } else { 64.0_f32 };
        let top_margin = if self.pip { 36.0_f32 } else { 12.0_f32 };
        let max_hf = if root_size.height > px(0.) {
            (f32::from(root_size.height) - bottom_off - top_margin).clamp(64.0, 380.0)
        } else {
            380.0
        };
        let (to_w, to_h) = self.menu_target_size(menu, root_size, cx);

        const SLIDE_SECS: f32 = 0.22;
        const SLIDE_PX: f32 = 36.0;
        let active_slide = self.menu_slide.and_then(|(out_menu, forward, started)| {
            if !crate::ui::animations_enabled() || is_anim {
                return None;
            }
            let raw = (started.elapsed().as_secs_f32() / SLIDE_SECS).clamp(0.0, 1.0);
            if raw < 1.0 {
                window.on_next_frame(|w, _| w.refresh());
                let u = 1.0 - (1.0 - raw).powi(3);
                Some((out_menu, forward, u))
            } else {
                None
            }
        });
        if active_slide.is_none() && self.menu_slide.is_some() {
            self.menu_slide = None;
        }

        let (panel_w, panel_h) = if let Some((_, _, u)) = active_slide {
            let (fw, fh) = self.menu_size_from;
            (fw + (to_w - fw) * u, fh + (to_h - fh) * u)
        } else {
            (to_w, to_h)
        };
        self.menu_last_size = (panel_w, panel_h);

        let final_x = (f32::from(root_size.width) - 12.0 - panel_w).max(8.0);
        let final_y = (f32::from(root_size.height) - bottom_off - panel_h).max(top_margin);
        let sb = self.settings_btn_bounds.get();
        let (ox, oy) = if f32::from(sb.size.width) > 1.0 && f32::from(root_size.width) > 1.0 {
            let c = sb.center();
            (f32::from(c.x - root_bounds.origin.x), f32::from(c.y - root_bounds.origin.y))
        } else {
            (final_x + panel_w - 20.0, final_y + panel_h + 20.0)
        };
        let (wrap_x, wrap_y) = crate::ui::zoom_rect_origin(final_x, final_y, panel_w, panel_h, ox, oy, s);
        let is_sliding = active_slide.is_some();
        let record_menu = !is_anim && !is_sliding && self.menu_zoom.is_open();
        let menu_bounds_cell = self.menu_bounds.clone();
        let view_entity = cx.entity().downgrade();
        let panel = div()
            .id("player-menu")
            .relative()
            .flex()
            .flex_col()
            .w(sc(panel_w))
            .h(sc(panel_h))
            .max_h(sc(max_hf))
            .overflow_hidden()
            .rounded(sc(12.))
            .bg(hsla(0., 0., 0.11, 0.92))
            .child(
                canvas(
                    move |b, _, _| {
                        if record_menu {
                            menu_bounds_cell.set(b);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_hover(|h: &bool, window, _| crate::ui::widgets::set_scroll_hover("player-menu-wrap", *h, window))
            // any press outside the menu closes it, anywhere in the window
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                if this.menu.is_some() && this.menu_zoom.is_open() {
                    this.close_menu(cx);
                    crate::ui::widgets::set_scroll_hover("player-menu-wrap", false, window);
                }
            }));
        let _ = view_entity;

        let panel = if let Some((out_menu, forward, u)) = active_slide {
            let (out_w, _) = self.menu_size_from;
            let (out_hdr, out_body, out_ftr) = self.build_menu_content(out_menu, 1.0, accent, true, cx);
            let out_hdr_h = if out_hdr.is_some() { 34.0 } else { 0.0 };
            let out_ftr_h = if out_ftr.is_some() { 40.0 } else { 0.0 };
            let out_body_max_h = px((max_hf - out_hdr_h - out_ftr_h).max(40.0));
            let out_dx = if forward { -SLIDE_PX * u } else { SLIDE_PX * u };
            let out_layer = div()
                .absolute()
                .top_0()
                .left(px(out_dx))
                .w(px(out_w))
                .flex()
                .flex_col()
                .opacity((1.0 - u).clamp(0.0, 1.0))
                .children(out_hdr)
                .child(div().relative().w_full().max_h(out_body_max_h).overflow_hidden().child(out_body.max_h(out_body_max_h)))
                .children(out_ftr);

            let (in_hdr, in_body, in_ftr) = self.build_menu_content(menu, 1.0, accent, false, cx);
            let in_hdr_h = if in_hdr.is_some() { 34.0 } else { 0.0 };
            let in_ftr_h = if in_ftr.is_some() { 40.0 } else { 0.0 };
            let in_body_max_h = px((max_hf - in_hdr_h - in_ftr_h).max(40.0));
            let in_dx = if forward { SLIDE_PX * (1.0 - u) } else { -SLIDE_PX * (1.0 - u) };
            let in_layer = div()
                .absolute()
                .top_0()
                .left(px(in_dx))
                .w(px(to_w))
                .flex()
                .flex_col()
                .opacity(u.clamp(0.0, 1.0))
                .children(in_hdr)
                .child(div().relative().w_full().max_h(in_body_max_h).overflow_hidden().child(in_body.max_h(in_body_max_h)))
                .children(in_ftr);

            panel.child(out_layer).child(in_layer)
        } else {
            let (top_header, body, bottom_footer) = self.build_menu_content(menu, s, accent, false, cx);
            let header_h = if top_header.is_some() { 34.0 } else { 0.0 };
            let footer_h = if bottom_footer.is_some() { 40.0 } else { 0.0 };
            let body_max_h = sc((max_hf - header_h - footer_h).max(40.0));
            let body_wrap = div()
                .relative()
                .w_full()
                .flex_1()
                .min_h_0()
                .max_h(body_max_h)
                .overflow_hidden()
                .child(body.max_h(body_max_h))
                .children(crate::ui::widgets::hover_scrollbar_overlay("player-menu-wrap", &self.menu_scroll, window));
            panel.children(top_header).child(body_wrap).children(bottom_footer)
        };
        div()
            .id("player-menu-wrap")
            .absolute()
            .left(px(wrap_x))
            .top(px(wrap_y))
            .opacity(menu_op)
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(panel)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SbBarSpan {
    pub start: f32,
    pub end: f32,
    pub color: u32,
    pub category: String,
}

/// Semi-transparent SponsorBlock segment fill (~0.7 opacity, matching the
/// SponsorBlock browser extension) so played progress shows through underneath.
pub(crate) fn sb_segment_bg(color: u32) -> Hsla {
    let mut c: Hsla = rgb(color).into();
    c.a = 0.7;
    c
}

/// Visible SponsorBlock segments in normalized [0, 1] seek-bar coordinates,
/// sorted longest-first so shorter segments (such as highlights) paint on top.
pub(crate) fn visible_sb_spans(
    segments: &[services::Segment],
    duration: f64,
    enabled: bool,
    actions: &std::collections::HashMap<String, String>,
) -> Vec<SbBarSpan> {
    if !enabled || duration <= 0.0 {
        return Vec::new();
    }
    const MIN_W: f32 = 0.004;
    let mut spans: Vec<(f64, SbBarSpan)> = segments
        .iter()
        .filter(|s| actions.get(&s.category).is_some_and(|a| a != "off") && s.start <= duration && s.end >= 0.0)
        .map(|s| {
            let orig_len = (s.end - s.start).max(0.0);
            let mut start = ((s.start / duration) as f32).clamp(0.0, 1.0);
            let mut end = ((s.end / duration) as f32).clamp(start, 1.0);
            if end - start < MIN_W {
                end = (start + MIN_W).min(1.0);
                start = (end - MIN_W).max(0.0);
            }
            (
                orig_len,
                SbBarSpan { start, end, color: services::sponsor_category_color(&s.category), category: s.category.clone() },
            )
        })
        .collect();
    spans.sort_by(|a, b| b.0.total_cmp(&a.0));
    spans.into_iter().map(|(_, s)| s).collect()
}

/// Distinct SponsorBlock categories covering `hover` (most specific first).
pub(crate) fn hovered_sb_categories(spans: &[SbBarSpan], hover: f32) -> Vec<(u32, &'static str)> {
    let mut out: Vec<(u32, &'static str)> = Vec::new();
    for s in spans.iter().rev() {
        if s.start <= hover && hover <= s.end {
            let name = services::sponsor_category_name(&s.category);
            if !out.iter().any(|&(_, n)| n == name) {
                out.push((s.color, name));
            }
        }
    }
    out
}

/// Normalized [0, 1] chapter spans for the seek bar.
pub(crate) fn chapter_spans(chapters: &[crate::api::types::Chapter], duration: f64, hide_chapters: bool) -> Vec<(f32, f32)> {
    let mut spans = Vec::new();
    if duration > 0.0 && !chapters.is_empty() && !hide_chapters {
        for (i, c) in chapters.iter().enumerate() {
            let a = (c.start / duration).clamp(0.0, 1.0) as f32;
            let b = chapters.get(i + 1).map(|n| (n.start / duration) as f32).unwrap_or(1.0).clamp(a, 1.0);
            if b > a {
                spans.push((a, b));
            }
        }
        if let Some(first) = spans.first_mut() {
            first.0 = 0.0;
        }
    }
    if spans.is_empty() {
        spans.push((0.0, 1.0));
    }
    spans
}

fn smooth_heatmap_points(heatmap: &[(f64, f64, f32)], duration: f64) -> Vec<(f32, f32)> {
    if duration <= 0.0 || heatmap.is_empty() {
        return Vec::new();
    }
    let mut raw: Vec<(f32, f32)> = heatmap
        .iter()
        .map(|&(start, len, k)| (((start + len * 0.5) / duration).clamp(0.0, 1.0) as f32, k.clamp(0.0, 1.0)))
        .collect();
    raw.sort_by(|a, b| a.0.total_cmp(&b.0));

    let n = raw.len();
    let mut pts = Vec::with_capacity(n + 2);
    for i in 0..n {
        let y = if n == 1 {
            raw[0].1
        } else if i == 0 {
            0.75 * raw[0].1 + 0.25 * raw[1].1
        } else if i + 1 == n {
            0.25 * raw[n - 2].1 + 0.75 * raw[n - 1].1
        } else {
            0.20 * raw[i - 1].1 + 0.60 * raw[i].1 + 0.20 * raw[i + 1].1
        };
        pts.push((raw[i].0, y.clamp(0.0, 1.0)));
    }
    if let Some(&(_, y)) = pts.first() {
        if pts[0].0 > 0.0 {
            pts.insert(0, (0.0, y));
        }
    }
    if let Some(&(_, y)) = pts.last() {
        if pts[pts.len() - 1].0 < 1.0 {
            pts.push((1.0, y));
        }
    }
    pts
}

fn render_heatmap(heatmap: &[(f64, f64, f32)], duration: f64, base_h: f32) -> AnyElement {
    let pts = smooth_heatmap_points(heatmap, duration);
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(base_h + 1.))
        .h(px(36.))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    if pts.len() < 2 || f32::from(bounds.size.width) <= 1.0 || f32::from(bounds.size.height) <= 1.0 {
                        return;
                    }
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);
                    let x0 = f32::from(bounds.origin.x);
                    let y0 = f32::from(bounds.origin.y);
                    let bottom = y0 + h;
                    let screen: Vec<(f32, f32)> = pts
                        .iter()
                        .map(|&(nx, ny)| (x0 + w * nx, y0 + h * (1.0 - (0.06 + 0.88 * ny))))
                        .collect();

                    let mut fill = PathBuilder::fill();
                    let mut stroke = PathBuilder::stroke(px(1.25));
                    fill.move_to(point(px(x0), px(bottom)));
                    fill.line_to(point(px(screen[0].0), px(screen[0].1)));
                    stroke.move_to(point(px(screen[0].0), px(screen[0].1)));

                    let last = screen.len() - 1;
                    for i in 0..last {
                        let p0 = screen[i.saturating_sub(1)];
                        let p1 = screen[i];
                        let p2 = screen[i + 1];
                        let p3 = screen[(i + 2).min(last)];

                        // Clamp Catmull-Rom tangents to each segment's vertical bounds
                        // so the curve stays smooth without overshooting or dipping below zero.
                        let min_y = p1.1.min(p2.1);
                        let max_y = p1.1.max(p2.1);
                        let c1x = (p1.0 + (p2.0 - p0.0) / 6.0).clamp(p1.0, p2.0);
                        let c1y = (p1.1 + (p2.1 - p0.1) / 6.0).clamp(min_y, max_y);
                        let c2x = (p2.0 - (p3.0 - p1.0) / 6.0).clamp(p1.0, p2.0);
                        let c2y = (p2.1 - (p3.1 - p1.1) / 6.0).clamp(min_y, max_y);

                        let to = point(px(p2.0), px(p2.1));
                        let c1 = point(px(c1x), px(c1y));
                        let c2 = point(px(c2x), px(c2y));
                        fill.cubic_bezier_to(to, c1, c2);
                        stroke.cubic_bezier_to(to, c1, c2);
                    }
                    fill.line_to(point(px(x0 + w), px(bottom)));
                    fill.close();

                    if let Ok(path) = fill.build() {
                        window.paint_path(path, hsla(0., 0., 1., 0.22));
                    }
                    if let Ok(path) = stroke.build() {
                        window.paint_path(path, hsla(0., 0., 1., 0.42));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

#[cfg(test)]
mod seekbar_tests {
    use super::{hovered_sb_categories, smooth_heatmap_points, visible_sb_spans};
    use crate::api::services::Segment;
    use std::collections::HashMap;

    #[test]
    fn sb_spans_sort_shortest_on_top_and_match_hover() {
        let segs = vec![
            Segment { category: "sponsor".into(), action: "skip".into(), start: 10.0, end: 50.0, uuid: "1".into() },
            Segment { category: "poi_highlight".into(), action: "poi".into(), start: 30.0, end: 30.0, uuid: "2".into() },
            Segment { category: "intro".into(), action: "skip".into(), start: 0.0, end: 5.0, uuid: "3".into() },
        ];
        let mut actions = HashMap::new();
        actions.insert("sponsor".into(), "skip".into());
        actions.insert("poi_highlight".into(), "show".into());
        actions.insert("intro".into(), "off".into());

        let spans = visible_sb_spans(&segs, 100.0, true, &actions);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].category, "sponsor");
        assert_eq!(spans[1].category, "poi_highlight");

        let labels = hovered_sb_categories(&spans, 0.301);
        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0].1, "Highlight");
        assert_eq!(labels[1].1, "Sponsor");
    }

    #[test]
    fn sb_spans_clip_end_without_shifting_start() {
        let segs = vec![
            Segment { category: "outro".into(), action: "skip".into(), start: 90.0, end: 110.0, uuid: "1".into() },
            Segment { category: "poi_highlight".into(), action: "show".into(), start: 100.0, end: 100.0, uuid: "2".into() },
        ];
        let mut actions = HashMap::new();
        actions.insert("outro".into(), "skip".into());
        actions.insert("poi_highlight".into(), "show".into());

        let spans = visible_sb_spans(&segs, 100.0, true, &actions);
        assert_eq!(spans.len(), 2);
        assert!((spans[0].start - 0.9).abs() < 1e-6);
        assert!((spans[0].end - 1.0).abs() < 1e-6);
        assert!((spans[1].start - 0.996).abs() < 1e-6);
        assert!((spans[1].end - 1.0).abs() < 1e-6);
    }

    #[test]
    fn sb_spans_sort_by_original_duration_before_min_width() {
        let segs = vec![
            Segment { category: "poi_highlight".into(), action: "show".into(), start: 30.0, end: 30.0, uuid: "1".into() },
            Segment { category: "sponsor".into(), action: "skip".into(), start: 31.0, end: 33.0, uuid: "2".into() },
        ];
        let mut actions = HashMap::new();
        actions.insert("poi_highlight".into(), "show".into());
        actions.insert("sponsor".into(), "skip".into());

        let spans = visible_sb_spans(&segs, 3600.0, true, &actions);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].category, "sponsor");
        assert_eq!(spans[1].category, "poi_highlight");

        let labels = hovered_sb_categories(&spans, 32.0 / 3600.0);
        assert_eq!(labels[0].1, "Highlight");
        assert_eq!(labels[1].1, "Sponsor");
    }

    #[test]
    fn heatmap_points_span_full_width_and_stay_normalized() {
        let pts = smooth_heatmap_points(&[(0.0, 20.0, 0.0), (20.0, 20.0, 1.0), (40.0, 20.0, 0.2)], 60.0);
        assert_eq!(pts.first().unwrap().0, 0.0);
        assert_eq!(pts.last().unwrap().0, 1.0);
        assert!(pts.iter().all(|&(x, y)| (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)));
    }
}

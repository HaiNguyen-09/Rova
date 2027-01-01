pub mod app;
pub mod app_icon;
pub mod cards;
pub mod download_menu;
pub(crate) mod history;
pub mod image_cache;
pub mod music;
pub mod pages;
pub mod pip;
pub mod slot;
pub mod transcript_menu;
#[cfg(target_os = "linux")]
mod topbar_drag;
pub mod widgets;

use gpui_kit::*;
pub use gpui_kit::prelude::*;
use std::sync::Arc;

// ───────────────────────── palette ─────────────────────────

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    pub bg: Hsla,
    pub surface: Hsla,
    pub surface2: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub text2: Hsla,
    pub text3: Hsla,
    pub accent: Hsla,
    pub link: Hsla,
    pub chip: Hsla,
    pub chip_active_bg: Hsla,
    pub chip_active_fg: Hsla,
    /// youtube.com's green for the "Members only" label
    pub members: Hsla,
}

impl Global for Pal {}

impl Pal {
    /// A button while it's held down: a step past `hover`, like youtube.com's
    /// press feedback.
    pub fn pressed(&self) -> Hsla {
        if self.dark { rgb(0x4a4a4a).into() } else { rgb(0xd4d4d4).into() }
    }

    pub fn new(dark: bool, accent: u32) -> Self {
        if dark {
            Self {
                dark,
                bg: rgb(0x0f0f0f).into(),
                surface: rgb(0x212121).into(),
                surface2: rgb(0x282828).into(),
                hover: rgb(0x3a3a3a).into(),
                border: rgb(0x303030).into(),
                text: rgb(0xf1f1f1).into(),
                text2: rgb(0xaaaaaa).into(),
                text3: rgb(0x717171).into(),
                accent: rgb(accent).into(),
                link: rgb(0x3ea6ff).into(),
                chip: rgb(0x272727).into(),
                chip_active_bg: rgb(0xf1f1f1).into(),
                chip_active_fg: rgb(0x0f0f0f).into(),
                members: rgb(0x2ba640).into(),
            }
        } else {
            Self {
                dark,
                bg: rgb(0xffffff).into(),
                surface: rgb(0xf2f2f2).into(),
                surface2: rgb(0xffffff).into(),
                hover: rgb(0xe5e5e5).into(),
                border: rgb(0xe0e0e0).into(),
                text: rgb(0x0f0f0f).into(),
                text2: rgb(0x606060).into(),
                text3: rgb(0x909090).into(),
                accent: rgb(accent).into(),
                link: rgb(0x065fd4).into(),
                chip: rgb(0xf2f2f2).into(),
                chip_active_bg: rgb(0x0f0f0f).into(),
                chip_active_fg: rgb(0xffffff).into(),
                members: rgb(0x2ba640).into(),
            }
        }
    }
}

pub fn pal(cx: &App) -> Pal {
    *cx.global::<Pal>()
}

/// Shadow color for text sitting on the ambient (blurred video) background.
/// Light text gets a dark drop shadow; dark text gets a light one.
pub fn text_shadow_color(p: Pal) -> Hsla {
    if p.dark { hsla(0., 0., 0., 0.78) } else { hsla(0., 0., 1., 0.85) }
}

/// Higher-contrast secondary text color for text sitting over the ambient glow.
pub fn ambient_text2(p: Pal) -> Hsla {
    if p.dark { hsla(0., 0., 0.92, 0.92) } else { p.text2 }
}

/// Renders `fg` with a crisp glyph-shaped text drop shadow underneath in dark mode.
/// Font size, weight, and width are inherited from the outer element.
pub fn shadowed_text(
    text: String,
    fg: impl IntoElement,
    enabled: bool,
    p: Pal,
    clamp_lines: Option<usize>,
    truncate: bool,
) -> Div {
    if !enabled || !p.dark {
        return div().child(fg);
    }
    div()
        .relative()
        .child(
            div()
                .absolute()
                .top(px(1.))
                .left(px(0.))
                .right_0()
                .text_color(text_shadow_color(p))
                .when(truncate, |d| d.truncate())
                .when_some(clamp_lines, |d, n| d.text_ellipsis().line_clamp(n))
                .child(text),
        )
        .child(div().relative().child(fg))
}

pub fn rem_size_for_scale(scale: f32) -> Pixels {
    px(16.0 * scale.clamp(0.75, 1.5))
}

pub fn ui_rem_size() -> Pixels {
    rem_size_for_scale(crate::store::settings_snapshot().ui_scale)
}

pub const APP_FONT: &str = "Figtree VN";

/// Sentinel border_color (with zero border width and alpha 0) recognized by
/// the DirectX11 renderer to paint a real GPU backdrop blur behind this quad.
pub const BACKDROP_BLUR_MARKER: Hsla = Hsla { h: 0.123456, s: 0.654321, l: 0.5, a: 0.0 };

/// Paints a real GPU-blurred backdrop behind the parent container using DirectX11,
/// clipped to `radius` and tinted with `tint`. Must be placed as the first child of
/// a `relative()` container (whose own `.bg(...)` is omitted when blur is active).
pub fn backdrop_blur_layer(radius: Pixels, tint: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            window.paint_quad(quad(
                bounds,
                Corners::all(radius),
                tint,
                Edges::default(),
                BACKDROP_BLUR_MARKER,
                BorderStyle::Solid,
            ));
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

pub fn apply_theme(mut window: Option<&mut Window>, cx: &mut App) {
    let s = crate::store::settings_snapshot();
    let dark = match s.theme.as_str() {
        "light" => false,
        "system" => window.as_ref().map(|w| matches!(w.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark)).unwrap_or(true),
        _ => true,
    };
    let p = Pal::new(dark, s.accent);
    cx.set_global(p);
    if let Some(w) = window.as_deref_mut() {
        w.set_background_appearance(if s.sidebar_blur {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        });
    }
    let rem = rem_size_for_scale(s.ui_scale);
    gpui_kit::component::Theme::change(
        if dark { gpui_kit::component::ThemeMode::Dark } else { gpui_kit::component::ThemeMode::Light },
        window,
        cx,
    );
    // text cursor, focus rings and selections follow the accent color; font_size follows
    // ui_scale so gpui-component's Root::render keeps rem_size steady on cached frames (#337)
    gpui_kit::component::Theme::update(cx, |t| {
        t.caret = p.accent;
        t.ring = p.accent;
        t.selection = p.accent.opacity(0.35);
        t.font_size = rem;
        t.font_family = APP_FONT.into();
    });
}

// ───────────────────────── icons ─────────────────────────

/// A Lucide icon. Give it a `text_color`: an svg paints only with its own colour
/// (it doesn't inherit the parent's), so one without stays invisible.
pub fn icon(name: &str) -> Svg {
    svg().path(SharedString::from(format!("icons/{name}.svg"))).flex_none().size(rems(1.375))
}

// ───────────────────────── background work ─────────────────────────

/// Runs blocking work on a dedicated OS thread and returns a future for its result.
pub fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> impl std::future::Future<Output = T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    async move { rx.await.expect("worker thread panicked") }
}

// ───────────────────────── HTTP client for gpui img() ─────────────────────────

pub struct UreqHttp {
    ua: http_client::http::HeaderValue,
}

impl UreqHttp {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { ua: http_client::http::HeaderValue::from_static(crate::api::http::BROWSER_UA) })
    }
}

impl http_client::HttpClient for UreqHttp {
    fn user_agent(&self) -> Option<&http_client::http::HeaderValue> {
        Some(&self.ua)
    }

    fn proxy(&self) -> Option<&http_client::Url> {
        None
    }

    fn send(
        &self,
        req: http_client::Request<http_client::AsyncBody>,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<http_client::Response<http_client::AsyncBody>>> {
        let uri = req.uri().to_string();
        Box::pin(async move {
            let bytes = blocking(move || crate::api::http::get_bytes(&uri, &[])).await?;
            Ok(http_client::Response::builder()
                .status(200)
                .body(http_client::AsyncBody::from(bytes))?)
        })
    }
}

// ───────────────────────── toasts ─────────────────────────

#[derive(Clone)]
pub struct Toast {
    pub id: u64,
    pub text: SharedString,
    pub action: Option<(SharedString, Arc<dyn Fn(&mut Window, &mut App)>)>,
    /// further buttons after `action`
    pub extra: Vec<(SharedString, Arc<dyn Fn(&mut Window, &mut App)>)>,
    pub created_at: std::time::Instant,
}

#[derive(Default)]
pub struct Toasts {
    pub items: Vec<Toast>,
    pub next: u64,
}

impl Global for Toasts {}

/// Opens a web link in the browser. Links from comments, descriptions and release
/// notes are untrusted, so only http(s) goes to the system: never files, network
/// shares or other programs' URL schemes.
pub fn open_web(url: &str) {
    if is_web_url(url) {
        let _ = open::that(url.trim());
    }
}

pub fn is_web_url(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    (u.starts_with("https://") || u.starts_with("http://")) && !u.contains(char::is_whitespace)
}

pub fn toast(cx: &mut App, text: impl Into<SharedString>) {
    toast_with_action(cx, text, None);
}

pub fn toast_with_action(
    cx: &mut App,
    text: impl Into<SharedString>,
    action: Option<(SharedString, Arc<dyn Fn(&mut Window, &mut App)>)>,
) {
    toast_with_actions(cx, text, action.into_iter().collect());
}

pub fn toast_with_actions(cx: &mut App, text: impl Into<SharedString>, mut actions: Vec<(SharedString, Arc<dyn Fn(&mut Window, &mut App)>)>) {
    let action = if actions.is_empty() { None } else { Some(actions.remove(0)) };
    let t = cx.default_global::<Toasts>();
    t.next += 1;
    let id = t.next;
    t.items.push(Toast { id, text: text.into(), action, extra: actions, created_at: std::time::Instant::now() });
    if t.items.len() > 4 {
        t.items.remove(0);
    }
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(3800)).await;
        cx.update(|cx| cx.refresh_windows());
        cx.background_executor().timer(std::time::Duration::from_millis(220)).await;
        cx.update(|cx| {
            cx.default_global::<Toasts>().items.retain(|x| x.id != id);
            cx.refresh_windows();
        });
    })
    .detach();
}

// ───────────────────────── small builders ─────────────────────────

/// Circular icon button (YouTube style, with translucent hover/active matching the mini download / subscribe buttons).
pub fn icon_button(id: impl Into<ElementId>, name: &str, cx: &App) -> Stateful<Div> {
    let p = pal(cx);
    let hover_bg: Hsla = if p.dark { hsla(0., 0., 0.48, 0.55) } else { hsla(0., 0., 0.85, 0.55) };
    let active_bg: Hsla = if p.dark { hsla(0., 0., 0.56, 0.60) } else { hsla(0., 0., 0.78, 0.60) };
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size_10()
        .rounded(px(10.))
        .cursor_pointer()
        .text_color(p.text)
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg))
        .child(icon(name).text_color(p.text))
}

/// Pill button with optional icon.
pub fn pill(id: impl Into<ElementId>, icon_name: Option<&str>, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let p = pal(cx);
    let label: SharedString = label.into();
    let translated = crate::i18n::t(&label);
    let label = if translated != label.as_ref() { SharedString::from(translated.to_owned()) } else { label };
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h_9()
        .px_4()
        .rounded(px(10.))
        .bg(p.chip)
        .cursor_pointer()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text)
        .hover(move |s| s.bg(p.hover))
        .active(move |s| s.bg(p.pressed()))
        .when_some(icon_name.map(str::to_string), |d, n| d.child(icon(&n).size_5().text_color(p.text)))
        .when(!label.is_empty(), |d| d.child(div().line_height(relative(1.0)).pb(px(1.)).child(label)))
}

pub const MENU_ZOOM_MIN: f32 = 0.56;
pub const MENU_OPEN_SECS: f32 = 0.16;
pub const MENU_CLOSE_SECS: f32 = 0.16;

/// Tracks a proportional zoom-from-button open and exact reverse close animation.
#[derive(Clone, Copy, Debug)]
pub struct MenuZoom {
    opened_at: std::time::Instant,
    /// `(started_closing_at, progress_at_moment_close_started)`
    closing: Option<(std::time::Instant, f32)>,
}

impl MenuZoom {
    pub fn open_now() -> Self {
        Self {
            opened_at: std::time::Instant::now(),
            closing: None,
        }
    }

    pub fn closed() -> Self {
        let past = std::time::Instant::now() - std::time::Duration::from_secs(5);
        Self {
            opened_at: past,
            closing: Some((past, 0.0)),
        }
    }

    pub fn is_open(&self) -> bool {
        self.closing.is_none()
    }

    pub fn is_closing(&self) -> bool {
        self.closing.is_some()
    }

    pub fn current_open_p(&self) -> f32 {
        if !animations_enabled() {
            return if self.closing.is_some() { 0.0 } else { 1.0 };
        }
        if let Some((cat, from_p)) = self.closing {
            let dur = (MENU_CLOSE_SECS * from_p.max(0.2)).max(0.04);
            let raw = (cat.elapsed().as_secs_f32() / dur).clamp(0.0, 1.0);
            from_p * (1.0 - raw * raw * raw)
        } else {
            let raw = (self.opened_at.elapsed().as_secs_f32() / MENU_OPEN_SECS).clamp(0.0, 1.0);
            1.0 - (1.0 - raw).powi(3)
        }
    }

    /// Starts reverse-zooming out from the current progress. No-op if already closing.
    pub fn start_close(&mut self) {
        if self.closing.is_none() {
            let from_p = self.current_open_p().clamp(0.0, 1.0);
            self.closing = Some((std::time::Instant::now(), from_p));
        }
    }

    /// Smoothly reverses back open from the current progress if currently closing.
    pub fn resume_open(&mut self) {
        if self.closing.is_some() {
            let cur_p = self.current_open_p().clamp(0.0, 0.999);
            let raw = 1.0 - (1.0 - cur_p).cbrt();
            let back = std::time::Duration::from_secs_f32(raw * MENU_OPEN_SECS);
            self.opened_at = std::time::Instant::now() - back;
            self.closing = None;
        }
    }

    /// Returns `(opacity_0_to_1, scale_MENU_ZOOM_MIN_to_1, finished_closing)` and schedules next frame while animating.
    pub fn sample(&self, window: &mut Window) -> (f32, f32, bool) {
        if !animations_enabled() {
            return if self.closing.is_some() {
                (0.0, MENU_ZOOM_MIN, true)
            } else {
                (1.0, 1.0, false)
            };
        }
        if let Some((cat, from_p)) = self.closing {
            let dur = (MENU_CLOSE_SECS * from_p.max(0.2)).max(0.04);
            let raw = (cat.elapsed().as_secs_f32() / dur).clamp(0.0, 1.0);
            if raw < 1.0 {
                window.on_next_frame(|w, _| w.refresh());
            }
            let p = from_p * (1.0 - raw * raw * raw);
            let s = MENU_ZOOM_MIN + (1.0 - MENU_ZOOM_MIN) * p;
            (p, s, raw >= 1.0)
        } else {
            let raw = (self.opened_at.elapsed().as_secs_f32() / MENU_OPEN_SECS).clamp(0.0, 1.0);
            if raw < 1.0 {
                window.on_next_frame(|w, _| w.refresh());
            }
            let p = 1.0 - (1.0 - raw).powi(3);
            let s = MENU_ZOOM_MIN + (1.0 - MENU_ZOOM_MIN) * p;
            (p, s, false)
        }
    }
}

/// Picks the final top-left `(fx, fy)` for a menu of size `(fw, fh)` triggered
/// from button center `pos`, flipping left/right and up/down based on window space.
pub fn place_menu(pos: Point<Pixels>, fw: f32, fh: f32, vp: Size<Pixels>) -> (f32, f32) {
    let ax = f32::from(pos.x);
    let ay = f32::from(pos.y);
    let vw = f32::from(vp.width);
    let vh = f32::from(vp.height);
    let margin = 8.0;
    let gap = 8.0;
    let fx = if ax + gap + fw + margin <= vw {
        ax + gap
    } else if ax - gap - fw >= margin {
        ax - gap - fw
    } else {
        (vw - fw - margin).max(margin)
    };
    let fy = if ay + gap + fh + margin <= vh {
        ay + gap
    } else if ay - gap - fh >= margin {
        ay - gap - fh
    } else {
        (vh - fh - margin).max(margin)
    };
    (fx, fy)
}

/// Given a menu's final resting rect `(fx, fy, fw, fh)` and trigger button center
/// `(ox, oy)`, returns the scaled top-left `(x, y)` at scale `s` so it zooms
/// directly out from (and back into) the middle of the button.
pub fn zoom_rect_origin(fx: f32, fy: f32, fw: f32, fh: f32, ox: f32, oy: f32, s: f32) -> (f32, f32) {
    let clamped_ox = ox.clamp(fx - 24.0, fx + fw + 24.0);
    let clamped_oy = oy.clamp(fy - 24.0, fy + fh + 24.0);
    (
        clamped_ox + (fx - clamped_ox) * s,
        clamped_oy + (fy - clamped_oy) * s,
    )
}

/// Quantizes text scale during menu zoom to fine steps so the glyph atlas stays
/// fast while keeping text zooming smoothly right up to `1.0`.
pub fn zoom_text_scale(s: f32) -> f32 {
    if s >= 0.99 {
        1.0
    } else {
        ((s * 16.0).round() / 16.0).clamp(0.5, 1.0)
    }
}

/// Subtle motion-blur ghost intensity while zooming (`0.0` at rest, peaks mid-transition).
pub fn zoom_motion_blur_alpha(s: f32) -> f32 {
    let p = ((s - MENU_ZOOM_MIN) / (1.0 - MENU_ZOOM_MIN)).clamp(0.0, 1.0);
    (p * std::f32::consts::PI).sin() * 0.20
}

/// Tracks toggle switch thumb transitions so switches slide smoothly with EaseOutQuad
/// when toggled, without sliding on initial page render.
pub fn switch_dot_left(id: &str, on: bool, off_x: f32, on_x: f32, window: &mut Window) -> Pixels {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant};

    const SWITCH_SECS: f32 = 0.18;
    static STATES: LazyLock<Mutex<HashMap<String, (bool, Instant)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

    let mut map = STATES.lock().unwrap_or_else(|e| e.into_inner());
    let started = match map.get_mut(id) {
        Some((prev, at)) => {
            if *prev != on {
                *prev = on;
                *at = Instant::now();
            }
            *at
        }
        None => {
            let past = Instant::now() - Duration::from_secs(5);
            map.insert(id.to_owned(), (on, past));
            past
        }
    };
    drop(map);

    let to = if on { on_x } else { off_x };
    if !animations_enabled() {
        return px(to);
    }
    let raw = (started.elapsed().as_secs_f32() / SWITCH_SECS).clamp(0.0, 1.0);
    if raw >= 1.0 {
        return px(to);
    }
    window.on_next_frame(|w, _| w.refresh());
    let from = if on { off_x } else { on_x };
    let u = 1.0 - (1.0 - raw) * (1.0 - raw); // EaseOutQuad
    px(from + (to - from) * u)
}

pub fn icon_swap(outline: &str, filled_name: &str, is_filled: bool, progress: f32, size: Pixels, color: Hsla) -> Div {
    let u = if is_filled { progress.clamp(0.0, 1.0) } else { 1.0 - progress.clamp(0.0, 1.0) };
    let out_op = 1.0 - u;
    let fill_op = u;
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(size)
        .when(out_op > 0.01, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(out_op)
                    .child(icon(outline).size(size).text_color(color)),
            )
        })
        .when(fill_op > 0.01, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(fill_op)
                    .child(icon(filled_name).size(size).text_color(color)),
            )
        })
}

pub fn chip(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool, cx: &App) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .px_3()
        .py_1p5()
        .rounded_lg()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(active, |d| d.bg(p.chip_active_bg).text_color(p.chip_active_fg))
        .when(!active, move |d| d.bg(p.chip).text_color(p.text).hover(move |s| s.bg(p.hover)).active(move |s| s.bg(p.pressed())))
        .child(div().line_height(relative(1.0)).pb(px(1.)).child(label.into()))
}

pub fn spinner(cx: &App) -> impl IntoElement {
    let p = pal(cx);
    div()
        .flex()
        .w_full()
        .justify_center()
        .py_8()
        .child(
            icon("loader-circle")
                .size_8()
                .text_color(p.text2)
                .with_animation(
                    "spin",
                    Animation::new(std::time::Duration::from_millis(900)).repeat(),
                    |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
                ),
        )
}

// ───────────────────────── skeleton placeholders ─────────────────────────

fn skeleton_colors(p: Pal) -> (Hsla, Hsla) {
    if p.dark {
        (hsla(0., 0., 1., 0.08), hsla(0., 0., 1., 0.05))
    } else {
        (hsla(0., 0., 0., 0.08), hsla(0., 0., 0., 0.05))
    }
}

pub fn skeleton_video_card(card_w: Pixels, cx: &App) -> AnyElement {
    let p = pal(cx);
    let (sk, sk2) = skeleton_colors(p);
    let radius = rems(0.75 * thumbnail_corner_scale());
    let thumb_h = card_w * (9.0 / 16.0);
    div()
        .flex()
        .flex_col()
        .w(card_w)
        .flex_none()
        .gap_3()
        .child(div().w(card_w).h(thumb_h).rounded(radius).bg(sk))
        .child(
            div()
                .flex()
                .gap_3()
                .child(div().size(px(36.)).flex_none().rounded_full().bg(sk))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(div().w(relative(0.85)).h(px(14.)).rounded_sm().bg(sk))
                        .child(div().w(relative(0.55)).h(px(12.)).rounded_sm().bg(sk2)),
                ),
        )
        .into_any_element()
}

pub fn skeleton_grid_row(columns: usize, card_w: Pixels, cx: &App) -> AnyElement {
    let cols = columns.max(1);
    div()
        .flex()
        .flex_nowrap()
        .w_full()
        .gap_4()
        .children((0..cols).map(|_| skeleton_video_card(card_w, cx)))
        .into_any_element()
}

pub fn skeleton_grid(_avail_w: Pixels, avail_h: Pixels, card_w: Pixels, columns: usize, cx: &App) -> AnyElement {
    let est_row_h = f32::from(card_w) * (9.0 / 16.0) + 96.0;
    let rows = ((f32::from(avail_h).max(200.0) / est_row_h).ceil() as usize).clamp(1, 4);
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap_6()
        .children((0..rows).map(|_| skeleton_grid_row(columns, card_w, cx)))
        .into_any_element()
}

pub fn skeleton_video_row(thumb_w: Pixels, cx: &App) -> AnyElement {
    let p = pal(cx);
    let (sk, sk2) = skeleton_colors(p);
    let radius = rems(0.75 * thumbnail_corner_scale());
    let thumb_h = thumb_w * (9.0 / 16.0);
    div()
        .flex()
        .w_full()
        .gap_4()
        .child(div().w(thumb_w).h(thumb_h).flex_none().rounded(radius).bg(sk))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_2p5()
                .pt_1()
                .child(div().w(relative(0.7)).h(px(16.)).rounded_sm().bg(sk))
                .child(div().w(relative(0.4)).h(px(12.)).rounded_sm().bg(sk2))
                .child(div().w(relative(0.55)).h(px(12.)).rounded_sm().bg(sk2)),
        )
        .into_any_element()
}

pub fn skeleton_video_rows(avail_h: Pixels, thumb_w: Pixels, cx: &App) -> AnyElement {
    let est_row_h = f32::from(thumb_w) * (9.0 / 16.0) + 16.0;
    let count = ((f32::from(avail_h).max(200.0) / est_row_h).ceil() as usize).clamp(1, 7);
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap_4()
        .children((0..count).map(|_| skeleton_video_row(thumb_w, cx)))
        .into_any_element()
}

pub fn skeleton_compact_row(thumb_w: Pixels, cx: &App) -> AnyElement {
    let p = pal(cx);
    let (sk, sk2) = skeleton_colors(p);
    let radius = rems(0.5 * thumbnail_corner_scale());
    let thumb_h = thumb_w * (9.0 / 16.0);
    div()
        .flex()
        .w_full()
        .gap_2()
        .child(div().w(thumb_w).h(thumb_h).flex_none().rounded(radius).bg(sk))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_2()
                .pt_0p5()
                .child(div().w(relative(0.85)).h(px(13.)).rounded_sm().bg(sk))
                .child(div().w(relative(0.55)).h(px(11.)).rounded_sm().bg(sk2)),
        )
        .into_any_element()
}

pub fn skeleton_compact_rows(avail_h: Pixels, thumb_w: Pixels, cx: &App) -> AnyElement {
    let est_row_h = f32::from(thumb_w) * (9.0 / 16.0) + 10.0;
    let count = ((f32::from(avail_h).max(200.0) / est_row_h).ceil() as usize).clamp(2, 8);
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap_2p5()
        .children((0..count).map(|_| skeleton_compact_row(thumb_w, cx)))
        .into_any_element()
}

pub fn skeleton_comments(count: usize, cx: &App) -> AnyElement {
    let p = pal(cx);
    let (sk, sk2) = skeleton_colors(p);
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap_4()
        .py_2()
        .children((0..count.max(1)).map(|_| {
            div()
                .flex()
                .gap_3()
                .child(div().size(px(40.)).flex_none().rounded_full().bg(sk))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(div().w(px(140.)).h(px(12.)).rounded_sm().bg(sk))
                        .child(div().w(relative(0.9)).h(px(13.)).rounded_sm().bg(sk2))
                        .child(div().w(relative(0.6)).h(px(13.)).rounded_sm().bg(sk2)),
                )
        }))
        .into_any_element()
}

pub fn skeleton_watch_info(cx: &App) -> AnyElement {
    let p = pal(cx);
    let (sk, sk2) = skeleton_colors(p);
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap_4()
        .pt_3()
        .child(div().w(relative(0.65)).h(px(24.)).rounded_md().bg(sk))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(div().size(px(40.)).flex_none().rounded_full().bg(sk))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1p5()
                                .child(div().w(px(140.)).h(px(14.)).rounded_sm().bg(sk))
                                .child(div().w(px(90.)).h(px(11.)).rounded_sm().bg(sk2)),
                        )
                        .child(div().w(px(96.)).h(px(36.)).rounded(px(10.)).bg(sk)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(120.)).h(px(36.)).rounded(px(10.)).bg(sk))
                        .child(div().size(px(36.)).rounded(px(10.)).bg(sk))
                        .child(div().size(px(36.)).rounded(px(10.)).bg(sk))
                        .child(div().size(px(36.)).rounded(px(10.)).bg(sk)),
                ),
        )
        .child(div().w_full().h(px(88.)).rounded_xl().bg(sk2))
        .child(skeleton_comments(3, cx))
        .into_any_element()
}

pub fn localize_placeholder(
    input: &Entity<gpui_kit::component::input::InputState>,
    source: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    let text = crate::i18n::t(source);
    if input.read(cx).presentation().placeholder().as_ref() != text {
        input.update(cx, |state, cx| state.set_placeholder(text, window, cx));
    }
}

pub fn empty_state(icon_name: &str, title: &str, subtitle: &str, cx: &App) -> Div {
    let p = pal(cx);
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .py_20()
        .w_full()
        .child(icon(icon_name).size_16().text_color(p.text3))
        .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(crate::i18n::t(title).to_string()))
        .child(div().text_sm().text_color(p.text2).max_w(px(480.)).text_center().child(subtitle.to_string()))
}

fn is_network_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    [
        "network",
        "dns",
        "connect",
        "connection",
        "offline",
        "unreachable",
        "timed out",
        "timeout",
        "lookup",
        "resolve",
        "hyper",
        "reqwest",
        "error sending request",
        "os error 11001",
        "os error 10051",
        "os error 10065",
        "no such host",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub fn error_state(err: &str, cx: &App) -> Div {
    if is_network_error(err) {
        return empty_state("ms-wifi-off", "No internet connection", "", cx);
    }
    empty_state("circle-alert", "Something went wrong", &friendly_error(err), cx)
}

pub fn incognito_state(subtitle: &str, cx: &App) -> Div {
    div()
        .size_full()
        .p_6()
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .child(empty_state("incognito", "You're incognito", crate::i18n::t(subtitle), cx))
                .child(
                    pill("incognito-off-page", Some("incognito"), "Turn off Incognito", cx)
                        .on_click(|_, _, cx| crate::ui::app::set_incognito(false, cx)),
                ),
        )
}

/// One readable line instead of raw HTTP bodies or error chains.
pub fn friendly_error(err: &str) -> String {
    use crate::i18n::{t, tf};
    let lower = err.to_ascii_lowercase();
    let status = lower
        .split("http ")
        .nth(1)
        .and_then(|r| r.get(..3))
        .and_then(|c| c.parse::<u16>().ok());
    match status {
        Some(404) => return t("This page isn't available.").into(),
        Some(429) => return t("YouTube is rate limiting requests. Try again in a minute.").into(),
        Some(s) if (400..500).contains(&s) => return tf!("YouTube rejected the request (HTTP {0}).", s),
        Some(s) if s >= 500 => return tf!("YouTube had a problem (HTTP {0}). Try again.", s),
        _ => {}
    }
    if ["dns", "timed out", "timeout", "connect", "network", "resolve"].iter().any(|k| lower.contains(k)) {
        return t("Couldn't reach YouTube. Check your connection.").into();
    }
    if lower.contains("recording is not available") {
        return t("This live stream has ended and its recording isn't available.").into();
    }
    if lower.contains("premieres in") || lower.contains("live event will begin") {
        return t("This hasn't started yet.").into();
    }
    if lower.contains("members-only") || lower.contains("join this channel") {
        return t("This video is for channel members only.").into();
    }
    if lower.contains("private video") {
        return t("This video is private.").into();
    }
    if lower.contains("playback stopped before the end of the video") {
        return t("Playback stopped before the end of the video.").into();
    }
    let line = err.lines().next().unwrap_or(err).trim();
    // which YouTube client failed is a detail, not news
    let line = ["visionOS: ", "Android VR: ", "Innertube: ", "yt-dlp: "]
        .iter()
        .fold(line, |l, p| l.strip_prefix(p).unwrap_or(l));
    if line.chars().count() > 160 { format!("{}…", line.chars().take(160).collect::<String>()) } else { line.to_string() }
}

/// Scale each thumbnail's usual corner radius by the user's selected size.
pub(crate) fn thumbnail_corner_scale() -> f32 {
    crate::store::settings_snapshot().thumb_radius / 12.0
}

pub fn avatar(url: Option<&str>, size: Pixels, name: &str, cx: &App) -> AnyElement {
    let p = pal(cx);
    let s = crate::store::settings_snapshot();
    if s.hide_channel_avatars {
        return div().size(size).flex_none().into_any_element();
    }
    let scale = s.ui_scale.clamp(0.75, 1.5);
    let needed = (f32::from(size) * scale * 2.0).ceil() as u32;
    let bucket = match needed {
        0..=96 => 96,
        97..=176 => 176,
        177..=240 => 240,
        _ => 480,
    };
    match url {
        Some(u) if !u.is_empty() => img(SharedString::from(crate::api::json::limit_avatar_px(u, bucket)))
            .size(size)
            .flex_none()
            .rounded_full()
            .object_fit(ObjectFit::Cover)
            .with_fallback({
                let n = name.chars().next().unwrap_or('?').to_uppercase().to_string();
                move || div().size_full().rounded_full().bg(rgb(0x5c6bc0)).flex().items_center().justify_center().text_color(white()).child(n.clone()).into_any_element()
            })
            .into_any_element(),
        _ => div()
            .size(size)
            .flex_none()
            .rounded_full()
            .bg(p.hover)
            .flex()
            .items_center()
            .justify_center()
            .text_color(p.text)
            .child(name.chars().next().unwrap_or('?').to_uppercase().to_string())
            .into_any_element(),
    }
}

pub fn copy_to_clipboard(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    toast(cx, crate::i18n::t("Link copied to clipboard"));
}

pub fn copy_text_to_clipboard(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    toast(cx, crate::i18n::t("Copied to clipboard"));
}

pub fn animations_enabled() -> bool {
    crate::store::settings_snapshot().animations
}

/// The Rova app logo rendered from the crisp vector SVG with theme-aware tinting.
pub fn logo(size: Pixels, cx: &App) -> Svg {
    let p = pal(cx);
    svg()
        .path("brand/union.svg")
        .size(size)
        .text_color(if p.dark { rgb(0xffffff) } else { rgb(0x000000) })
        .flex_none()
}

#[cfg(test)]
mod tests {
    use super::rem_size_for_scale;
    use gpui_kit::px;

    #[test]
    fn rem_size_clamps_and_scales_base_16() {
        assert_eq!(rem_size_for_scale(0.5), px(12.0));
        assert_eq!(rem_size_for_scale(0.9), px(14.4));
        assert_eq!(rem_size_for_scale(1.0), px(16.0));
        assert_eq!(rem_size_for_scale(1.25), px(20.0));
        assert_eq!(rem_size_for_scale(2.0), px(24.0));
    }
}

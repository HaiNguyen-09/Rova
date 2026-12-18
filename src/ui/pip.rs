//! Picture-in-picture: the player in a small always-on-top window that stays
//! visible over other apps.
use crate::player::controller::{KeyboardFeedback, Player, PlayerEvent, player};
use crate::player::view::PlayerView;
use crate::ui::*;
use std::sync::atomic::{AtomicU64, Ordering};

static PIP_ASPECT_BITS: AtomicU64 = AtomicU64::new(0x3ffc71c71c71c71c); // 16.0 / 9.0

fn pip_aspect(player: &Player) -> f64 {
    player.video_aspect_ratio()
}

fn set_pip_aspect(ratio: f64) {
    PIP_ASPECT_BITS.store(ratio.clamp(0.4, 3.0).to_bits(), Ordering::Relaxed);
}

fn get_pip_aspect() -> f64 {
    let r = f64::from_bits(PIP_ASPECT_BITS.load(Ordering::Relaxed));
    if r.is_finite() && r > 0.1 { r } else { 16.0 / 9.0 }
}

#[derive(Default)]
pub struct PipWindow(Option<(AnyWindowHandle, Entity<Player>)>);
impl Global for PipWindow {}

pub struct PipView {
    view: Entity<PlayerView>,
    player: Entity<Player>,
    focus: FocusHandle,
    last_ratio: f64,
    _sub: Subscription,
    _view_sub: Subscription,
}

pub fn handle(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<PipWindow>().and_then(|p| p.0.as_ref().map(|(handle, _)| *handle))
}

/// The main app window: any open window that isn't the picture-in-picture one.
/// Works while the app is minimized, hidden to the tray or behind another app,
/// when `cx.active_window()` is `None`.
pub fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    let pip = handle(cx);
    cx.windows().into_iter().find(|w| Some(*w) != pip)
}

pub(crate) fn owner(cx: &App) -> Option<Entity<Player>> {
    cx.try_global::<PipWindow>().and_then(|p| p.0.as_ref().map(|(_, player)| player.clone()))
}

pub fn open(cx: &mut App) {
    let active = player(cx);
    if let Some(h) = handle(cx) {
        if owner(cx).as_ref() == Some(&active) {
            if h.update(cx, |_, window, _| window.activate_window()).is_ok() { return; }
        } else {
            let _ = h.update(cx, |_, window, cx| close(window, cx));
        }
    }
    let ratio = pip_aspect(active.read(cx));
    set_pip_aspect(ratio);
    let (win_w, win_h) = if ratio >= 1.0 {
        (480.0_f32, (480.0 / ratio as f32).round())
    } else {
        ((420.0 * ratio as f32).round(), 420.0_f32)
    };
    let size = size(px(win_w), px(win_h));
    let origin = cx
        .primary_display()
        .map(|d| {
            let b = d.bounds();
            point(
                b.origin.x + b.size.width - size.width - px(24.),
                b.origin.y + b.size.height - size.height - px(72.),
            )
        })
        .unwrap_or(point(px(80.), px(80.)));
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_resizable: true,
        is_minimizable: false,
        window_min_size: Some(gpui_kit::size(px(180.), px(140.))),
        // never the active window on macOS (see focus), which GPUI otherwise limits to ~30 fps
        inactive_frame_interval: None,
        // no 30 fps cap in the "power-saver" profile either (see main.rs)
        low_power_frame_interval: None,
        ..Default::default()
    };
    let res = gpui_kit::open_window(opts, cx, |window, cx| {
        let pl = active.clone();
        let view = cx.new(|cx| {
            let mut v = PlayerView::new(pl.clone(), false, cx);
            v.pip = true;
            v
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let ratio = pip_aspect(pl.read(cx));
        cx.new(|cx| {
            let _sub = cx.subscribe(&pl, |_, _, ev: &PlayerEvent, cx| {
                if matches!(ev, PlayerEvent::VideoSizeChanged) {
                    cx.notify();
                }
            });
            let _view_sub = cx.observe(&view, |_, _, cx| cx.notify());
            PipView { view, player: pl, focus, last_ratio: ratio, _sub, _view_sub }
        })
    });
    match res {
        Ok((h, _)) => {
            cx.set_global(PipWindow(Some((h, active.clone()))));
            active.update(cx, |p, cx| p.set_in_pip(true, cx));
            let _ = h.update(cx, |_, window, cx| {
                window.set_window_title("Picture-in-Picture");
                crate::idle_inhibit::set_pip_window(cx, Some(window));
                #[cfg(windows)]
                win_aspect::install(window);
            });
        }
        Err(e) => toast(cx, crate::ui::friendly_error(&e.to_string())),
    }
    cx.refresh_windows();
}

pub fn close(window: &mut Window, cx: &mut App) {
    clear(cx);
    window.remove_window();
    cx.refresh_windows();
}

fn clear(cx: &mut App) {
    let previous = owner(cx);
    cx.set_global(PipWindow(None));
    crate::idle_inhibit::set_pip_window(cx, None);
    if let Some(previous) = previous {
        previous.update(cx, |p, cx| p.set_in_pip(false, cx));
    }
    player(cx).update(cx, |p, cx| p.refresh_idle_guard(cx));
}

/// Starts moving the window under the pointer, as if its title bar was pressed.
/// GPUI's Windows backend has no `start_window_move`, so Windows asks the
/// system directly. The request is posted, not sent: the system's move loop
/// must start from the message loop, not inside this event handler (it calls
/// back into GPUI, which is busy handling the event).
pub(crate) fn begin_window_move(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[repr(C)]
        struct Pt {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ReleaseCapture() -> i32;
            fn GetCursorPos(p: *mut Pt) -> i32;
            fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        }
        const WM_NCLBUTTONDOWN: u32 = 0x00A1;
        const HTCAPTION: usize = 2;
        if let Ok(h) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                // SAFETY: plain Win32 calls on a live window owned by this process
                unsafe {
                    let mut p = Pt { x: 0, y: 0 };
                    GetCursorPos(&mut p);
                    let lparam = ((p.y as u16 as isize) << 16) | (p.x as u16 as isize);
                    ReleaseCapture();
                    PostMessageW(w.hwnd.get(), WM_NCLBUTTONDOWN, HTCAPTION, lparam);
                }
            }
        }
    }
    #[cfg(not(windows))]
    window.start_window_move();
}

/// The PiP window was closed some other way (e.g. Alt+F4): forget it so the
/// main window shows the video again.
pub fn window_closed(id: WindowId, cx: &mut App) {
    if handle(cx).is_some_and(|h| h.window_id() == id) {
        clear(cx);
        cx.refresh_windows();
    }
}

/// What the main window shows where the player sits: the video, or while
/// the PiP window plays it, a placeholder (like YouTube) so the picture
/// isn't drawn twice.
pub(super) fn main_surface(view: &Entity<PlayerView>, cx: &App) -> super::slot::SlotFollower {
    let content = if owner(cx).as_ref() == Some(&view.read(cx).player) {
        placeholder().into_any_element()
    } else {
        view.clone().into_any_element()
    };
    super::slot::SlotFollower::new(cx, content)
}

fn placeholder() -> impl IntoElement {
    div()
        .size_full()
        .bg(black())
        .text_color(white())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(icon("picture-in-picture").size_8().text_color(white()))
        .child(crate::i18n::t("Playing in picture-in-picture").to_string())
        .child(
            div()
                .id("return-from-pip")
                .px_4()
                .py_2()
                .rounded_full()
                .bg(hsla(0., 0., 1., 0.15))
                .hover(|s| s.bg(hsla(0., 0., 1., 0.25)))
                .cursor_pointer()
                .text_sm()
                .child(crate::i18n::t("Return to player").to_string())
                .on_click(|_, _, cx| {
                    if let Some(h) = handle(cx) {
                        let _ = h.update(cx, |_, window, cx| close(window, cx));
                    }
                }),
        )
}

impl PipView {
    /// The main window's playback keys, for when the PiP window has the focus.
    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.control || m.platform || m.alt {
            return;
        }
        let k = super::app::shortcut_key(&ev.keystroke.key);
        if k == "escape" {
            close(window, cx);
            return;
        }
        let key = match ev.keystroke.key_char.as_deref() {
            Some(c @ ("-" | "+" | "<" | ">")) => c,
            _ => k,
        };
        let step = crate::store::settings_snapshot().seek_step;
        let handled = self.player.update(cx, |pl, cx| {
            if pl.video.is_none() {
                return false;
            }
            match (key, m.shift) {
                ("space", _) | ("k", false) => {
                    if !ev.is_held {
                        pl.toggle_pause_with_feedback(cx);
                    }
                }
                ("j", false) => pl.seek_by_with_feedback(-10.0, cx),
                ("l", false) => pl.seek_by_with_feedback(10.0, cx),
                ("left" | "right", _) => pl.seek_by_with_feedback(if key == "left" { -step } else { step }, cx),
                ("up" | "down", _) => {
                    pl.set_volume(pl.volume + if key == "up" { 5.0 } else { -5.0 });
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                }
                ("m", false) => pl.toggle_mute_with_feedback(cx),
                ("," | "." | "=", true) | ("<" | ">" | "-" | "+", _) => {
                    pl.step_speed_with_feedback(matches!(key, "." | "=" | ">" | "+"), cx);
                }
                _ => return false,
            }
            cx.notify();
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }
}

impl Render for PipView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ratio = pip_aspect(self.player.read(cx));
        if (ratio - self.last_ratio).abs() > 0.01 {
            self.last_ratio = ratio;
            set_pip_aspect(ratio);
            #[cfg(windows)]
            if let Some(hwnd) = win_aspect::hwnd_of(window) {
                let handle = window.window_handle();
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(1)).await;
                    win_aspect::resize_hwnd_to_ratio(hwnd, ratio);
                    let _ = handle.update(cx, |_, window, cx| {
                        window.refresh();
                        cx.refresh_windows();
                    });
                })
                .detach();
            }
        }
        // the player's right-click menu opens here, at the pointer (#280)
        let menu = crate::ui::app::menu_element(window, cx);
        let show_top = self.view.read(cx).controls_visible_now(cx);
        let pip_player = self.player.clone();
        let pip_view = self.view.clone();
        div()
            .id("pip")
            .group("pip")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)))
            .on_hover(move |h, _, cx| {
                if !*h {
                    pip_view.update(cx, |v, cx| v.clear_hover(cx));
                }
            })
            .relative()
            .size_full()
            .bg(black())
            .font_family(crate::ui::APP_FONT)
            .child(self.view.clone())
            // top strip: back to tab, drag to move, close button (synced with bottom bar visibility)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .when(!show_top, |d| d.invisible())
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(hsla(0., 0., 0., 0.6), 0.),
                        linear_color_stop(hsla(0., 0., 0., 0.), 1.),
                    ))
                    .child(
                        div()
                            .id("pip-back")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(crate::i18n::t("Back to tab")).build(window, cx))
                            .child(icon("picture-in-picture").size_4().text_color(white()))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                let vid = pip_player.read(cx).video.as_ref().map(|v| v.id.clone());
                                let main_win = main_window(cx);
                                let pl = pip_player.clone();
                                close(window, cx);
                                if let Some(main_win) = main_win {
                                    let _ = main_win.update(cx, |_, window, cx| {
                                        window.activate_window();
                                        if let Some(vid) = vid {
                                            crate::ui::app::return_from_pip(pl, vid, window, cx);
                                        }
                                    });
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("pip-drag")
                            .flex_1()
                            .h_full()
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(
                        div()
                            .id("pip-close")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                            .child(icon("x").size_4().text_color(white()))
                            .on_click(|_, window, cx| {
                                cx.stop_propagation();
                                close(window, cx);
                            }),
                    ),
            )
            .children(menu)
    }
}

#[cfg(windows)]
mod win_aspect {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::sync::atomic::{AtomicIsize, Ordering};

    static HOOKED_HWND: AtomicIsize = AtomicIsize::new(0);
    static PREV_WNDPROC: AtomicIsize = AtomicIsize::new(0);

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: isize, index: i32, new_long: isize) -> isize;
        fn CallWindowProcW(prev: isize, hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn GetClientRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn SetWindowPos(hwnd: isize, insert_after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        fn ShowWindow(hwnd: isize, cmd_show: i32) -> i32;
        fn InvalidateRect(hwnd: isize, rect: *const Rect, erase: i32) -> i32;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const u32, size: u32) -> i32;
    }

    const GWLP_WNDPROC: i32 = -4;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOPMOST: isize = 0x00000008;
    const WS_EX_TOOLWINDOW: isize = 0x00000080;
    const WS_EX_APPWINDOW: isize = 0x00040000;
    const HWND_TOPMOST: isize = -1;
    const SW_HIDE: i32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    const WM_NCDESTROY: u32 = 0x0082;
    const WM_SIZING: u32 = 0x0214;
    const WMSZ_LEFT: usize = 1;
    const WMSZ_RIGHT: usize = 2;
    const WMSZ_TOP: usize = 3;
    const WMSZ_TOPLEFT: usize = 4;
    const WMSZ_TOPRIGHT: usize = 5;
    const WMSZ_BOTTOM: usize = 6;
    const WMSZ_BOTTOMLEFT: usize = 7;
    const WMSZ_BOTTOMRIGHT: usize = 8;

    pub fn install(window: &gpui_kit::Window) {
        let Ok(h) = HasWindowHandle::window_handle(window) else { return };
        let RawWindowHandle::Win32(w) = h.as_raw() else { return };
        let hwnd = w.hwnd.get();
        let cur = HOOKED_HWND.load(Ordering::SeqCst);
        if cur != 0 && cur != hwnd {
            let prev = PREV_WNDPROC.swap(0, Ordering::SeqCst);
            if prev != 0 {
                unsafe { SetWindowLongPtrW(cur, GWLP_WNDPROC, prev) };
            }
        }
        if HOOKED_HWND.load(Ordering::SeqCst) == hwnd {
            return;
        }
        // Promote PiP from WS_EX_TOOLWINDOW to WS_EX_APPWINDOW so it gets its own
        // taskbar entry (grouped under Rova) while remaining always-on-top.
        const DWMWA_BORDER_COLOR: u32 = 34;
        const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;
        unsafe {
            let none = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none, std::mem::size_of::<u32>() as u32);
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let new_ex = (ex & !WS_EX_TOOLWINDOW) | WS_EX_APPWINDOW | WS_EX_TOPMOST;
            if new_ex != ex {
                ShowWindow(hwnd, SW_HIDE);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, pip_wndproc as *const () as usize as isize) };
        if prev != 0 {
            HOOKED_HWND.store(hwnd, Ordering::SeqCst);
            PREV_WNDPROC.store(prev, Ordering::SeqCst);
        }
    }

    pub fn hwnd_of(window: &gpui_kit::Window) -> Option<isize> {
        let h = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Win32(w) = h.as_raw() else { return None };
        Some(w.hwnd.get())
    }

    pub fn resize_hwnd_to_ratio(hwnd: isize, ratio: f64) {
        let mut win = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        let mut cli = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe {
            if GetWindowRect(hwnd, &mut win) == 0 || GetClientRect(hwnd, &mut cli) == 0 {
                return;
            }
        }
        let nc_w = ((win.right - win.left) - (cli.right - cli.left)).max(0);
        let nc_h = ((win.bottom - win.top) - (cli.bottom - cli.top)).max(0);
        let cw = (cli.right - cli.left).max(180) as f64;
        let ch = (cli.bottom - cli.top).max(140) as f64;
        let area = cw * ch;
        let target_h = (area / ratio).sqrt().clamp(180.0, 540.0);
        let target_w = (target_h * ratio).round().clamp(180.0, 640.0);
        let target_h = (target_w / ratio).round().clamp(140.0, 540.0);
        let nw = target_w as i32 + nc_w;
        let nh = target_h as i32 + nc_h;
        if (nw - (win.right - win.left)).abs() <= 2 && (nh - (win.bottom - win.top)).abs() <= 2 {
            return;
        }
        let x = (win.right - nw).max(0);
        let y = (win.bottom - nh).max(0);
        unsafe {
            SetWindowPos(hwnd, 0, x, y, nw, nh, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }

    unsafe extern "system" fn pip_wndproc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
        let prev = PREV_WNDPROC.load(Ordering::SeqCst);
        if msg == WM_SIZING && lparam != 0 && hwnd == HOOKED_HWND.load(Ordering::SeqCst) {
            let r = unsafe { &mut *(lparam as *mut Rect) };
            let mut cli = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            let mut win = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            unsafe {
                GetClientRect(hwnd, &mut cli);
                GetWindowRect(hwnd, &mut win);
            }
            let nc_w = ((win.right - win.left) - (cli.right - cli.left)).max(0);
            let nc_h = ((win.bottom - win.top) - (cli.bottom - cli.top)).max(0);
            let ratio = super::get_pip_aspect();
            let min_cw = 256.0_f64.max((144.0 * ratio).round());
            let cw = ((r.right - r.left) - nc_w).max(1) as f64;
            let ch = ((r.bottom - r.top) - nc_h).max(1) as f64;
            let (new_cw, new_ch) = match wparam {
                WMSZ_TOP | WMSZ_BOTTOM => {
                    let h = ch.max((min_cw / ratio).round());
                    ((h * ratio).round().max(min_cw), h)
                }
                WMSZ_LEFT | WMSZ_RIGHT => {
                    let w = cw.max(min_cw);
                    (w, (w / ratio).round())
                }
                _ => {
                    let w = ((cw + ch * ratio) * 0.5).round().max(min_cw);
                    (w, (w / ratio).round())
                }
            };
            let nw = new_cw as i32 + nc_w;
            let nh = new_ch as i32 + nc_h;
            match wparam {
                WMSZ_LEFT => {
                    r.left = r.right - nw;
                    r.bottom = r.top + nh;
                }
                WMSZ_RIGHT => {
                    r.right = r.left + nw;
                    r.bottom = r.top + nh;
                }
                WMSZ_TOP => {
                    r.top = r.bottom - nh;
                    r.right = r.left + nw;
                }
                WMSZ_BOTTOM => {
                    r.bottom = r.top + nh;
                    r.right = r.left + nw;
                }
                WMSZ_TOPLEFT => {
                    r.left = r.right - nw;
                    r.top = r.bottom - nh;
                }
                WMSZ_TOPRIGHT => {
                    r.right = r.left + nw;
                    r.top = r.bottom - nh;
                }
                WMSZ_BOTTOMLEFT => {
                    r.left = r.right - nw;
                    r.bottom = r.top + nh;
                }
                _ => {
                    r.right = r.left + nw;
                    r.bottom = r.top + nh;
                }
            }
            return 1;
        }
        if msg == WM_NCDESTROY && hwnd == HOOKED_HWND.load(Ordering::SeqCst) {
            HOOKED_HWND.store(0, Ordering::SeqCst);
            let p = PREV_WNDPROC.swap(0, Ordering::SeqCst);
            if p != 0 {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_WNDPROC, p);
                    return CallWindowProcW(p, hwnd, msg, wparam, lparam);
                }
            }
        }
        if prev != 0 {
            unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
        } else {
            0
        }
    }
}

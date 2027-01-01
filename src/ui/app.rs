//! Application shell: routing, top bar, sidebar, overlays, keyboard shortcuts.
use super::pages::*;
use crate::i18n::{t, tf};
use super::*;
use crate::api::innertube;
use crate::api::{auth, types::{PlaylistItem, VideoItem}};
use crate::player::controller::{KeyboardFeedback, Player, new_tab_player, player, set_active_player, tab_players};
use crate::player::view::PlayerView;
use crate::store;
use gpui_kit::component::input::{Input, InputEvent, InputState};

// ───────────────────────── routes ─────────────────────────

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Route {
    Home,
    Explore(usize),
    Shorts(Option<String>),
    Subscriptions,
    Channels,
    History,
    Library,
    LocalPlaylist(i64),
    Playlist(String),
    Search(String),
    Channel(String),
    Watch { id: String, playlist: Option<String>, start: Option<f64> },
    Settings,
    Downloads,
}

impl Route {
    fn title(&self) -> String {
        match self {
            Route::Home => t("Home").into(),
            Route::Explore(i) => innertube::EXPLORE.get(*i).map(|e| t(e.0).to_string()).unwrap_or_default(),
            Route::Shorts(_) => "Shorts".into(),
            Route::Subscriptions => t("Subscriptions").into(),
            Route::Channels => t("Channels").into(),
            Route::History => t("History").into(),
            Route::Library => t("Playlists").into(),
            Route::LocalPlaylist(_) | Route::Playlist(_) => t("Playlist").into(),
            Route::Search(q) => q.clone(),
            Route::Channel(_) => t("Channel").into(),
            Route::Watch { .. } => t("Watch").into(),
            Route::Settings => t("Settings").into(),
            Route::Downloads => t("Downloads").into(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct UiState {
    pub fullscreen: bool,
    /// the Shorts page is showing
    pub shorts: bool,
    /// fullscreen layout inside the window, without OS fullscreen
    pub windowed: bool,
    pub sidebar_open: bool,
    pub tab_bar_open: bool,
    /// the menu drawer is open over the page (the player dims under its scrim)
    pub drawer_open: bool,
    pub content_width: Pixels,
    pub viewport: Size<Pixels>,
    pub header_inset: Pixels,
}
impl Global for UiState {}

/// youtube.com's menu breakpoints: narrower than the first, the menu shrinks to the rail;
/// narrower than the second it is hidden. Either way the menu button then slides the
/// full menu over the page, as it does on watch pages.
const RAIL_BELOW: f32 = 1000.0;
const NO_SIDEBAR_BELOW: f32 = 800.0;

pub struct AppHandle(pub WeakEntity<AppView>);
impl Global for AppHandle {}

pub(crate) fn shortcut_key(key: &str) -> &str {
    // Match the US key positions when the platform reports Russian characters.
    match key {
        "ф" | "Ф" => "a",
        "и" | "И" => "b",
        "с" | "С" => "c",
        "в" | "В" => "d",
        "у" | "У" => "e",
        "а" | "А" => "f",
        "п" | "П" => "g",
        "р" | "Р" => "h",
        "ш" | "Ш" => "i",
        "о" | "О" => "j",
        "л" | "Л" => "k",
        "д" | "Д" => "l",
        "ь" | "Ь" => "m",
        "т" | "Т" => "n",
        "щ" | "Щ" => "o",
        "з" | "З" => "p",
        "й" | "Й" => "q",
        "к" | "К" => "r",
        "ы" | "Ы" => "s",
        "е" | "Е" => "t",
        "г" | "Г" => "u",
        "м" | "М" => "v",
        "ц" | "Ц" => "w",
        "ч" | "Ч" => "x",
        "н" | "Н" => "y",
        "я" | "Я" => "z",
        "б" => ",",
        "Б" => "<",
        "ю" => ".",
        "Ю" => ">",
        "э" => "'",
        "Э" => "\"",
        _ => key,
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::shortcut_key;

    #[::core::prelude::v1::test]
    fn accepts_russian_shortcut_keys() {
        assert_eq!(shortcut_key("л"), "k");
        assert_eq!(shortcut_key("Ш"), "i");
        assert_eq!(shortcut_key("е"), "t");
        assert_eq!(shortcut_key("б"), ",");
        assert_eq!(shortcut_key("Ю"), ">");
        assert_eq!(shortcut_key("э"), "'");
        assert_eq!(shortcut_key("left"), "left");
        assert_eq!(shortcut_key("m"), "m");
    }
}

/// The page a YouTube (or `streamtube:`) link opens, if it's one we understand.
pub fn route_from_link(arg: &str) -> Option<Route> {
    let arg = crate::links::normalize(arg);
    let search_arg = arg
        .contains("/results?")
        .then(|| arg.split(['?', '&']).find_map(|kv| kv.strip_prefix("search_query=")))
        .flatten()
        .map(|q| crate::api::http::urldecode(&q.replace('+', " ")))
        .filter(|q| !q.trim().is_empty());
    let param = |key: &str| {
        arg.split(['?', '&', '#']).skip(1).find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('='))).map(str::to_string)
    };
    search_arg.map(Route::Search).or_else(|| {
        innertube::parse_youtube_url(&arg).map(|r| match r {
            // a shared position (t=90, t=1m30s) and the playlist it's played from
            innertube::ResolvedUrl::Video(id) => Route::Watch {
                id,
                playlist: param("list").filter(|l| !l.is_empty()),
                start: param("t").or_else(|| param("start")).and_then(|t| parse_link_time(&t)).filter(|t| *t > 0.0),
            },
            innertube::ResolvedUrl::Channel(id) => Route::Channel(id),
            innertube::ResolvedUrl::Playlist(id) => Route::Playlist(id),
        })
    })
}

/// "90", "90s", "1m30s" or "1h2m3s" in seconds.
fn parse_link_time(t: &str) -> Option<f64> {
    if let Ok(s) = t.trim_end_matches('s').parse::<f64>() {
        return Some(s);
    }
    let (mut total, mut num) = (0.0, String::new());
    for c in t.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
        } else {
            let n: f64 = num.parse().ok()?;
            num.clear();
            total += n * match c {
                'h' => 3600.0,
                'm' => 60.0,
                's' => 1.0,
                _ => return None,
            };
        }
    }
    (num.is_empty()).then_some(total)
}

#[cfg(test)]
mod link_tests {
    use super::{Route, parse_link_time, route_from_link};

    #[test]
    fn links_keep_time_and_playlist() {
        let r = route_from_link("streamtube://open?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3DdQw4w9WgXcQ%26t%3D1m30s%26list%3DPL123");
        assert!(matches!(r, Some(Route::Watch { ref id, playlist: Some(ref l), start: Some(s) }) if id == "dQw4w9WgXcQ" && l == "PL123" && s == 90.0), "{r:?}");
        let r = route_from_link("https://youtu.be/dQw4w9WgXcQ?t=42");
        assert!(matches!(r, Some(Route::Watch { start: Some(s), playlist: None, .. }) if s == 42.0), "{r:?}");
        let r = route_from_link("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert!(matches!(r, Some(Route::Watch { start: None, playlist: None, .. })), "{r:?}");
        assert_eq!(parse_link_time("1h2m3s"), Some(3723.0));
        assert_eq!(parse_link_time("abc"), None);
    }
}

pub fn navigate(route: Route, window: &mut Window, cx: &mut App) {
    // Ctrl+click (Cmd+click) on any card or link opens it in a new tab, like a browser
    if window.modifiers().secondary(cx) {
        open_in_new_tab(route, false, window, cx);
        return;
    }
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.go(route, window, cx));
    }
}

/// Opens a page in a new tab, in the background unless `switch` is set.
/// youtube.com stops a Short when you leave the Shorts page (for anything but a
/// video): it doesn't play on in the mini player.
fn pause_short_on_leave(old: &Route, new: &Route, cx: &mut App) {
    if matches!(old, Route::Shorts(_)) && !matches!(new, Route::Shorts(_) | Route::Watch { .. }) {
        player(cx).update(cx, |p, cx| {
            if p.video.as_ref().is_some_and(|v| v.is_short) && !p.paused {
                p.set_paused(true, cx);
                cx.notify();
            }
        });
    }
}

/// Whether the watch page for `video_id` is the page on screen (not one kept in
/// the back history while the video plays in the mini player).
pub(crate) fn showing_watch_page(video_id: &str, cx: &App) -> bool {
    cx.try_global::<AppHandle>()
        .and_then(|h| h.0.upgrade())
        .is_some_and(|app| matches!(&app.read(cx).route, Route::Watch { id, .. } if id == video_id))
}

/// Video and channel titles seen this session, by id, for tab labels.
static KNOWN_TITLES: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn remember_title(id: &str, title: &str) {
    if id.is_empty() || title.trim().is_empty() {
        return;
    }
    let mut titles = KNOWN_TITLES.lock();
    if titles.get(id).map(String::as_str) != Some(title) {
        titles.insert(id.to_owned(), title.to_owned());
    }
}

fn known_title(id: &str) -> Option<String> {
    KNOWN_TITLES.lock().get(id).cloned()
}

/// Starts moving the mini player from a press on its video, once the pointer has
/// moved (the window-wide drag layer follows the pointer from there). Before, only
/// the title strip under the video could be dragged.
pub(crate) fn begin_mini_drag(start: Point<Pixels>, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            if a.mini_drag.is_none() {
                let (right, bottom, w) = a.mini_geom;
                a.mini_drag = Some(MiniDrag { resize: false, start, right, bottom, w, moved: true, from_video: true });
                cx.notify();
            }
        });
    }
}

pub fn open_in_new_tab(route: Route, switch: bool, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.new_tab(route, switch, window, cx));
    }
}

pub fn return_from_pip(pip_player: Entity<Player>, video_id: String, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.return_from_pip_tab(pip_player, video_id, window, cx));
    }
}

pub fn go_back(window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.back(window, cx));
    }
}

pub fn toggle_fullscreen(window: &mut Window, cx: &mut App) {
    window.toggle_fullscreen();
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        // windowed fullscreen -> real fullscreen, the layout stays the same
        ui.windowed = false;
    } else {
        ui.fullscreen = !ui.fullscreen;
    }
    cx.refresh_windows();
}

pub fn toggle_theater_mode(cx: &mut App) {
    store::update_settings(|settings| settings.theater_mode = !settings.theater_mode);
    cx.refresh_windows();
}

/// The player fills the whole window (no top bar, sidebar or page) without going
/// to OS fullscreen, like the "Windowed FullScreen" browser extension.
pub fn toggle_windowed_fullscreen(window: &mut Window, cx: &mut App) {
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        ui.windowed = false;
        ui.fullscreen = false;
    } else if ui.fullscreen {
        // real fullscreen -> windowed fullscreen
        window.toggle_fullscreen();
        ui.windowed = true;
    } else {
        ui.fullscreen = true;
        ui.windowed = true;
    }
    cx.refresh_windows();
}

/// Leaves either kind of fullscreen.
pub fn exit_fullscreen(window: &mut Window, cx: &mut App) {
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        ui.windowed = false;
        ui.fullscreen = false;
        cx.refresh_windows();
    } else if ui.fullscreen {
        toggle_fullscreen(window, cx);
    }
}

/// Called by the player when the queue advances so the watch page follows.
pub fn sync_watch_route(id: String, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            if let Route::Watch { .. } = a.route {
                a.pending_watch_sync = Some(id);
                cx.notify();
            }
        });
    }
}

pub fn is_current_page(page: EntityId, cx: &App) -> bool {
    cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()).is_some_and(|app| app.read(cx).page.entity_id() == page)
}

pub fn has_autoplay_next(cx: &App) -> bool {
    player(cx).read(cx).autoplay_next.is_some()
}

pub fn play_next(window: &mut Window, cx: &mut App) {
    let p = player(cx);
    let (pos, len) = {
        let pl = p.read(cx);
        (pl.queue_pos, pl.queue.len())
    };
    if let Some(i) = pos.filter(|i| i + 1 < len) {
        p.update(cx, |p, cx| p.play_queue_index(i + 1, cx));
        return;
    }
    if let Some(v) = p.read(cx).autoplay_next.clone() {
        navigate(Route::Watch { id: v.id, playlist: None, start: None }, window, cx);
    }
}

/// The previous queue item, else the video watched before this one, else the
/// start of this one.
pub fn play_previous(window: &mut Window, cx: &mut App) {
    let p = player(cx);
    if let Some(i) = p.read(cx).queue_pos.filter(|i| *i > 0) {
        p.update(cx, |p, cx| p.play_queue_index(i - 1, cx));
        return;
    }
    match p.update(cx, |p, _| p.take_played_before()) {
        Some(v) => navigate(Route::Watch { id: v.id, playlist: None, start: None }, window, cx),
        None => p.update(cx, |p, cx| {
            p.seek_to(0.0);
            cx.notify();
        }),
    }
}

// ───────────────────────── menus & dialogs ─────────────────────────

#[derive(Clone)]
pub enum MenuSubmenu {
    Playlists(VideoItem),
    Download(VideoItem),
}

#[derive(Clone)]
pub struct MenuItem {
    pub icon: &'static str,
    pub label: SharedString,
    pub action: Arc<dyn Fn(&mut Window, &mut App)>,
    /// an on/off item: the player menu shows a checkbox at the end of the row
    pub checked: Option<bool>,
    /// draws a divider line above this item
    pub divider: bool,
    /// destructive / negative item (light red tint)
    pub danger: bool,
    /// optional hover submenu (with safe triangle & hover-intent delay)
    pub submenu: Option<MenuSubmenu>,
}

impl MenuItem {
    pub fn new(icon: &'static str, label: impl Into<SharedString>, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { icon, label: label.into(), action: Arc::new(f), checked: None, divider: false, danger: false, submenu: None }
    }

    pub fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }

    pub fn divider(mut self) -> Self {
        self.divider = true;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn submenu(mut self, sub: MenuSubmenu) -> Self {
        self.submenu = Some(sub);
        self
    }
}

#[derive(Clone)]
pub enum MenuContent {
    Items(Entity<ContextMenuView>),
    Download(Entity<crate::ui::download_menu::DownloadMenu>),
    /// the video's right-click menu, drawn like youtube.com's player menu
    Player(Vec<MenuItem>),
    View(AnyView),
}

#[derive(Default)]
pub struct OpenMenu(pub Option<(Point<Pixels>, MenuContent)>);
impl Global for OpenMenu {}

#[derive(Default)]
pub struct MenuTag(pub Option<SharedString>);
impl Global for MenuTag {}

#[derive(Default)]
pub struct MenuClosedAt(pub Option<(SharedString, std::time::Instant)>);
impl Global for MenuClosedAt {}

/// Closes the currently open menu with its reverse zoom animation when supported.
pub fn close_menu_animated(cx: &mut App) {
    let cur = cx.try_global::<OpenMenu>().and_then(|m| m.0.clone());
    match cur.map(|(_, c)| c) {
        Some(MenuContent::Items(view)) => {
            view.update(cx, |m, cx| m.begin_close(cx));
        }
        Some(MenuContent::Download(dm)) => {
            dm.update(cx, |m, cx| m.begin_close(cx));
        }
        Some(_) => {
            cx.set_global(OpenMenu(None));
            cx.refresh_windows();
        }
        None => {}
    }
}

/// Returns true if clicking the button identified by `tag` should close the menu
/// (either it is already open for `tag`, or an outside-down just closed it).
pub fn should_toggle_close_menu(tag: impl Into<SharedString>, cx: &mut App) -> bool {
    let tag: SharedString = tag.into();
    let open_match = cx.try_global::<MenuTag>().and_then(|t| t.0.as_ref()) == Some(&tag);
    let is_actively_open = if open_match {
        match cx.try_global::<OpenMenu>().and_then(|m| m.0.as_ref()).map(|(_, c)| c) {
            Some(MenuContent::Items(v)) => v.read(cx).zoom.is_open(),
            Some(MenuContent::Download(dm)) => dm.read(cx).zoom.is_open(),
            Some(_) => true,
            None => false,
        }
    } else {
        false
    };
    if is_actively_open {
        close_menu_animated(cx);
        cx.set_global(MenuTag(None));
        return true;
    }
    let is_closing_same_tag = cx
        .try_global::<MenuClosedAt>()
        .and_then(|c| c.0.as_ref())
        .is_some_and(|(t, at)| {
            t == &tag
                && (at.elapsed() < std::time::Duration::from_millis(300)
                    || matches!(
                        cx.try_global::<OpenMenu>().and_then(|m| m.0.as_ref()).map(|(_, c)| c),
                        Some(MenuContent::Items(v)) if v.read(cx).zoom.is_closing()
                    )
                    || matches!(
                        cx.try_global::<OpenMenu>().and_then(|m| m.0.as_ref()).map(|(_, c)| c),
                        Some(MenuContent::Download(dm)) if dm.read(cx).zoom.is_closing()
                    ))
        });
    if is_closing_same_tag {
        cx.set_global(MenuClosedAt(None));
        return true;
    }
    cx.set_global(MenuTag(Some(tag)));
    false
}

/// The window a menu was opened in: the floating picture-in-picture window draws
/// its own menus, at the pointer, instead of the main window drawing them (#280).
#[derive(Default)]
pub struct MenuWindow(pub Option<AnyWindowHandle>);
impl Global for MenuWindow {}

enum SubmenuContent {
    Playlists(VideoItem),
    Download(Entity<crate::ui::download_menu::DownloadMenu>),
}

struct OpenSubmenu {
    idx: usize,
    kind: SubmenuContent,
    trigger_cursor: Point<Pixels>,
    row_y: Pixels,
    flip_left: bool,
    zoom: crate::ui::MenuZoom,
    dl_ext_zoom: Option<std::rc::Rc<std::cell::Cell<(f32, f32)>>>,
}

pub struct ContextMenuView {
    items: Vec<MenuItem>,
    anchor: Point<Pixels>,
    main_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    sub_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    row_tops: Vec<std::rc::Rc<std::cell::Cell<Pixels>>>,
    open_sub: Option<OpenSubmenu>,
    closing_sub: Option<OpenSubmenu>,
    hover_idx: Option<usize>,
    in_submenu: bool,
    pending_open_gen: u64,
    grace_gen: u64,
    last_mouse: Point<Pixels>,
    pub zoom: crate::ui::MenuZoom,
}

pub(crate) fn in_safe_triangle(p: Point<Pixels>, a: Point<Pixels>, sub: Bounds<Pixels>, flip_left: bool) -> bool {
    let sw = f32::from(sub.size.width);
    let sh = f32::from(sub.size.height);
    if sw <= 1.0 || sh <= 1.0 {
        return false;
    }
    let sx = f32::from(sub.origin.x);
    let sy = f32::from(sub.origin.y);
    let edge_x = if flip_left { sx + sw } else { sx };
    let b = (edge_x, sy - 14.0);
    let c = (edge_x, sy + sh + 14.0);
    let pt = (f32::from(p.x), f32::from(p.y));
    let ap = (f32::from(a.x), f32::from(a.y));
    let sign = |p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)| -> f32 {
        (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
    };
    let d1 = sign(pt, ap, b);
    let d2 = sign(pt, b, c);
    let d3 = sign(pt, c, ap);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

impl ContextMenuView {
    fn new(pos: Point<Pixels>, items: Vec<MenuItem>) -> Self {
        let row_tops = (0..items.len()).map(|_| std::rc::Rc::new(std::cell::Cell::new(px(0.)))).collect();
        Self {
            items,
            anchor: pos,
            main_bounds: std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
            sub_bounds: std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
            row_tops,
            open_sub: None,
            closing_sub: None,
            hover_idx: None,
            in_submenu: false,
            pending_open_gen: 0,
            grace_gen: 0,
            last_mouse: pos,
            zoom: crate::ui::MenuZoom::open_now(),
        }
    }

    pub fn begin_close(&mut self, cx: &mut Context<Self>) {
        if self.zoom.is_closing() {
            return;
        }
        self.zoom.start_close();
        if let Some(ref mut open) = self.open_sub {
            open.zoom.start_close();
            if let SubmenuContent::Download(ref dm) = open.kind {
                let dm = dm.clone();
                dm.update(cx, |m, cx| m.begin_close_nested(cx));
            }
        }
        let eid = cx.entity_id();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs_f32(crate::ui::MENU_CLOSE_SECS + 0.04))
                .await;
            let _ = cx.update(|cx| {
                if matches!(&cx.global::<OpenMenu>().0, Some((_, MenuContent::Items(e))) if e.entity_id() == eid) {
                    cx.set_global(OpenMenu(None));
                    cx.refresh_windows();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn final_size(&self, vp: Size<Pixels>) -> (f32, f32) {
        let fw = 236.0_f32;
        let div_count = self.items.iter().filter(|it| it.divider).count();
        let fh = (self.items.len() as f32 * 32.0 + div_count as f32 * 13.0 + 12.0)
            .min((f32::from(vp.height) - 16.0).max(80.0));
        (fw, fh)
    }

    fn open_submenu_now(&mut self, idx: usize, window: &Window, cx: &mut Context<Self>) {
        // Never replay the open animation when clicking an already-open submenu row.
        if let Some(ref mut open) = self.open_sub {
            if open.idx == idx {
                if open.zoom.is_closing() {
                    open.zoom.resume_open();
                    cx.notify();
                }
                self.pending_open_gen = self.pending_open_gen.wrapping_add(1);
                self.grace_gen = self.grace_gen.wrapping_add(1);
                return;
            }
        }
        let Some(sub) = self.items.get(idx).and_then(|it| it.submenu.clone()) else {
            return;
        };
        let vp = window.viewport_size();
        let (fw, fh) = self.final_size(vp);
        let (fx, _fy) = crate::ui::place_menu(self.anchor, fw, fh, vp);
        let sub_w = match &sub {
            MenuSubmenu::Playlists(_) => 240.0_f32,
            MenuSubmenu::Download(_) => 256.0_f32,
        };
        let flip_left = fx + fw + sub_w + 12.0 > f32::from(vp.width) && fx >= sub_w + 12.0;
        let row_y = self
            .row_tops
            .get(idx)
            .map(|c| c.get())
            .filter(|y| *y > px(0.))
            .unwrap_or_else(|| px(6. + idx as f32 * 32.));
        let (kind, dl_ext_zoom) = match sub {
            MenuSubmenu::Playlists(v) => (SubmenuContent::Playlists(v), None),
            MenuSubmenu::Download(v) => {
                let ext = std::rc::Rc::new(std::cell::Cell::new((0.0_f32, crate::ui::MENU_ZOOM_MIN)));
                let dm = crate::ui::download_menu::create_with_side(self.anchor, v, flip_left, ext.clone(), cx);
                (SubmenuContent::Download(dm), Some(ext))
            }
        };
        self.pending_open_gen = self.pending_open_gen.wrapping_add(1);
        self.grace_gen = self.grace_gen.wrapping_add(1);
        if let Some(mut prev) = self.open_sub.take() {
            prev.zoom.start_close();
            if let SubmenuContent::Download(ref dm) = prev.kind {
                let dm = dm.clone();
                dm.update(cx, |m, cx| m.begin_close_nested(cx));
            }
            self.closing_sub = Some(prev);
        }
        self.open_sub = Some(OpenSubmenu {
            idx,
            kind,
            trigger_cursor: self.last_mouse,
            row_y,
            flip_left,
            zoom: crate::ui::MenuZoom::open_now(),
            dl_ext_zoom,
        });
        cx.notify();
    }

    fn schedule_grace_close(&mut self, cx: &mut Context<Self>) {
        self.grace_gen = self.grace_gen.wrapping_add(1);
        let serial = self.grace_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            let _ = this.update(cx, |m, cx| {
                if m.grace_gen == serial && !m.in_submenu && !m.sub_bounds.get().contains(&m.last_mouse) {
                    let sub_alive = if let Some(ref open) = m.open_sub {
                        if let SubmenuContent::Download(ref dm) = open.kind {
                            dm.read(cx).is_hovered() || dm.read(cx).sub_bounds.get().contains(&m.last_mouse)
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !sub_alive {
                        if let Some(ref mut open) = m.open_sub {
                            if m.hover_idx != Some(open.idx) && open.zoom.is_open() {
                                open.zoom.start_close();
                                cx.notify();
                            }
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn on_row_hover(&mut self, idx: usize, hovered: bool, window: &Window, cx: &mut Context<Self>) {
        if !hovered {
            if self.hover_idx == Some(idx) {
                self.hover_idx = None;
            }
            return;
        }
        self.hover_idx = Some(idx);
        let has_sub = self.items.get(idx).is_some_and(|it| it.submenu.is_some());
        let in_tri = self
            .open_sub
            .as_ref()
            .is_some_and(|open| in_safe_triangle(self.last_mouse, open.trigger_cursor, self.sub_bounds.get(), open.flip_left));

        if has_sub {
            if let Some(ref mut open) = self.open_sub {
                if open.idx == idx {
                    self.grace_gen = self.grace_gen.wrapping_add(1);
                    if open.zoom.is_closing() {
                        open.zoom.resume_open();
                        cx.notify();
                    }
                    return;
                }
            }
            if in_tri {
                self.schedule_grace_close(cx);
            }
            self.pending_open_gen = self.pending_open_gen.wrapping_add(1);
            let serial = self.pending_open_gen;
            let wh = window.window_handle();
            let delay_ms = if in_tri { 300 } else { 180 };
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(delay_ms)).await;
                let _ = cx.update(|cx| {
                    let _ = wh.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |m, cx| {
                            if m.pending_open_gen == serial && m.hover_idx == Some(idx) {
                                m.open_submenu_now(idx, window, cx);
                            }
                        });
                    });
                });
            })
            .detach();
        } else if self.open_sub.is_some() {
            self.pending_open_gen = self.pending_open_gen.wrapping_add(1);
            let nested_hovered = self.open_sub.as_ref().is_some_and(|open| {
                matches!(&open.kind, SubmenuContent::Download(dm) if dm.read(cx).is_hovered())
            });
            if in_tri || nested_hovered {
                self.schedule_grace_close(cx);
            } else if let Some(ref mut open) = self.open_sub {
                if open.zoom.is_open() {
                    self.grace_gen = self.grace_gen.wrapping_add(1);
                    open.zoom.start_close();
                    cx.notify();
                }
            }
        }
    }

    fn render_playlists_submenu(video: &VideoItem, scale: f32, blur: bool, menu_bg: Hsla, p: Pal, closing: bool, cx: &mut Context<Self>) -> (f32, AnyElement) {
        let ssc = |v: f32| px(v * scale);
        let tsc = |v: f32| px(v * crate::ui::zoom_text_scale(scale));
        let s_anim = scale < 0.999;
        let id_pfx = if closing { "ctx-plc" } else { "ctx-pl" };
        let hover_bg = if blur {
            if p.dark { hsla(0., 0., 1., 0.10) } else { hsla(0., 0., 0., 0.08) }
        } else {
            p.hover
        };
        let divider = if p.dark { hsla(0., 0., 1., 0.12) } else { p.border };
        let locals = store::playlists();
        let yt_list: Vec<PlaylistItem> = cx
            .try_global::<AppHandle>()
            .and_then(|h| h.0.upgrade())
            .and_then(|app| app.read(cx).yt_playlists.clone())
            .unwrap_or_default();
        let yt_saved: std::collections::HashMap<(String, String), (bool, bool)> = cx
            .try_global::<AppHandle>()
            .and_then(|h| h.0.upgrade())
            .map(|app| app.read(cx).yt_saved.clone())
            .unwrap_or_default();
        let yt_filtered: Vec<PlaylistItem> = yt_list.into_iter().filter(|pl| pl.id != "LL").collect();
        let row_count = locals.len() + yt_filtered.len();
        let list_est_h = if row_count == 0 {
            44.0
        } else {
            (row_count as f32 * 32.0 + if !locals.is_empty() && !yt_filtered.is_empty() { 13.0 } else { 0.0 } + 12.0).min(260.0)
        };
        let est_total_h = list_est_h + 1.0 + 44.0;

        let mut list = div()
            .id(SharedString::from(format!("{id_pfx}-list")))
            .flex()
            .flex_col()
            .max_h(ssc(260.))
            .when(!closing, |d| d.overflow_y_scroll())
            .when(closing, |d| d.overflow_hidden())
            .py(ssc(6.));
        if locals.is_empty() && yt_filtered.is_empty() {
            list = list.child(
                div()
                    .px(ssc(12.))
                    .py(ssc(8.))
                    .text_size(tsc(12.))
                    .whitespace_nowrap()
                    .text_color(p.text2)
                    .child(t("No playlists yet")),
            );
        }
        for pl in locals {
            let pid = pl.id;
            let name = pl.name.clone();
            let vid = video.id.clone();
            let v_clone = video.clone();
            let saved = store::playlist_contains(pid, &vid);
            list = list.child(
                div()
                    .id(SharedString::from(format!("{id_pfx}-l-{pid}")))
                    .flex()
                    .items_center()
                    .gap(ssc(10.))
                    .mx(ssc(6.))
                    .px(ssc(10.))
                    .h(ssc(32.))
                    .rounded(ssc(8.))
                    .text_size(tsc(14.))
                    .text_color(p.text)
                    .when(!closing, |d| {
                        d.cursor_pointer()
                            .hover(move |st| st.bg(hover_bg))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if store::playlist_contains(pid, &vid) {
                                    store::playlist_remove(pid, &vid);
                                    toast(cx, tf!("Removed from {0}", name));
                                } else {
                                    store::playlist_add(pid, &v_clone);
                                    toast(cx, tf!("Saved to {0}", name));
                                }
                                cx.refresh_windows();
                            })
                    })
                    .child(
                        div()
                            .w(ssc(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(saved, |d| d.child(icon("check").size(ssc(16.)).text_color(p.accent))),
                    )
                    .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(pl.name)),
            );
        }
        if !yt_filtered.is_empty() {
            list = list.child(div().my(ssc(6.)).mx(ssc(10.)).h(px(1.)).bg(divider));
            for pl in yt_filtered {
                let (pid, name, vid) = (pl.id.clone(), pl.title.clone(), video.id.clone());
                let saved = yt_saved.get(&(pid.clone(), vid.clone())).is_some_and(|(s, _)| *s);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("{id_pfx}-y-{}", pl.id)))
                        .flex()
                        .items_center()
                        .gap(ssc(10.))
                        .mx(ssc(6.))
                        .px(ssc(10.))
                        .h(ssc(32.))
                        .rounded(ssc(8.))
                        .text_size(tsc(14.))
                        .text_color(p.text)
                        .when(!closing, |d| {
                            d.cursor_pointer()
                                .hover(move |st| st.bg(hover_bg))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let save = !saved;
                                    let (pid_k, vid_k, name2) = (pid.clone(), vid.clone(), name.clone());
                                    let (pid2, vid2) = (pid.clone(), vid.clone());
                                    cx.spawn(async move |cx| {
                                        let res = blocking(move || {
                                            if save {
                                                crate::api::auth::add_to_playlist(&pid2, &vid2)
                                            } else {
                                                crate::api::auth::remove_many_from_playlist(&pid2, &[vid2])
                                            }
                                        })
                                        .await;
                                        let _ = cx.update(|cx| {
                                            match res {
                                                Ok(()) => {
                                                    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                                        app.update(cx, |a, _| {
                                                            a.yt_saved.insert((pid_k, vid_k), (save, false));
                                                        });
                                                    }
                                                    toast(cx, if save { tf!("Saved to {0}", name2) } else { tf!("Removed from {0}", name2) });
                                                }
                                                Err(_) => toast(cx, t("Couldn't save to that YouTube playlist")),
                                            }
                                            cx.refresh_windows();
                                        });
                                    })
                                    .detach();
                                })
                        })
                        .child(
                            div()
                                .w(ssc(16.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(saved, |d| d.child(icon("check").size(ssc(16.)).text_color(p.accent))),
                        )
                        .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(pl.title)),
                );
            }
        }

        let v_new = video.clone();
        let el = div()
            .w(ssc(240.))
            .when(s_anim, |d| d.h(ssc(est_total_h)))
            .rounded(ssc(12.))
            .overflow_hidden()
            .relative()
            .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), menu_bg)))
            .when(!blur, |d| d.bg(p.surface2).border_1().border_color(p.border))
            .shadow_xl()
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(list)
                    .child(div().mx(ssc(10.)).h(px(1.)).bg(divider))
                    .child(
                        div()
                            .id(SharedString::from(format!("{id_pfx}-new")))
                            .flex()
                            .items_center()
                            .gap(ssc(10.))
                            .mx(ssc(6.))
                            .my(ssc(6.))
                            .px(ssc(10.))
                            .h(ssc(32.))
                            .rounded(ssc(8.))
                            .text_size(tsc(14.))
                            .text_color(p.text)
                            .when(!closing, |d| {
                                d.cursor_pointer()
                                    .hover(move |st| st.bg(hover_bg))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        cx.set_global(OpenMenu(None));
                                        cx.set_global(MenuTag(None));
                                        let v4 = v_new.clone();
                                        window.defer(cx, move |window, cx| {
                                            prompt_text("New playlist", "Playlist name", window, cx, move |name, _, cx| {
                                                let id = store::playlist_create(&name);
                                                store::playlist_add(id, &v4);
                                                toast(cx, tf!("Saved to playlist “{0}”", name));
                                            });
                                        });
                                        cx.refresh_windows();
                                    })
                            })
                            .child(icon("plus").size(ssc(16.)).text_color(p.text))
                            .child(div().whitespace_nowrap().child(t("New playlist…"))),
                    ),
            )
            .into_any_element();
        (est_total_h, el)
    }
}

impl Render for ContextMenuView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (op, s, done) = self.zoom.sample(window);
        if done {
            let eid = cx.entity_id();
            window.defer(cx, move |_, cx| {
                if matches!(&cx.global::<OpenMenu>().0, Some((_, MenuContent::Items(e))) if e.entity_id() == eid) {
                    cx.set_global(OpenMenu(None));
                    cx.refresh_windows();
                }
            });
            return div().id("ctx-menu-root");
        }
        let vp = window.viewport_size();
        let (fw, fh) = self.final_size(vp);
        let (fx, fy) = crate::ui::place_menu(self.anchor, fw, fh, vp);
        let (root_x, root_y) = crate::ui::zoom_rect_origin(
            fx,
            fy,
            fw,
            fh,
            f32::from(self.anchor.x),
            f32::from(self.anchor.y),
            s,
        );
        let is_anim = s < 0.999;
        let sc = |v: f32| px(v * s);
        let tc = |v: f32| px(v * crate::ui::zoom_text_scale(s));
        let record_layout = !is_anim;

        let p = pal(cx);
        let blur = store::settings_snapshot().sidebar_blur;
        let menu_bg: Hsla = if !blur {
            p.surface2
        } else if p.dark {
            hsla(0., 0., 0.12, 0.72)
        } else {
            p.surface2.opacity(0.78)
        };
        let hover_bg = if blur {
            if p.dark { hsla(0., 0., 1., 0.10) } else { hsla(0., 0., 0., 0.08) }
        } else {
            p.hover
        };
        let divider = if p.dark { hsla(0., 0., 1., 0.12) } else { p.border };
        let danger_fg: Hsla = if p.dark { rgb(0xf87171).into() } else { rgb(0xdc2626).into() };
        let danger_hover: Hsla = hsla(0., 0.85, 0.60, 0.14);
        let max_h = (vp.height - px(16.)).max(px(80.));
        let main_cell = self.main_bounds.clone();
        let sub_cell = self.sub_bounds.clone();
        let open_idx = self.open_sub.as_ref().filter(|o| o.zoom.is_open()).map(|o| o.idx);

        let rows = self.items.iter().enumerate().map(|(i, it)| {
            let act = it.action.clone();
            let has_sub = it.submenu.is_some();
            let is_open = open_idx == Some(i);
            let is_danger = it.danger;
            let fg = if is_danger { danger_fg } else { p.text };
            let hbg = if is_danger { danger_hover } else { hover_bg };
            let row_top = self.row_tops[i].clone();
            let mc = main_cell.clone();
            div()
                .flex()
                .flex_col()
                .when(it.divider, |d| d.child(div().my(sc(6.)).mx(sc(10.)).h(px(1.)).bg(divider)))
                .child(
                    div()
                        .id(SharedString::from(format!("mi-{i}")))
                        .relative()
                        .flex()
                        .items_center()
                        .gap(sc(10.))
                        .mx(sc(6.))
                        .px(sc(10.))
                        .h(sc(32.))
                        .rounded(sc(8.))
                        .cursor_pointer()
                        .text_size(tc(14.))
                        .text_color(fg)
                        .when(is_open, |d| d.bg(hover_bg))
                        .hover(move |st| st.bg(hbg))
                        .child(
                            canvas(
                                move |b, _, _| {
                                    if record_layout {
                                        row_top.set(b.origin.y - mc.get().origin.y);
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(icon(it.icon).size(sc(16.)).flex_none().text_color(fg))
                        .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(it.label.clone()))
                        .when(has_sub, |d| d.child(icon("chevron-right").size(sc(14.)).flex_none().text_color(p.text2)))
                        .on_hover(cx.listener(move |this, h: &bool, window, cx| {
                            this.on_row_hover(i, *h, window, cx);
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if has_sub {
                                cx.stop_propagation();
                                this.open_submenu_now(i, window, cx);
                            } else {
                                this.begin_close(cx);
                                cx.set_global(MenuTag(None));
                                act(window, cx);
                                cx.refresh_windows();
                            }
                        })),
                )
        });

        let main_cell_outer = self.main_bounds.clone();
        let main_card = div()
            .id("ctx-menu")
            .when(self.zoom.is_open(), |d| d.occlude())
            .relative()
            .overflow_hidden()
            .w(sc(fw))
            .when(is_anim, |d| d.h(sc(fh)))
            .opacity(op)
            .max_h(max_h * s)
            .rounded(sc(12.))
            .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), menu_bg)))
            .when(!blur, |d| d.bg(p.surface2).border_1().border_color(p.border))
            .shadow_xl()
            .child(
                canvas(
                    move |b, _, _| {
                        if record_layout {
                            main_cell_outer.set(b);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .id("ctx-menu-items")
                    .relative()
                    .py(sc(6.))
                    .max_h(max_h * s)
                    .overflow_y_scroll()
                    .children(rows),
            );

        let render_sub = |open: &OpenSubmenu, closing: bool, window: &mut Window, cx: &mut Context<Self>| -> Option<AnyElement> {
            let (sop, ss, sdone) = open.zoom.sample(window);
            if sdone {
                return None;
            }
            let row_y = open.row_y;
            let flip_left = open.flip_left;
            let sub_open = !closing && open.zoom.is_open();
            let (sfw, sfh, content) = match open.kind {
                SubmenuContent::Playlists(ref v) => {
                    let (ph, el) = Self::render_playlists_submenu(v, ss, blur, menu_bg, p, closing, cx);
                    (240.0_f32, ph, el)
                }
                SubmenuContent::Download(ref dm) => {
                    if let Some(ref ext) = open.dl_ext_zoom {
                        ext.set((sop, ss));
                    }
                    (256.0_f32, 148.0_f32, div().relative().child(dm.clone()).into_any_element())
                }
            };
            let vp_h = f32::from(vp.height);
            let desired_rel = (f32::from(row_y) - 6.0).max(0.0);
            let desired_abs = fy + desired_rel;
            let max_abs = (vp_h - sfh - 8.0).max(8.0);
            let final_sy_rel = desired_abs.min(max_abs).max(8.0) - fy;
            let final_sx_rel = if flip_left { -(sfw + 6.0) } else { fw + 6.0 };
            let origin_x_rel = if flip_left { 0.0 } else { fw };
            let origin_y_rel = f32::from(row_y) + 16.0;
            let (sx_rel, sy_rel) = crate::ui::zoom_rect_origin(final_sx_rel, final_sy_rel, sfw, sfh, origin_x_rel, origin_y_rel, ss);
            let sc_cell = sub_cell.clone();
            let record_sub = !closing && ss >= 0.999 && sub_open;
            Some(
                div()
                    .id(if closing { "ctx-submenu-closing" } else { "ctx-submenu" })
                    .when(sub_open, |d| d.occlude())
                    .absolute()
                    .left(px(sx_rel))
                    .top(px(sy_rel))
                    .opacity(sop)
                    .when(!closing, |d| {
                        d.child(
                            canvas(
                                move |b, _, _| {
                                    if record_sub {
                                        sc_cell.set(b);
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .on_hover(cx.listener(|this, h: &bool, _, _| {
                            this.in_submenu = *h;
                            if *h {
                                this.grace_gen = this.grace_gen.wrapping_add(1);
                            }
                        }))
                    })
                    .child(content)
                    .into_any_element(),
            )
        };

        let closing_submenu_el = if let Some(ref closing) = self.closing_sub.take() {
            let el = render_sub(closing, true, window, cx);
            if el.is_some() {
                self.closing_sub = Some(OpenSubmenu {
                    idx: closing.idx,
                    kind: match &closing.kind {
                        SubmenuContent::Playlists(v) => SubmenuContent::Playlists(v.clone()),
                        SubmenuContent::Download(dm) => SubmenuContent::Download(dm.clone()),
                    },
                    trigger_cursor: closing.trigger_cursor,
                    row_y: closing.row_y,
                    flip_left: closing.flip_left,
                    zoom: closing.zoom,
                    dl_ext_zoom: closing.dl_ext_zoom.clone(),
                });
            }
            el
        } else {
            None
        };
        let submenu_el = if let Some(ref open) = self.open_sub.take() {
            let el = render_sub(open, false, window, cx);
            if el.is_some() {
                self.open_sub = Some(OpenSubmenu {
                    idx: open.idx,
                    kind: match &open.kind {
                        SubmenuContent::Playlists(v) => SubmenuContent::Playlists(v.clone()),
                        SubmenuContent::Download(dm) => SubmenuContent::Download(dm.clone()),
                    },
                    trigger_cursor: open.trigger_cursor,
                    row_y: open.row_y,
                    flip_left: open.flip_left,
                    zoom: open.zoom,
                    dl_ext_zoom: open.dl_ext_zoom.clone(),
                });
            } else {
                self.sub_bounds.set(Bounds::default());
            }
            el
        } else {
            self.sub_bounds.set(Bounds::default());
            None
        };

        let mb_alpha = crate::ui::zoom_motion_blur_alpha(s);
        let ghost = (mb_alpha > 0.01).then(|| {
            let g_dx = (f32::from(self.anchor.x) - root_x) * 0.06;
            let g_dy = (f32::from(self.anchor.y) - root_y) * 0.06;
            div()
                .absolute()
                .left(px(g_dx))
                .top(px(g_dy))
                .w(sc(fw))
                .h(sc(fh))
                .rounded(sc(12.))
                .bg(menu_bg.opacity(mb_alpha))
        });
        div()
            .id("ctx-menu-root")
            .absolute()
            .left(px(root_x))
            .top(px(root_y))
            .children(ghost)
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, _| {
                this.last_mouse = ev.position;
            }))
            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                // Always listen to the mouse: if already closing, dismiss right away.
                if this.zoom.is_closing() {
                    let eid = cx.entity_id();
                    if matches!(&cx.global::<OpenMenu>().0, Some((_, MenuContent::Items(e))) if e.entity_id() == eid) {
                        cx.set_global(OpenMenu(None));
                    }
                    cx.set_global(MenuTag(None));
                    cx.refresh_windows();
                    return;
                }
                if let Some(ref open) = this.open_sub {
                    if open.zoom.is_open() {
                        if this.sub_bounds.get().contains(&ev.position) {
                            return;
                        }
                        if let SubmenuContent::Download(ref dm) = open.kind {
                            if dm.read(cx).sub_bounds.get().contains(&ev.position) {
                                return;
                            }
                        }
                    }
                }
                let tag = cx.try_global::<MenuTag>().and_then(|t| t.0.clone());
                if let Some(t) = tag {
                    cx.set_global(MenuClosedAt(Some((t, std::time::Instant::now()))));
                }
                cx.set_global(MenuTag(None));
                this.begin_close(cx);
            }))
            .child(main_card)
            .children(closing_submenu_el)
            .children(submenu_el)
    }
}

pub fn open_menu(pos: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut App) {
    cx.set_global(MenuTag(None));
    cx.set_global(MenuWindow(Some(window.window_handle())));
    let view = cx.new(|_| ContextMenuView::new(pos, items));
    cx.set_global(OpenMenu(Some((pos, MenuContent::Items(view)))));
    cx.refresh_windows();
}

pub fn open_menu_tagged(tag: impl Into<SharedString>, pos: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut App) {
    if should_toggle_close_menu(tag, cx) {
        return;
    }
    cx.set_global(MenuWindow(Some(window.window_handle())));
    let view = cx.new(|_| ContextMenuView::new(pos, items));
    cx.set_global(OpenMenu(Some((pos, MenuContent::Items(view)))));
    cx.refresh_windows();
}

/// Opens the video's right-click menu, styled like youtube.com's player menu.
pub fn open_player_menu(pos: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut App) {
    cx.set_global(MenuWindow(Some(window.window_handle())));
    cx.set_global(OpenMenu(Some((pos, MenuContent::Player(items)))));
    cx.refresh_windows();
}

/// Whether `window` draws the open menu: the one it was opened in, or the main
/// window when that isn't known.
fn menu_belongs_to(window: &Window, cx: &App) -> bool {
    match cx.try_global::<MenuWindow>().and_then(|m| m.0) {
        Some(owner) => owner == window.window_handle(),
        None => Some(window.window_handle()) != crate::ui::pip::handle(cx),
    }
}

pub enum Dialog {
    SignIn,
    /// signing in to youtube.com in a browser, so watches reach the account
    WebSignIn,
    SwitchAccount,
    SaveToPlaylist(VideoItem),
    TextPrompt { title: String, placeholder: String, on_submit: Arc<dyn Fn(String, &mut Window, &mut App)> },
    Confirm { title: String, body: String, confirm: String, on_confirm: Arc<dyn Fn(&mut Window, &mut App)> },
    ConfirmExitDownloads,
}

static ALLOW_EXIT_WITH_DOWNLOADS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn request_exit_or_warn(window: &mut Window, cx: &mut App) -> bool {
    if !ALLOW_EXIT_WITH_DOWNLOADS.load(std::sync::atomic::Ordering::SeqCst)
        && crate::downloads::has_active_or_paused(cx)
    {
        open_dialog(Dialog::ConfirmExitDownloads, window, cx);
        return false;
    }
    true
}

/// State of the TV device-code sign-in shown in the sign-in dialog.
#[derive(Default)]
pub struct LoginFlow {
    code: Option<crate::api::auth::DeviceCode>,
    error: Option<String>,
    attempt: u64,
}

/// State of the browser sign-in dialog.
#[derive(Default)]
pub struct WebLoginFlow {
    error: Option<String>,
    browser: Option<String>,
    cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    channel_ready: Arc<std::sync::atomic::AtomicBool>,
    channel_confirmed: Arc<std::sync::atomic::AtomicBool>,
    attempt: u64,
}

pub fn open_web_sign_in(cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.start_web_sign_in(cx));
    }
}

/// Connects the browser session from a cookies.txt file the user picks.
pub fn import_web_cookies(cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Use cookies".into()) });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = rx.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        let res = blocking(move || crate::api::web::import_cookies_txt(&path)).await;
        let _ = cx.update(|cx| {
            if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                app.update(cx, |a, cx| {
                    if matches!(a.dialog, Some(Dialog::WebSignIn)) {
                        if let Some(c) = a.web_login.cancel.take() {
                            c.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        a.dialog = None;
                    }
                    cx.notify();
                });
            }
            match res {
                Ok(name) => {
                    toast(cx, tf!("Connected as {0}. What you watch now shows in your YouTube history.", name));
                    super::history::refresh_current(cx, false);
                }
                Err(e) => toast(cx, crate::ui::friendly_error(&format!("{e:#}"))),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

pub fn disconnect_web(cx: &mut App) {
    crate::api::web::disconnect();
    super::history::refresh_current(cx, false);
    toast(cx, t("Browser sign-in disconnected"));
    cx.refresh_windows();
}

pub fn open_sign_in(_window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.start_sign_in(cx));
    }
}

pub fn sign_out(cx: &mut App) {
    if let Some(key) = crate::api::auth::sign_out() {
        crate::store::clear_profile_history(&key);
    }
    let remaining = crate::api::auth::stored_account();
    if remaining.is_none() {
        crate::store::clear_account_data();
        toast(cx, t("Signed out"));
    } else if let Some(acc) = &remaining {
        toast(cx, tf!("Signed out. Switched to {0}", acc.name));
    }
    super::history::refresh_current(cx, false);
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            a.reset_account_caches(cx);
            if remaining.is_some() {
                a.sync_switched_account(cx);
            }
        });
    }
    cx.refresh_windows();
}

pub fn set_incognito(on: bool, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.set_incognito_mode(on, cx));
    }
}

pub fn open_save_dialog(v: VideoItem, window: &mut Window, cx: &mut App) {
    if crate::incognito::active() {
        toast(cx, t("Turn off Incognito to save videos to playlists"));
        return;
    }
    open_dialog(Dialog::SaveToPlaylist(v), window, cx);
}

/// The signed-in account's Favorites playlist id, once its playlists have loaded.
pub fn account_favorites_id(cx: &App) -> Option<String> {
    let app = cx.try_global::<AppHandle>()?.0.upgrade()?;
    app.read(cx).yt_playlists.as_deref().and_then(account_favorites).map(|p| p.id.clone())
}

fn account_favorites(playlists: &[PlaylistItem]) -> Option<&PlaylistItem> {
    playlists.iter().find(|p| p.id.starts_with("FL")).or_else(|| {
        playlists.iter().find(|p| !p.id.is_empty() && !matches!(p.id.as_str(), "LL" | "WL") && p.title.trim().eq_ignore_ascii_case("Favorites"))
    })
}

struct FavoriteMembership {
    playlist: String,
    video: String,
    contains: Option<bool>,
    pending: bool,
    request: std::sync::Arc<()>,
}

#[cfg(test)]
mod favorite_playlist_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn account_favorites_prefers_legacy_ids_and_excludes_built_in_lists() {
        let playlist = |id: &str, title: &str| PlaylistItem { id: id.into(), title: title.into(), ..Default::default() };
        let candidates = [playlist("LL", "Favorites"), playlist("PLcustom", "Favorites"), playlist("FLlegacy", "Избранное")];
        assert_eq!(account_favorites(&candidates).unwrap().id, "FLlegacy");
        assert_eq!(account_favorites(&candidates[..2]).unwrap().id, "PLcustom");
        assert!(account_favorites(&candidates[..1]).is_none());
    }
}

pub fn open_dialog(d: Dialog, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            a.dialog_input.update(cx, |i, cx| i.set_value("", window, cx));
            if let Dialog::TextPrompt { placeholder, .. } = &d {
                a.dialog_input.update(cx, |input, cx| input.set_placeholder(t(placeholder).to_string(), window, cx));
                let fh = a.dialog_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
            a.dialog = Some(d);
            cx.notify();
        });
    }
}

pub fn prompt_text(title: &str, placeholder: &str, window: &mut Window, cx: &mut App, f: impl Fn(String, &mut Window, &mut App) + 'static) {
    open_dialog(
        Dialog::TextPrompt { title: title.into(), placeholder: placeholder.into(), on_submit: Arc::new(f) },
        window,
        cx,
    );
}

pub fn confirm(title: &str, body: &str, confirm: &str, window: &mut Window, cx: &mut App, f: impl Fn(&mut Window, &mut App) + 'static) {
    open_dialog(
        Dialog::Confirm { title: title.into(), body: body.into(), confirm: confirm.into(), on_confirm: Arc::new(f) },
        window,
        cx,
    );
}

// ───────────────────────── AppView ─────────────────────────

/// A tab that isn't the one shown. The shown tab lives in AppView's own
/// route/page/history fields; switching swaps them with one of these.
#[derive(Clone)]
struct Tab {
    id: u64,
    route: Route,
    /// built the first time the tab is shown, so a video opened in the
    /// background doesn't start playing on its own
    page: Option<AnyView>,
    history: Vec<(Route, Option<AnyView>)>,
    forward: Vec<(Route, Option<AnyView>)>,
    /// the queue and position of the video this tab was playing when it was
    /// left, so coming back resumes it with its queue (one player is shared)
    playback: Option<(String, Vec<crate::api::types::VideoItem>, Option<usize>, f64)>,
    pinned: bool,
    player: Option<Entity<Player>>,
    last_active: std::time::Instant,
    search_query: String,
    preview_thumb: Option<(Arc<RenderImage>, f32)>,
    bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
}

impl Tab {
    fn new(id: u64, route: Route, pinned: bool) -> Self {
        let search_query = match &route {
            Route::Search(q) => q.clone(),
            _ => String::new(),
        };
        Self {
            id, route, pinned,
            page: None,
            history: Vec::new(),
            forward: Vec::new(),
            playback: None,
            player: None,
            last_active: std::time::Instant::now(),
            search_query,
            preview_thumb: None,
            bounds: std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
        }
    }
}

#[cfg(windows)]
fn capture_page_snapshot(window: &Window, clip: Bounds<Pixels>) -> Option<(Arc<RenderImage>, f32)> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[repr(C)]
    struct PointW { x: i32, y: i32 }
    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }
    #[repr(C)]
    struct BitmapInfo {
        bmi_header: BitmapInfoHeader,
        bmi_colors: [u32; 1],
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ClientToScreen(hwnd: isize, lp_point: *mut PointW) -> i32;
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn DeleteDC(hdc: isize) -> i32;
        fn CreateCompatibleBitmap(hdc: isize, cx: i32, cy: i32) -> isize;
        fn SelectObject(hdc: isize, h: isize) -> isize;
        fn DeleteObject(ho: isize) -> i32;
        fn BitBlt(hdc: isize, x: i32, y: i32, cx: i32, cy: i32, hdc_src: isize, x1: i32, y1: i32, rop: u32) -> i32;
        fn GetDIBits(hdc: isize, hbm: isize, start: u32, c_lines: u32, lpv_bits: *mut u8, lpbmi: *mut BitmapInfo, usage: u32) -> i32;
    }
    let scale = window.scale_factor();
    let sw = (f32::from(clip.size.width) * scale).round() as i32;
    let sh = (f32::from(clip.size.height) * scale).round() as i32;
    if sw < 64 || sh < 64 {
        return None;
    }
    let hwnd = match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(w) => w.hwnd.get(),
        _ => return None,
    };
    let mut pt = PointW {
        x: (f32::from(clip.origin.x) * scale).round() as i32,
        y: (f32::from(clip.origin.y) * scale).round() as i32,
    };
    const SRCCOPY: u32 = 0x00CC0020;
    const MAX_W: f32 = 320.0;
    const MAX_H: f32 = 220.0;
    let aspect = (sw as f32 / sh as f32).clamp(0.4, 3.0);
    let (dst_w, dst_h) = if aspect >= MAX_W / MAX_H {
        (MAX_W.round() as usize, (MAX_W / aspect).round().clamp(64.0, MAX_H) as usize)
    } else {
        ((MAX_H * aspect).round().clamp(64.0, MAX_W) as usize, MAX_H.round() as usize)
    };
    unsafe {
        if ClientToScreen(hwnd, &mut pt) == 0 {
            return None;
        }
        let hdc_screen = GetDC(0);
        if hdc_screen == 0 {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let hbm = CreateCompatibleBitmap(hdc_screen, sw, sh);
        if hdc_mem == 0 || hbm == 0 {
            if hbm != 0 { DeleteObject(hbm); }
            if hdc_mem != 0 { DeleteDC(hdc_mem); }
            ReleaseDC(0, hdc_screen);
            return None;
        }
        let old = SelectObject(hdc_mem, hbm);
        let ok = BitBlt(hdc_mem, 0, 0, sw, sh, hdc_screen, pt.x, pt.y, SRCCOPY) != 0;
        let mut out_rgba = vec![0u8; dst_w * dst_h * 4];
        let mut captured = false;
        if ok {
            let mut src = vec![0u8; (sw as usize) * (sh as usize) * 4];
            let mut bi = BitmapInfo {
                bmi_header: BitmapInfoHeader {
                    bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    bi_width: sw,
                    bi_height: -sh, // top-down
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: 0, // BI_RGB
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                bmi_colors: [0],
            };
            if GetDIBits(hdc_mem, hbm, 0, sh as u32, src.as_mut_ptr(), &mut bi, 0) > 0 {
                // Downscale BGRA preserving exact aspect ratio (no stretching)
                let src_w = sw as usize;
                let src_h = sh as usize;
                for y in 0..dst_h {
                    let sy = (y * src_h) / dst_h;
                    for x in 0..dst_w {
                        let sx = (x * src_w) / dst_w;
                        let si = (sy * src_w + sx) * 4;
                        let di = (y * dst_w + x) * 4;
                        out_rgba[di] = src[si]; // B
                        out_rgba[di + 1] = src[si + 1]; // G
                        out_rgba[di + 2] = src[si + 2]; // R
                        out_rgba[di + 3] = 255;
                    }
                }
                captured = true;
            }
        }
        SelectObject(hdc_mem, old);
        DeleteObject(hbm);
        DeleteDC(hdc_mem);
        ReleaseDC(0, hdc_screen);
        if !captured {
            return None;
        }
        let buf = image::RgbaImage::from_raw(dst_w as u32, dst_h as u32, out_rgba)?;
        Some((Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buf)])), dst_w as f32 / dst_h as f32))
    }
}

#[cfg(not(windows))]
fn capture_page_snapshot(_window: &Window, _clip: Bounds<Pixels>) -> Option<(Arc<RenderImage>, f32)> {
    None
}

/// At most this many tabs; more would only hold pages nobody looks at.
const MAX_TABS: usize = 12;
const MAX_BACKGROUND_PLAYERS: usize = 2;

#[cfg(all(test, windows))]
mod tab_playback_smoke {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    async fn wait_for_playback(playback: &Entity<Player>, at: f64, cx: &mut AsyncApp) -> anyhow::Result<()> {
        for _ in 0..100 {
            let position = cx.update(|cx| playback.read(cx).time);
            if position > at { return Ok(()); }
            cx.background_executor().timer(Duration::from_millis(150)).await;
        }
        anyhow::bail!("The test video did not reach {at}s");
    }

    #[::core::prelude::v1::test]
    #[ignore = "starts native windows and plays public YouTube videos"]
    fn tabs_keep_playing_and_pip_stays_with_its_tab() {
        assert!(std::env::var_os("STREAMTUBE_DATA_DIR").is_some(), "use a dedicated test profile");
        crate::store::init();
        crate::store::update_settings(|s| {
            s.independent_tab_playback = true;
            s.start_page = "history".into();
            s.volume = 0.;
            s.sponsorblock = false;
            s.default_quality = 360;
        });
        let result = Rc::new(RefCell::new(Err(anyhow::anyhow!("test did not finish"))));
        let finished = result.clone();
        gpui_kit::application().with_assets(crate::assets::Assets).run(move |cx| {
            gpui_kit::init(cx);
            crate::ui::apply_theme(None, cx);
            crate::player::preview::init(cx);
            crate::player::controller::init(cx);
            let (window, app) = gpui_kit::open_window(WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(-10000.), px(-10000.)), size(px(720.), px(480.))))),
                show: true, focus: false, ..Default::default()
            }, cx, |window, cx| cx.new(|cx| AppView::new(window, cx))).unwrap();
            let watch = |id: &str| Route::Watch { id: id.to_owned(), playlist: None, start: Some(0.) };
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(watch("dQw4w9WgXcQ"), w, cx))).unwrap();
            let first = player(cx);
            cx.spawn(async move |cx| {
                let result = async {
                    wait_for_playback(&first, 0.5, cx).await?;
                    let (first_time, second) = cx.update(|cx| {
                        let first_time = first.read(cx).time;
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.new_tab(watch("9bZkp7q19f0"), true, w, cx))).unwrap();
                        (first_time, player(cx))
                    });
                    wait_for_playback(&second, 0.5, cx).await?;
                    wait_for_playback(&first, first_time + 0.5, cx).await?;
                    cx.update(|cx| anyhow::Result::<()>::Ok({
                        anyhow::ensure!(first != second, "tabs reused one player");
                        anyhow::ensure!(first.read(cx).mpv().and_then(|p| p.get_string("vid")).as_deref() == Some("no"), "background player still decodes video");
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.switch_tab(0, w, cx)))?;
                        crate::ui::pip::open(cx);
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.switch_tab(1, w, cx)))?;
                        anyhow::ensure!(crate::ui::pip::owner(cx).as_ref() == Some(&first), "PiP switched to the active tab");
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| {
                            app.new_tab(watch("dQw4w9WgXcQ"), true, w, cx);
                            app.new_tab(watch("9bZkp7q19f0"), true, w, cx);
                        }))?;
                        let engines = tab_players(cx).iter().filter(|p| p.read(cx).has_engine()).count();
                        anyhow::ensure!(engines == 3, "expected three live players, got {engines}");
                        anyhow::ensure!(!second.read(cx).has_engine(), "old background player was not released");
                    }))?;
                    Ok(())
                }.await;
                let _ = cx.update(|cx| { *finished.borrow_mut() = result; cx.quit(); });
            }).detach();
        });
        result.borrow_mut().as_mut().unwrap();
    }
}

#[derive(Clone)]
struct SidebarData {
    key: u64,
    /// the protected lists only (Watch later, Favorites)
    playlists: Vec<store::LocalPlaylist>,
    subs: Vec<store::Subscription>,
}

// GPUI copies a cached view's hitboxes into frames that reuse it, but not its
// window-control regions. While a video plays only the player redraws and the
// cached `AppView` is reused, so the top bar's drag gaps and caption buttons
// dropped out of the frame: the window couldn't be moved until something
// redrew the page (#286). The top bar records where its regions are, and
// `Shell`, which renders every frame, adds them again over it.
thread_local! {
    static CONTROL_RECTS: std::cell::RefCell<(Vec<(WindowControlArea, Bounds<Pixels>)>, Vec<(WindowControlArea, Bounds<Pixels>)>)> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// Fills its parent and records it as a window-control region for `Shell`.
fn control_rect(area: WindowControlArea) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let moved = CONTROL_RECTS.with(|r| {
                let mut r = r.borrow_mut();
                r.0.push((area, bounds));
                // `Shell` drew last frame's regions: draw again when they moved
                let i = r.0.len() - 1;
                r.1.get(i) != Some(&(area, bounds))
            });
            if moved {
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

fn control_overlays() -> Vec<AnyElement> {
    if !cfg!(windows) {
        return Vec::new();
    }
    CONTROL_RECTS.with(|r| {
        let mut r = r.borrow_mut();
        r.1 = r.0.clone();
        r.1.iter()
            .enumerate()
            .map(|(i, (area, b))| {
                div()
                    .id(("win-area", i))
                    .absolute()
                    .left(b.origin.x)
                    .top(b.origin.y)
                    .w(b.size.width)
                    .h(b.size.height)
                    .window_control_area(*area)
                    .into_any_element()
            })
            .collect()
    })
}

/// The window's root. GPUI renders the root view on every frame it draws, and a
/// view that notifies dirties all views above it, so the players live here, beside
/// the (cached) `AppView` instead of inside it: a video frame re-renders this thin
/// view and the player, while the page, sidebar and top bar are reused as drawn.
pub struct Shell {
    app: Entity<AppView>,
}

impl Shell {
    pub fn new(app: Entity<AppView>) -> Self {
        Self { app }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::display::mark_drawn();
        let rem = ui_rem_size();
        if (f32::from(window.rem_size()) - f32::from(rem)).abs() > 0.01 {
            window.set_rem_size(rem);
        }
        let a = self.app.read(cx);
        let music = super::music::state(cx);
        // music mode's "Now playing" shows the cover art unless the video is asked
        // for (fullscreen always shows the video)
        let has_slot = match a.route {
            Route::Watch { .. } => !music.on || music.video || cx.global::<UiState>().fullscreen,
            Route::Shorts(_) => true,
            _ => false,
        };
        let clip = cx.global::<crate::ui::slot::PageClip>().0.clone();
        let main = has_slot.then(|| crate::ui::pip::main_surface(&a.main_view, cx).clip(clip.clone()));
        // only over a thumbnail drawn on this page (the slot is cleared when a
        // preview stops or moves to another video)
        let preview = (crate::player::preview::showing(cx).is_some() && cx.global::<crate::player::preview::PreviewSlot>().0.get().is_some()).then(|| {
            let slot = cx.global::<crate::player::preview::PreviewSlot>().0.clone();
            crate::ui::slot::SlotFollower::with_slot(slot, AnyView::from(a.preview_view.clone())).clip(clip.clone())
        });
        // the same conditions as `AppView::render_mini_player` (fullscreen is a watch page)
        // in music mode the bar along the bottom takes the mini player's place
        let mini = (!has_slot
            && !music.on
            && crate::ui::pip::handle(cx).is_none()
            && AppView::mini_video(player(cx).read(cx)).is_some())
        .then(|| {
            let slot = cx.global::<crate::ui::slot::MiniSlot>().0.clone();
            crate::ui::slot::SlotFollower::with_slot(slot, a.mini_view.clone())
        });
        div()
            .image_cache(a.images.clone())
            .size_full()
            .relative()
            .child(AnyView::from(self.app.clone()).cached(StyleRefinement::default().size_full()))
            .children(control_overlays())
            .children(main)
            .children(preview)
            .children(mini)
    }
}

struct SidebarTooltip {
    title: String,
    shortcut: Option<&'static str>,
    max_w: Option<Pixels>,
}

impl Render for SidebarTooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let blur = crate::store::settings_snapshot().sidebar_blur;
        let bg: Hsla = if p.dark { rgb(0x282828).into() } else { p.surface2 };
        let blur_bg: Hsla = if p.dark { hsla(0., 0., 0.14, 0.72) } else { p.surface2.opacity(0.78) };
        div()
            .relative()
            .rounded(px(8.))
            .overflow_hidden()
            .font_family(crate::ui::APP_FONT)
            .when_some(self.max_w, |d, w| d.max_w(w))
            .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(8.), blur_bg)))
            .when(!blur, |d| d.bg(bg))
            .shadow_md()
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(10.))
                    .py(px(6.))
                    .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(self.title.clone()))
                    .when_some(self.shortcut, |d, sc| {
                        d.child(div().text_size(px(11.)).text_color(p.text2).child(sc))
                    }),
            )
    }
}

pub(crate) fn sidebar_tooltip(title: &'static str, shortcut: Option<&'static str>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| {
        let title = t(title).to_string();
        cx.new(|_| SidebarTooltip { title, shortcut, max_w: None }).into()
    }
}

pub(crate) fn text_tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| {
        let title = text.to_string();
        cx.new(|_| SidebarTooltip { title, shortcut: None, max_w: None }).into()
    }
}

pub(crate) fn text_tooltip_max_w(text: impl Into<SharedString>, max_w: Pixels) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| {
        let title = text.to_string();
        cx.new(|_| SidebarTooltip { title, shortcut: None, max_w: Some(max_w) }).into()
    }
}

pub struct AppView {
    /// every tab in order; the entry at `active_tab` is a placeholder for the
    /// tab shown through the fields below
    tabs: Vec<Tab>,
    active_tab: usize,
    next_tab_id: u64,
    independent_tab_playback: bool,
    pub route: Route,
    /// Keeps the current WatchPage alive while minimized to the mini player.
    cached_watch: Option<(String, AnyView)>,
    /// space is down: released quickly it toggles pause, held it plays at 2x
    space_down: bool,
    page: AnyView,
    pub history: Vec<(Route, Option<AnyView>)>,
    forward: Vec<(Route, Option<AnyView>)>,
    search: Entity<InputState>,
    suggestions: Vec<String>,
    history_suggestions: Vec<String>,
    show_suggestions: bool,
    suggestion_serial: u64,
    sel_suggestion: Option<usize>,
    mini_view: Entity<PlayerView>,
    /// The player bar in music mode
    music_bar: Entity<super::music::MusicBar>,
    /// Mini player placement: distance from the window's right and bottom edges, and width
    mini_geom: (f32, f32, f32),
    mini_drag: Option<MiniDrag>,
    /// the last press on the mini player's title moved it (so its click doesn't open the video)
    mini_dragged: bool,
    main_view: Entity<PlayerView>,
    player_observer: Subscription,
    preview_view: Entity<crate::player::preview::PreviewView>,
    /// bounded cache for every thumbnail and avatar in this window
    images: Entity<crate::ui::image_cache::LruImageCache>,
    /// sidebar lists read from the database, refreshed when `store::generation` moves
    sidebar_cache: Option<SidebarData>,
    bounds_save_task: Option<Task<()>>,
    dialog: Option<Dialog>,
    /// the signed-in account's playlists for the Save dialog (None while loading)
    yt_playlists: Option<Vec<PlaylistItem>>,
    yt_playlist_session: Option<std::sync::Arc<()>>,
    favorite_membership: Option<FavoriteMembership>,
    /// the video whose YouTube playlists were checked for it in the Save dialog
    yt_membership_for: Option<String>,
    /// account playlists a video was saved to or removed from in the Save dialog,
    /// by (playlist, video): (saved, request pending)
    yt_saved: std::collections::HashMap<(String, String), (bool, bool)>,
    dialog_input: Entity<InputState>,
    focus: FocusHandle,
    pending_watch_sync: Option<String>,
    login: LoginFlow,
    web_login: WebLoginFlow,
    reload_page: bool,
    rebuild_page: bool,
    last_window_title: String,
    /// slide-over sidebar on the watch page
    drawer_open: bool,
    drawer_closing: bool,
    sidebar_animate: bool,
    /// sidebar subscriptions list: all channels instead of the first few
    subs_expanded: bool,
    sidebar_scroll: ScrollHandle,
    dlp_scroll: ScrollHandle,
    /// Download rows currently animating out: job_id -> (started_at, delete_file)
    removing_dl: std::collections::HashMap<u64, (std::time::Instant, bool)>,
    /// downloads dropdown under the topbar button
    dl_panel: bool,
    dl_panel_zoom: crate::ui::MenuZoom,
    dl_btn_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    _subs: Vec<Subscription>,
    had_mini_video: bool,
    tab_drag: Option<(u64, Point<Pixels>, Point<Pixels>, bool)>,
    tab_hover: Option<u64>,
    tab_hover_target: Option<u64>,
    tab_close_hover: Option<u64>,
    tab_hover_gen: u64,
    tab_swap: Option<(u64, u64, std::time::Instant)>,
    tab_add_anims: std::collections::HashMap<u64, std::time::Instant>,
    closing_tabs: Vec<(Route, String, u64, bool, Option<f32>, std::time::Instant)>,
    /// `(opening, started_at)` when the whole tab dock appears/hides (1 <-> 2 tabs).
    tab_dock_anim: Option<(bool, std::time::Instant)>,
}

fn measure_tab_width(label: &str, pinned: bool, window: &Window) -> f32 {
    let font_size = px(0.875 * f32::from(window.rem_size()));
    let font = window.text_style().font();
    let text_w = f32::from(
        window
            .text_system()
            .shape_line(
                SharedString::from(label.to_string()),
                font_size,
                &[TextRun {
                    len: label.len(),
                    font,
                    color: hsla(0., 0., 1., 1.),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
            .width,
    );
    // pl(12) + icon(16) + mr(8) = 36.0; right overhead is pr(12) (or pin slot + gap = 28.0).
    let right_overhead = if pinned { 28.0 } else { 12.0 };
    let min_w = if pinned { 96.0 } else { 110.0 };
    let max_w = if pinned { 160.0 } else { 220.0 };
    (36.0 + text_w + right_overhead).clamp(min_w, max_w)
}

fn render_faded_tab_label(
    label: String,
    avail_w: f32,
    color: Hsla,
    fade_end: bool,
    window: &Window,
) -> AnyElement {
    let font_size = px(0.875 * f32::from(window.rem_size()));
    let font = window.text_style().font();
    let shaped = window.text_system().shape_line(
        SharedString::from(label.clone()),
        font_size,
        &[TextRun {
            len: label.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    let overflows = f32::from(shaped.width) > avail_w;
    if !fade_end && !overflows {
        return div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_sm()
            .text_color(color)
            .child(label)
            .into_any_element();
    }
    // Keep only characters that fit cleanly inside `avail_w` so the last glyph isn't hard-clipped.
    let target_w = px(avail_w.max(0.));
    let mut visible_end = label.len();
    for (idx, ch) in label.char_indices() {
        let next_idx = idx + ch.len_utf8();
        if shaped.x_for_index(next_idx) > target_w {
            visible_end = if idx > 0 { idx } else { next_idx.min(label.len()) };
            break;
        }
    }
    let visible = &label[..visible_end];
    let char_ranges: Vec<std::ops::Range<usize>> = visible
        .char_indices()
        .map(|(i, c)| i..i + c.len_utf8())
        .collect();
    let n = char_ranges.len();
    // Use GPUI's `fade_out` (alpha multiplier) instead of `color` (which blends over opaque base color).
    let fade_outs: &[f32] = &[0.92, 0.76, 0.54, 0.32, 0.12];
    let fade_count = fade_outs.len().min(n);
    let mut highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::with_capacity(fade_count);
    for k in 0..fade_count {
        let char_i = n - 1 - k;
        highlights.push((
            char_ranges[char_i].clone(),
            HighlightStyle { fade_out: Some(fade_outs[k]), ..Default::default() },
        ));
    }
    highlights.sort_by_key(|(r, _)| r.start);
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_sm()
        .text_color(color)
        .child(StyledText::new(visible.to_string()).with_highlights(highlights))
        .into_any_element()
}

impl AppView {
    /// Leaves the watch page for the page before it, the video playing on in the
    /// mini player. Earlier watch pages (videos picked from "Up next") are
    /// skipped: going back to one would load that video instead (#321).
    fn leave_to_mini_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while matches!(self.history.last(), Some((Route::Watch { .. } | Route::Shorts(_), _))) {
            self.history.pop();
        }
        if self.history.is_empty() {
            self.go(Route::Home, window, cx);
        } else {
            self.back(window, cx);
        }
    }

    fn mini_video(player: &Player) -> Option<&VideoItem> {
        // a finished video leaves the mini player, unless autoplay is about to play
        // the next one in it; a paused Short (left on the Shorts page) isn't shown
        let continues = !player.loop_video && player.autoplay_next.is_some() && store::settings_snapshot().autoplay_next;
        player.video.as_ref().filter(|v| (!player.eof || continues) && !(v.is_short && player.paused))
    }

    /// When a video ends while another page is open, the next one plays in the mini
    /// player, like youtube.com; the watch page handles it while it's on screen.
    fn autoplay_in_mini_player(&mut self, playback: Entity<Player>, cx: &mut Context<Self>) {
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) || player(cx) != playback {
            return;
        }
        if !store::settings_snapshot().autoplay_next {
            return;
        }
        let p = playback.read(cx);
        if p.loop_video {
            return;
        }
        let (Some(next), Some(finished)) = (p.autoplay_next.clone(), p.video.as_ref().map(|v| v.id.clone())) else { return };
        toast(cx, tf!("Up next: {0}", next.title));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                let p = playback.read(cx);
                let still_ended = player(cx) == playback && p.eof && p.video.as_ref().is_some_and(|v| v.id == finished);
                if still_ended && !matches!(this.route, Route::Watch { .. } | Route::Shorts(_)) {
                    crate::ui::pages::watch::play_in_mini_player(playback.clone(), next, cx);
                }
            });
        })
        .detach();
    }

    fn observe_current_player(player: &Entity<Player>, cx: &mut Context<Self>) -> Subscription {
        let ended = cx.subscribe(player, |this: &mut Self, player, event: &crate::player::controller::PlayerEvent, cx| {
            match event {
                crate::player::controller::PlayerEvent::Ended => this.autoplay_in_mini_player(player, cx),
                crate::player::controller::PlayerEvent::VideoSizeChanged => cx.notify(),
                _ => {}
            }
        });
        let observed = cx.observe(player, |this: &mut Self, player, cx| {
            let has_mini_video = Self::mini_video(player.read(cx)).is_some();
            if has_mini_video != this.had_mini_video {
                this.had_mini_video = has_mini_video;
                if !has_mini_video && this.mini_drag.is_some() {
                    this.end_mini_drag(cx);
                    this.mini_dragged = false;
                } else {
                    cx.notify();
                }
            }
        });
        Subscription::join(observed, ended)
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::idle_inhibit::set_main_window(cx, window);
        cx.set_global(AppHandle(cx.entity().downgrade()));
        let sidebar_open = store::kv_get("sidebar_open").and_then(|s| s.parse().ok()).unwrap_or(true);
        cx.set_global(UiState { sidebar_open, ..Default::default() });
        cx.set_global(OpenMenu::default());
        crate::downloads::load_history(cx);
        cx.set_global(crate::ui::cards::Watched(store::progress_map()));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search or paste a YouTube link")));
        let dialog_input = cx.new(|cx| InputState::new(window, cx));
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&search, window, |this: &mut Self, state, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let q = if let Some(i) = this.sel_suggestion {
                    this.all_suggestions().get(i).cloned().unwrap_or_default()
                } else {
                    state.read(cx).value().to_string()
                };
                this.submit_search(q, window, cx);
            }
            InputEvent::Change => {
                this.sel_suggestion = None;
                let q = state.read(cx).value().to_string();
                this.update_suggestions(q, cx);
            }
            InputEvent::Focus => {
                this.show_suggestions = true;
                let q = state.read(cx).value().to_string();
                this.update_suggestions(q, cx);
            }
            InputEvent::Blur => {
                // delay so clicks on suggestions register
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
                    let _ = this.update(cx, |a, cx| {
                        a.show_suggestions = false;
                        cx.notify();
                    });
                })
                .detach();
            }
        }));
        subs.push(cx.subscribe_in(&dialog_input, window, |this: &mut Self, state, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let v = state.read(cx).value().to_string();
                if let Some(Dialog::TextPrompt { on_submit, .. }) = this.dialog.take() {
                    if !v.trim().is_empty() {
                        on_submit(v.trim().to_string(), window, cx);
                    }
                }
                cx.notify();
            }
        }));
        let p = player(cx);
        // Only re-render the shell when the mini player's video changes; the player
        // views are drawn outside it (see `Shell`) and re-render themselves per frame.
        let player_observer = Self::observe_current_player(&p, cx);
        // The shell is a cached view: it re-renders when it or a view inside it notifies,
        // and when one of the globals it draws from changes.
        subs.push(cx.observe_global::<Pal>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<UiState>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<OpenMenu>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<Toasts>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::downloads::Downloads>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::ui::pip::PipWindow>(|_, cx| cx.notify()));
        subs.push(cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
            // debounce window bounds persistence until dragging/resizing pauses, and write off the UI thread
            let Some(json) = crate::window_bounds_json(window, cx) else { return };
            this.bounds_save_task = Some(cx.spawn(async move |_, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
                store::kv_set_async("window", &json);
            }));
        }));
        // "Background play" off: pause when the window is minimized, resume when restored
        // a hold-for-2x can't outlive the window losing focus (the key/button release goes elsewhere)
        subs.push(cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            sync_ambient_visibility(window, cx);
            if window.is_window_active() {
                super::history::refresh_current(cx, false);
            } else {
                this.space_down = false;
                this.main_view.update(cx, |v, cx| v.finish_pointer_press(cx));
                this.mini_view.update(cx, |v, cx| v.finish_pointer_press(cx));
                player(cx).update(cx, |p, cx| {
                    p.end_boost();
                    cx.notify();
                });
            }
        }));
        subs.push(window.observe_window_visibility({
            let paused_by_us = std::rc::Rc::new(std::cell::RefCell::new(Vec::<WeakEntity<Player>>::new()));
            move |vis, window, cx| {
                // minimized or in the tray, nobody sees the video: stop decoding it (audio
                // and a picture-in-picture window go on). Only when Windows says minimized:
                // elsewhere "not visible" can also mean covered by another window.
                let hidden = cfg!(windows) && !vis.is_visible() && window_minimized(window);
                for player in tab_players(cx) {
                    player.update(cx, |p, cx| p.set_window_hidden(hidden, cx));
                }
                sync_ambient_visibility(window, cx);
                if !vis.is_visible() {
                    if store::settings_snapshot().background_play || !window_minimized(window) {
                        return;
                    }
                    let pip = crate::ui::pip::owner(cx);
                    for player in tab_players(cx) {
                        let playback = player.read(cx);
                        if pip.as_ref() == Some(&player) || playback.paused || playback.video.is_none() { continue; }
                        player.update(cx, |p, cx| p.set_paused(true, cx));
                        paused_by_us.borrow_mut().push(player.downgrade());
                    }
                } else {
                    let paused = std::mem::take(&mut *paused_by_us.borrow_mut());
                    for player in paused.into_iter().filter_map(|player| player.upgrade()) {
                        player.update(cx, |p, cx| {
                            if p.video.is_some() { p.set_paused(false, cx); }
                        });
                    }
                }
            }
        }));
        subs.push(cx.observe_window_appearance(window, |_, window, cx| {
            if store::settings_snapshot().theme == "system" {
                apply_theme(Some(window), cx);
            }
        }));
        window.on_window_should_close(cx, |window, cx| {
            if hide_to_tray(window) {
                return false;
            }
            if !request_exit_or_warn(window, cx) {
                return false;
            }
            crate::save_window_bounds(window, cx);
            true
        });
        let mini_view = cx.new(|cx| PlayerView::new(p.clone(), true, cx));
        super::music::init(cx);
        let music_bar = cx.new(super::music::MusicBar::new);
        subs.push(cx.observe_global::<super::music::MusicMode>(|_, cx| cx.notify()));
        let main_view = cx.new(|cx| PlayerView::new(p.clone(), false, cx));
        let preview_view = cx.new(crate::player::preview::PreviewView::new);
        let images = crate::ui::image_cache::init(cx);
        // re-render (to add or drop the preview layer) only when a preview starts or ends
        subs.push(cx.subscribe(&crate::player::preview::preview(cx), |this, _, event, cx| {
            if matches!(event, crate::player::preview::PreviewEvent::TargetChanged) {
                // Repaint the cached page once so the hovered thumbnail records its bounds.
                App::notify(cx, this.page.entity_id());
            }
            cx.notify();
        }));
        cx.set_global(crate::ui::slot::PlayerSlot::default());
        cx.set_global(crate::ui::slot::MiniSlot::default());
        cx.set_global(crate::ui::slot::PageClip::default());
        // a YouTube link or `--route <json>` passed on the command line opens directly
        let cli_args: Vec<String> = std::env::args().collect();
        let new_window = cli_args.iter().any(|a| a == "--new-window");
        let json_route = cli_args
            .windows(2)
            .find(|w| w[0] == "--route")
            .and_then(|w| serde_json::from_str::<Route>(&w[1]).ok());
        let arg_route = json_route.or_else(|| route_from_link(&cli_args.get(1).cloned().unwrap_or_default()));
        let start = arg_route.unwrap_or_else(|| match store::settings_snapshot().start_page.as_str() {
            "subscriptions" => Route::Subscriptions,
            "history" => Route::History,
            _ => Route::Home,
        });
        crate::perf::mark("app shell");
        let page = build_page(&start, window, cx);
        super::history::refresh_current(cx, false);
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(super::history::REFRESH_INTERVAL).await;
            if this.update(cx, |_, cx| super::history::refresh_current(cx, false)).is_err() {
                break;
            }
        }).detach();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
            let alive = this.update_in(cx, |_, window, cx| {
                if store::settings_snapshot().ambilight {
                    sync_ambient_visibility(window, cx);
                } else {
                    for p in tab_players(cx) {
                        p.update(cx, |p, cx| p.set_window_ambient_hidden(false, cx));
                    }
                }
            }).is_ok();
            if !alive {
                break;
            }
        }).detach();
        crate::perf::mark("start page");
        if let Route::Search(q) = &start {
            let q = q.clone();
            search.update(cx, |st, cx| st.set_value(q, window, cx));
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // keep the local subscription list (sidebar, local feed) in step with the
        // account: immediately when it's empty, otherwise once a day
        if crate::api::auth::signed_in() {
            cx.spawn(async move |_, _| {
                let _ = blocking(crate::api::auth::sync_search_history).await;
            }).detach();
            let last = store::kv_get("subs_synced_at").and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
            if store::subscriptions().is_empty() || crate::api::json::now() - last > 24 * 3600 {
                cx.spawn(async move |this, cx| {
                    let res = blocking(crate::api::auth::sync_subscriptions).await;
                    if res.is_ok() {
                        store::kv_set("subs_synced_at", &crate::api::json::now().to_string());
                    }
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
        let pinned_routes: Vec<Route> = if new_window {
            Vec::new()
        } else {
            store::kv_get("pinned_tabs")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        };
        let mut tabs: Vec<Tab> = Vec::new();
        let independent_tab_playback = true;
        let mut next_tab_id = 1u64;
        for r in pinned_routes.into_iter().take(MAX_TABS.saturating_sub(1)) {
            tabs.push(Tab::new(next_tab_id, r, true));
            next_tab_id += 1;
        }
        let active_tab = tabs.len();
        let mut first = Tab::new(next_tab_id, start.clone(), false);
        if independent_tab_playback { first.player = Some(p.clone()); }
        tabs.push(first);
        next_tab_id += 1;
        Self {
            tabs,
            active_tab,
            next_tab_id,
            independent_tab_playback,
            had_mini_video: false,
            dl_panel_zoom: crate::ui::MenuZoom::closed(),
            dl_btn_bounds: std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
            tab_drag: None,
            tab_hover: None,
            tab_hover_target: None,
            tab_close_hover: None,
            tab_hover_gen: 0,
            tab_swap: None,
            tab_add_anims: std::collections::HashMap::new(),
            closing_tabs: Vec::new(),
            tab_dock_anim: None,
            route: start,
            cached_watch: None,
            page,
            history: Vec::new(),
            forward: Vec::new(),
            search,
            suggestions: Vec::new(),
            history_suggestions: Vec::new(),
            show_suggestions: false,
            suggestion_serial: 0,
            sel_suggestion: None,
            mini_view,
            music_bar,
            mini_geom: load_mini_geom(),
            mini_drag: None,
            mini_dragged: false,
            main_view,
            player_observer,
            preview_view,
            images,
            sidebar_cache: None,
            bounds_save_task: None,
            dialog: None,
            yt_playlists: None,
            yt_playlist_session: None,
            favorite_membership: None,
            yt_membership_for: None,
            yt_saved: Default::default(),
            dialog_input,
            focus,
            pending_watch_sync: None,
            login: LoginFlow::default(),
            web_login: WebLoginFlow::default(),
            reload_page: false,
            rebuild_page: false,
            last_window_title: String::new(),
            drawer_open: false,
            drawer_closing: false,
            sidebar_animate: false,
            subs_expanded: false,
            sidebar_scroll: ScrollHandle::new(),
            dlp_scroll: ScrollHandle::new(),
            removing_dl: std::collections::HashMap::new(),
            dl_panel: false,
            space_down: false,
            _subs: subs,
        }
    }

    fn close_drawer(&mut self, cx: &mut Context<Self>) {
        if !self.drawer_open {
            return;
        }
        self.drawer_open = false;
        self.drawer_closing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            let _ = this.update(cx, |app, cx| {
                if !app.drawer_open && app.drawer_closing {
                    app.drawer_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn reset_account_caches(&mut self, cx: &mut Context<Self>) {
        self.yt_playlists = None;
        self.yt_playlist_session = None;
        self.favorite_membership = None;
        self.yt_membership_for = None;
        self.yt_saved.clear();
        self.sidebar_cache = None;
        self.history_suggestions.clear();
        self.suggestions.clear();
        cx.set_global(crate::ui::cards::Watched(store::progress_map()));
        for tab in &mut self.tabs {
            tab.page = None;
        }
        self.rebuild_page = true;
        cx.notify();
    }

    fn sync_switched_account(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = blocking(crate::api::auth::sync_search_history).await;
            let res = blocking(crate::api::auth::sync_subscriptions).await;
            let _ = this.update(cx, |t, cx| {
                if let Ok((added, removed)) = res {
                    if added > 0 || removed > 0 {
                        t.reload_page = true;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn switch_to_account(&mut self, key: String, cx: &mut Context<Self>) {
        if let Some(acc) = crate::api::auth::switch_account(&key) {
            self.dialog = None;
            self.reset_account_caches(cx);
            super::history::refresh_current(cx, false);
            toast(cx, tf!("Switched to {0}", acc.name));
            cx.refresh_windows();
            self.sync_switched_account(cx);
        }
    }

    fn sign_in_pending(&self, attempt: u64) -> bool {
        self.login.attempt == attempt && matches!(self.dialog, Some(Dialog::SignIn))
    }

    fn open_sign_in_browser(&self, cx: &mut Context<Self>) {
        let Some(code) = &self.login.code else { return };
        let url = code.sign_in_url();
        let attempt = self.login.attempt;
        cx.spawn(async move |this, cx| {
            if let Err(error) = blocking(move || open::that_detached(url.as_str())).await {
                let _ = this.update(cx, |this, cx| {
                    if this.sign_in_pending(attempt) {
                        toast(cx, tf!("Could not open link: {0}", crate::ui::friendly_error(&error.to_string())));
                    }
                });
            }
        })
        .detach();
    }

    fn start_sign_in(&mut self, cx: &mut Context<Self>) {
        use crate::api::auth::{self, PollResult};
        use std::time::{Duration, Instant};
        self.login.attempt += 1;
        let attempt = self.login.attempt;
        self.login.code = None;
        self.login.error = None;
        self.dialog = Some(Dialog::SignIn);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let fail = |this: &WeakEntity<Self>, cx: &mut AsyncApp, msg: String| {
                let _ = this.update(cx, |t, cx| {
                    if t.sign_in_pending(attempt) {
                        t.login.error = Some(msg);
                        cx.notify();
                    }
                });
            };
            let dc = match blocking(auth::start_login).await {
                Ok(dc) => dc,
                Err(e) => return fail(&this, cx, crate::ui::friendly_error(&e.to_string())),
            };
            let deadline = Instant::now() + Duration::from_secs(dc.expires_in);
            let mut interval = dc.interval.max(3);
            let started = this
                .update(cx, |t, cx| {
                    if !t.sign_in_pending(attempt) {
                        return false;
                    }
                    t.login.code = Some(dc.clone());
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !started {
                return;
            }
            let mut errors = 0;
            loop {
                cx.background_executor().timer(Duration::from_secs(interval)).await;
                let waiting = this
                    .update(cx, |t, _| t.sign_in_pending(attempt))
                    .unwrap_or(false);
                if !waiting {
                    return;
                }
                if Instant::now() > deadline {
                    return fail(&this, cx, t("The code expired. Try again.").into());
                }
                let d = dc.clone();
                match blocking(move || auth::poll_login(&d)).await {
                    Ok(PollResult::Pending) => errors = 0,
                    Ok(PollResult::SlowDown) => interval += 2,
                    Ok(PollResult::Approved(grant)) => {
                        let activated = this
                            .update(cx, |t, cx| {
                                if !t.sign_in_pending(attempt) {
                                    return false;
                                }
                                let acc = grant.activate();
                                t.dialog = None;
                                t.login.code = None;
                                t.reset_account_caches(cx);
                                t.reload_page = true;
                                toast(cx, tf!("Signed in as {0}", acc.name));
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !activated {
                            return;
                        }
                        // bring the account's history and subscriptions to this device
                        let _ = cx.update(|cx| super::history::refresh_current(cx, false));
                        let _ = blocking(auth::sync_search_history).await;
                        let res = blocking(auth::sync_subscriptions).await;
                        let _ = this.update(cx, |t, cx| {
                            if let Ok((added, removed)) = res {
                                if added > 0 {
                                    toast(cx, tf!("Added {0} subscriptions from your account", added));
                                }
                                if added > 0 || removed > 0 {
                                    t.reload_page = true;
                                    cx.notify();
                                }
                            }
                        });
                        return;
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        // network hiccups don't end the sign-in; a refusal from Google does
                        errors += 1;
                        let refused = msg.contains("expired") || msg.contains("cancelled") || msg.contains("failed");
                        if !refused && errors < 4 {
                            continue;
                        }
                        return fail(&this, cx, crate::ui::friendly_error(&msg));
                    }
                }
            }
        })
        .detach();
    }

    fn start_web_sign_in(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        if let Some(c) = self.web_login.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.web_login.attempt += 1;
        let attempt = self.web_login.attempt;
        let cancel = Arc::new(AtomicBool::new(false));
        self.web_login.cancel = Some(cancel.clone());
        let ready = Arc::new(AtomicBool::new(false));
        self.web_login.channel_ready = ready.clone();
        let confirmed = Arc::new(AtomicBool::new(false));
        self.web_login.channel_confirmed = confirmed.clone();
        self.web_login.error = None;
        self.web_login.browser = crate::api::web::browser_name();
        self.dialog = Some(Dialog::WebSignIn);
        cx.notify();
        // closing the dialog any way at all stops the sign-in and closes the browser
        let watch = cancel.clone();
        let channel_ready = ready.clone();
        cx.spawn(async move |this, cx| {
            let mut showed_channel = false;
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
                if watch.load(Ordering::Relaxed) { return; }
                let changed = !showed_channel && channel_ready.load(Ordering::Relaxed);
                let open = this.update(cx, |t, cx| {
                    let open = t.web_login.attempt == attempt && matches!(t.dialog, Some(Dialog::WebSignIn));
                    if open && changed { cx.notify(); }
                    open
                }).unwrap_or(false);
                if !open {
                    watch.store(true, Ordering::Relaxed);
                    return;
                }
                showed_channel |= changed;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let c2 = cancel.clone();
            let res = blocking(move || crate::api::web::browser_sign_in(c2, ready, confirmed)).await;
            let _ = this.update(cx, |t, cx| {
                if t.web_login.attempt != attempt {
                    return;
                }
                t.web_login.cancel = None;
                match res {
                    Ok(name) => {
                        if matches!(t.dialog, Some(Dialog::WebSignIn)) {
                            t.dialog = None;
                        }
                        toast(cx, tf!("Connected as {0}. What you watch now shows in your YouTube history.", name));
                        super::history::refresh_current(cx, false);
                        cx.refresh_windows();
                    }
                    Err(e) => {
                        if !cancel.load(Ordering::Relaxed) {
                            t.web_login.error = Some(crate::ui::friendly_error(&format!("{e:#}")));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_web_sign_in(&self, cx: &mut Context<Self>) -> AnyElement {
        use std::sync::atomic::Ordering;
        let p = pal(cx);
        let browser = self.web_login.browser.clone().unwrap_or_else(|| "browser".into());
        let mut col = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(icon("history").size_6().text_color(p.text))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Connect your YouTube history"))),
        );
        let cookies_link = div()
            .id("wsi-cookies")
            .text_xs()
            .text_color(p.link)
            .cursor_pointer()
            .hover(|s| s.underline())
            .child(t("Use a cookies.txt file instead"))
            .on_click(|_, _, cx| import_web_cookies(cx));
        let cancel = pill("wsi-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
            if let Some(c) = this.web_login.cancel.take() {
                c.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            this.dialog = None;
            cx.notify();
        }));
        if let Some(err) = &self.web_login.error {
            col = col.child(div().text_sm().text_color(p.text2).child(err.clone())).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(cookies_link)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(cancel)
                            .child(pill("wsi-retry", Some("refresh-cw"), "Try again", cx).on_click(cx.listener(|this, _, _, cx| this.start_web_sign_in(cx)))),
                    ),
            );
        } else if self.web_login.channel_ready.load(Ordering::Relaxed) {
            let confirmed = self.web_login.channel_confirmed.load(Ordering::Relaxed);
            col = col
                .child(div().text_sm().text_color(p.text2).child(t(
                    "In the browser, open your YouTube profile menu and choose the channel for your watch history.",
                )))
                .child(div().flex().flex_wrap().justify_end().gap_2().child(cancel).child(
                    pill("wsi-use-channel", None, if confirmed { "Waiting for sign-in…" } else { "Use current YouTube channel" }, cx)
                        .when(!confirmed, |button| button.on_click(cx.listener(|this, _, _, cx| {
                            this.web_login.channel_confirmed.store(true, Ordering::Relaxed);
                            cx.notify();
                        }))),
                ));
        } else {
            col = col
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_sm()
                        .text_color(p.text2)
                        .child(tf!("Sign in to YouTube in the {0} window that opened.", browser))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text3)
                                .child(t("Videos you watch in Rova then show in your YouTube history, and your phone and TV resume them where you stopped. The window uses its own empty profile, which is deleted afterwards.")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text3)
                                .child(t("If Google says the browser or app may not be secure, use a cookies.txt file exported from a browser where you're signed in.")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().flex().items_center().gap_2().child(spinner(cx)).child(div().text_xs().text_color(p.text3).child(t("Waiting for sign-in…"))))
                        .child(cancel),
                )
                .child(cookies_link);
        }
        col.into_any_element()
    }

    fn render_sign_in(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let cancel = pill("si-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
            this.dialog = None;
            cx.notify();
        }));
        let mut col = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(icon("circle-user").size_6().text_color(p.text))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Sign in to YouTube"))),
        );
        if let Some(err) = &self.login.error {
            col = col.child(div().text_sm().text_color(p.text2).child(err.clone())).child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(cancel)
                    .child(pill("si-retry", Some("refresh-cw"), "Try again", cx).on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx)))),
            );
        } else if let Some(dc) = &self.login.code {
            let code = dc.user_code.clone();
            col = col
                .child(div().text_sm().text_color(p.text2).child(t("Open youtube.com/activate in your browser (or click Open browser below), enter this code, pick your account and allow access.")))
                .child(
                    div()
                        .id("si-code")
                        .flex()
                        .items_center()
                        .justify_center()
                        .py_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(p.border)
                        .bg(p.bg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.hover))
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text)
                        .child(code.clone())
                        .on_click(move |_, _, cx| copy_to_clipboard(code.clone(), cx)),
                )
                .child(div().text_xs().text_color(p.text3).child(tf!(
                    "On another device, go to {0} and enter the code",
                    crate::api::auth::DeviceCode::manual_url()
                )))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .child(div().text_xs().text_color(p.text3).child(t("Waiting for approval…")))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(cancel)
                                .child(pill("si-open", Some("external-link"), "Open browser", cx).bg(p.accent).text_color(white()).on_click(
                                    cx.listener(|this, _, _, cx| this.open_sign_in_browser(cx)),
                                )),
                        ),
                );
        } else {
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex().items_center().gap_3().child(spinner(cx)).child(div().text_sm().text_color(p.text2).child(t("Getting a code…"))))
                    .child(cancel),
            );
        }
        col.into_any_element()
    }

    fn render_switch_account(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let accounts = crate::api::auth::saved_accounts();
        let mut col = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(icon("users").size_5().text_color(p.text))
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Switch account"))),
                    )
                    .child(icon_button("dlg-sw-close", "x", cx).on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }))),
            );
        if accounts.is_empty() {
            col = col.child(div().py_3().text_sm().text_color(p.text2).child(t("No signed-in accounts yet.")));
        } else {
            let mut list = div().flex().flex_col().gap_1();
            for acc in accounts {
                let key = acc.key.clone();
                let active = acc.active;
                let handle = acc.account.handle.clone().unwrap_or_default();
                let row_hover = p.hover;
                let active_bg = if p.dark { hsla(0., 0., 1., 0.08) } else { hsla(0., 0., 0., 0.06) };
                list = list.child(
                    div()
                        .id(SharedString::from(format!("sw-acc-{}", acc.key)))
                        .flex()
                        .items_center()
                        .gap_3()
                        .p_2p5()
                        .rounded_lg()
                        .when(active, |d| d.bg(active_bg))
                        .when(!active, |d| d.cursor_pointer().hover(move |s| s.bg(row_hover)))
                        .child(avatar(acc.account.avatar.as_deref(), px(36.), &acc.account.name, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).truncate().child(acc.account.name))
                                .when(!handle.is_empty(), |d| d.child(div().text_xs().text_color(p.text2).truncate().child(handle))),
                        )
                        .when(active, |d| d.child(icon("check").size_4().text_color(p.accent)))
                        .when(!active, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.switch_to_account(key.clone(), cx);
                            }))
                        }),
                );
            }
            col = col.child(list);
        }
        col = col.child(
            div()
                .flex()
                .items_center()
                .pt_2()
                .child(
                    pill("sw-add", Some("plus"), "Add account", cx)
                        .bg(p.accent)
                        .text_color(white())
                        .on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx))),
                ),
        );
        col.into_any_element()
    }

    fn set_incognito_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if crate::incognito::active() == on {
            return;
        }
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        self.dialog = None;
        self.drawer_open = false;
        self.dl_panel = false;
        self.cached_watch = None;
        self.show_suggestions = false;
        self.sel_suggestion = None;
        self.history_suggestions.clear();
        self.suggestions.clear();
        self.pending_watch_sync = None;
        if let Some(pip) = crate::ui::pip::handle(cx) {
            let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
        }
        crate::ui::music::set(false, cx);
        // Stop playback before toggling so entering Incognito flushes the normal
        // session's final progress/ping and exiting drops Incognito playback silently.
        let active_player = player(cx);
        let mut players: Vec<Entity<Player>> = vec![active_player];
        for tab in &self.tabs {
            if let Some(p) = &tab.player {
                if !players.contains(p) {
                    players.push(p.clone());
                }
            }
        }
        for p in players {
            p.update(cx, |pl, cx| pl.stop(cx));
        }
        crate::incognito::set(on);
        self.history.clear();
        self.forward.clear();
        self.yt_playlists = None;
        self.yt_playlist_session = None;
        self.yt_saved.clear();
        self.favorite_membership = None;
        self.sidebar_cache = None;
        for tab in &mut self.tabs {
            tab.page = None;
            tab.history.clear();
            tab.forward.clear();
            tab.playback = None;
            if matches!(tab.route, Route::Watch { .. } | Route::Shorts(_) | Route::LocalPlaylist(_)) {
                tab.route = Route::Home;
            }
        }
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_) | Route::LocalPlaylist(_)) {
            self.route = Route::Home;
        }
        self.rebuild_page = true;
        super::history::refresh_current(cx, false);
        toast(cx, t(if on { "Incognito mode is on" } else { "Incognito mode is off" }));
        cx.notify();
        cx.refresh_windows();
    }

    /// The account's avatar, or the "Sign in" button (just its icon when `compact`).
    fn open_incognito_menu(pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let items = vec![
            MenuItem::new("incognito", t("You're incognito"), |_, _| {}),
            MenuItem::new("settings", t("Settings"), |window, cx| navigate(Route::Settings, window, cx)),
            MenuItem::new("incognito", t("Turn off Incognito"), |_, cx| set_incognito(false, cx)),
        ];
        open_menu_tagged("incognito-menu", pos, items, window, cx);
    }

    fn open_signed_in_menu(acc: crate::api::auth::Account, pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let handle = acc.handle.clone();
        let items = vec![
            MenuItem::new("square-user", t("Your channel"), move |_, cx| {
                let Some(h) = handle.clone() else {
                    toast(cx, t("Channel handle unknown"));
                    return;
                };
                let url = format!("https://www.youtube.com/{}", if h.starts_with('@') { h } else { format!("@{h}") });
                cx.spawn(async move |cx| {
                    let res = blocking(move || innertube::resolve_url(&url)).await;
                    let _ = cx.update(|cx| match res {
                        Ok(innertube::ResolvedUrl::Channel(id)) => {
                            if let Some(w) = cx.active_window() {
                                let _ = w.update(cx, |_, window, cx| navigate(Route::Channel(id), window, cx));
                            }
                        }
                        _ => toast(cx, t("Could not open your channel")),
                    });
                })
                .detach();
            }),
            MenuItem::new("history", t("History"), |window, cx| navigate(Route::History, window, cx)),
            MenuItem::new("list-video", t("Playlists"), |window, cx| navigate(Route::Library, window, cx)),
            MenuItem::new("refresh-cw", t("Sync subscriptions"), |_, cx| {
                cx.spawn(async move |cx| {
                    let res = blocking(crate::api::auth::sync_subscriptions).await;
                    let _ = cx.update(|cx| {
                        match res {
                            Ok((0, 0)) => toast(cx, t("Subscriptions are up to date")),
                            Ok((added, 0)) => toast(cx, tf!("Added {0} subscriptions", added)),
                            Ok((added, removed)) => toast(cx, tf!("Added {0} subscriptions, removed {1} from the previous account", added, removed)),
                            Err(e) => toast(cx, crate::ui::friendly_error(&e.to_string())),
                        }
                        cx.refresh_windows();
                    });
                })
                .detach();
            }),
            MenuItem::new("incognito", t("Turn on Incognito"), |_, cx| set_incognito(true, cx)),
            MenuItem::new("users", t("Switch account"), |_, cx| {
                if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                    app.update(cx, |a, cx| {
                        a.dialog = Some(Dialog::SwitchAccount);
                        cx.notify();
                    });
                }
            }),
            MenuItem::new("log-out", t("Sign out"), |_, cx| sign_out(cx)),
        ];
        open_menu_tagged("account-menu", pos, items, window, cx);
    }

    fn take_cached_watch(&mut self, id: &str, start: Option<f64>, cx: &App) -> Option<AnyView> {
        let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
        let valid = start.is_none()
            && playing.as_deref() == Some(id)
            && self.cached_watch.as_ref().is_some_and(|(cid, _)| cid == id);
        if valid {
            self.cached_watch.take().map(|(_, view)| view)
        } else {
            self.cached_watch = None;
            None
        }
    }

    pub fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        // items without a known channel/video/playlist have nothing to open
        match &route {
            Route::Channel(id) | Route::Playlist(id) | Route::Watch { id, .. } if id.is_empty() => return,
            _ => {}
        }
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        crate::ui::image_cache::on_navigate(cx);
        self.drawer_open = false;
        self.sidebar_animate = false;
        if route == self.route {
            // re-navigating to the same place refreshes it (like clicking Home again)
            if !matches!(route, Route::Watch { .. }) {
                crate::ui::slot::clear_slot(cx);
                self.page = build_page(&route, window, cx);
                cx.notify();
            }
            return;
        }
        crate::ui::slot::clear_slot(cx);
        if cx.global::<UiState>().fullscreen && !matches!(route, Route::Watch { .. } | Route::Shorts(_)) {
            exit_fullscreen(window, cx);
        }
        // youtube.com empties the search box when you go back to Home
        if route == Route::Home && !self.search.read(cx).value().is_empty() {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        let page = match &route {
            Route::Watch { id, start, .. } => self
                .take_cached_watch(id, *start, cx)
                .unwrap_or_else(|| build_page(&route, window, cx)),
            _ => build_page(&route, window, cx),
        };
        let old_route = std::mem::replace(&mut self.route, route);
        let old_page = std::mem::replace(&mut self.page, page);
        if let Route::Watch { id, .. } = &old_route {
            if !matches!(self.route, Route::Watch { .. }) {
                self.cached_watch = Some((id.clone(), old_page.clone()));
            } else {
                self.cached_watch = None;
            }
        }
        if let Some(old_thumb) = self.tabs.get_mut(self.active_tab).and_then(|t| t.preview_thumb.take()) {
            cx.drop_image(old_thumb.0, None);
        }
        pause_short_on_leave(&old_route, &self.route, cx);
        // Drop WatchPage/ShortsPage entities immediately on leave and keep cached views bounded
        Self::push_history_entry(&mut self.history, old_route, old_page);
        self.forward.clear();
        self.sync_window_title(window, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // ───── tabs ─────

    pub fn new_tab(&mut self, route: Route, switch: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_animate = false;
        match &route {
            Route::Channel(id) | Route::Playlist(id) | Route::Watch { id, .. } if id.is_empty() => return,
            _ => {}
        }
        cx.set_global(OpenMenu(None));
        if self.tabs.len() >= MAX_TABS {
            toast(cx, tf!("You can have up to {0} tabs open", MAX_TABS));
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let was_visible = self.tab_bar_visible();
        // right after the current tab, like a browser
        let at = self.active_tab + 1;
        self.tabs.insert(at, Tab::new(id, route, false));
        if crate::ui::animations_enabled() {
            self.tab_add_anims.insert(id, std::time::Instant::now());
            if !was_visible && self.tab_bar_visible() {
                self.tab_dock_anim = Some((true, std::time::Instant::now()));
            }
        }
        if switch {
            self.switch_tab(at, window, cx);
        } else {
            toast(cx, t("Opened in a new tab"));
            cx.notify();
        }
    }

    pub fn return_from_pip_tab(&mut self, pip_player: Entity<Player>, video_id: String, window: &mut Window, cx: &mut Context<Self>) {
        // Look for an existing tab watching this video.
        let found = (0..self.tabs.len()).find(|&i| {
            let route = if i == self.active_tab { &self.route } else { &self.tabs[i].route };
            matches!(route, Route::Watch { id, .. } if id == &video_id)
        });
        if let Some(idx) = found {
            if idx != self.active_tab {
                self.switch_tab(idx, window, cx);
            }
            cx.notify();
            return;
        }
        // Check if any tab's player is still holding this video (e.g., user went back to Home).
        let owner_tab = if self.independent_tab_playback {
            (0..self.tabs.len()).find(|&i| {
                self.tabs[i].player.as_ref().is_some_and(|p| p == &pip_player)
            })
        } else {
            Some(self.active_tab)
        };
        let route = Route::Watch { id: video_id, playlist: None, start: None };
        if self.tabs.len() >= MAX_TABS {
            if let Some(idx) = owner_tab {
                if idx != self.active_tab {
                    self.switch_tab(idx, window, cx);
                }
                self.go(route, window, cx);
                return;
            }
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let was_visible = self.tab_bar_visible();
        let at = self.active_tab + 1;
        let mut tab = Tab::new(id, route, false);
        if self.independent_tab_playback {
            if let Some(prev_idx) = owner_tab {
                self.tabs[prev_idx].player = None;
            }
            tab.player = Some(pip_player);
        }
        self.tabs.insert(at, tab);
        if crate::ui::animations_enabled() {
            self.tab_add_anims.insert(id, std::time::Instant::now());
            if !was_visible && self.tab_bar_visible() {
                self.tab_dock_anim = Some((true, std::time::Instant::now()));
            }
        }
        self.switch_tab(at, window, cx);
    }

    fn capture_active_tab_snapshot(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.drawer_open || cx.try_global::<OpenMenu>().is_some_and(|m| m.0.is_some()) {
            return;
        }
        let Some(mut clip) = cx.try_global::<crate::ui::slot::PageClip>().and_then(|c| c.0.get()) else {
            return;
        };
        let is_shorts = matches!(self.route, Route::Shorts(_));
        let dock_bottom = if super::music::on(cx) && !is_shorts { px(84.) } else { px(16.) };
        let vp_h = window.viewport_size().height;
        let max_bottom = (vp_h - dock_bottom - px(52.)).max(px(0.));
        if clip.origin.y + clip.size.height > max_bottom {
            clip.size.height = (max_bottom - clip.origin.y).max(px(0.));
        }
        if let Some(new_thumb) = capture_page_snapshot(window, clip) {
            if let Some(cur) = self.tabs.get_mut(self.active_tab) {
                if let Some(old) = cur.preview_thumb.replace(new_thumb) {
                    cx.drop_image(old.0, None);
                }
            }
        }
    }

    pub fn switch_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        crate::ui::image_cache::on_navigate(cx);
        let was_hovering_tab = self.tab_hover.is_some();
        let was_drawer_open = self.drawer_open;
        if !was_hovering_tab && !was_drawer_open {
            self.capture_active_tab_snapshot(window, cx);
        }
        let prev_id = self.tabs[self.active_tab].id;
        let next_id = self.tabs[index].id;
        self.tab_swap = Some((prev_id, next_id, std::time::Instant::now()));
        self.tab_hover = None;
        self.tab_hover_target = None;
        self.tab_close_hover = None;
        self.tab_hover_gen = self.tab_hover_gen.wrapping_add(1);
        self.cached_watch = None;
        self.drawer_open = false;
        self.sidebar_animate = false;
        let cur_search = self.search.read(cx).value().to_string();
        let cur = &mut self.tabs[self.active_tab];
        cur.route = self.route.clone();
        cur.page = Some(self.page.clone());
        cur.history = std::mem::take(&mut self.history);
        cur.forward = std::mem::take(&mut self.forward);
        cur.search_query = cur_search;
        if self.independent_tab_playback {
            player(cx).update(cx, |p, cx| {
                p.end_boost();
                p.set_foreground(false, cx);
            });
            self.space_down = false;
            self.pending_watch_sync = None;
        }
        cur.playback = match &cur.route {
            Route::Watch { id, .. } => {
                let pl = player(cx).read(cx);
                pl.video.as_ref().filter(|v| &v.id == id).map(|v| (v.id.clone(), pl.queue.clone(), pl.queue_pos, pl.time))
            }
            _ => None,
        };
        // and show the other one
        self.active_tab = index;
        if self.independent_tab_playback {
            self.activate_tab_player(index, cx);
        }
        let next = self.tabs[index].clone();
        self.route = next.route;
        self.history = next.history;
        self.forward = next.forward;
        if self.search.read(cx).value().as_ref() != next.search_query.as_str() {
            let q = next.search_query.clone();
            self.search.update(cx, |s, cx| s.set_value(q, window, cx));
        }
        // a watch page for another video than the one playing is built again,
        // which starts its video (the same as going back to it)
        let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
        let mut stale = matches!(&self.route, Route::Watch { id, .. } if playing.as_deref() != Some(id.as_str()));
        if self.independent_tab_playback {
            if stale {
                if let Some(id) = playing.as_ref() {
                    self.route = Route::Watch { id: id.clone(), playlist: None, start: None };
                }
            }
            stale |= matches!(&self.route, Route::Shorts(_)) && playing.is_none();
        }
        if stale {
            // put back this tab's queue (the watch page keeps a queue its video is in)
            // and carry on where it left off
            if let (Route::Watch { id, start, .. }, Some((vid, queue, pos, time))) = (&mut self.route, next.playback) {
                if *id == vid {
                    if queue.iter().any(|v| v.id == vid) {
                        player(cx).update(cx, |p, _| p.replace_queue(queue, pos));
                    }
                    if time > 1.0 {
                        *start = Some(time);
                    }
                }
            }
        }
        self.page = match next.page {
            Some(p) if !stale => p,
            _ => build_page(&self.route.clone(), window, cx),
        };
        if matches!(self.route, Route::Shorts(_)) {
            if let Ok(page) = self.page.clone().downcast::<shorts::ShortsPage>() {
                page.update(cx, |page, cx| page.resume(cx));
            }
        }
        crate::ui::slot::clear_slot(cx);
        if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
            exit_fullscreen(window, cx);
        }
        self.sync_window_title(window, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn desired_window_title(&self, _cx: &App) -> String {
        "Rova".to_string()
    }

    fn sync_window_title(&mut self, window: &mut Window, cx: &App) {
        let title = self.desired_window_title(cx);
        if title != self.last_window_title {
            self.last_window_title = title.clone();
            window.set_window_title(&title);
        }
    }

    fn activate_tab_player(&mut self, index: usize, cx: &mut Context<Self>) {
        self.tabs[index].last_active = std::time::Instant::now();
        let selected = self.tabs[index].player.get_or_insert_with(|| new_tab_player(cx)).clone();
        set_active_player(selected.clone(), cx);
        selected.update(cx, |p, cx| p.set_foreground(true, cx));
        self.had_mini_video = Self::mini_video(selected.read(cx)).is_some();
        self.player_observer = Self::observe_current_player(&selected, cx);
        self.main_view = cx.new(|cx| PlayerView::new(selected.clone(), false, cx));
        self.mini_view = cx.new(|cx| PlayerView::new(selected.clone(), true, cx));

        let pip = crate::ui::pip::owner(cx);
        let mut running: Vec<_> = self.tabs.iter().enumerate().filter_map(|(i, tab)| {
            let player = tab.player.as_ref()?;
            (i != index && player.read(cx).has_engine()).then(|| (tab.last_active, i, player.clone()))
        }).collect();
        running.sort_by_key(|(last_active, _, player)| (pip.as_ref() == Some(player), *last_active));
        let excess = running.len().saturating_sub(MAX_BACKGROUND_PLAYERS);
        for (_, i, player) in running.into_iter().take(excess) {
            let playback = player.read(cx);
            if let Some(video) = &playback.video {
                let tab = &mut self.tabs[i];
                if matches!(&tab.route, Route::Watch { id, .. } if id != &video.id) {
                    tab.route = Route::Watch { id: video.id.clone(), playlist: None, start: None };
                }
                tab.playback = Some((video.id.clone(), playback.queue.clone(), playback.queue_pos, playback.time));
            }
            player.update(cx, |p, cx| p.release_tab_engine(cx));
        }
    }

    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() < 2 || index >= self.tabs.len() || self.tabs[index].pinned {
            return;
        }
        if index == self.active_tab {
            // show the neighbour first, then drop this one
            let to = if index + 1 < self.tabs.len() { index + 1 } else { index - 1 };
            self.switch_tab(to, window, cx);
        }
        let was_visible = self.tab_bar_visible();
        let tab = self.tabs.remove(index);
        if crate::ui::animations_enabled() {
            let route = tab.route.clone();
            let label = Self::tab_label(&route, tab.player.as_ref(), cx);
            let rendered_w = f32::from(tab.bounds.get().size.width);
            let init_w = (rendered_w > 1.0).then_some(rendered_w);
            self.tab_add_anims.remove(&tab.id);
            self.closing_tabs.push((route, label, tab.id, tab.pinned, init_w, std::time::Instant::now()));
            if was_visible && !self.tab_bar_visible() {
                self.tab_dock_anim = Some((false, std::time::Instant::now()));
            }
        }
        if let Some(old) = tab.preview_thumb {
            cx.drop_image(old.0, None);
        }
        if self.tab_hover == Some(tab.id) {
            self.tab_hover = None;
        }
        if self.tab_hover_target == Some(tab.id) {
            self.tab_hover_target = None;
            self.tab_hover_gen = self.tab_hover_gen.wrapping_add(1);
        }
        if let Some(player) = tab.player {
            if crate::ui::pip::owner(cx).as_ref() == Some(&player) {
                if let Some(pip) = crate::ui::pip::handle(cx) {
                    let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
                }
            }
            player.update(cx, |p, cx| p.release_tab_engine(cx));
        }
        if index < self.active_tab {
            self.active_tab -= 1;
        }
        cx.notify();
    }

    fn detach_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() < 2 || index >= self.tabs.len() || self.tabs[index].pinned {
            return;
        }
        let mut route = if index == self.active_tab {
            self.route.clone()
        } else {
            self.tabs[index].route.clone()
        };
        let tab_pl = if index == self.active_tab {
            Some(player(cx))
        } else {
            self.tabs[index].player.clone()
        };
        if let Some(tp) = tab_pl {
            let t = tp.read(cx).time;
            if let Route::Watch { start, .. } = &mut route {
                if t > 1.0 {
                    *start = Some(t);
                }
            }
            tp.update(cx, |p, cx| p.set_paused(true, cx));
        }
        let Ok(route_json) = serde_json::to_string(&route) else { return };
        let Ok(exe) = std::env::current_exe() else { return };
        if std::process::Command::new(exe)
            .arg("--new-window")
            .arg("--route")
            .arg(route_json)
            .spawn()
            .is_ok()
        {
            self.close_tab(index, window, cx);
        }
    }

    fn finish_tab_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, _, _, torn_out)) = self.tab_drag.take() else { return };
        if torn_out {
            if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
                self.detach_tab(idx, window, cx);
            }
        }
        cx.notify();
    }

    fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 1 {
            let i = (self.active_tab as isize + step).rem_euclid(n) as usize;
            self.switch_tab(i, window, cx);
        }
    }

    /// A short name for a tab's page.
    /// A tab's label. A background tab's video isn't the one playing, and a channel
    /// may not be subscribed: both fall back to the titles seen this session (#386).
    fn tab_label(route: &Route, tab_player: Option<&Entity<Player>>, cx: &App) -> String {
        match route {
            Route::Watch { id, .. } => {
                let playing = |p: &Entity<Player>| {
                    p.read(cx).video.as_ref().filter(|v| &v.id == id && !v.title.is_empty()).map(|v| v.title.clone())
                };
                let title = playing(&player(cx)).or_else(|| tab_player.and_then(playing));
                if let Some(title) = &title {
                    remember_title(id, title);
                }
                title.or_else(|| known_title(id)).unwrap_or_else(|| t("Video").into())
            }
            Route::Channel(id) => store::subscriptions()
                .into_iter()
                .find(|s| &s.channel_id == id)
                .map(|s| s.name)
                .or_else(|| known_title(id))
                .unwrap_or_else(|| t("Channel").into()),
            r => r.title(),
        }
    }

    fn tab_icon_pair(route: &Route) -> (&'static str, &'static str) {
        match route {
            Route::Home | Route::Explore(_) => ("house", "ms-house-fill"),
            Route::Shorts(_) => ("zap", "zap-fill"),
            Route::Subscriptions | Route::Channels => ("tv", "tv-fill"),
            Route::History => ("history", "ms-history-fill"),
            Route::Library | Route::LocalPlaylist(_) | Route::Playlist(_) => ("list-video", "ms-list-video-fill"),
            Route::Search(_) => ("search", "search"),
            Route::Channel(_) => ("circle-user", "circle-user-fill"),
            Route::Watch { .. } => ("play", "play-fill"),
            Route::Settings => ("settings", "settings-fill"),
            Route::Downloads => ("download", "download-fill"),
        }
    }

    fn tab_icon(route: &Route) -> &'static str {
        Self::tab_icon_pair(route).0
    }

    fn save_pinned_tabs(&self) {
        let pinned: Vec<Route> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.pinned)
            .map(|(i, t)| if i == self.active_tab { self.route.clone() } else { t.route.clone() })
            .collect();
        store::kv_set_async("pinned_tabs", &serde_json::to_string(&pinned).unwrap_or_default());
    }

    fn toggle_pin_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.pinned = !tab.pinned;
            self.save_pinned_tabs();
            cx.notify();
        }
    }

    fn tab_bar_visible(&self) -> bool {
        self.tabs.len() >= 2 || store::settings_snapshot().always_show_tab_bar
    }

    fn render_tabs(&mut self, bottom_offset: Pixels, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let should_show = self.tab_bar_visible();
        let (dock_op, dock_sc, dock_lift, dock_active) = match self.tab_dock_anim {
            Some((opening, at)) if crate::ui::animations_enabled() => {
                let elapsed = at.elapsed().as_secs_f32();
                let dur = if opening { 0.18 } else { 0.20 };
                if elapsed < dur {
                    window.on_next_frame(|w, _| w.refresh());
                    let raw = (elapsed / dur).clamp(0.0, 1.0);
                    if opening {
                        let u = 1.0 - (1.0 - raw).powi(3);
                        (u, 0.70 + 0.30 * u, (1.0 - u) * -8.0, true)
                    } else {
                        let u = raw * raw * raw;
                        (1.0 - u, 1.0 - 0.30 * u, -u * 8.0, true)
                    }
                } else {
                    self.tab_dock_anim = None;
                    if should_show { (1.0, 1.0, 0.0, true) } else { return None; }
                }
            }
            _ => {
                if should_show { (1.0, 1.0, 0.0, false) } else { return None; }
            }
        };
        let _ = dock_active;
        // Prune finished tab add/close animations.
        self.tab_add_anims.retain(|_, at| at.elapsed().as_secs_f32() < 0.24);
        self.closing_tabs.retain(|(_, _, _, _, _, at)| at.elapsed().as_secs_f32() < 0.22);
        let p = pal(cx);
        let blur = store::settings_snapshot().sidebar_blur;
        let dock_bg: Hsla = if !blur {
            p.surface2
        } else if p.dark {
            hsla(0., 0., 0.11, 0.74)
        } else {
            p.surface2.opacity(0.80)
        };
        let dock_div: Hsla = if p.dark { hsla(0., 0., 1., 0.12) } else { hsla(0., 0., 0., 0.10) };
        let active_bg: Hsla = if p.dark { hsla(0., 0., 1., 0.14) } else { hsla(0., 0., 0., 0.09) };
        let inactive_hover: Hsla = if p.dark { hsla(0., 0., 1., 0.08) } else { hsla(0., 0., 0., 0.06) };
        let inactive_text: Hsla = if p.dark { hsla(0., 0., 0.90, 0.85) } else { p.text2 };
        let mut strip = div()
            .id("tabs")
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .overflow_x_scroll();
        let tab_count = self.tabs.len();
        for i in 0..tab_count {
            let active = i == self.active_tab;
            let pinned = self.tabs[i].pinned;
            let route = if active { self.route.clone() } else { self.tabs[i].route.clone() };
            let id = self.tabs[i].id;
            let tb = self.tabs[i].bounds.clone();
            let label = Self::tab_label(&route, self.tabs[i].player.as_ref(), cx);
            let show_close = !pinned && (active || self.tab_hover_target == Some(id));
            let target_w = measure_tab_width(&label, pinned, window);
            let (add_w_u, add_pop_op, add_pop_sc) = match self.tab_add_anims.get(&id).copied() {
                Some(at) if crate::ui::animations_enabled() => {
                    let e = at.elapsed().as_secs_f32();
                    if e < 0.24 {
                        window.on_next_frame(|w, _| w.refresh());
                    }
                    let wr = (e / 0.24).clamp(0.0, 1.0);
                    let w_u = 1.0 - (1.0 - wr).powi(5); // easeOutQuint
                    let pr = (e / 0.18).clamp(0.0, 1.0);
                    let p_u = 1.0 - (1.0 - pr).powi(3);
                    (w_u, p_u, 0.70 + 0.30 * p_u)
                }
                _ => (1.0, 1.0, 1.0),
            };
            let _ = add_pop_sc;
            strip = strip.child(
                div()
                    .id(("tab", id))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(32.))
                    .pl(px(12. * add_w_u))
                    .pr(px(if pinned { 6. } else { 12. } * add_w_u))
                    .w(px(target_w * add_w_u))
                    .opacity(add_pop_op)
                    .rounded(px(10.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(active, |d| d.bg(active_bg))
                    .when(!active, |d| d.hover(move |d| d.bg(inactive_hover)))
                    .child(canvas(move |b, _, _| tb.set(b), |_, _, _, _| {}).absolute().size_full())
                    .on_hover(cx.listener(move |this, h: &bool, window, cx| {
                        if *h {
                            let target_changed = this.tab_hover_target != Some(id);
                            this.tab_hover_target = Some(id);
                            if this.tab_hover == Some(id) {
                                if target_changed {
                                    cx.notify();
                                }
                                return;
                            }
                            if this.tab_hover.is_some() {
                                this.tab_hover = Some(id);
                                cx.notify();
                                return;
                            }
                            if target_changed {
                                cx.notify();
                            }
                            this.tab_hover_gen = this.tab_hover_gen.wrapping_add(1);
                            let serial = this.tab_hover_gen;
                            let wh = window.window_handle();
                            cx.spawn(async move |this, cx| {
                                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                                let _ = cx.update(|cx| {
                                    let _ = wh.update(cx, |_, window, cx| {
                                        let _ = this.update(cx, |a, cx| {
                                            if a.tab_hover_gen == serial && a.tab_hover_target == Some(id) {
                                                a.capture_active_tab_snapshot(window, cx);
                                                a.tab_hover = Some(id);
                                                cx.notify();
                                            }
                                        });
                                    });
                                });
                            })
                            .detach();
                        } else {
                            let mut changed = false;
                            if this.tab_hover_target == Some(id) {
                                this.tab_hover_target = None;
                                this.tab_hover_gen = this.tab_hover_gen.wrapping_add(1);
                                changed = true;
                            }
                            if this.tab_hover == Some(id) {
                                this.tab_hover = None;
                                changed = true;
                            }
                            if changed {
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, _| {
                            if tab_count > 1 && !pinned {
                                this.tab_drag = Some((id, ev.position, ev.position, false));
                            }
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.tab_drag = None;
                        if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                            this.switch_tab(i, window, cx);
                        }
                    }))
                    // middle click closes (unless pinned), like a browser tab
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                                this.close_tab(i, window, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let can_close = !pinned && this.tabs.len() > 1;
                            let mut items = vec![MenuItem::new(
                                "pin",
                                t(if pinned { "Unpin tab" } else { "Pin tab" }),
                                move |_, cx| {
                                    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                        app.update(cx, |a, cx| {
                                            if let Some(idx) = a.tabs.iter().position(|t| t.id == id) {
                                                a.toggle_pin_tab(idx, cx);
                                            }
                                        });
                                    }
                                },
                            )];
                            if can_close {
                                items.push(MenuItem::new("external-link", t("Move to new window"), move |window, cx| {
                                    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                        app.update(cx, |a, cx| {
                                            if let Some(idx) = a.tabs.iter().position(|t| t.id == id) {
                                                a.detach_tab(idx, window, cx);
                                            }
                                        });
                                    }
                                }));
                                items.push(MenuItem::new("x", t("Close tab"), move |window, cx| {
                                    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                        app.update(cx, |a, cx| {
                                            if let Some(idx) = a.tabs.iter().position(|t| t.id == id) {
                                                a.close_tab(idx, window, cx);
                                            }
                                        });
                                    }
                                }));
                            }
                            open_menu(ev.position, items, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .mr_2()
                            .child({
                                let (outline, filled_name) = Self::tab_icon_pair(&route);
                                let swap_u = match self.tab_swap {
                                    Some((prev_id, next_id, at)) if (prev_id == id || next_id == id) && crate::ui::animations_enabled() => {
                                        let raw = (at.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
                                        if raw < 1.0 {
                                            window.on_next_frame(|w, _| w.refresh());
                                        } else {
                                            self.tab_swap = None;
                                        }
                                        raw
                                    }
                                    _ => 1.0,
                                };
                                crate::ui::icon_swap(outline, filled_name, active, swap_u, px(16.), if active { p.accent } else { inactive_text })
                            }),
                    )
                    .child({
                        let text_color = if active { p.text } else { inactive_text };
                        // Overlay close button sits at right(5..27). Fade text only where it
                        // reaches near/under the close button or overflows the tab edge.
                        let right_reserve = if pinned { 28.0 } else if show_close { 30.0 } else { 12.0 };
                        let avail_w = (target_w - 36.0 - right_reserve).max(16.0);
                        render_faded_tab_label(label, avail_w, text_color, false, window)
                    })
                    .when(pinned, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(20.))
                                .child(icon("pin").size_3p5().text_color(p.accent)),
                        )
                    })
                    .when(show_close, |d| {
                        d.child(
                            div()
                                .id(("tab-close", id))
                                .absolute()
                                .right(px(5.))
                                .top(px(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .rounded(px(7.))
                                .tooltip(sidebar_tooltip("Close tab", None))
                                .hover(move |d| d.bg(inactive_hover))
                                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                    if *h {
                                        if this.tab_close_hover != Some(id) {
                                            this.tab_close_hover = Some(id);
                                            cx.notify();
                                        }
                                    } else if this.tab_close_hover == Some(id) {
                                        this.tab_close_hover = None;
                                        cx.notify();
                                    }
                                }))
                                .child(icon("x").size_3p5().text_color(inactive_text))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.tab_close_hover = None;
                                    if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                                        this.close_tab(i, window, cx);
                                    }
                                })),
                        )
                    }),
            );
        }
        // Render outgoing closing tabs from their exact pre-close width (reverse easeOutQuint shrink + fade).
        for (c_route, c_label, c_id, c_pinned, c_width, c_at) in &self.closing_tabs {
            let e = c_at.elapsed().as_secs_f32();
            if e < 0.22 {
                window.on_next_frame(|w, _| w.refresh());
            }
            let raw = (e / 0.22).clamp(0.0, 1.0);
            let w_u = 1.0 - (1.0 - (1.0 - raw)).powi(5); // reverse easeOutQuint
            let c_op = 1.0 - raw * raw * raw;
            let base_w = c_width.unwrap_or_else(|| measure_tab_width(c_label, *c_pinned, window));
            let (outline, _) = Self::tab_icon_pair(c_route);
            strip = strip.child(
                div()
                    .id(("tab-closing", *c_id))
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(32.))
                    .w(px((base_w * w_u).max(0.0)))
                    .pl(px(12. * w_u))
                    .pr(px(12. * w_u))
                    .opacity(c_op)
                    .rounded(px(10.))
                    .overflow_hidden()
                    .child(div().flex_none().mr_2().child(icon(outline).size(px(16.)).text_color(inactive_text)))
                    .child(div().flex_1().min_w_0().whitespace_nowrap().overflow_hidden().text_sm().text_color(inactive_text).child(c_label.clone())),
            );
        }
        let dock_pad_x = px(6. * dock_sc);
        let dock_h = px(44. * dock_sc);
        let _ = dock_h;
        let dock = div()
            .id("tab-dock")
            .occlude()
            .relative()
            .flex()
            .items_center()
            .max_w(relative(0.86))
            .overflow_hidden()
            .opacity(dock_op)
            .rounded(px(16. * dock_sc))
            .shadow_2xl()
            .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(16.), dock_bg)))
            .when(!blur, |d| d.bg(dock_bg))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px(dock_pad_x)
                    .py(px(6. * dock_sc))
                    .min_w_0()
                    .child(strip)
                    .child(div().flex_none().w(px(1.)).h(px(18. * dock_sc)).mx_1().bg(dock_div))
                    .child(
                        div()
                            .id("tab-new")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(32. * dock_sc))
                            .rounded(px(10. * dock_sc))
                            .cursor_pointer()
                            .hover(move |d| d.bg(inactive_hover))
                            .child(icon("plus").size(px(16. * dock_sc)).text_color(p.text2))
                            .on_click(cx.listener(|this, _, window, cx| this.new_tab(Route::Home, true, window, cx))),
                    ),
            );
        let preview_card = self.tab_hover.and_then(|hid| {
            let idx = self.tabs.iter().position(|t| t.id == hid)?;
            let tab = &self.tabs[idx];
            let route = if idx == self.active_tab { self.route.clone() } else { tab.route.clone() };
            let title = Self::tab_label(&route, tab.player.as_ref(), cx);
            let thumb = tab.preview_thumb.clone();
            let fallback_url = tab.player.as_ref().and_then(|pl| pl.read(cx).video.as_ref().map(|v| v.thumbnail.clone()));
            let b = tab.bounds.get();
            let vp_w = cx.global::<UiState>().viewport.width;
            let (img_w, img_h) = match &thumb {
                Some((_, aspect)) => {
                    let a = (*aspect).clamp(0.4, 3.0);
                    if a >= 240.0 / 180.0 {
                        (240.0, (240.0 / a).clamp(90.0, 180.0))
                    } else {
                        ((180.0 * a).clamp(120.0, 240.0), 180.0)
                    }
                }
                None => (228.0, 128.0),
            };
            let card_w = px(img_w + 20.);
            let center_x = if f32::from(b.size.width) > 1.0 {
                b.origin.x + b.size.width * 0.5
            } else {
                vp_w * 0.5
            };
            let left = (center_x - card_w * 0.5).clamp(px(8.), (vp_w - card_w - px(8.)).max(px(8.)));
            let img_box = div()
                .w(px(img_w))
                .h(px(img_h))
                .rounded_lg()
                .overflow_hidden()
                .bg(p.surface)
                .child(match (thumb, fallback_url) {
                    (Some((timg, _)), _) => img(timg).size_full().rounded_lg().object_fit(ObjectFit::Contain).into_any_element(),
                    (None, Some(url)) if !url.is_empty() => img(SharedString::from(url)).size_full().rounded_lg().object_fit(ObjectFit::Cover).into_any_element(),
                    _ => div().size_full().flex().items_center().justify_center().child(icon(Self::tab_icon(&route)).size_8().text_color(p.text3)).into_any_element(),
                });
            Some(
                div()
                    .id("tab-preview-card")
                    .absolute()
                    .bottom(bottom_offset + px(54.))
                    .left(left)
                    .w(card_w)
                    .rounded_xl()
                    .overflow_hidden()
                    .shadow_2xl()
                    .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(14.), dock_bg)))
                    .when(!blur, |d| d.bg(dock_bg))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_2p5()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).truncate().child(title))
                            .child(img_box),
                    ),
            )
        });
        Some(
            div()
                .absolute()
                .inset_0()
                .children(preview_card)
                .child(
                    div()
                        .absolute()
                        .bottom(bottom_offset + px(dock_lift))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(dock),
                )
                .into_any_element(),
        )
    }

    fn cache_view_for(route: &Route, page: AnyView) -> Option<AnyView> {
        if matches!(route, Route::Watch { .. } | Route::Shorts(_)) {
            None
        } else {
            Some(page)
        }
    }

    fn push_history_entry(stack: &mut Vec<(Route, Option<AnyView>)>, route: Route, page: AnyView) {
        let cached = Self::cache_view_for(&route, page);
        stack.push((route, cached));
        while stack.len() > 20 {
            stack.remove(0);
        }
        let mut live = stack.iter().filter(|(_, v)| v.is_some()).count();
        if live > 6 {
            for (_, v) in stack.iter_mut() {
                if v.is_some() {
                    *v = None;
                    live -= 1;
                    if live <= 6 {
                        break;
                    }
                }
            }
        }
    }

    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((r, p)) = self.history.pop() {
            crate::ui::slot::clear_slot(cx);
            crate::ui::image_cache::on_navigate(cx);
            let next_page = p.unwrap_or_else(|| match &r {
                Route::Watch { id, start, .. } => self
                    .take_cached_watch(id, *start, cx)
                    .unwrap_or_else(|| build_page(&r, window, cx)),
                _ => build_page(&r, window, cx),
            });
            let cur_r = std::mem::replace(&mut self.route, r);
            let cur_p = std::mem::replace(&mut self.page, next_page);
            if let Route::Watch { id, .. } = &cur_r {
                if !matches!(self.route, Route::Watch { .. }) {
                    self.cached_watch = Some((id.clone(), cur_p.clone()));
                } else {
                    self.cached_watch = None;
                }
            }
            pause_short_on_leave(&cur_r, &self.route, cx);
            Self::push_history_entry(&mut self.forward, cur_r, cur_p);
            if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                toggle_fullscreen(window, cx);
            }
            // If we return to a watch page for a different video than is playing, rebuild it
            if let Route::Watch { id, .. } = &self.route {
                let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
                if playing.as_deref() != Some(id.as_str()) {
                    self.page = build_page(&self.route.clone(), window, cx);
                }
            }
            self.sync_window_title(window, cx);
            cx.notify();
        }
    }

    pub fn forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((r, p)) = self.forward.pop() {
            crate::ui::slot::clear_slot(cx);
            crate::ui::image_cache::on_navigate(cx);
            let next_page = p.unwrap_or_else(|| match &r {
                Route::Watch { id, start, .. } => self
                    .take_cached_watch(id, *start, cx)
                    .unwrap_or_else(|| build_page(&r, window, cx)),
                _ => build_page(&r, window, cx),
            });
            let cur_r = std::mem::replace(&mut self.route, r);
            let cur_p = std::mem::replace(&mut self.page, next_page);
            if let Route::Watch { id, .. } = &cur_r {
                if !matches!(self.route, Route::Watch { .. }) {
                    self.cached_watch = Some((id.clone(), cur_p.clone()));
                } else {
                    self.cached_watch = None;
                }
            }
            pause_short_on_leave(&cur_r, &self.route, cx);
            Self::push_history_entry(&mut self.history, cur_r, cur_p);
            if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                toggle_fullscreen(window, cx);
            }
            if let Route::Watch { id, .. } = &self.route {
                let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
                if playing.as_deref() != Some(id.as_str()) {
                    self.page = build_page(&self.route.clone(), window, cx);
                }
            }
            self.sync_window_title(window, cx);
            cx.notify();
        }
    }

    fn all_suggestions(&self) -> Vec<String> {
        let mut v = self.history_suggestions.clone();
        for s in &self.suggestions {
            if !v.contains(s) {
                v.push(s.clone());
            }
        }
        v.truncate(14);
        v
    }

    fn update_suggestions(&mut self, q: String, cx: &mut Context<Self>) {
        self.show_suggestions = true;
        self.history_suggestions = if crate::incognito::active() {
            Vec::new()
        } else {
            store::search_history(&q, if q.is_empty() { 10 } else { 4 })
        };
        self.suggestion_serial += 1;
        let serial = self.suggestion_serial;
        if q.trim().is_empty() || q.contains("youtu") {
            self.suggestions.clear();
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            let still = this.update(cx, |a, _| a.suggestion_serial == serial).unwrap_or(false);
            if !still {
                return;
            }
            let res = blocking(move || innertube::suggestions(&q).unwrap_or_default()).await;
            let _ = this.update(cx, |a, cx| {
                if a.suggestion_serial == serial {
                    a.suggestions = res;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn submit_search(&mut self, q: String, window: &mut Window, cx: &mut Context<Self>) {
        let q = q.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.show_suggestions = false;
        self.sel_suggestion = None;
        self.search.update(cx, |s, cx| s.set_value(q.clone(), window, cx));
        window.focus(&self.focus, cx);
        // Direct links
        if let Some(r) = innertube::parse_youtube_url(&q) {
            let route = match r {
                innertube::ResolvedUrl::Video(id) => {
                    let t = q.split(['?', '&']).find_map(|kv| kv.strip_prefix("t=")).and_then(|t| t.trim_end_matches('s').parse::<f64>().ok());
                    let list = q.split(['?', '&']).find_map(|kv| kv.strip_prefix("list=")).map(str::to_string);
                    Route::Watch { id, playlist: list, start: t }
                }
                innertube::ResolvedUrl::Channel(id) => Route::Channel(id),
                innertube::ResolvedUrl::Playlist(id) => Route::Playlist(id),
            };
            self.go(route, window, cx);
            return;
        }
        if q.contains("youtube.com/") || q.starts_with('@') {
            let url = if q.starts_with('@') { format!("https://www.youtube.com/{q}") } else { q.clone() };
            cx.spawn_in(window, async move |this, cx| {
                let r = blocking(move || innertube::resolve_url(&url)).await;
                let _ = this.update_in(cx, |a, window, cx| match r {
                    Ok(innertube::ResolvedUrl::Channel(id)) => a.go(Route::Channel(id), window, cx),
                    Ok(innertube::ResolvedUrl::Playlist(id)) => a.go(Route::Playlist(id), window, cx),
                    Ok(innertube::ResolvedUrl::Video(id)) => a.go(Route::Watch { id, playlist: None, start: None }, window, cx),
                    Err(e) => toast(cx, tf!("Could not open link: {0}", crate::ui::friendly_error(&e.to_string()))),
                });
            })
            .detach();
            return;
        }
        store::search_history_add(&q);
        self.go(Route::Search(q), window, cx);
    }

    /// Reloads the current page (and reloads the media on the watch page).
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_global(OpenMenu(None));
        if let Route::Watch { id, playlist, .. } = self.route.clone() {
            let t = player(cx).read(cx).time;
            let resume = (t > 0.5).then_some(t);
            crate::api::streams::invalidate(&id);
            let pl = player(cx);
            pl.update(cx, |p, cx| {
                if let Some(v) = p.video.clone().filter(|v| v.id == id) {
                    p.play(v, resume, cx);
                }
            });
            self.route = Route::Watch { id, playlist, start: Some(t) };
        }
        self.page = build_page(&self.route, window, cx);
        cx.notify();
    }

    fn render_dl_button(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let nav_hover = crate::ui::cards::card_hover_bg(p);
        let nav_active: Hsla = if p.dark { hsla(0., 0., 0.48, 0.55) } else { hsla(0., 0., 0.85, 0.55) };
        let (active, prog) = crate::downloads::summary(cx);
        let open = self.dl_panel;
        let pending = crate::downloads::has_pending_start(cx);
        let pulse = crate::downloads::pulse_progress(window, pending);
        let pulse_wave = pulse.map(|t| (t * std::f32::consts::PI).sin()).unwrap_or(0.0);
        let btn_bounds_cell = self.dl_btn_bounds.clone();
        let mut btn = div()
            .id("dl")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size_10()
            .rounded(px(10.))
            .cursor_pointer()
            .tooltip(sidebar_tooltip("Downloads", None))
            .when(open && self.dl_panel_zoom.is_open(), |d| d.bg(nav_hover))
            .hover(move |s| s.bg(nav_hover))
            .active(move |s| s.bg(nav_active))
            .child(canvas(move |b, _, _| btn_bounds_cell.set(b), |_, _, _, _| {}).absolute().size_full())
            .on_click(cx.listener(|this, _, _, cx| {
                crate::downloads::clear_pulse();
                if this.dl_panel && this.dl_panel_zoom.is_open() {
                    this.dl_panel_zoom.start_close();
                } else if !this.dl_panel {
                    this.dl_panel = true;
                    this.dl_panel_zoom = crate::ui::MenuZoom::open_now();
                }
                cx.notify();
            }));
        if active > 0 {
            btn = btn
                .child(
                    icon("arrow-down-to-line").size_5().text_color(p.accent).with_animation(
                        "dl-bob",
                        Animation::new(std::time::Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.35, 1.0)),
                        |svg, d| svg.opacity(d),
                    ),
                )
                // progress track under the icon
                .child(
                    div()
                        .absolute()
                        .left(px(9.))
                        .right(px(9.))
                        .bottom(px(5.))
                        .h(px(3.))
                        .rounded_full()
                        .bg(if p.dark { hsla(0., 0., 1., 0.16) } else { hsla(0., 0., 0., 0.12) })
                        .child(div().h_full().rounded_full().bg(p.accent).w(relative(prog.clamp(0.04, 1.0)))),
                );
        } else {
            btn = btn.child(icon("download").text_color(p.text));
        }
        if active > 0 || pulse.is_some() {
            let count = active.max(1);
            let dot_size = px(16. + 2.5 * pulse_wave);
            if let Some(t) = pulse {
                let halo_size = px(16. + 18. * t);
                let offset = (halo_size - px(16.)) * 0.5;
                btn = btn.child(
                    div()
                        .absolute()
                        .top(px(1.) - offset)
                        .right(px(0.) - offset)
                        .size(halo_size)
                        .rounded_full()
                        .bg(p.accent.opacity(0.55 * (1.0 - t))),
                );
            }
            let dot_offset = (dot_size - px(16.)) * 0.5;
            let dot = div()
                .absolute()
                .top(px(1.) - dot_offset)
                .right(px(0.) - dot_offset)
                .min_w(dot_size)
                .h(dot_size)
                .px(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(p.accent)
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .text_color(white())
                .child(count.to_string());
            let dot_el = if pulse.is_none() {
                dot.with_animation(
                    SharedString::from(format!("dl-badge-{count}")),
                    Animation::new(std::time::Duration::from_millis(350)).with_easing(ease_out_quint()),
                    |d, t| d.opacity(t),
                )
                .into_any_element()
            } else {
                dot.into_any_element()
            };
            btn = btn.child(dot_el);
        }
        btn.into_any_element()
    }

    fn render_dl_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.dl_panel {
            self.removing_dl.clear();
            return None;
        }
        use crate::downloads::{self, JobStatus};
        let done_remove: Vec<(u64, bool)> = self
            .removing_dl
            .iter()
            .filter(|(_, (at, _))| at.elapsed() >= std::time::Duration::from_millis(420))
            .map(|(id, (_, del))| (*id, *del))
            .collect();
        for (id, del) in done_remove {
            self.removing_dl.remove(&id);
            if del {
                downloads::delete_file(id, cx);
            } else {
                downloads::remove(id, cx);
            }
        }
        if !self.removing_dl.is_empty() {
            window.on_next_frame(|window, _| window.refresh());
        }
        let (dlp_op, s, dlp_done) = self.dl_panel_zoom.sample(window);
        if dlp_done {
            self.dl_panel = false;
            self.removing_dl.clear();
            return None;
        }
        let is_anim = s < 0.999;
        let sc = |v: f32| px(v * s);
        let tc = |v: f32| px(v * crate::ui::zoom_text_scale(s));
        let p = pal(cx);
        let radius = rems(0.375 * thumbnail_corner_scale() * s);
        let mut jobs = cx.try_global::<downloads::Downloads>().map(|d| d.jobs.lock().clone()).unwrap_or_default();
        jobs.reverse();
        let small_btn_hover: Hsla = if p.dark { hsla(0., 0., 1., 0.18) } else { hsla(0., 0., 0., 0.14) };
        let small_btn = |id: SharedString, ic: &'static str, tip: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(sc(28.))
                .rounded(sc(8.))
                .cursor_pointer()
                .hover(move |st| st.bg(small_btn_hover))
                .tooltip(sidebar_tooltip(tip, None))
                .child(icon(ic).size(sc(16.)).text_color(p.text2))
        };
        let mut list = div()
            .id("dlp-list")
            .flex()
            .flex_col()
            .max_h(sc(420.))
            .overflow_y_scroll()
            .track_scroll(&self.dlp_scroll)
            .py(sc(4.));
        if jobs.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(sc(8.))
                    .py(sc(32.))
                    .child(icon("download").size(sc(32.)).text_color(p.text3))
                    .child(div().text_size(sc(14.)).whitespace_nowrap().text_color(p.text2).child(t("No downloads yet"))),
            );
        }
        for j in jobs.iter().take(50) {
            let id = j.id;
            let title = if j.video.title.is_empty() { j.video.id.clone() } else { j.video.title.clone() };
            let mut file_missing = false;
            let (line, speed_text, color, running, paused) = match &j.status {
                JobStatus::Queued => (t("Waiting…").to_string(), None, p.text2, true, false),
                JobStatus::Running => (
                    format!("{:.0}%", (j.progress * 100.0).clamp(0.0, 100.0)),
                    Some(if !j.speed.is_empty() { j.speed.clone() } else { "Hold on, still workin..".to_string() }),
                    p.text2,
                    true,
                    false,
                ),
                JobStatus::Paused => (
                    t("Paused").to_string(),
                    Some(format!("{:.0}%", (j.progress * 100.0).clamp(0.0, 100.0))),
                    p.text2,
                    false,
                    true,
                ),
                JobStatus::Done(path) => match std::fs::metadata(path) {
                    Ok(m) => (tf!("{0} MB, {1}", format_args!("{:.1}", m.len() as f64 / 1e6), downloads::format_label(&j.format)), None, p.text2, false, false),
                    Err(_) => {
                        file_missing = true;
                        (t("File missing").into(), None, p.text2, false, false)
                    }
                },
                JobStatus::Failed(e) => (tf!("Failed: {0}", e), None, rgb(0xff4e45).into(), false, false),
                JobStatus::Cancelled => (t("Cancelled").into(), None, p.text2, false, false),
            };
            let in_progress = running || paused;
            let done_path = if let JobStatus::Done(pth) = &j.status {
                (!file_missing).then(|| pth.clone())
            } else {
                None
            };
            let open_path = done_path.clone();
            let mut row = div()
                .id(SharedString::from(format!("dlp-{id}")))
                .flex()
                .items_center()
                .gap(sc(12.))
                .px(sc(12.))
                .py(sc(8.))
                .mx(sc(4.))
                .rounded(sc(8.))
                .hover(move |st| st.bg(p.hover))
                .when(open_path.is_some(), |d| d.cursor_pointer())
                .when(in_progress, |d| {
                    d.on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let items = vec![
                            if paused {
                                MenuItem::new("play", t("Resume"), move |_, cx| downloads::resume(id, cx))
                            } else {
                                MenuItem::new("pause", t("Pause"), move |_, cx| downloads::pause(id, cx))
                            },
                            MenuItem::new("x", t("Cancel"), move |_, cx| downloads::cancel(id, cx)),
                        ];
                        open_menu(ev.position, items, window, cx);
                    })
                })
                .on_click(move |_, _, cx| {
                    if let Some(pth) = &open_path {
                        downloads::open_file(pth, cx);
                    }
                })
                .child(
                    div()
                        .flex_none()
                        .w(sc(72.))
                        .h(sc(40.))
                        .rounded(radius)
                        .overflow_hidden()
                        .bg(p.chip)
                        .when(file_missing, |d| d.opacity(0.70))
                        .child(img(j.video.thumbnail.clone()).size_full().aspect_ratio(72. / 40.).rounded(radius).object_fit(ObjectFit::Cover)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(sc(2.))
                        .child(
                            div()
                                .text_size(tc(14.))
                                .whitespace_nowrap()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if file_missing { p.text2 } else { p.text })
                                .when(file_missing, |d| d.line_through())
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(sc(8.))
                                .text_size(tc(12.))
                                .min_w_0()
                                .child(div().text_color(color).whitespace_nowrap().truncate().child(line))
                                .when_some(speed_text, |d, sp| {
                                    d.child(div().flex_none().whitespace_nowrap().text_color(p.text2).child(sp))
                                }),
                        )
                        .when(in_progress, |d| {
                            let skel = running && j.progress <= 0.0 && j.speed.is_empty();
                            if skel {
                                let bar = if p.dark { hsla(0., 0., 1., 0.14) } else { hsla(0., 0., 0., 0.10) };
                                d.child(div().mt(sc(4.)).h(sc(4.)).w_full().rounded_full().bg(bar))
                            } else {
                                d.child(
                                    div()
                                        .mt(sc(4.))
                                        .h(sc(3.))
                                        .w_full()
                                        .rounded_full()
                                        .bg(if p.dark { hsla(0., 0., 1., 0.16) } else { hsla(0., 0., 0., 0.12) })
                                        .child(div().h_full().rounded_full().bg(p.accent).w(relative(j.progress.clamp(0.0, 1.0)))),
                                )
                            }
                        }),
                );
            if paused {
                row = row
                    .child(small_btn(SharedString::from(format!("dlp-res-{id}")), "play", "Resume").on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        downloads::resume(id, cx)
                    }))
                    .child(small_btn(SharedString::from(format!("dlp-c-{id}")), "x", "Cancel").on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        downloads::cancel(id, cx)
                    }));
            } else if running {
                row = row.child(small_btn(SharedString::from(format!("dlp-c-{id}")), "x", "Cancel").on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    downloads::cancel(id, cx)
                }));
            } else {
                if let Some(pth) = done_path.clone() {
                    row = row.child(small_btn(SharedString::from(format!("dlp-f-{id}")), "folder-open", "Show in folder").on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        reveal_in_folder(&pth, cx);
                    }));
                    row = row.child(small_btn(SharedString::from(format!("dlp-d-{id}")), "trash-2", "Delete file").on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !crate::ui::animations_enabled() {
                            downloads::delete_file(id, cx);
                        } else {
                            this.removing_dl.entry(id).or_insert((std::time::Instant::now(), true));
                            cx.notify();
                        }
                    })));
                }
                row = row.child(small_btn(SharedString::from(format!("dlp-r-{id}")), "x", "Remove from list").on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !crate::ui::animations_enabled() {
                        downloads::remove(id, cx);
                    } else {
                        this.removing_dl.entry(id).or_insert((std::time::Instant::now(), false));
                        cx.notify();
                    }
                })));
            }
            if let Some((started, _)) = self.removing_dl.get(&id) {
                let ms = started.elapsed().as_secs_f32() * 1000.0;
                if ms < 220.0 {
                    let t1: f32 = (ms / 220.0).clamp(0.0, 1.0);
                    let e1 = 1.0 - (1.0 - t1).powi(3);
                    list = list.child(div().overflow_hidden().child(row.ml(px(-40.0 * e1)).opacity(1.0 - e1)));
                } else {
                    let t2: f32 = ((ms - 220.0) / 200.0).clamp(0.0, 1.0);
                    let e2 = 1.0 - (1.0 - t2).powi(3);
                    list = list.child(div().h(px(56.0 * (1.0 - e2))).overflow_hidden().opacity(0.));
                }
            } else {
                list = list.child(row);
            }
        }
        let footer_btn = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(sc(12.))
                .py(sc(6.))
                .rounded(sc(8.))
                .text_size(tc(14.))
                .whitespace_nowrap()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.accent)
                .cursor_pointer()
                .hover(move |st| st.bg(p.hover))
                .child(t(label))
        };
        let has_finished = jobs.iter().any(|j| !matches!(j.status, JobStatus::Running | JobStatus::Queued | JobStatus::Paused));
        let blur = store::settings_snapshot().sidebar_blur;
        let dlp_bg: Hsla = if !blur {
            p.surface2
        } else if p.dark {
            hsla(0., 0., 0.12, 0.58)
        } else {
            p.surface2.opacity(0.65)
        };
        let vp = window.viewport_size();
        const DLP_W: f32 = 400.0;
        let dlp_est_h = 48.0 + if jobs.is_empty() { 112.0 } else { (jobs.len().min(50) as f32 * 58.0 + 8.0).min(420.0) } + 49.0;
        let dlp_fx = (f32::from(vp.width) - 150.0 - DLP_W).max(8.0);
        let dlp_fy = 52.0_f32;
        let btn_b = self.dl_btn_bounds.get();
        let (ox, oy) = if f32::from(btn_b.size.width) > 1.0 {
            let c = btn_b.center();
            (f32::from(c.x), f32::from(c.y))
        } else {
            (dlp_fx + DLP_W - 20.0, 26.0)
        };
        let (dlp_x, dlp_y) = crate::ui::zoom_rect_origin(dlp_fx, dlp_fy, DLP_W, dlp_est_h, ox, oy, s);
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .when(self.dl_panel_zoom.is_open(), |d| {
                        d.child(
                            div().id("dlp-scrim").absolute().inset_0().occlude().on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.dl_panel_zoom.start_close();
                                    cx.notify();
                                }),
                            ),
                        )
                    })
                    .child(
                        div()
                            .id("dlp")
                            .when(self.dl_panel_zoom.is_open(), |d| d.occlude())
                            .relative()
                            .overflow_hidden()
                            .absolute()
                            .top(px(dlp_y))
                            .left(px(dlp_x))
                            .w(sc(DLP_W))
                            .when(is_anim, |d| d.h(sc(dlp_est_h)))
                            .opacity(dlp_op)
                            .rounded(sc(12.))
                            .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), dlp_bg)))
                            .when(!blur, |d| d.bg(p.surface2).border_1().border_color(p.border))
                            .shadow_2xl()
                            .child(
                                div()
                                    .relative()
                                    .rounded(sc(12.))
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .px(sc(16.))
                                            .pt(sc(12.))
                                            .pb(sc(8.))
                                            .child(div().text_size(tc(16.)).whitespace_nowrap().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Downloads")))
                                            .when(has_finished, |d| {
                                                d.child(footer_btn("dlp-clear", "Clear list").on_click(cx.listener(|this, _, _, cx| {
                                                    if !crate::ui::animations_enabled() {
                                                        downloads::clear_history(cx);
                                                    } else {
                                                        let now = std::time::Instant::now();
                                                        if let Some(g) = cx.try_global::<downloads::Downloads>() {
                                                            for j in g.jobs.lock().iter() {
                                                                if !matches!(j.status, JobStatus::Running | JobStatus::Queued | JobStatus::Paused) {
                                                                    this.removing_dl.entry(j.id).or_insert((now, false));
                                                                }
                                                            }
                                                        }
                                                        cx.notify();
                                                    }
                                                })))
                                            }),
                                    )
                                    .child(crate::ui::widgets::nested_scroll_with_bar("dlp-list-wrap", &self.dlp_scroll, list, window))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_start()
                                            .px(sc(8.))
                                            .py(sc(8.))
                                            .border_t_1()
                                            .border_color(p.border)
                                            .child(footer_btn("dlp-page", "Open downloads page").on_click(cx.listener(|this, _, window, cx| {
                                                this.dl_panel_zoom.start_close();
                                                this.go(Route::Downloads, window, cx)
                                            }))),
                                    ),
                            ),
                    ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    // ───── keyboard ─────

    fn capture_fullscreen_escape(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key == "escape"
            && cx.global::<UiState>().fullscreen
            && !self.dl_panel
            && self.dialog.is_none()
            && cx.global::<OpenMenu>().0.is_none()
        {
            exit_fullscreen(window, cx);
            cx.stop_propagation();
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if shortcut_key(&ev.keystroke.key) != "space" || !std::mem::take(&mut self.space_down) {
            return;
        }
        player(cx).update(cx, |pl, cx| {
            if pl.boost.is_some() {
                pl.end_boost();
            } else {
                pl.toggle_pause_with_feedback(cx);
            }
            cx.notify();
        });
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let search_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        let dialog_focused = self.dialog_input.read(cx).focus_handle(cx).is_focused(window);
        let k = shortcut_key(&ev.keystroke.key);
        let m = &ev.keystroke.modifiers;
        if k == "f5" || (m.control && k == "r" && !search_focused && !dialog_focused) {
            self.refresh(window, cx);
            return;
        }
        // tabs: Ctrl+T new, Ctrl+W close, Ctrl+Tab / Ctrl+Shift+Tab next / previous, Ctrl+1..9 pick
        if m.control && !m.alt {
            match k {
                "t" if !m.shift => {
                    self.new_tab(Route::Home, true, window, cx);
                    return;
                }
                "w" if !m.shift && self.tabs.len() > 1 => {
                    self.close_tab(self.active_tab, window, cx);
                    return;
                }
                "tab" => {
                    self.cycle_tab(if m.shift { -1 } else { 1 }, window, cx);
                    return;
                }
                "pageup" | "pagedown" if self.tabs.len() > 1 => {
                    self.cycle_tab(if k == "pageup" { -1 } else { 1 }, window, cx);
                    return;
                }
                d if self.tabs.len() > 1 && matches!(d, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9") => {
                    let n: usize = d.parse().unwrap_or(1);
                    // Ctrl+9 is the last tab, as in browsers
                    let i = if n == 9 { self.tabs.len() - 1 } else { (n - 1).min(self.tabs.len() - 1) };
                    self.switch_tab(i, window, cx);
                    return;
                }
                _ => {}
            }
        }
        if k == "escape" && self.dl_panel && self.dl_panel_zoom.is_open() {
            self.dl_panel_zoom.start_close();
            cx.notify();
            return;
        }
        if k == "escape" {
            if self.dialog.is_some() {
                self.dialog = None;
                cx.notify();
                return;
            }
            if cx.global::<OpenMenu>().0.is_some() {
                close_menu_animated(cx);
                cx.set_global(MenuTag(None));
                cx.notify();
                return;
            }
            // the player's gear menu, like youtube.com: Esc closes it and stays on the video
            if self.main_view.update(cx, |v, cx| v.close_menu(cx)) || self.mini_view.update(cx, |v, cx| v.close_menu(cx)) {
                cx.notify();
                return;
            }
            // an open menu drawer closes before Esc goes back a page
            if self.drawer_open {
                self.close_drawer(cx);
                return;
            }
            if search_focused {
                self.show_suggestions = false;
                window.focus(&self.focus, cx);
                cx.notify();
                return;
            }
            if !dialog_focused && !self.history.is_empty() {
                self.back(window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if search_focused || dialog_focused {
            if search_focused && (k == "down" || k == "up") {
                let n = self.all_suggestions().len();
                if n > 0 {
                    self.sel_suggestion = Some(match (self.sel_suggestion, k) {
                        (None, "down") => 0,
                        (None, _) => n - 1,
                        (Some(i), "down") => (i + 1) % n,
                        (Some(i), _) => (i + n - 1) % n,
                    });
                    cx.notify();
                }
            }
            return;
        }
        if m.alt && k == "left" {
            self.back(window, cx);
            return;
        }
        if m.alt && k == "right" {
            self.forward(window, cx);
            return;
        }
        if m.control && (k == "l" || k == "k") || k == "/" {
            let fh = self.search.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            return;
        }
        // Ctrl+Left / Ctrl+Right: previous / next chapter (not while typing)
        if m.control && !m.shift && (k == "left" || k == "right") && window.focused(cx).map(|f| f == self.focus).unwrap_or(true) {
            let p = player(cx);
            if p.read(cx).video.is_some() {
                p.update(cx, |pl: &mut Player, cx| {
                    if pl.seek_chapter(if k == "right" { 1 } else { -1 }) {
                        cx.notify();
                    }
                });
            }
            return;
        }
        if m.control || m.platform || m.alt {
            return;
        }
        if matches!(self.route, Route::Shorts(_)) {
            if let Some(page) = self.page.clone().downcast::<shorts::ShortsPage>().ok() {
                if k == "down" || k == "up" {
                    page.update(cx, |s, cx| s.step(if k == "down" { 1 } else { -1 }, cx));
                    return;
                }
            }
        }
        // typing in a text field (chat, filters, channel search...) isn't a shortcut
        if window.focused(cx).map(|f| f != self.focus).unwrap_or(false) {
            return;
        }
        // scrolling from the keyboard: PageUp/PageDown everywhere; the arrows,
        // Home/End and Space too on pages without a big player (on the watch page
        // they seek, change the volume and pause)
        let watching = matches!(self.route, Route::Watch { .. } | Route::Shorts(_));
        let scroll_key = matches!(k, "pageup" | "pagedown")
            || (!watching && matches!(k, "up" | "down" | "home" | "end"))
            || (!watching && k == "space" && player(cx).read(cx).video.is_none());
        if scroll_key && crate::ui::widgets::scroll_page_key(k, m.shift, window) {
            return;
        }
        let p = player(cx);
        if p.read(cx).video.is_none() {
            return;
        }
        let step = store::settings_snapshot().seek_step;
        let playback_key = match ev.keystroke.key_char.as_deref() {
            Some(key @ ("-" | "+" | "<" | ">")) => key,
            _ => k,
        };
        let held = ev.is_held;
        if k == "space" {
            self.space_down = true;
        }
        let is_watch = matches!(self.route, Route::Watch { .. });
        let handled = p.update(cx, |pl: &mut Player, cx| {
            let handled = match (playback_key, m.shift) {
                ("space", _) => {
                    // acted on at release (tap) or while held (2x)
                    if held && is_watch && !pl.paused {
                        pl.start_boost(cx);
                        cx.notify();
                    }
                    true
                }
                ("k", false) => {
                    pl.toggle_pause_with_feedback(cx);
                    true
                }
                ("i", true) => {
                    pl.show_stats = !pl.show_stats;
                    cx.notify();
                    true
                }
                ("j", false) => {
                    pl.seek_by_with_feedback(-10.0, cx);
                    true
                }
                ("l", false) => {
                    pl.seek_by_with_feedback(10.0, cx);
                    true
                }
                ("left" | "right", _) => {
                    pl.seek_by_with_feedback(if k == "left" { -step } else { step }, cx);
                    true
                }
                ("up" | "down", _) => {
                    let delta = if k == "up" { 5.0 } else { -5.0 };
                    pl.set_volume(pl.volume + delta);
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                    true
                }
                ("m", false) => {
                    pl.toggle_mute_with_feedback(cx);
                    true
                }
                ("c", false) => {
                    pl.toggle_captions(cx);
                    true
                }
                (",", false) if pl.paused => {
                    pl.frame_step(false);
                    true
                }
                (".", false) if pl.paused => {
                    pl.frame_step(true);
                    true
                }
                ("," | "." | "=", true) | ("<" | ">" | "-" | "+", _) => {
                    // shown over the video, like youtube.com, not as a toast
                    pl.step_speed_with_feedback(matches!(playback_key, "." | "=" | ">" | "+"), cx);
                    true
                }
                ("home", _) => {
                    pl.seek_to(0.0);
                    true
                }
                ("end", _) => {
                    let d = pl.duration;
                    pl.seek_to(d - 1.0);
                    true
                }
                (d, false) if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit()) => {
                    let n: f64 = d.parse().unwrap();
                    let dur = pl.duration;
                    pl.seek_interactive(dur * n / 10.0);
                    true
                }
                ("a", false) => {
                    let a = !pl.audio_only;
                    pl.set_audio_only(a, cx);
                    true
                }
                // aspect ratio: Original, Auto, Zoom to fill, Stretch, 21:9...
                ("z", false) => {
                    let next = crate::player::aspect::next_mode(&store::settings_snapshot().aspect_mode);
                    crate::player::view::set_aspect_mode(next, cx);
                    crate::ui::toast(cx, tf!("Aspect ratio: {0}", t(crate::player::aspect::label(next))));
                    true
                }
                _ => false,
            };
            cx.notify();
            handled
        });
        if handled {
            return;
        }
        match (k, m.shift) {
            ("f", false) => toggle_fullscreen(window, cx),
            ("'", _) => toggle_windowed_fullscreen(window, cx),
            ("t", false) => toggle_theater_mode(cx),
            ("i", false) => {
                if matches!(self.route, Route::Watch { .. }) {
                    exit_fullscreen(window, cx);
                    crate::ui::pip::open(cx);
                } else if matches!(self.route, Route::Shorts(_)) {
                    exit_fullscreen(window, cx);
                    self.leave_to_mini_player(window, cx);
                } else if let Some(v) = p.read(cx).video.clone() {
                    let route = if v.is_short && !store::settings_snapshot().shorts_in_player {
                        Route::Shorts(Some(v.id))
                    } else {
                        Route::Watch { id: v.id, playlist: None, start: None }
                    };
                    self.go(route, window, cx);
                }
            }
            ("n", true) => play_next(window, cx),
            ("p", true) => play_previous(window, cx),
            _ => {}
        }
    }

    // ───── chrome ─────

    fn render_topbar(&mut self, transparent: bool, sidebar_visible: bool, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(&self.search, "Search or paste a YouTube link", window, cx);
        let p = pal(cx);
        let can_back = !self.history.is_empty();
        let can_forward = !self.forward.is_empty();
        let suggestions = if self.show_suggestions { self.all_suggestions() } else { Vec::new() };
        let hist: std::collections::HashSet<String> = self.history_suggestions.iter().cloned().collect();
        let sel = self.sel_suggestion;
        let maximized = window.is_maximized();
        // a narrow window drops the extras first, so the search box and the window's own
        // buttons always fit (they used to be pushed off the right edge)
        let width = window.viewport_size().width;
        let rem = window.rem_size();
        let roomy = width >= rem * 62.5;
        let scale = store::settings_snapshot().ui_scale.clamp(0.75, 1.5);
        let search_bg: Hsla = if transparent {
            if p.dark { hsla(0., 0., 0.14, 0.5) } else { hsla(0., 0., 1., 0.5) }
        } else if p.dark {
            rgb(0x121212).into()
        } else {
            p.bg
        };
        let search_btn_bg: Hsla = if transparent {
            if p.dark { hsla(0., 0., 0.22, 0.5) } else { hsla(0., 0., 0.92, 0.5) }
        } else {
            p.chip
        };
        let nav_hover: Hsla = if p.dark { hsla(0., 0., 0.48, 0.55) } else { hsla(0., 0., 0.85, 0.55) };
        let nav_active: Hsla = if p.dark { hsla(0., 0., 0.56, 0.6) } else { hsla(0., 0., 0.78, 0.6) };
        let nav_btn = |id: &'static str, name: &'static str| {
            let grp = SharedString::from(format!("nav-g-{id}"));
            div()
                .id(id)
                .group(grp.clone())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(34.))
                .h(px(38.))
                .cursor_pointer()
                .child(
                    div()
                        .id(SharedString::from(format!("nav-i-{id}")))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(30.))
                        .rounded(px(9.))
                        .group_hover(grp, move |s| s.bg(nav_hover))
                        .active(move |s| s.bg(nav_active))
                        .child(icon(name).size(px(18.)).text_color(p.text)),
                )
        };
        let _ = search_btn_bg;
        let bar = div()
            .id("topbar")
            .flex()
            .flex_none()
            .items_center()
            .h(px(56.))
            .bg(if transparent { hsla(0., 0., 0., 0.) } else { p.bg })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .pl_4()
                            .gap_0p5()
                            .when(!sidebar_visible, |d| {
                                d.child(
                                    div()
                                        .id("menu")
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .size(px(36.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .tooltip(sidebar_tooltip("Open sidebar", None))
                                        .child(crate::ui::logo(px(22. * scale), cx))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if this.menu_is_drawer(window) {
                                                if this.drawer_open {
                                                    this.close_drawer(cx);
                                                } else {
                                                    this.drawer_closing = false;
                                                    this.drawer_open = true;
                                                }
                                            } else {
                                                this.sidebar_animate = true;
                                                let ui = cx.global_mut::<UiState>();
                                                ui.sidebar_open ^= true;
                                                store::kv_set_async("sidebar_open", &ui.sidebar_open.to_string());
                                            }
                                            cx.refresh_windows();
                                        })),
                                )
                            })
                            .child(
                                nav_btn("back", "arrow-left")
                                    .when(!can_back, |d| d.opacity(0.35))
                                    .tooltip(sidebar_tooltip("Back", None))
                                    .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                            )
                            .when(can_forward, |d| {
                                d.child(
                                    nav_btn("forward", "arrow-right")
                                        .tooltip(sidebar_tooltip("Forward", None))
                                        .on_click(cx.listener(|this, _, window, cx| this.forward(window, cx))),
                                )
                            })
                            .when(roomy, |d| {
                                d.child(
                                    nav_btn("refresh", "rotate-cw")
                                        .tooltip(sidebar_tooltip("Refresh", None))
                                        .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                                )
                            }),
                    )
                    // Native caption hit testing must leave the controls clickable.
                    .child(drag_gap("drag-l").flex_1().min_w(px(8.))),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    // Centered squircle search bar with clear and search buttons inside
                    .flex_shrink(1.)
                    .min_w(px(160.))
                    .w(px(640.))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .h_10()
                            .items_center()
                            .gap_1()
                            .pl_1p5()
                            .pr_1()
                            .rounded(px(12.))
                            .bg(search_bg)
                            .child(div().flex_1().min_w_0().child(Input::new(&self.search).appearance(false).cleanable(false)))
                            .when(!self.search.read(cx).value().is_empty(), |d| {
                                d.child(
                                    div()
                                        .id("search-clear")
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .size(px(32.))
                                        .rounded(px(8.))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(nav_hover))
                                        .active(move |s| s.bg(nav_active))
                                        .child(icon("x").size(px(16.)).text_color(p.text2))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.search.update(cx, |s, cx| s.set_value("", window, cx));
                                            this.suggestions.clear();
                                            this.show_suggestions = false;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .id("search-btn")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .size(px(32.))
                                    .rounded(px(8.))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(nav_hover))
                                    .active(move |s| s.bg(nav_active))
                                    .child(icon("search").size(px(18.)).text_color(p.text))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let q = this.search.read(cx).value().to_string();
                                        this.submit_search(q, window, cx);
                                    })),
                            ),
                    )
                    .when(!suggestions.is_empty(), |d| {
                        let sug_blur = store::settings_snapshot().sidebar_blur;
                        let sug_bg: Hsla = if !sug_blur {
                            p.surface2
                        } else if p.dark {
                            hsla(0., 0., 0.12, 0.60)
                        } else {
                            p.surface2.opacity(0.60)
                        };
                        d.child(
                            deferred(
                                div()
                                    .id("suggestions")
                                    .when(cfg!(target_os = "linux"), |d| d.occlude())
                                    .relative()
                                    .overflow_hidden()
                                    .absolute()
                                    .top(px(44.))
                                    .left_0()
                                    .right_0()
                                    .rounded(px(12.))
                                    .when(sug_blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), sug_bg)))
                                    .when(!sug_blur, |d| d.bg(p.surface2))
                                    .shadow_lg()
                                    .child(
                                        div()
                                            .relative()
                                            .rounded(px(12.))
                                            .py_1p5()
                                            .children(suggestions.into_iter().enumerate().map(|(i, s)| {
                                                let is_hist = hist.contains(&s);
                                                let s2 = s.clone();
                                                let s3 = s.clone();
                                                div()
                                                    .id(SharedString::from(format!("sug-{i}")))
                                                    .flex()
                                                    .items_center()
                                                    .gap_3()
                                                    .mx_1p5()
                                                    .pl_2p5()
                                                    .pr_1()
                                                    .h(px(34.))
                                                    .rounded(px(8.))
                                                    .cursor_pointer()
                                                    .when(sel == Some(i), |d| d.bg(nav_hover))
                                                    .hover(move |st| st.bg(nav_hover))
                                                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                                        this.submit_search(s2.clone(), window, cx);
                                                    }))
                                                    .child(icon(if is_hist { "history" } else { "search" }).size(px(16.)).flex_none().text_color(p.text2))
                                                    .child(div().flex_1().min_w_0().truncate().whitespace_nowrap().text_sm().text_color(p.text).font_weight(FontWeight::MEDIUM).child(s))
                                                    .when(is_hist, |d| {
                                                        d.child(
                                                            div()
                                                                .id(SharedString::from(format!("sugx-{i}")))
                                                                .flex()
                                                                .flex_none()
                                                                .items_center()
                                                                .justify_center()
                                                                .h(px(26.))
                                                                .px_2()
                                                                .rounded(px(6.))
                                                                .text_xs()
                                                                .whitespace_nowrap()
                                                                .text_color(p.accent)
                                                                .hover(move |st| st.bg(nav_hover))
                                                                .active(move |st| st.bg(nav_active))
                                                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    store::search_history_remove(&s3);
                                                                    let q = this.search.read(cx).value().to_string();
                                                                    this.update_suggestions(q, cx);
                                                                }))
                                                                .child(t("Remove")),
                                                        )
                                                    })
                                            })),
                                    ),
                            )
                            .with_priority(2),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .child(drag_gap("drag-r").flex_1().min_w(px(8.)))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1()
                            .child(self.render_dl_button(window, cx))
                            .child(drag_gap("drag-c").w_3())
                            .child(window_controls(maximized, cx)),
                    ),
            );
        #[cfg(target_os = "linux")]
        let bar = super::topbar_drag::wrap(bar, self.search.clone(), window, cx);
        bar
    }

    fn sync_account_playlists(&mut self, cx: &mut Context<Self>) {
        let session = auth::session_identity();
        let unchanged = match (&self.yt_playlist_session, &session) {
            (Some(old), Some(new)) => std::sync::Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        self.yt_playlists = None;
        self.favorite_membership = None;
        self.yt_playlist_session = session.clone();
        let Some(session) = session else { return };
        cx.spawn(async move |this, cx| {
            let list = blocking(auth::my_playlists).await.unwrap_or_default();
            let _ = this.update(cx, |a, cx| {
                if auth::is_current_session(&session) {
                    a.yt_playlists = Some(list);
                    cx.notify();
                }
            });
        }).detach();
    }

    fn sync_favorite_membership(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else {
            self.favorite_membership = None;
            self.yt_membership_for = None;
            return;
        };
        // tick the YouTube playlists that already hold the video, also when it was
        // added on youtube.com (#336)
        if self.yt_playlists.is_some() && self.yt_membership_for.as_deref() != Some(video.id.as_str()) {
            if let Some(session) = self.yt_playlist_session.clone() {
                let vid = video.id.clone();
                self.yt_membership_for = Some(vid.clone());
                cx.spawn(async move |this, cx| {
                    let (account, video) = (session.clone(), vid.clone());
                    let found = blocking(move || auth::playlists_containing(&account, &video)).await.unwrap_or_default();
                    let _ = this.update(cx, |a, cx| {
                        if !auth::is_current_session(&session) {
                            return;
                        }
                        for (playlist, contains) in found {
                            // a choice made in the dialog meanwhile wins
                            a.yt_saved.entry((playlist, vid.clone())).or_insert((contains, false));
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else { return };
        let Some(playlist) = self.yt_playlists.as_deref().and_then(account_favorites) else { return };
        if self.favorite_membership.as_ref().is_none_or(|favorite| favorite.video != video.id || favorite.playlist != playlist.id) {
            self.update_favorite_membership(None, cx);
        }
    }

    fn update_favorite_membership(&mut self, save: Option<bool>, cx: &mut Context<Self>) {
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else { return };
        let Some(playlist) = self.yt_playlists.as_deref().and_then(account_favorites) else { return };
        let Some(session) = self.yt_playlist_session.clone() else { return };
        let (playlist, video) = (playlist.id.clone(), video.id.clone());
        let request = std::sync::Arc::new(());
        self.favorite_membership = Some(FavoriteMembership {
            playlist: playlist.clone(),
            video: video.clone(),
            contains: save.map(|value| !value),
            pending: true,
            request: request.clone(),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (pid, vid, account) = (playlist.clone(), video.clone(), session.clone());
            let result = blocking(move || match save {
                Some(saved) => auth::set_account_playlist_saved(&account, &pid, &vid, saved).map(|()| saved),
                None => auth::account_playlist_contains(&account, &pid, &vid),
            }).await;
            let _ = this.update(cx, |a, cx| {
                if !auth::is_current_session(&session) { return; }
                let Some(favorite) = a.favorite_membership.as_mut().filter(|f| std::sync::Arc::ptr_eq(&f.request, &request)) else { return; };
                favorite.pending = false;
                match result {
                    Ok(saved) => {
                        favorite.contains = Some(saved);
                        if save.is_some() {
                            toast(cx, t(if saved { "Added to YouTube Favorites" } else { "Removed from YouTube Favorites" }));
                        }
                    }
                    Err(_) if save.is_some() => toast(cx, t("Couldn't update YouTube Favorites")),
                    Err(_) => {}
                }
                cx.notify();
            });
        }).detach();
    }

    /// The sidebar's lists, read from the database only after something was written
    /// (the sidebar is drawn on every shell render).
    fn sidebar_data(&mut self) -> SidebarData {
        let key = store::generation();
        match &self.sidebar_cache {
            Some(c) if c.key == key => c.clone(),
            _ => {
                let d = SidebarData {
                    key,
                    playlists: store::playlists().into_iter().filter(|p| p.protected).collect(),
                    subs: store::subscriptions(),
                };
                self.sidebar_cache = Some(d.clone());
                d
            }
        }
    }

    fn open_route_click(route: Route, cx: &mut Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, window, cx| {
            if window.modifiers().secondary(cx) {
                this.new_tab(route.clone(), false, window, cx);
            } else {
                this.go(route.clone(), window, cx);
            }
        })
    }

    fn middle_click_new_tab(route: Route, cx: &mut Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &ClickEvent, window, cx| {
            if let ClickEvent::Mouse(click) = event {
                if click.down.button == MouseButton::Middle && click.up.button == MouseButton::Middle {
                    cx.stop_propagation();
                    this.new_tab(route.clone(), false, window, cx);
                }
            }
        })
    }

    fn bind_sidebar_nav(el: Stateful<Div>, route: Route, unsub: Option<(String, String)>, cx: &mut Context<Self>) -> Stateful<Div> {
        let menu_route = route.clone();
        el.on_click(Self::open_route_click(route.clone(), cx))
            .on_aux_click(Self::middle_click_new_tab(route, cx))
            .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let r = menu_route.clone();
                let mut items = vec![MenuItem::new("app-window", t("Open in new tab"), move |window, cx| {
                    open_in_new_tab(r.clone(), false, window, cx);
                })];
                if let Some((cid, name)) = unsub.clone() {
                    items.push(MenuItem::new("user-minus", t("Unsubscribe"), move |_, cx| {
                        store::unsubscribe(&cid);
                        crate::ui::cards::sync_subscription(cid.clone(), false, cx);
                        toast(cx, tf!("Unsubscribed from {0}", name));
                        cx.refresh_windows();
                    }));
                }
                open_menu(ev.position, items, window, cx);
            })
    }

    /// The menu slides over the page, instead of sitting beside it, on watch pages and
    /// in narrow windows.
    fn menu_is_drawer(&self, window: &Window) -> bool {
        matches!(self.route, Route::Watch { .. }) || window.viewport_size().width < px(RAIL_BELOW)
    }

    /// The full menu, or the compact rail of the main destinations.
    fn render_sidebar(&mut self, full: bool, in_drawer: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let route = self.route.clone();
        let s = store::settings_snapshot();
        let scale = s.ui_scale.clamp(0.75, 1.5);
        let s_rem = |n: f32| rems(n / 16.0);
        let blur = s.sidebar_blur;
        let has_amb = in_drawer && blur && player(cx).read(cx).ambient_frame.is_some();
        let side_bg: Hsla = if !in_drawer {
            hsla(0., 0., 0., 0.)
        } else if has_amb {
            if p.dark { hsla(0., 0., 0.125, 0.70) } else { p.surface.opacity(0.70) }
        } else if p.dark {
            rgb(0x202020).into()
        } else {
            p.surface
        };
        let row_sel: Hsla = if p.dark { hsla(0., 0., 0.192, 0.80) } else { p.chip };
        let row_hover: Hsla = if p.dark { hsla(0., 0., 0.192, 0.55) } else { p.hover };
        let ind_color: Hsla = p.accent;
        let incognito = crate::incognito::active();

        let ms_icon = |name: &str, active: bool| -> AnyElement {
            let path = if active { format!("ms-{name}-fill") } else { format!("ms-{name}") };
            icon(&path).size(s_rem(20.)).text_color(p.text).into_any_element()
        };
        let indicator = |active: bool| -> AnyElement {
            if !active {
                return div().w(s_rem(3.)).h(s_rem(14.)).flex_none().into_any_element();
            }
            div().w(s_rem(3.)).h(s_rem(14.)).rounded_r(s_rem(3.)).bg(ind_color).flex_none().into_any_element()
        };

        if !full {
            // compact rail
            let rail = |id: &'static str, ic: &'static str, label: &'static str, r: Route, active: bool, cx: &mut Context<Self>| {
                Self::bind_sidebar_nav(
                    div()
                        .id(id)
                        .relative()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(s_rem(5.))
                        .py(s_rem(10.))
                        .w_full()
                        .px(s_rem(4.))
                        .rounded(s_rem(6.))
                        .cursor_pointer()
                        .when(active, |d| d.bg(row_sel))
                        .hover(move |st| st.bg(row_hover))
                        .when(active, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .bottom_0()
                                    .my_auto()
                                    .w(s_rem(3.))
                                    .h(s_rem(14.))
                                    .rounded_r(s_rem(3.))
                                    .bg(ind_color),
                            )
                        })
                        .child(ms_icon(ic, active))
                        .child(div().w_full().truncate().text_center().text_size(s_rem(10.)).text_color(p.text).child(t(label).to_string())),
                    r,
                    None,
                    cx,
                )
            };
            let mini_user = if incognito {
                div()
                    .id("r-user")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(s_rem(36.))
                    .rounded(px(10.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(move |st| st.bg(row_hover))
                    .tooltip(sidebar_tooltip("You're incognito", None))
                    .child(icon("incognito").size(s_rem(20.)).text_color(p.text))
                    .on_click(|ev, window, cx| Self::open_incognito_menu(ev.position(), window, cx))
                    .into_any_element()
            } else if !crate::api::auth::signed_in() {
                div()
                    .id("r-user")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(s_rem(36.))
                    .rounded(px(10.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(move |st| st.bg(row_hover))
                    .tooltip(sidebar_tooltip("Sign in", None))
                    .child(ms_icon("circle-user", false))
                    .on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx)))
                    .into_any_element()
            } else {
                let acc = crate::api::auth::account().unwrap_or_default();
                let name = acc.name.clone();
                div()
                    .id("r-user")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(s_rem(36.))
                    .rounded(px(10.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(move |st| st.bg(row_hover))
                    .tooltip(move |_, cx| cx.new(|_| SidebarTooltip { title: name.clone(), shortcut: None, max_w: None }).into())
                    .child(crate::ui::avatar(acc.avatar.as_deref(), px(26. * scale), &acc.name, cx))
                    .on_click(move |ev, window, cx| Self::open_signed_in_menu(acc.clone(), ev.position(), window, cx))
                    .into_any_element()
            };
            let settings_active = route == Route::Settings;
            let mini_settings = Self::bind_sidebar_nav(
                div()
                    .id("r-set")
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(s_rem(36.))
                    .rounded(s_rem(6.))
                    .cursor_pointer()
                    .when(settings_active, |d| d.bg(row_sel))
                    .hover(move |st| st.bg(row_hover))
                    .when(settings_active, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .my_auto()
                                .w(s_rem(3.))
                                .h(s_rem(14.))
                                .rounded_r(s_rem(3.))
                                .bg(ind_color),
                        )
                    })
                    .tooltip(sidebar_tooltip("Settings", None))
                    .child(ms_icon("settings", settings_active)),
                Route::Settings,
                None,
                cx,
            );
            let mini_panel = div()
                .flex()
                .flex_col()
                .flex_none()
                .w(s_rem(68.))
                .h_full()
                .overflow_hidden()
                .bg(side_bg)
                .px(s_rem(6.))
                .pt(s_rem(10.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .gap(s_rem(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .pb(s_rem(6.))
                                .child(
                                    div()
                                        .id("r-open")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(s_rem(34.))
                                        .rounded(s_rem(6.))
                                        .cursor_pointer()
                                        .tooltip(sidebar_tooltip("Open sidebar", None))
                                        .child(crate::ui::logo(px(22. * scale), cx))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar_animate = true;
                                            let ui = cx.global_mut::<UiState>();
                                            ui.sidebar_open = true;
                                            store::kv_set_async("sidebar_open", "true");
                                            cx.refresh_windows();
                                        })),
                                ),
                        )
                        .child(rail("r-home", "house", "Home", Route::Home, route == Route::Home, cx))
                        .when(!s.hide_shorts, |d| d.child(rail("r-shorts", "zap", "Shorts", Route::Shorts(None), matches!(route, Route::Shorts(_)), cx)))
                        .child(rail("r-subs", "tv", "Subscriptions", Route::Subscriptions, route == Route::Subscriptions, cx))
                        .child(rail("r-you", "circle-user", "You", Route::Library, route == Route::Library, cx))
                        .child(rail("r-dl", "download", "Downloads", Route::Downloads, route == Route::Downloads, cx)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .items_center()
                        .gap(s_rem(4.))
                        .pb(s_rem(10.))
                        .child(mini_settings)
                        .child(mini_user),
                );
            return if self.sidebar_animate {
                mini_panel
                    .with_animation(
                        "sidebar-collapse",
                        Animation::new(std::time::Duration::from_millis(200)).with_easing(ease_out_quint()),
                        move |d, t| d.w(s_rem(220. - (220. - 68.) * t)),
                    )
                    .into_any_element()
            } else {
                mini_panel.into_any_element()
            };
        }

        let row = |id: SharedString, lead: AnyElement, label: String, active: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(s_rem(8.))
                .h(s_rem(34.))
                .pr(s_rem(10.))
                .rounded(s_rem(6.))
                .cursor_pointer()
                .text_size(s_rem(14.))
                .text_color(p.text)
                .when(active, |d| d.bg(row_sel).font_weight(FontWeight::MEDIUM))
                .hover(move |st| st.bg(row_hover))
                .child(indicator(active))
                .child(div().flex().flex_none().items_center().justify_center().size(s_rem(20.)).child(lead))
                .child(div().flex_1().min_w_0().truncate().child(label))
        };
        let entry = |id: &'static str, name: &'static str, label: &str, r: Route, active: bool, cx: &mut Context<Self>| {
            Self::bind_sidebar_nav(row(id.into(), ms_icon(name, active), t(label).to_string(), active), r, None, cx)
        };
        let heading = |title: &str| {
            div()
                .flex()
                .items_center()
                .gap(s_rem(6.))
                .h(s_rem(28.))
                .px(s_rem(8.))
                .rounded(s_rem(6.))
                .text_size(s_rem(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text)
                .child(div().line_height(relative(1.0)).pb(s_rem(1.)).child(t(title).to_string()))
        };

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(s_rem(48.))
            .px(s_rem(10.))
            .child(
                Self::bind_sidebar_nav(
                    div()
                        .id("s-brand-home")
                        .flex()
                        .items_center()
                        .gap(s_rem(8.))
                        .pl(s_rem(10.))
                        .pr(s_rem(4.))
                        .py(s_rem(4.))
                        .rounded(s_rem(6.))
                        .cursor_pointer()
                        .child(crate::ui::logo(px(22. * scale), cx))
                        .child(div().text_size(s_rem(16.)).font_weight(FontWeight::BOLD).text_color(p.text).child("Rova")),
                    Route::Home,
                    None,
                    cx,
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(s_rem(2.))
                    .child(
                        div()
                            .id("s-new-tab")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(s_rem(30.))
                            .rounded(s_rem(6.))
                            .cursor_pointer()
                            .hover(move |st| st.bg(row_hover))
                            .tooltip(sidebar_tooltip("New tab", Some("Ctrl+T")))
                            .child(icon("ms-plus").size(s_rem(20.)).text_color(p.text))
                            .on_click(cx.listener(|this, _, window, cx| this.new_tab(Route::Home, true, window, cx))),
                    )
                    .child(
                        div()
                            .id("s-close-sidebar")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(s_rem(30.))
                            .rounded(s_rem(6.))
                            .cursor_pointer()
                            .hover(move |st| st.bg(row_hover))
                            .tooltip(sidebar_tooltip("Close sidebar", None))
                            .child(icon("ms-panel-left").size(s_rem(20.)).text_color(p.text))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.drawer_open {
                                    this.close_drawer(cx);
                                } else {
                                    this.sidebar_animate = true;
                                    let ui = cx.global_mut::<UiState>();
                                    ui.sidebar_open = false;
                                    store::kv_set_async("sidebar_open", "false");
                                    cx.refresh_windows();
                                }
                            })),
                    ),
            );

        let mut col = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .size_full()
            .px(s_rem(10.))
            .pb(s_rem(20.))
            .gap(s_rem(2.))
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .child(entry("s-home", "house", "Home", Route::Home, route == Route::Home, cx))
            .when(!s.hide_shorts, |d| d.child(entry("s-shorts", "zap", "Shorts", Route::Shorts(None), matches!(route, Route::Shorts(_)), cx)));

        let SidebarData { playlists, subs, .. } = if incognito {
            SidebarData { key: 0, playlists: Vec::new(), subs: Vec::new() }
        } else {
            self.sidebar_data()
        };
        if !subs.is_empty() {
            const SHOWN: usize = 7;
            col = col.child(
                div()
                    .mt(s_rem(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .pr(s_rem(4.))
                    .child(Self::bind_sidebar_nav(
                        heading("Subscriptions")
                            .id("s-subs-head")
                            .cursor_pointer()
                            .hover(move |st| st.bg(row_hover))
                            .child(icon("ms-chevron-right").size(s_rem(16.)).text_color(p.text)),
                        Route::Subscriptions,
                        None,
                        cx,
                    ))
                    .child(Self::bind_sidebar_nav(
                        div()
                            .id("s-manage")
                            .px(s_rem(8.))
                            .py(s_rem(4.))
                            .rounded(s_rem(6.))
                            .text_size(s_rem(12.))
                            .text_color(p.text2)
                            .cursor_pointer()
                            .hover(move |st| st.bg(row_hover).text_color(p.text))
                            .child(t("Manage")),
                        Route::Channels,
                        None,
                        cx,
                    )),
            );
            let n = if self.subs_expanded { subs.len() } else { subs.len().min(SHOWN) };
            for sub in subs.iter().take(n) {
                let cid = sub.channel_id.clone();
                let active = route == Route::Channel(cid.clone());
                let row_id = format!("s-sub-{}", sub.channel_id);
                col = col.child(Self::bind_sidebar_nav(
                    row(
                        SharedString::from(row_id),
                        avatar(sub.avatar.as_deref(), px(20. * scale), &sub.name, cx),
                        sub.name.clone(),
                        active,
                    )
                    .h(s_rem(36.)),
                    Route::Channel(cid.clone()),
                    Some((cid, sub.name.clone())),
                    cx,
                ));
            }
            if subs.len() > SHOWN {
                let expanded = self.subs_expanded;
                col = col.child(
                    row(
                        "s-subs-more".into(),
                        icon(if expanded { "ms-chevron-up" } else { "ms-chevron-down" })
                            .size(s_rem(20.))
                            .text_color(p.text)
                            .into_any_element(),
                        if expanded { t("Show fewer").into() } else { t("Show all channels").into() },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.subs_expanded ^= true;
                        cx.notify();
                    })),
                );
            }
        }

        col = col
            .child(
                div().mt(s_rem(10.)).flex().items_center().child(Self::bind_sidebar_nav(
                    heading("You").id("s-you").cursor_pointer().hover(move |st| st.bg(row_hover)).child(icon("ms-chevron-right").size(s_rem(16.)).text_color(p.text)),
                    Route::Library,
                    None,
                    cx,
                )),
            )
            .child(entry("s-hist", "history", "History", Route::History, route == Route::History, cx))
            .child(entry("s-pl", "list-video", "Playlists", Route::Library, route == Route::Library, cx));

        let account = !incognito && self.yt_playlist_session.is_some();
        let favorites = self.yt_playlists.as_deref().and_then(account_favorites);
        for pl in playlists {
            let watch_later = pl.name == "Watch later";
            let name = if watch_later { "clock" } else { "bookmark" };
            let target = match (watch_later, account, favorites) {
                (true, true, _) => Route::Playlist("WL".into()),
                (false, true, Some(playlist)) if pl.name == "Favorites" => Route::Playlist(playlist.id.clone()),
                _ => Route::LocalPlaylist(pl.id),
            };
            let active = route == target;
            let row_id = format!("s-lp-{}", pl.id);
            col = col.child(Self::bind_sidebar_nav(
                row(SharedString::from(row_id), ms_icon(name, active), t(&pl.name).to_string(), active),
                target,
                None,
                cx,
            ));
        }
        if account {
            let liked = Route::Playlist("LL".into());
            let active = route == liked;
            col = col.child(entry("s-account-liked", "thumbs-up", "Liked videos", liked, active, cx));
        }
        col = col.child(entry("s-dl", "download", "Downloads", Route::Downloads, route == Route::Downloads, cx));
        if !s.hide_explore {
            col = col.child(div().mt(s_rem(10.)).child(heading("Explore")));
            let icons = ["music", "gamepad-2", "newspaper", "trophy", "radio", "shirt", "lightbulb"];
            for (i, (name, _)) in innertube::EXPLORE.iter().enumerate() {
                let active = route == Route::Explore(i);
                let row_id = format!("s-ex-{i}");
                col = col.child(Self::bind_sidebar_nav(
                    row(SharedString::from(row_id), ms_icon(icons.get(i).copied().unwrap_or("tv"), active), t(name).to_string(), active),
                    Route::Explore(i),
                    None,
                    cx,
                ));
            }
        }

        let user_row = if incognito {
            row(
                "s-user".into(),
                icon("incognito").size(s_rem(20.)).text_color(p.text).into_any_element(),
                t("You're incognito").to_string(),
                false,
            )
            .h(s_rem(36.))
            .on_click(|ev, window, cx| Self::open_incognito_menu(ev.position(), window, cx))
        } else if !crate::api::auth::signed_in() {
            row(
                "s-user".into(),
                ms_icon("circle-user", false),
                t("Sign in").to_string(),
                false,
            )
            .h(s_rem(36.))
            .on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx)))
        } else {
            let acc = crate::api::auth::account().unwrap_or_default();
            row(
                "s-user".into(),
                crate::ui::avatar(acc.avatar.as_deref(), px(20. * scale), &acc.name, cx),
                acc.name.clone(),
                false,
            )
            .h(s_rem(36.))
            .on_click(move |ev, window, cx| Self::open_signed_in_menu(acc.clone(), ev.position(), window, cx))
        };

        let footer = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(s_rem(10.))
            .pt(s_rem(6.))
            .pb(s_rem(10.))
            .gap(s_rem(2.))
            .child(entry("s-set", "settings", "Settings", Route::Settings, route == Route::Settings, cx))
            .child(user_row);

        let scroll_area = div()
            .id("sidebar-scroll-area")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .on_hover(|hovered: &bool, window, _| crate::ui::widgets::set_scroll_hover("sidebar-sb", *hovered, window))
            .child(col)
            .children(crate::ui::widgets::hover_scrollbar_overlay_with_duration("sidebar-sb", &self.sidebar_scroll, 0.25, window));
        if in_drawer {
            let drawer_bg: Hsla = if !blur {
                if p.dark { rgb(0x181818).into() } else { p.surface }
            } else if p.dark {
                hsla(0., 0., 0.12, 0.68)
            } else {
                p.surface.opacity(0.70)
            };
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_none()
                .w(s_rem(220.))
                .h_full()
                .overflow_hidden()
                .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(0.), drawer_bg)))
                .when(!blur, |d| d.bg(drawer_bg))
                .child(header)
                .child(scroll_area)
                .child(footer)
                .into_any_element()
        } else {
            let panel = div()
                .relative()
                .flex()
                .flex_col()
                .flex_none()
                .w(s_rem(220.))
                .h_full()
                .overflow_hidden()
                .bg(side_bg)
                .child(header)
                .child(scroll_area)
                .child(footer);
            if self.sidebar_animate && crate::ui::animations_enabled() {
                panel
                    .with_animation(
                        "sidebar-expand",
                        Animation::new(std::time::Duration::from_millis(200)).with_easing(ease_out_quint()),
                        move |d, t| d.w(s_rem(68. + (220. - 68.) * t)),
                    )
                    .into_any_element()
            } else {
                panel.into_any_element()
            }
        }
    }

    /// The sidebar as a slide-over (watch pages and narrow windows).
    fn render_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if (!self.drawer_open && !self.drawer_closing) || !self.menu_is_drawer(window) {
            return None;
        }
        let p = pal(cx);
        let opening = self.drawer_open;
        let side = self.render_sidebar(true, true, window, cx);
        let anim_on = crate::ui::animations_enabled();
        let scrim = {
            let base = div()
                .id("drawer-scrim")
                .absolute()
                .inset_0()
                .bg(hsla(0., 0., 0., 0.45))
                .when(opening, |d| {
                    d.occlude().on_click(cx.listener(|this, _, _, cx| {
                        this.close_drawer(cx);
                    }))
                });
            if anim_on {
                base.with_animation(
                    if opening { "drawer-scrim-in" } else { "drawer-scrim-out" },
                    Animation::new(std::time::Duration::from_millis(250)).with_easing(ease_out_quint()),
                    move |d, t| d.opacity(if opening { t } else { 1. - t }),
                )
                .into_any_element()
            } else {
                base.opacity(if opening { 1. } else { 0. }).into_any_element()
            }
        };
        let drawer = {
            let base = div()
                .id("drawer")
                .absolute()
                .top_0()
                .bottom_0()
                .border_r_1()
                .border_color(p.border)
                .shadow_2xl()
                .occlude()
                .child(side);
            if anim_on {
                base.with_animation(
                    if opening { "drawer-slide-in" } else { "drawer-slide-out" },
                    Animation::new(std::time::Duration::from_millis(250)).with_easing(ease_out_quint()),
                    move |d, t| d.left(px(if opening { -250. * (1. - t) } else { -250. * t })),
                )
                .into_any_element()
            } else {
                base.left(px(if opening { 0. } else { -250. })).into_any_element()
            }
        };
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .top_0()
                .child(scrim)
                .child(drawer)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h(px(56.))
                        .flex()
                        .items_center()
                        .occlude()
                        .child(window_controls(window.is_maximized(), cx)),
                )
                .into_any_element(),
        )
    }

    fn render_mini_player(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if crate::ui::pip::handle(cx).is_some() || super::music::on(cx) {
            return None;
        }
        let p = pal(cx);
        let pl = player(cx);
        let video = Self::mini_video(pl.read(cx))?.clone();
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
            return None;
        }
        let id = video.id.clone();
        let is_short = video.is_short;
        let ratio = mini_aspect_ratio(cx);
        let borderless = store::settings_snapshot().video_borderless;
        let (right, bottom, w) = self.mini_geom;
        let h = w / ratio;
        let start = |resize: bool| {
            cx.listener(move |this: &mut Self, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let (right, bottom, w) = this.mini_geom;
                this.mini_drag = Some(MiniDrag { resize, start: ev.position, right, bottom, w, moved: false, from_video: false });
                cx.notify();
            })
        };
        Some(
            div()
                .absolute()
                .right(px(right))
                .bottom(px(bottom))
                .w(px(w))
                .when(!borderless, |d| {
                    d.rounded(crate::player::view::mini_player_radius())
                        .border_1()
                        .border_color(p.border)
                })
                .overflow_hidden()
                .bg(p.surface2)
                .shadow_2xl()
                // the cards under the mini player must not get its clicks and hovers
                // (a click on the video opened the video beneath it instead)
                .occlude()
                // the video itself is drawn over this slot by `Shell`
                .child(div().w_full().h(px(h)).child(crate::ui::slot::slot_canvas(cx.global::<crate::ui::slot::MiniSlot>().0.clone())))
                .child(
                    div()
                        .id("mini-info")
                        .flex()
                        .flex_col()
                        .px_3()
                        .py_2()
                        // drag to move; a click without dragging opens the video
                        .cursor_grab()
                        .on_mouse_down(MouseButton::Left, start(false))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if std::mem::take(&mut this.mini_dragged) {
                                return;
                            }
                            let route = if is_short && !store::settings_snapshot().shorts_in_player {
                                Route::Shorts(Some(id.clone()))
                            } else {
                                Route::Watch { id: id.clone(), playlist: None, start: None }
                            };
                            this.go(route, window, cx)
                        }))
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).truncate().child(video.title.clone()))
                        .child(div().text_xs().text_color(p.text2).truncate().child(video.channel_name.clone())),
                )
                // resize from the top and left edges (the player is anchored bottom-right);
                // thin strips, so the player's own buttons stay clickable
                .child(deferred(div().id("mini-resize-top").absolute().top_0().left_0().right_0().h(px(6.)).cursor(CursorStyle::ResizeUpDown).on_mouse_down(MouseButton::Left, start(true))))
                .child(deferred(div().id("mini-resize-left").absolute().top_0().left_0().bottom_0().w(px(6.)).cursor(CursorStyle::ResizeLeftRight).on_mouse_down(MouseButton::Left, start(true))))
                .child(deferred(div().id("mini-resize-corner").absolute().top_0().left_0().size(px(12.)).cursor(CursorStyle::ResizeUpLeftDownRight).on_mouse_down(MouseButton::Left, start(true))))
                .into_any_element(),
        )
    }

    /// While the mini player is dragged: a layer over the whole window that follows
    /// the pointer (so nothing underneath reacts) and ends the drag on release.
    fn render_mini_drag(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.mini_drag.as_ref()?;
        Some(
            // deferred: above the mini player's video, which `Shell` draws over this view
            deferred(div()
                .id("mini-drag")
                .absolute()
                .inset_0()
                .occlude()
                .cursor(if self.mini_drag.as_ref().is_some_and(|d| d.resize) { CursorStyle::ResizeUpLeftDownRight } else { CursorStyle::ClosedHand })
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                    let Some(d) = this.mini_drag.as_mut() else { return };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.end_mini_drag(cx);
                        return;
                    }
                    let dx: f32 = (ev.position.x - d.start.x).into();
                    let dy: f32 = (ev.position.y - d.start.y).into();
                    if dx.abs() + dy.abs() > 4.0 {
                        d.moved = true;
                    }
                    let vp = window.viewport_size();
                    let (vw, vh): (f32, f32) = (vp.width.into(), vp.height.into());
                    let ratio = mini_aspect_ratio(cx);
                    let (right, bottom, w) = if d.resize {
                        // the edge moved furthest decides (the top edge in width units)
                        let delta = if dx.abs() >= (dy * ratio).abs() { dx } else { dy * ratio };
                        let w = (d.w - delta).clamp(MINI_MIN_W, (vw - d.right - 8.0).max(MINI_MIN_W).min(MINI_MAX_W));
                        (d.right, d.bottom, w)
                    } else {
                        (d.right - dx, d.bottom - dy, d.w)
                    };
                    this.mini_geom = clamp_mini((right, bottom, w), ratio, vw, vh);
                    cx.notify();
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_mini_drag(cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_mini_drag(cx)))
                )
                .into_any_element(),
        )
    }

    fn end_mini_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = self.mini_drag.take() {
            // the title strip's click after a drag from it isn't a click; a drag from
            // the video ends on the overlay, so no click follows it there
            self.mini_dragged = d.moved && !d.from_video;
            let (r, b, w) = self.mini_geom;
            store::kv_set_async("mini_geom", &format!("{r:.0},{b:.0},{w:.0}"));
        }
        cx.notify();
    }

    fn render_menu(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        menu_element(window, cx)
    }

    fn render_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = pal(cx);
        let d = self.dialog.as_ref()?;
        let wide = matches!(d, Dialog::SignIn | Dialog::WebSignIn | Dialog::SwitchAccount);
        let body: AnyElement = match d {
            Dialog::SignIn => self.render_sign_in(cx),
            Dialog::WebSignIn => self.render_web_sign_in(cx),
            Dialog::SwitchAccount => self.render_switch_account(cx),
            Dialog::SaveToPlaylist(v) => {
                let v = v.clone();
                let hide_local = store::settings_snapshot().only_youtube_playlists_in_save && crate::api::auth::signed_in();
                let pls = if hide_local { Vec::new() } else { store::playlists() };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .pb_2()
                            .child(div().flex_1().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Save video to…")))
                            .child(icon_button("dlg-save-close", "x", cx).on_click(cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                cx.notify();
                            }))),
                    )
                    .children(pls.into_iter().map(|pl| {
                        let contains = store::playlist_contains(pl.id, &v.id);
                        let v2 = v.clone();
                        div()
                            .id(SharedString::from(format!("dlg-pl-{}", pl.id)))
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_2()
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(icon(if contains { "square-check" } else { "square" }).text_color(p.text))
                            .child(div().flex_1().text_sm().text_color(p.text).child(if pl.protected { t(&pl.name).to_string() } else { pl.name.clone() }))
                            .child(icon(if pl.protected { "lock" } else { "globe-lock" }).size_4().text_color(p.text3))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if store::playlist_contains(pl.id, &v2.id) {
                                    store::playlist_remove(pl.id, &v2.id);
                                    toast(cx, tf!("Removed from {0}", pl.name));
                                } else {
                                    store::playlist_add(pl.id, &v2);
                                    toast(cx, tf!("Saved to playlist “{0}”", pl.name));
                                    this.dialog = None;
                                }
                                cx.notify();
                            }))
                    }))
                    .when(crate::api::auth::signed_in(), |d| {
                        let favorite = self.yt_playlists.as_deref().and_then(account_favorites);
                        let rows: Vec<AnyElement> = match &self.yt_playlists {
                            None => vec![div().py_2().px_2().text_sm().text_color(p.text2).child(t("Loading your YouTube playlists…")).into_any_element()],
                            Some(list) => list
                                .iter()
                                .filter(|pl| pl.id != "LL" && favorite.is_none_or(|favorite| pl.id != favorite.id))
                                .map(|pl| {
                                    let (pid, name, vid) = (pl.id.clone(), pl.title.clone(), v.id.clone());
                                    let state = self.yt_saved.get(&(pid.clone(), vid.clone())).copied();
                                    let (saved, pending) = state.unwrap_or((false, false));
                                    div()
                                        .id(SharedString::from(format!("dlg-yt-{}", pl.id)))
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .py_2()
                                        .px_2()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(p.hover))
                                        .child(icon(if pending { "loader" } else if saved { "square-check" } else { "square" }).text_color(p.text))
                                        .child(div().flex_1().text_sm().text_color(p.text).truncate().child(pl.title.clone()))
                                        .child(icon("list-video").size_4().text_color(p.text3))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if pending {
                                                return;
                                            }
                                            // a second click removes it again, like youtube.com's checkboxes (#268)
                                            let save = !saved;
                                            let key = (pid.clone(), vid.clone());
                                            this.yt_saved.insert(key.clone(), (saved, true));
                                            cx.notify();
                                            let (pid, name, vid) = (pid.clone(), name.clone(), vid.clone());
                                            cx.spawn(async move |this, cx| {
                                                let res = blocking(move || {
                                                    if save {
                                                        crate::api::auth::add_to_playlist(&pid, &vid)
                                                    } else {
                                                        crate::api::auth::remove_many_from_playlist(&pid, &[vid])
                                                    }
                                                })
                                                .await;
                                                let _ = this.update(cx, |this, cx| {
                                                    match res {
                                                        Ok(()) => {
                                                            this.yt_saved.insert(key, (save, false));
                                                            toast(cx, if save { tf!("Saved to playlist “{0}”", name) } else { tf!("Removed from {0}", name) });
                                                            if save && matches!(this.dialog, Some(Dialog::SaveToPlaylist(_))) {
                                                                this.dialog = None;
                                                            }
                                                        }
                                                        Err(_) => {
                                                            this.yt_saved.insert(key, (saved, false));
                                                            toast(cx, t("Couldn't save to that YouTube playlist"));
                                                        }
                                                    }
                                                    cx.notify();
                                                });
                                            })
                                            .detach();
                                        }))
                                        .into_any_element()
                                })
                                .collect(),
                        };
                        d.child(div().pt_3().pb_1().px_2().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text2).child(t("Your YouTube playlists")))
                            .when_some(self.favorite_membership.as_ref().filter(|f| f.video == v.id), |d, favorite| {
                                let pending = favorite.pending;
                                let contains = favorite.contains;
                                d.child(div()
                                    .id("dlg-account-favorites")
                                    .flex().items_center().gap_3().py_2().px_2().rounded_md()
                                    .child(icon(match (pending, contains) {
                                        (true, _) => "loader",
                                        (false, Some(true)) => "square-check",
                                        (false, Some(false)) => "square",
                                        (false, None) => "refresh-cw",
                                    }).text_color(p.text))
                                    .child(div().flex_1().text_sm().text_color(p.text).child(t("Favorites")))
                                    .when(!pending, |row| row.cursor_pointer().hover(move |s| s.bg(p.hover)).on_click(
                                        cx.listener(move |a, _, _, cx| a.update_favorite_membership(contains.map(|saved| !saved), cx)),
                                    )))
                            })
                            .children(rows)
                    })
                    .child(
                        div()
                            .id("dlg-new")
                            .flex()
                            .items_center()
                            .gap_3()
                            .mt_2()
                            .py_2()
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(icon("plus").text_color(p.text))
                            .child(div().text_sm().text_color(p.text).child(t("Create new playlist")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let v3 = v.clone();
                                this.dialog = None;
                                cx.notify();
                                let v4 = v3.clone();
                                // window.defer, not defer_in: prompt_text updates this same
                                // AppView, which defer_in would still be holding (a crash)
                                window.defer(cx, move |window, cx| {
                                    prompt_text("New playlist", "Playlist name", window, cx, move |name, _, cx| {
                                        let id = store::playlist_create(&name);
                                        store::playlist_add(id, &v4);
                                        toast(cx, tf!("Saved to playlist “{0}”", name));
                                    });
                                });
                            })),
                    )
                    .into_any_element()
            }
            Dialog::TextPrompt { title, .. } => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t(title).to_string()))
                .child(div().border_b_1().border_color(p.text2).pb_1().child(Input::new(&self.dialog_input).appearance(false)))
                .child(
                    div().flex().justify_end().gap_2().child(pill("dlg-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }))).child(
                        pill("dlg-ok", None, "Create", cx).bg(p.accent).text_color(white()).on_click(cx.listener(|this, _, window, cx| {
                            let v = this.dialog_input.read(cx).value().to_string();
                            if let Some(Dialog::TextPrompt { on_submit, .. }) = this.dialog.take() {
                                let trimmed = v.trim().to_string();
                                if !trimmed.is_empty() {
                                    window.defer(cx, move |window, cx| on_submit(trimmed, window, cx));
                                }
                            }
                            cx.notify();
                        })),
                    ),
                )
                .into_any_element(),
            Dialog::Confirm { title, body, confirm, .. } => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t(title).to_string()))
                .child(div().text_sm().text_color(p.text2).child(t(body).to_string()))
                .child(
                    div().flex().justify_end().gap_2().child(pill("dlg-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }))).child(
                        pill("dlg-ok", None, confirm.clone(), cx).bg(rgb(0xcc0000)).text_color(white()).on_click(cx.listener(|this, _, window, cx| {
                            if let Some(Dialog::Confirm { on_confirm, .. }) = this.dialog.take() {
                                window.defer(cx, move |window, cx| on_confirm(window, cx));
                            }
                            cx.notify();
                        })),
                    ),
                )
                .into_any_element(),
            Dialog::ConfirmExitDownloads => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Downloads in progress")))
                .child(div().text_sm().text_color(p.text2).child(t("A file is currently downloading or paused. Exiting now will cancel and remove unfinished downloads.")))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            pill("dlg-exit-anyway", None, "Exit anyways", cx).on_click(cx.listener(|this, _, window, cx| {
                                crate::downloads::cancel_all_active(cx);
                                ALLOW_EXIT_WITH_DOWNLOADS.store(true, std::sync::atomic::Ordering::SeqCst);
                                this.dialog = None;
                                crate::save_window_bounds(window, cx);
                                window.remove_window();
                            })),
                        )
                        .child(
                            pill("dlg-continue-dl", None, "Continue download", cx)
                                .bg(p.accent)
                                .text_color(white())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        };
        Some(
            deferred(
                div()
                    .id("dialog-backdrop")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(hsla(0., 0., 0., 0.5))
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }))
                    .child({
                        let dlg = div()
                            .id("dialog")
                            .w(px(if wide { 420. } else { 380. }))
                            .max_h(px(520.))
                            .overflow_y_scroll()
                            .p_5()
                            .rounded(px(12.))
                            .bg(p.surface2)
                            .shadow_2xl()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(body);
                        if crate::ui::animations_enabled() {
                            dlg.with_animation(
                                "dialog-in",
                                Animation::new(std::time::Duration::from_millis(220)).with_easing(ease_out_quint()),
                                |d, t| d.opacity(t).mt(px((1. - t) * 18.)),
                            )
                            .into_any_element()
                        } else {
                            dlg.into_any_element()
                        }
                    }),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn render_toasts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let accent = p.accent;
        let blur = crate::store::settings_snapshot().sidebar_blur;
        let solid_bg: Hsla = if p.dark { rgb(0x323232).into() } else { p.surface2 };
        let blur_bg: Hsla = if p.dark { hsla(0., 0., 0.14, 0.72) } else { p.surface2.opacity(0.78) };
        let toasts = cx.try_global::<Toasts>().map(|t| t.items.clone()).unwrap_or_default();
        let fs = cx.global::<UiState>().fullscreen;
        let is_shorts = matches!(self.route, Route::Shorts(_));
        let music_up = super::music::on(cx) && !is_shorts && !fs;
        let tab_bar_up = self.tab_bar_visible() && !fs;
        let toast_bottom = if tab_bar_up {
            px((if music_up { 84.0 } else { 16.0 }) + 56.0)
        } else if music_up {
            px(84.0)
        } else {
            px(16.0)
        };
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(toast_bottom)
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .children(toasts.into_iter().map(|t| {
                let anim_id = SharedString::from(format!("toast-in-{}", t.id));
                let (op, sc, lift) = if crate::ui::animations_enabled() {
                    let elapsed = t.created_at.elapsed().as_secs_f32();
                    if elapsed < 0.18 {
                        let raw = (elapsed / 0.18).clamp(0.0, 1.0);
                        let u = 1.0 - (1.0 - raw).powi(3);
                        window.on_next_frame(|w, _| w.refresh());
                        (u, 0.70 + 0.30 * u, (1.0 - u) * -8.0)
                    } else if elapsed < 3.80 {
                        (1.0, 1.0, 0.0)
                    } else if elapsed < 4.00 {
                        let raw = ((elapsed - 3.80) / 0.20).clamp(0.0, 1.0);
                        let u = raw * raw * raw;
                        window.on_next_frame(|w, _| w.refresh());
                        (1.0 - u, 1.0 - 0.30 * u, -u * 8.0)
                    } else {
                        (0.0, 0.70, -8.0)
                    }
                } else {
                    (1.0, 1.0, 0.0)
                };
                let _ = anim_id;
                let toast_pad_x = px(16. * sc);
                let toast_pad_y = px(12. * sc);
                let inner = div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_4()
                    .px(toast_pad_x)
                    .py(toast_pad_y)
                    .text_size(px(14. * (0.85 + 0.15 * sc)))
                    .text_color(p.text)
                    .child(t.text.clone())
                    .when_some(t.action.clone(), |d, (label, f)| {
                        let id = t.id;
                        d.child(
                            div()
                                .id(SharedString::from(format!("toast-{id}")))
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .text_color(accent)
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(|s| s.bg(hsla(0., 0., 1., 0.14)))
                                .active(|s| s.bg(hsla(0., 0., 1., 0.24)))
                                .child(label)
                                .on_click(move |_, window, cx| {
                                    f(window, cx);
                                    cx.default_global::<Toasts>().items.retain(|x| x.id != id);
                                    cx.refresh_windows();
                                }),
                        )
                    })
                    .children(t.extra.clone().into_iter().enumerate().map(|(i, (label, f))| {
                        let id = t.id;
                        div()
                            .id(SharedString::from(format!("toast-{id}-{i}")))
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .text_color(accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.14)))
                            .active(|s| s.bg(hsla(0., 0., 1., 0.24)))
                            .child(label)
                            .on_click(move |_, window, cx| {
                                f(window, cx);
                                cx.default_global::<Toasts>().items.retain(|x| x.id != id);
                                cx.refresh_windows();
                            })
                    }));
                let toast_el = div()
                    .relative()
                    .rounded_lg()
                    .overflow_hidden()
                    .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(8.), blur_bg)))
                    .when(!blur, |d| d.bg(solid_bg))
                    .shadow_lg()
                    .child(inner);
                toast_el
                    .opacity(op)
                    .mb(px(lift))
                    .into_any_element()
            }))
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::add(&crate::perf::APP_RENDERS, 1);
        CONTROL_RECTS.with(|r| r.borrow_mut().0.clear());
        {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| crate::perf::mark("first frame"));
        }
        if std::mem::take(&mut self.rebuild_page) {
            crate::ui::slot::clear_slot(cx);
            self.page = build_page(&self.route, window, cx);
        } else if std::mem::take(&mut self.reload_page) {
            // account changed: feeds that depend on it are rebuilt (the watch page keeps playing)
            if matches!(self.route, Route::Home | Route::Subscriptions | Route::Channels) {
                self.page = build_page(&self.route, window, cx);
            }
        }
        self.sync_account_playlists(cx);
        self.sync_favorite_membership(cx);
        if let Some(id) = self.pending_watch_sync.take() {
            if let Route::Watch { id: cur, playlist, .. } = &self.route {
                if *cur != id {
                    crate::ui::image_cache::on_navigate(cx);
                    let r = Route::Watch { id, playlist: playlist.clone(), start: None };
                    self.cached_watch = None;
                    let page = build_page(&r, window, cx);
                    let old = std::mem::replace(&mut self.route, r);
                    let old_page = std::mem::replace(&mut self.page, page);
                    Self::push_history_entry(&mut self.history, old, old_page);
                }
            }
        }
        self.sync_window_title(window, cx);
        let p = pal(cx);
        let is_watch = matches!(self.route, Route::Watch { .. });
        let is_shorts = matches!(self.route, Route::Shorts(_));
        // only on a change: writing a global notifies its observers, this view among them
        let vp = window.viewport_size();
        let tab_bar_open = self.tab_bar_visible();
        if !self.menu_is_drawer(window) {
            // widened past the breakpoint: the menu sits beside the page again
            self.drawer_open = false;
        }
        let drawer_open = self.drawer_open;
        let s = store::settings_snapshot();
        let music_on = super::music::on(cx);
        let cur_player = player(cx);
        if cur_player.read(cx).on_watch_page != is_watch {
            cur_player.update(cx, |p, cx| p.set_on_watch_page(is_watch, cx));
        }
        let cur_pl = cur_player.read(cx);
        let in_pip = cur_pl.in_pip;
        let audio_only = cur_pl.audio_only;
        let ui = *cx.global::<UiState>();
        let fullscreen = ui.fullscreen && (is_watch || is_shorts);
        let amb_watch = is_watch
            && crate::ui::pages::watch::ambilight_active(&s, s.theater_mode, fullscreen, music_on, in_pip, audio_only);
        let incognito_h = if crate::incognito::active() { 30.0 } else { 0.0 };
        let header_inset = if amb_watch { px(56.0 + incognito_h) } else { px(0.0) };
        if ui.viewport != vp || ui.shorts != is_shorts || ui.tab_bar_open != tab_bar_open || ui.drawer_open != drawer_open || ui.header_inset != header_inset {
            let ui = cx.global_mut::<UiState>();
            ui.viewport = vp;
            ui.shorts = is_shorts;
            ui.tab_bar_open = tab_bar_open;
            ui.drawer_open = drawer_open;
            ui.header_inset = header_inset;
        }
        let mut root = div()
            .image_cache(self.images.clone())
            .id("app-root")
            .track_focus(&self.focus)
            .key_context("Rova")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.bg)
            .text_color(p.text)
            .line_height(relative(1.32))
            .font_family(crate::ui::APP_FONT)
            .capture_key_down(cx.listener(Self::capture_fullscreen_escape))
            .on_key_down(cx.listener(Self::on_key))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| this.back(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| this.forward(window, cx)),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                let Some((_, start, ref mut cur, ref mut torn)) = this.tab_drag else { return };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.finish_tab_drag(window, cx);
                    return;
                }
                *cur = ev.position;
                let vp = window.viewport_size();
                let pulled_out = (ev.position.y - start.y) > px(32.)
                    || (start.y - ev.position.y) > px(24.)
                    || ev.position.y < px(0.)
                    || ev.position.x < px(0.)
                    || ev.position.x > vp.width;
                let was_torn = *torn;
                *torn = pulled_out;
                if pulled_out || was_torn {
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, window, cx| {
                if this.tab_drag.is_some() {
                    this.finish_tab_drag(window, cx);
                }
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, window, cx| {
                if this.tab_drag.is_some() {
                    this.finish_tab_drag(window, cx);
                }
            }));
        if !is_shorts {
            crate::player::shorts_preload::clear();
        }
        let page_id = self.page.entity_id();
        let clip = cx.global::<crate::ui::slot::PageClip>().0.clone();
        let page_area = div()
            .relative()
            .overflow_hidden()
            // the players drawn over this area (by `Shell`) are clipped to it
            .child(canvas(move |mut b, _, _| {
                if header_inset > px(0.) {
                    b.origin.y += header_inset;
                    b.size.height = (b.size.height - header_inset).max(px(0.));
                }
                clip.set(Some(b));
            }, |_, _, _, _| {}).absolute().size_full())
            // Measure inside the page's px_6 gutters before the cached page lays out its cards.
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let width = bounds.size.width;
                        if cx.global::<UiState>().content_width != width {
                            cx.global_mut::<UiState>().content_width = width;
                            cx.notify(page_id);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .left_6()
                .right_6()
                .top_0()
                .h_0(),
            )
            .child(div().size_full().child(self.page.clone().cached(StyleRefinement::default().size_full())));
        if fullscreen {
            root = root.child(page_area.size_full());
        } else {
            let sidebar = if is_watch || vp.width < px(NO_SIDEBAR_BELOW) {
                // on watch pages and very narrow windows the menu is only the drawer (like YouTube)
                None
            } else {
                Some(self.render_sidebar(ui.sidebar_open && vp.width >= px(RAIL_BELOW), false, window, cx))
            };
            let incognito_banner = crate::incognito::active().then(|| {
                div()
                    .id("incognito-banner")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .h(px(30.))
                    .px_4()
                    .bg(p.surface2)
                    .border_b_1()
                    .border_color(p.border)
                    .text_xs()
                    .text_color(p.text2)
                    .child(icon("incognito").size_4().text_color(p.text))
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(p.text).child(t("You're incognito")))
                    .child(
                        div()
                            .id("incognito-banner-off")
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.link)
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(t("Turn off"))
                            .on_click(|_, _, cx| set_incognito(false, cx)),
                    )
            });
            if amb_watch {
                root = root
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .children(sidebar)
                            .child(page_area.flex_1().min_w_0().h_full()),
                    )
                    .child(
                        div()
                            .id("amb-header-overlay")
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .flex()
                            .flex_col()
                            .child(self.render_topbar(true, false, window, cx))
                            .children(incognito_banner),
                    );
                if super::music::on(cx) && !is_shorts {
                    root = root.child(self.music_bar.clone());
                }
            } else {
                let sidebar_visible = sidebar.is_some();
                let mut main_col = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(p.bg)
                    .child(self.render_topbar(false, sidebar_visible, window, cx))
                    .children(incognito_banner)
                    .child(page_area.flex_1().min_h_0().w_full());
                if super::music::on(cx) && !is_shorts {
                    main_col = main_col.child(self.music_bar.clone());
                }
                root = root.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .children(sidebar)
                        .child(main_col),
                );
            }
            {
                // a smaller window keeps the mini player on screen
                let vp = window.viewport_size();
                let ratio = mini_aspect_ratio(cx);
                self.mini_geom = clamp_mini(self.mini_geom, ratio, vp.width.into(), vp.height.into());
            }
            root = root.children(self.render_mini_player(cx)).children(self.render_mini_drag(cx));
            let dock_bottom = if super::music::on(cx) && !is_shorts { px(84.) } else { px(16.) };
            root = root.children(self.render_tabs(dock_bottom, window, cx).map(|el| deferred(el).with_priority(3)));
            // deferred: drawn above the player, which `Shell` draws over this view
            root = root.children(self.render_drawer(window, cx).map(deferred));
        }
        root = root.children(self.render_dl_panel(window, cx));
        if store::settings_snapshot().dev_mode {
            let vp = window.viewport_size();
            let s = store::settings_snapshot();
            let ui = cx.global::<UiState>();
            let pl = crate::player::controller::player(cx).read(cx);
            let vid = pl.video.as_ref().map(|v| v.id.clone()).unwrap_or_else(|| "-".into());
            let caps = pl.streams.as_ref().map(|st| st.captions.len()).unwrap_or(0);
            let amb_active = crate::ui::pages::watch::ambilight_active(
                &s,
                s.theater_mode,
                ui.fullscreen,
                crate::ui::music::on(cx),
                pl.in_pip,
                pl.audio_only,
            );
            let amb_has_frame = pl.ambient_frame.is_some();
            let rpc = crate::discord_rpc::status_summary();
            let lines = vec![
                format!("viewport: {:.0}x{:.0}  blur: {}  anim: {}", f32::from(vp.width), f32::from(vp.height), s.sidebar_blur, s.animations),
                format!("route: {:?}  theater: {}  fs: {}  pip: {}", self.route, s.theater_mode, ui.fullscreen, pl.in_pip),
                format!("player: {}  {:.1}/{:.1}s  paused: {}  eof: {}  {}p  cc: {}", vid, pl.time, pl.duration, pl.paused, pl.eof, pl.current_height(), caps),
                format!("ambilight: on={} active={} frame={} op={}% blur={}% spread={} fade={} layout={}", s.ambilight, amb_active, amb_has_frame, s.ambilight_opacity, s.ambilight_blur, s.ambilight_spread, s.ambilight_fade, s.ambilight_layouts),
                format!("discord_rpc: enabled={}  status={}", s.discord_rpc, rpc),
            ];
            let report = lines.join("\n");
            root = root.child(
                deferred(
                    div()
                        .id("dev-hud")
                        .absolute()
                        .left_3()
                        .bottom_3()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(hsla(0., 0., 0.06, 0.86))
                        .border_1()
                        .border_color(hsla(0., 0., 1., 0.16))
                        .text_xs()
                        .text_color(hsla(0., 0., 0.92, 1.))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_4()
                                .mb_0p5()
                                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.accent).child("DEV DIAGNOSTICS"))
                                .child(
                                    div()
                                        .id("dev-hud-copy")
                                        .px_2()
                                        .py_0p5()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .bg(hsla(0., 0., 1., 0.12))
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.22)))
                                        .child("Copy")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(report.clone()));
                                            toast(cx, "Diagnostics copied");
                                        }),
                                ),
                        )
                        .children(lines.into_iter().map(|l| div().child(l))),
                )
                .with_priority(5),
            );
        }
        if let Some((id, _, cur, true)) = self.tab_drag {
            if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
                let route = if idx == self.active_tab { self.route.clone() } else { self.tabs[idx].route.clone() };
                let label = Self::tab_label(&route, self.tabs[idx].player.as_ref(), cx);
                let vp = window.viewport_size();
                let bx = cur.x.clamp(px(8.), (vp.width - px(240.)).max(px(8.)));
                let by = (cur.y + px(12.)).clamp(px(8.), (vp.height - px(52.)).max(px(8.)));
                root = root.child(
                    deferred(
                        div()
                            .id("tab-detach-preview")
                            .absolute()
                            .left(bx)
                            .top(by)
                            .w(px(230.))
                            .px_3()
                            .py_2()
                            .rounded_xl()
                            .bg(p.surface2)
                            .border_1()
                            .border_color(p.accent)
                            .shadow_xl()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon(Self::tab_icon(&route)).size_4().text_color(p.accent))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text).truncate().child(label))
                                    .child(div().text_size(px(11.)).text_color(p.accent).child(t("Open in new window"))),
                            ),
                    )
                    .with_priority(6),
                );
            }
        }
        root = root.children(self.render_menu(window, cx)).children(self.render_dialog(cx)).child(deferred(self.render_toasts(window, cx)).with_priority(5));
        root
    }
}

/// Maximizes, or restores a maximized window.
pub fn toggle_maximize(window: &mut Window) {
    if cfg!(target_os = "linux") || !window.is_maximized() {
        window.zoom_window();
        return;
    }
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(&*window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                const SW_RESTORE: i32 = 9;
                unsafe { ShowWindowAsync(w.hwnd.get(), SW_RESTORE) };
            }
        }
    }
}

fn hide_to_tray(window: &Window) -> bool {
    #[cfg(windows)]
    { crate::tray::hide(window) }
    #[cfg(not(windows))]
    { let _ = window; false }
}

/// Brings a minimized window back (leaves maximized/normal windows as they are).
pub fn restore_window(window: &mut Window) {
    #[cfg(windows)]
    if crate::tray::restore(window) {
        return;
    }
    if !window_minimized(window) {
        return;
    }
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(&*window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                const SW_RESTORE: i32 = 9;
                unsafe { ShowWindowAsync(w.hwnd.get(), SW_RESTORE) };
            }
        }
    }
}

/// Empty top-bar space that moves the window (with snap and double-click maximize).
fn drag_gap(id: &'static str) -> Stateful<Div> {
    let gap = div()
        .id(id)
        .relative()
        .h(px(56.))
        .window_control_area(WindowControlArea::Drag)
        .child(control_rect(WindowControlArea::Drag));
    #[cfg(target_os = "linux")]
    let gap = gap.on_mouse_down(MouseButton::Left, |event, window, cx| {
        if event.click_count == 2 {
            toggle_maximize(window);
            cx.stop_propagation();
        }
    });
    gap
}

/// Minimize / maximize / close, drawn in the top bar. The OS handles the clicks
/// (WindowControlArea), so Snap Layouts on the maximize button work as usual.
fn window_controls(maximized: bool, cx: &App) -> impl IntoElement {
    let p = pal(cx);
    let btn = |id: &'static str, icon_name: &'static str, area: WindowControlArea, close: bool, tip: &'static str| {
        let hover_bg: Hsla = if close {
            rgb(0xc42b1c).into()
        } else if p.dark {
            hsla(0., 0., 0.48, 0.55)
        } else {
            hsla(0., 0., 0.85, 0.55)
        };
        let active_bg: Hsla = if close {
            rgb(0xa82215).into()
        } else if p.dark {
            hsla(0., 0., 0.56, 0.60)
        } else {
            hsla(0., 0., 0.78, 0.60)
        };
        let grp = SharedString::from(format!("wc-g-{id}"));
        div()
            .id(id)
            .group(grp.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(46.))
            .h(px(56.))
            .relative()
            .text_color(p.text)
            .window_control_area(area)
            .tooltip(sidebar_tooltip(tip, None))
            .child(control_rect(area))
            .child(
                div()
                    .id(SharedString::from(format!("wc-i-{id}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(34.))
                    .rounded(px(10.))
                    .group_hover(grp, move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(active_bg))
                    .child(icon(icon_name).size_4().text_color(p.text)),
            )
            // Handle the click ourselves too: Windows only routes it to the caption button
            // when its hit test caught up with the cursor, which isn't always the case.
            // Stopping propagation keeps Windows from acting on it a second time.
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                match area {
                    WindowControlArea::Min => {
                        if !hide_to_tray(window) {
                            window.minimize_window();
                        }
                    }
                    WindowControlArea::Max => toggle_maximize(window),
                    WindowControlArea::Close => {
                        if hide_to_tray(window) {
                            return;
                        }
                        if !request_exit_or_warn(window, cx) {
                            return;
                        }
                        crate::save_window_bounds(window, cx);
                        window.remove_window();
                    }
                    WindowControlArea::Drag => {}
                }
            })
    };
    div()
        .flex()
        .h_full()
        .self_start()
        .child(btn("win-min", "win-minus", WindowControlArea::Min, false, "Minimize"))
        .child(btn("win-max", if maximized { "win-copy" } else { "win-square" }, WindowControlArea::Max, false, if maximized { "Restore" } else { "Maximize" }))
        .child(btn("win-close", "win-x", WindowControlArea::Close, true, "Close"))
}

fn build_page(route: &Route, window: &mut Window, cx: &mut App) -> AnyView {
    match route {
        Route::Home => cx.new(|cx| home::HomePage::new(0, window, cx)).into(),
        Route::Explore(i) => cx.new(|cx| home::HomePage::new(i + 1, window, cx)).into(),
        Route::Shorts(id) => cx.new(|cx| shorts::ShortsPage::new(id.clone(), window, cx)).into(),
        Route::Subscriptions => cx.new(|cx| subscriptions::FeedPage::new(window, cx)).into(),
        Route::Channels => cx.new(|cx| subscriptions::ChannelsPage::new(window, cx)).into(),
        Route::History => cx.new(|cx| library::HistoryPage::new(window, cx)).into(),
        Route::Library => cx.new(|cx| library::LibraryPage::new(window, cx)).into(),
        Route::LocalPlaylist(id) => cx.new(|cx| playlist::PlaylistPage::local(*id, window, cx)).into(),
        Route::Playlist(id) => cx.new(|cx| playlist::PlaylistPage::remote(id.clone(), window, cx)).into(),
        Route::Search(q) => cx.new(|cx| search::SearchPage::new(q.clone(), window, cx)).into(),
        Route::Channel(id) => cx.new(|cx| channel::ChannelPage::new(id.clone(), window, cx)).into(),
        Route::Watch { id, playlist, start } => {
            cx.new(|cx| watch::WatchPage::new(id.clone(), playlist.clone(), *start, window, cx)).into()
        }
        Route::Settings => cx.new(|cx| settings::SettingsPage::new(window, cx)).into(),
        Route::Downloads => cx.new(|cx| downloads::DownloadsPage::new(window, cx)).into(),
    }
}

/// Shows a download in the system file manager.
pub fn reveal_in_folder(path: &str, cx: &mut App) {
    let path = std::path::Path::new(path);
    if !path.exists() {
        toast(cx, t("File not found (moved or deleted)"));
        return;
    }
    if path.is_dir() {
        let _ = open::that(path);
        return;
    }
    #[cfg(windows)]
    {
        // SHOpenFolderAndSelectItems can block and run its own message loop (it shows
        // an error dialog when Explorer can't open the folder). That must not happen on
        // GPUI's thread, so it runs on its own thread with its own COM apartment.
        let path = path.to_path_buf();
        let _ = std::thread::Builder::new().name("reveal-in-folder".into()).spawn(move || {
            if !select_in_explorer(&path) {
                if let Some(folder) = path.parent() {
                    let _ = open::that(folder);
                }
            }
        });
    }
    #[cfg(not(windows))]
    if let Some(folder) = path.parent() {
        let _ = open::that(folder);
    }
}

#[cfg(windows)]
fn select_in_explorer(path: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
    use windows::core::PCWSTR;

    let Ok(path) = std::path::absolute(path) else { return false };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let item = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
        let ok = !item.is_null() && {
            let result = SHOpenFolderAndSelectItems(item, None, 0);
            ILFree(Some(item));
            result.is_ok()
        };
        if com {
            CoUninitialize();
        }
        ok
    }
}

/// Redraws every built page (current, back and forward history). Pages are cached
/// views, so a settings change (density, corners, columns, accent...) only shows
/// after their entities are notified.
pub fn refresh_all_pages(cx: &mut App) {
    let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) else { return };
    let ids: Vec<EntityId> = {
        let a = app.read(cx);
        [a.page.entity_id(), a.mini_view.entity_id()].into_iter()
            .chain(a.history.iter().filter_map(|(_, v)| v.as_ref().map(|v| v.entity_id())))
            .chain(a.forward.iter().filter_map(|(_, v)| v.as_ref().map(|v| v.entity_id())))
            .collect()
    };
    for id in ids {
        cx.notify(id);
    }
    app.update(cx, |_, cx| cx.notify());
    cx.refresh_windows();
}

/// True when the window is minimized (iconic). Elsewhere a hidden window counts as minimized.
fn window_minimized(window: &Window) -> bool {
    #[cfg(windows)]
    {
        if crate::tray::is_hidden(window) {
            return true;
        }
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn IsIconic(hwnd: isize) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                return unsafe { IsIconic(w.hwnd.get()) } != 0;
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        true
    }
}

/// True when the main window is actually visible on screen (not minimized, tray-hidden,
/// cloaked on another Virtual Desktop, or completely covered by an opaque window above it).
fn window_shown_on_screen(window: &Window) -> bool {
    #[cfg(windows)]
    {
        if crate::tray::is_hidden(window) {
            return false;
        }
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use std::sync::OnceLock;
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct WinRect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn IsWindowVisible(hwnd: isize) -> i32;
            fn IsIconic(hwnd: isize) -> i32;
            fn GetWindowRect(hwnd: isize, rect: *mut WinRect) -> i32;
            fn GetWindow(hwnd: isize, cmd: u32) -> isize;
            fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        }
        type DwmGetWindowAttributeFn =
            unsafe extern "system" fn(isize, u32, *mut core::ffi::c_void, u32) -> i32;
        fn dwm_get_attr(hwnd: isize, attr: u32, out: *mut core::ffi::c_void, size: u32) -> i32 {
            static DWM: OnceLock<Option<(libloading::Library, DwmGetWindowAttributeFn)>> = OnceLock::new();
            let Some((_, f)) = DWM.get_or_init(|| {
                let lib = unsafe { libloading::Library::new("dwmapi.dll") }.ok()?;
                let f = unsafe { *lib.get::<DwmGetWindowAttributeFn>(b"DwmGetWindowAttribute\0").ok()? };
                Some((lib, f))
            }) else {
                return -1;
            };
            unsafe { f(hwnd, attr, out, size) }
        }
        fn extended_or_window_rect(hwnd: isize) -> Option<WinRect> {
            const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
            let mut r = WinRect::default();
            let hr = dwm_get_attr(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut r as *mut WinRect).cast(),
                core::mem::size_of::<WinRect>() as u32,
            );
            if hr >= 0 && r.right > r.left && r.bottom > r.top {
                return Some(r);
            }
            if unsafe { GetWindowRect(hwnd, &mut r) } != 0 && r.right > r.left && r.bottom > r.top {
                return Some(r);
            }
            None
        }
        fn is_cloaked(hwnd: isize) -> bool {
            const DWMWA_CLOAKED: u32 = 14;
            let mut cloaked: u32 = 0;
            let hr = dwm_get_attr(
                hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                core::mem::size_of::<u32>() as u32,
            );
            hr >= 0 && cloaked != 0
        }

        let Ok(h) = HasWindowHandle::window_handle(window) else { return true };
        let RawWindowHandle::Win32(w) = h.as_raw() else { return true };
        let hwnd = w.hwnd.get();
        if unsafe { IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 } || is_cloaked(hwnd) {
            return false;
        }
        let Some(target) = extended_or_window_rect(hwnd) else { return false };

        const GW_HWNDPREV: u32 = 3;
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_TRANSPARENT: i32 = 0x0000_0020;
        const WS_EX_TOOLWINDOW: i32 = 0x0000_0080;
        const WS_EX_LAYERED: i32 = 0x0008_0000;

        let mut cur = unsafe { GetWindow(hwnd, GW_HWNDPREV) };
        for _ in 0..64 {
            if cur == 0 {
                break;
            }
            let next = unsafe { GetWindow(cur, GW_HWNDPREV) };
            let visible = unsafe { IsWindowVisible(cur) != 0 && IsIconic(cur) == 0 };
            if visible && !is_cloaked(cur) {
                let ex = unsafe { GetWindowLongW(cur, GWL_EXSTYLE) };
                let ignore = (ex & (WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT)) != 0;
                if !ignore {
                    if let Some(other) = extended_or_window_rect(cur) {
                        if other.left <= target.left
                            && other.top <= target.top
                            && other.right >= target.right
                            && other.bottom >= target.bottom
                        {
                            return false;
                        }
                    }
                }
            }
            cur = next;
        }
        true
    }
    #[cfg(not(windows))]
    {
        !window_minimized(window)
    }
}

fn sync_ambient_visibility(window: &Window, cx: &mut App) {
    let ambient_hidden = !window_shown_on_screen(window);
    for player in tab_players(cx) {
        player.update(cx, |p, cx| p.set_window_ambient_hidden(ambient_hidden, cx));
    }
}

struct MiniDrag {
    resize: bool,
    start: Point<Pixels>,
    right: f32,
    bottom: f32,
    w: f32,
    moved: bool,
    /// started by dragging the video (`begin_mini_drag`), not the title strip
    from_video: bool,
}

const MINI_MIN_W: f32 = 260.0;
const MINI_MAX_W: f32 = 960.0;

fn mini_aspect_ratio(cx: &App) -> f32 {
    (player(cx).read(cx).video_aspect_ratio() as f32).clamp(0.56, 2.4)
}

/// Keeps the mini player (right, bottom, width) inside a vw x vh window.
fn clamp_mini((right, bottom, w): (f32, f32, f32), ratio: f32, vw: f32, vh: f32) -> (f32, f32, f32) {
    let w = w.clamp(MINI_MIN_W, MINI_MAX_W).min((vw - 16.0).max(MINI_MIN_W));
    // video plus the title strip
    let h = w / ratio + 52.0;
    let right = right.clamp(8.0, (vw - w - 8.0).max(8.0));
    let bottom = bottom.clamp(8.0, (vh - h - 8.0).max(8.0));
    (right, bottom, w)
}

fn load_mini_geom() -> (f32, f32, f32) {
    store::kv_get("mini_geom")
        .and_then(|s| {
            let v: Vec<f32> = s.split(',').filter_map(|x| x.parse().ok()).collect();
            (v.len() == 3).then(|| (v[0], v[1], v[2]))
        })
        .map(|(r, b, w)| (r.max(8.0), b.max(8.0), w.clamp(MINI_MIN_W, MINI_MAX_W)))
        .unwrap_or((16.0, 16.0, 400.0))
}

/// youtube.com's player menu: dark and translucent, rounded, 40 px rows with a
/// 24 px icon, and a switch-like checkbox at the end of on/off rows.
/// The open menu, drawn in the window it was opened in. A long menu scrolls
/// rather than running off a small window (the picture-in-picture one).
pub(crate) fn menu_element(window: &Window, cx: &App) -> Option<AnyElement> {
    if !menu_belongs_to(window, cx) {
        return None;
    }
    let p = pal(cx);
    let max_h = (window.viewport_size().height - px(16.)).max(px(80.));
    let (pos, content) = cx.global::<OpenMenu>().0.clone()?;
    if let MenuContent::Player(items) = content {
        return Some(player_menu(pos, items, max_h));
    }
    let blur = store::settings_snapshot().sidebar_blur;
    let menu_bg: Hsla = if !blur {
        p.surface2
    } else if p.dark {
        hsla(0., 0., 0.12, 0.62)
    } else {
        p.surface2.opacity(0.68)
    };
    let is_items = matches!(content, MenuContent::Items(_));
    if let MenuContent::Items(view) = content {
        return Some(deferred(view).with_priority(4).into_any_element());
    }
    if let MenuContent::Download(dm) = content {
        return Some(deferred(dm).with_priority(4).into_any_element());
    }
    let _ = is_items;
    let is_view = matches!(content, MenuContent::View(_));
    let body = match content {
        MenuContent::View(view) => view.into_any_element(),
        MenuContent::Items(_) | MenuContent::Download(_) | MenuContent::Player(_) => unreachable!(),
    };
    let vp = window.viewport_size();
    let est_w = if is_view { px(296.) } else { px(248.) };
    let x = if pos.x + est_w + px(14.) <= vp.width {
        pos.x + px(10.)
    } else if pos.x - est_w - px(10.) >= px(8.) {
        pos.x - est_w - px(10.)
    } else {
        (vp.width - est_w - px(8.)).max(px(8.))
    };
    let anchor_pos = point(x, pos.y + px(12.));
    Some(
        deferred(
            anchored().position(anchor_pos).snap_to_window_with_margin(px(8.)).child(
                div()
                    .id("ctx-menu")
                    .occlude()
                    .relative()
                    .overflow_hidden()
                    .min_w(if is_view { px(240.) } else { px(240.) })
                    .max_h(max_h)
                    .rounded_xl()
                    .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), menu_bg)))
                    .when(!blur, |d| d.bg(p.surface2).border_1().border_color(p.border))
                    .shadow_xl()
                    .on_mouse_down_out(|_, _, cx| {
                        let tag = cx.try_global::<MenuTag>().and_then(|t| t.0.clone());
                        if let Some(t) = tag {
                            cx.set_global(MenuClosedAt(Some((t, std::time::Instant::now()))));
                        }
                        cx.set_global(MenuTag(None));
                        cx.set_global(OpenMenu(None));
                        cx.refresh_windows();
                    })
                    .child(div().relative().rounded_xl().child(body)),
            ),
        )
        .with_priority(4)
        .into_any_element(),
    )
}

fn player_menu(pos: Point<Pixels>, items: Vec<MenuItem>, max_h: Pixels) -> AnyElement {
    let text = hsla(0., 0., 0.933, 1.);
    let rows = items.into_iter().enumerate().map(move |(i, it)| {
        let act = it.action.clone();
        div()
            .when(it.divider, |d| d.child(div().mx_2p5().my_1p5().h(px(1.)).bg(hsla(0., 0., 1., 0.16))))
            .child(
                div()
                    .id(SharedString::from(format!("pm-{i}")))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .mx_1p5()
                    .px_2p5()
                    .h_8()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(text)
                    .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                    .child(div().w_4().flex_none().flex().justify_center().child(icon(it.icon).size_4().text_color(text)))
                    .child(div().flex_1().min_w_0().truncate().pr_2().child(it.label.clone()))
                    .when_some(it.checked, |d, on| d.child(menu_checkbox(on)))
                    .on_click(move |_, window, cx| {
                        cx.set_global(OpenMenu(None));
                        act(window, cx);
                        cx.refresh_windows();
                    }),
            )
    });
    deferred(
        anchored().position(pos).snap_to_window_with_margin(px(8.)).child(
            div()
                .id("ctx-menu")
                .occlude()
                .w(px(248.))
                .max_h(max_h)
                .overflow_y_scroll()
                .py_1p5()
                .rounded(px(12.))
                // youtube.com blurs what's behind its 60% black; without a blur, a darker fill keeps it readable
                .bg(hsla(0., 0., 0.08, 0.9))
                .on_mouse_down_out(|_, _, cx| {
                    cx.set_global(OpenMenu(None));
                    cx.refresh_windows();
                })
                .children(rows),
        ),
    )
    .with_priority(3)
    .into_any_element()
}

/// youtube.com's on/off checkbox in its menus: a small pill with a knob.
fn menu_checkbox(on: bool) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(34.))
        .h(px(14.))
        .rounded_full()
        .bg(if on { hsla(0., 0., 1., 0.45) } else { hsla(0., 0., 1., 0.3) })
        .relative()
        .child(
            div()
                .absolute()
                .top(px(-3.))
                .when(on, |d| d.right(px(-2.)))
                .when(!on, |d| d.left(px(-2.)))
                .size(px(18.))
                .rounded_full()
                .bg(if on { hsla(0., 0., 1., 1.) } else { hsla(0., 0., 0.75, 1.) })
                .shadow_sm(),
        )
}

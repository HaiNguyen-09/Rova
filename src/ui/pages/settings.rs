use crate::api::services::SB_CATEGORIES;
use crate::i18n::{AppLanguage, t, tf};
use crate::store::{self, Settings};
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};

#[derive(Clone, Copy, PartialEq)]
enum Group {
    Appearance,
    General,
    Playback,
    Captions,
    AmbientLight,
    Shorts,
    SponsorBlock,
    Content,
    SubscriptionsPrivacy,
    Downloads,
    Network,
    Data,
}

const GROUPS: &[(Group, &str, &str)] = &[
    (Group::Appearance, "Appearance", "palette"),
    (Group::General, "General", "circle-user"),
    (Group::Playback, "Playback", "circle-play"),
    (Group::Captions, "Captions", "captions"),
    (Group::AmbientLight, "Ambient light", "sparkles"),
    (Group::Shorts, "Shorts", "zap"),
    (Group::SponsorBlock, "SponsorBlock & DeArrow", "shield-check"),
    (Group::Content, "Content filters", "funnel"),
    (Group::SubscriptionsPrivacy, "Subscriptions & privacy", "tv"),
    (Group::Downloads, "Downloads", "download"),
    (Group::Network, "Network", "network"),
    (Group::Data, "Data", "database"),
];

static SPARKS_MP4: &[u8] = include_bytes!("../../../assets/sparks.mp4");

struct AmbientPreview {
    mpv: Option<std::sync::Arc<crate::player::mpv::Mpv>>,
    frame: Option<std::sync::Arc<RenderImage>>,
    ambient_frame: Option<std::sync::Arc<RenderImage>>,
    old: Vec<std::sync::Arc<RenderImage>>,
    amb_prev: Vec<f32>,
    last_frame_at: std::time::Instant,
    running: bool,
    serial: u64,
}

impl AmbientPreview {
    fn new() -> Self {
        Self {
            mpv: None,
            frame: None,
            ambient_frame: None,
            old: Vec::new(),
            amb_prev: Vec::new(),
            last_frame_at: std::time::Instant::now(),
            running: false,
            serial: 0,
        }
    }

    fn clear_images(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.frame.take() {
            self.old.push(f);
        }
        if let Some(a) = self.ambient_frame.take() {
            self.old.push(a);
        }
        for o in self.old.drain(..) {
            cx.drop_image(o, None);
        }
        self.amb_prev.clear();
    }

    fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if active == self.running {
            return;
        }
        if !active {
            self.serial = self.serial.wrapping_add(1);
            if let Some(m) = self.mpv.take() {
                let _ = m.command(&["stop"]);
                drop(m);
            }
            self.clear_images(cx);
            self.running = false;
            return;
        }
        let Some(path) = Self::ensure_video_file() else {
            return;
        };
        let (tx, rx) = futures::channel::mpsc::unbounded::<crate::player::mpv::MpvEvent>();
        let opts: Vec<(&str, &str)> = vec![
            ("vo", "libmpv"),
            ("hwdec", "no"),
            ("mute", "yes"),
            ("aid", "no"),
            ("sid", "no"),
            ("loop-file", "inf"),
            ("idle", "yes"),
            ("ytdl", "no"),
            ("terminal", "no"),
            ("input-default-bindings", "no"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("framedrop", "vo"),
            ("zimg-fast", "yes"),
            ("sws-scaler", "fast-bilinear"),
        ];
        let Ok(m) = crate::player::mpv::Mpv::new(&opts, move |ev| {
            let _ = tx.unbounded_send(ev);
        }) else {
            return;
        };
        m.set_render_size(480, 270);
        let path_str = path.to_string_lossy().into_owned();
        let _ = m
            .command(&["loadfile", &path_str, "replace", "-1", "pause=no"])
            .or_else(|_| m.command(&["loadfile", &path_str, "replace", "pause=no"]));
        self.mpv = Some(m);
        self.running = true;
        self.last_frame_at = std::time::Instant::now();
        self.serial = self.serial.wrapping_add(1);
        let my_gen = self.serial;
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            let mut rx = rx;
            while let Some(ev) = rx.next().await {
                let mut frame = false;
                for e in std::iter::once(ev).chain(std::iter::from_fn(|| rx.try_recv().ok())) {
                    match e {
                        crate::player::mpv::MpvEvent::Frame => frame = true,
                        crate::player::mpv::MpvEvent::Shutdown => return,
                        _ => {}
                    }
                }
                if !frame {
                    continue;
                }
                let keep = this.update(cx, |ap, cx| {
                    if !ap.running || ap.serial != my_gen {
                        return false;
                    }
                    let Some(m) = ap.mpv.as_ref() else {
                        return false;
                    };
                    let Some(f) = m.take_frame() else {
                        return true;
                    };
                    let now = std::time::Instant::now();
                    let dt = (now.saturating_duration_since(ap.last_frame_at)).as_secs_f32().clamp(0.01, 0.25);
                    ap.last_frame_at = now;
                    let s = store::settings_snapshot();
                    let new_amb = if s.ambilight {
                        crate::player::controller::build_ambient_frame(
                            &f.data,
                            f.width,
                            f.height,
                            s.ambilight_blur,
                            s.ambilight_fade,
                            dt,
                            &mut ap.amb_prev,
                        )
                    } else {
                        None
                    };
                    if let Some(buf) = image::RgbaImage::from_raw(f.width, f.height, f.data) {
                        let img = std::sync::Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buf)]));
                        if let Some(old) = ap.frame.replace(img) {
                            ap.old.push(old);
                        }
                    }
                    match new_amb {
                        Some(a) => {
                            if let Some(old) = ap.ambient_frame.replace(a) {
                                ap.old.push(old);
                            }
                        }
                        None => {
                            if let Some(old) = ap.ambient_frame.take() {
                                ap.old.push(old);
                            }
                        }
                    }
                    while ap.old.len() > 2 {
                        let o = ap.old.remove(0);
                        cx.drop_image(o, None);
                    }
                    cx.notify();
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn ensure_video_file() -> Option<std::path::PathBuf> {
        let dir = store::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("sparks-preview.mp4");
        if std::fs::metadata(&p).map(|m| m.len() as usize == SPARKS_MP4.len()).unwrap_or(false) {
            return Some(p);
        }
        std::fs::write(&p, SPARKS_MP4).ok()?;
        Some(p)
    }
}

impl Render for AmbientPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let s = store::settings_snapshot();
        let theater = s.ambilight_layouts == "theater";
        let op = (s.ambilight_opacity as f32 / 100.0).clamp(0.2, 1.0);
        let spread_scale = 1.0 + (s.ambilight_spread as f32 / 200.0);
        let bg_clear = p.bg.opacity(0.0);
        let bar_bg = if p.dark { hsla(0., 0., 1., 0.14) } else { hsla(0., 0., 0., 0.12) };
        let bar_bg_dim = if p.dark { hsla(0., 0., 1., 0.08) } else { hsla(0., 0., 0., 0.07) };

        let video_w = if theater { px(620.) } else { px(420.) };
        let video_h = if theater { px(240.) } else { px(236.) };
        let amb_w = video_w * spread_scale;
        let amb_h = video_h * spread_scale;

        let amb_layer = self.ambient_frame.clone().filter(|_| s.ambilight).map(|af| {
            div()
                .absolute()
                .top((video_h - amb_h) * 0.5)
                .left((video_w - amb_w) * 0.5)
                .w(amb_w)
                .h(amb_h)
                .child(img(af).size_full().object_fit(ObjectFit::Fill).opacity(op))
                .child(div().absolute().left_0().right_0().bottom_0().h(relative(0.38)).bg(linear_gradient(180., linear_color_stop(bg_clear, 0.), linear_color_stop(p.bg, 1.))))
                .child(div().absolute().left_0().right_0().top_0().h(relative(0.18)).bg(linear_gradient(0., linear_color_stop(bg_clear, 0.), linear_color_stop(p.bg, 1.))))
                .child(div().absolute().top_0().bottom_0().left_0().w(relative(0.18)).bg(linear_gradient(270., linear_color_stop(bg_clear, 0.), linear_color_stop(p.bg, 1.))))
                .child(div().absolute().top_0().bottom_0().right_0().w(relative(0.18)).bg(linear_gradient(90., linear_color_stop(bg_clear, 0.), linear_color_stop(p.bg, 1.))))
        });

        let player_box = div()
            .relative()
            .flex_none()
            .w(video_w)
            .h(video_h)
            .children(amb_layer)
            .child(
                div()
                    .relative()
                    .size_full()
                    .rounded_lg()
                    .overflow_hidden()
                    .bg(rgb(0x000000))
                    .when_some(self.frame.clone(), |d, f| d.child(img(f).size_full().rounded_lg().object_fit(ObjectFit::Cover))),
            );

        // Wireframe metadata under the video (no text, no icons, no images)
        let meta = div()
            .relative()
            .flex()
            .flex_col()
            .gap_2p5()
            .w_full()
            .min_w_0()
            .child(div().h(px(14.)).w(relative(0.72)).rounded_md().bg(bar_bg))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w_0()
                            .child(div().flex_none().size(px(28.)).rounded_full().bg(bar_bg))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .flex_1()
                                    .min_w_0()
                                    .max_w(px(120.))
                                    .child(div().h(px(9.)).w(relative(0.85)).rounded_sm().bg(bar_bg))
                                    .child(div().h(px(7.)).w(relative(0.55)).rounded_sm().bg(bar_bg_dim)),
                            )
                            .child(div().flex_none().w(px(58.)).h(px(24.)).rounded_full().bg(bar_bg)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .flex_none()
                            .child(div().w(px(48.)).h(px(24.)).rounded_full().bg(bar_bg_dim))
                            .child(div().size(px(24.)).rounded_full().bg(bar_bg_dim))
                            .child(div().size(px(24.)).rounded_full().bg(bar_bg_dim)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .p_2p5()
                    .rounded_lg()
                    .bg(bar_bg_dim)
                    .child(div().h(px(8.)).w(relative(0.35)).rounded_sm().bg(bar_bg))
                    .child(div().h(px(7.)).w(relative(0.92)).rounded_sm().bg(bar_bg))
                    .child(div().h(px(7.)).w(relative(0.68)).rounded_sm().bg(bar_bg)),
            );

        // Wireframe Up Next column (no text, no icons, no images)
        let mut upnext = div().relative().flex().flex_col().gap_2().flex_1().min_w(px(160.));
        for _ in 0..4 {
            upnext = upnext.child(
                div()
                    .flex()
                    .gap_2()
                    .items_start()
                    .child(div().flex_none().w(px(92.)).h(px(52.)).rounded_md().bg(bar_bg_dim))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .flex_1()
                            .min_w_0()
                            .pt_0p5()
                            .child(div().h(px(8.)).w(relative(0.95)).rounded_sm().bg(bar_bg))
                            .child(div().h(px(7.)).w(relative(0.65)).rounded_sm().bg(bar_bg_dim))
                            .child(div().h(px(6.)).w(relative(0.45)).rounded_sm().bg(bar_bg_dim)),
                    ),
            );
        }

        let mask_bg = p.bg;
        let border_col = p.border;
        div()
            .relative()
            .w_full()
            .rounded_xl()
            .overflow_hidden()
            .bg(p.bg)
            .p_5()
            .child(if theater {
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_4()
                    .child(player_box)
                    .child(div().flex().gap_4().w_full().min_w_0().child(div().flex_1().min_w_0().child(meta)).child(upnext))
            } else {
                div()
                    .flex()
                    .gap_4()
                    .items_start()
                    .w_full()
                    .min_w_0()
                    .child(div().flex().flex_col().gap_3().w(video_w).flex_none().child(player_box).child(meta))
                    .child(upnext)
            })
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let r = 12.0f32;
                        let k = 0.552_284_75f32 * r;
                        let x0 = f32::from(bounds.origin.x);
                        let y0 = f32::from(bounds.origin.y);
                        let x1 = x0 + f32::from(bounds.size.width);
                        let y1 = y0 + f32::from(bounds.size.height);
                        let mut mask = PathBuilder::fill();
                        // Top-left corner wedge
                        mask.move_to(point(px(x0), px(y0)));
                        mask.line_to(point(px(x0 + r), px(y0)));
                        mask.cubic_bezier_to(
                            point(px(x0), px(y0 + r)),
                            point(px(x0 + r - k), px(y0)),
                            point(px(x0), px(y0 + r - k)),
                        );
                        mask.close();
                        // Top-right corner wedge
                        mask.move_to(point(px(x1), px(y0)));
                        mask.line_to(point(px(x1), px(y0 + r)));
                        mask.cubic_bezier_to(
                            point(px(x1 - r), px(y0)),
                            point(px(x1), px(y0 + r - k)),
                            point(px(x1 - r + k), px(y0)),
                        );
                        mask.close();
                        // Bottom-right corner wedge
                        mask.move_to(point(px(x1), px(y1)));
                        mask.line_to(point(px(x1 - r), px(y1)));
                        mask.cubic_bezier_to(
                            point(px(x1), px(y1 - r)),
                            point(px(x1 - r + k), px(y1)),
                            point(px(x1), px(y1 - r + k)),
                        );
                        mask.close();
                        // Bottom-left corner wedge
                        mask.move_to(point(px(x0), px(y1)));
                        mask.line_to(point(px(x0), px(y1 - r)));
                        mask.cubic_bezier_to(
                            point(px(x0 + r), px(y1)),
                            point(px(x0), px(y1 - r + k)),
                            point(px(x0 + r - k), px(y1)),
                        );
                        mask.close();
                        if let Ok(path) = mask.build() {
                            window.paint_path(path, mask_bg);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_xl()
                    .border_1()
                    .border_color(border_col),
            )
    }
}

pub struct SettingsPage {
    group: Group,
    scroll: ScrollHandle,
    ambient_preview: Entity<AmbientPreview>,
    inputs: Vec<(&'static str, &'static str, Entity<InputState>)>,
    keyword: Entity<InputState>,
    ytdlp_version: Option<String>,
    /// whether FFmpeg was found (None until checked)
    ffmpeg_found: Option<bool>,
    /// downloads::tools_generation() when the tools were last looked for
    tools_gen: u64,
    /// open dropdown (by id) and when the last one closed (an outside click closes it
    /// right before the button's own click would reopen it)
    open_dd: Option<&'static str>,
    closing_dd: Option<&'static str>,
    dd_bounds: std::cell::RefCell<std::collections::HashMap<&'static str, std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>>>,
    dd_zoom: crate::ui::MenuZoom,
    dd_search: Entity<InputState>,
    dd_closed_at: std::time::Instant,
    doh_state: DohCheckState,
    doh_serial: u64,
    search: Entity<InputState>,
    /// SponsorBlock contribution stats for the private ID (None while loading)
    sb_stats: Option<Result<crate::api::services::SbUserInfo, String>>,
    sb_serial: u64,
    amb_bounds: [std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>; 4],
    drag_amb: Option<usize>,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Debug, PartialEq)]
enum DohCheckState {
    Idle,
    Connecting(String),
    Connected(String),
    Failed(String, String),
}

fn fold_diacritics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.to_lowercase().chars() {
        let mapped = match ch {
            'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ' | 'ẩ' | 'ẫ' | 'ậ' | 'ä' | 'å' => 'a',
            'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'ë' => 'e',
            'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ' | 'ở' | 'ỡ' | 'ợ' | 'ö' | 'ø' => 'o',
            'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'ü' | 'û' => 'u',
            'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' | 'ÿ' => 'y',
            'đ' => 'd',
            'ç' => 'c',
            'ñ' => 'n',
            'ş' => 's',
            'ğ' => 'g',
            other => other,
        };
        out.push(mapped);
    }
    out
}

fn dropdown_matches(query: &str, name: &str, detail: &str) -> bool {
    let q = fold_diacritics(query.trim());
    if q.is_empty() {
        return true;
    }
    let q_compact = q.replace([' ', '-', '_'], "");
    let n = fold_diacritics(name);
    let n_compact = n.replace([' ', '-', '_'], "");
    let d = fold_diacritics(detail);
    if n.contains(&q) || n_compact.contains(&q_compact) || d.contains(&q) {
        return true;
    }
    let aliases: &[(&str, &[&str])] = &[
        ("vn", &["vietnam", "viet nam", "vietnamese", "tieng viet"]),
        ("vi", &["vietnam", "viet nam", "vietnamese", "tieng viet"]),
        ("cn", &["china", "chinese", "trung quoc", "tieng trung"]),
        ("zh", &["china", "chinese", "trung quoc", "tieng trung"]),
        ("jp", &["japan", "japanese", "nhat ban", "tieng nhat"]),
        ("ja", &["japan", "japanese", "nhat ban", "tieng nhat"]),
        ("kr", &["korea", "korean", "han quoc", "tieng han"]),
        ("ko", &["korea", "korean", "han quoc", "tieng han"]),
        ("us", &["united states", "america", "my", "english", "hoa ky"]),
        ("gb", &["united kingdom", "britain", "england", "anh"]),
        ("uk", &["united kingdom", "britain", "england", "anh"]),
        ("en", &["english", "tieng anh", "my", "anh"]),
        ("fr", &["france", "french", "phap", "tieng phap"]),
        ("de", &["germany", "german", "duc", "tieng duc"]),
        ("ru", &["russia", "russian", "nga", "tieng nga"]),
        ("th", &["thailand", "thai", "thai lan", "tieng thai"]),
        ("es", &["spain", "spanish", "tay ban nha"]),
        ("pt", &["portugal", "portuguese", "brazil", "bo dao nha"]),
    ];
    let code_lower = detail.trim().to_ascii_lowercase();
    for &(code, kws) in aliases {
        if code_lower == code || n.contains(kws[0]) {
            if kws.iter().any(|kw| kw.contains(&q) || q_compact.contains(&kw.replace(' ', ""))) {
                return true;
            }
        }
    }
    false
}

type Setter = fn(&mut Settings, String);

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let s = store::settings_snapshot();
        let fields: Vec<(&'static str, String, &'static str, Setter)> = vec![
            ("region", s.region.clone(), "US", |s, v| s.region = v.to_uppercase()),
            ("language", s.language.clone(), "en", |s, v| s.language = v),
            ("sb_server", s.sponsorblock_server.clone(), "https://sponsor.ajay.app", |s, v| s.sponsorblock_server = v),
            ("ytdlp", s.ytdlp_path.clone(), "yt-dlp (from PATH)", |s, v| s.ytdlp_path = v),
            ("proxy", s.proxy.clone(), "e.g. socks5://127.0.0.1:9050 or http://host:port", |s, v| s.proxy = v),
            ("doh_custom_url", s.doh_custom_url.clone(), "https://dns.google/dns-query", |s, v| s.doh_custom_url = v),
            ("external", s.external_player.clone(), "Automatic", |s, v| s.external_player = v),
            ("download_dir", s.download_dir.clone(), "Download folder", |s, v| s.download_dir = v),
            ("download_name", s.download_name.clone(), "{title} [{id}]", |s, v| s.download_name = v),
            ("captions_lang", s.captions_lang.clone(), "en", |s, v| s.captions_lang = v),
            ("sb_min", format!("{}", s.sb_min_duration), "0", |s, v| s.sb_min_duration = v.parse().unwrap_or(0.0)),
            ("sb_user_id", s.sb_user_id.clone(), "Paste your private user ID", |s, v| s.sb_user_id = v),
        ];
        let mut inputs = Vec::new();
        let mut subs = Vec::new();
        for (key, val, ph, setter) in fields {
            let st = cx.new(|cx| {
                let mut i = InputState::new(window, cx).placeholder(t(ph));
                i.set_value(val, window, cx);
                i
            });
            subs.push(cx.subscribe_in(&st, window, move |this: &mut Self, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().to_string();
                    let changed_sb = key == "sb_user_id" && v != store::settings_snapshot().sb_user_id;
                    let changed_doh = key == "doh_custom_url" && v != store::settings_snapshot().doh_custom_url;
                    store::update_settings(|s| setter(s, v));
                    if changed_sb {
                        this.load_sb_stats(cx);
                    }
                    if changed_doh {
                        this.verify_doh(cx);
                    }
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        if !changed_doh {
                            toast(cx, t("Saved"));
                        }
                    }
                }
            }));
            inputs.push((key, ph, st));
        }
        let keyword = cx.new(|cx| InputState::new(window, cx).placeholder(t("Add a keyword and press Enter")));
        subs.push(cx.subscribe_in(&keyword, window, |_, st, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let v = st.read(cx).value().trim().to_string();
                if !v.is_empty() {
                    store::update_settings(|s| {
                        if !s.blocked_keywords.contains(&v) {
                            s.blocked_keywords.push(v)
                        }
                    });
                    st.update(cx, |i, cx| i.set_value("", window, cx));
                    cx.refresh_windows();
                }
            }
        }));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search settings")));
        subs.push(cx.subscribe_in(&search, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        }));
        let dd_search = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search…")));
        subs.push(cx.subscribe_in(&dd_search, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        }));
        let ambient_preview = cx.new(|_| AmbientPreview::new());
        let mut page = Self {
            group: Group::Appearance,
            scroll: ScrollHandle::new(),
            ambient_preview,
            inputs,
            keyword,
            ytdlp_version: None,
            ffmpeg_found: None,
            tools_gen: crate::downloads::tools_generation(),
            open_dd: None,
            closing_dd: None,
            dd_bounds: std::cell::RefCell::new(std::collections::HashMap::new()),
            dd_zoom: crate::ui::MenuZoom::closed(),
            dd_search,
            dd_closed_at: std::time::Instant::now() - std::time::Duration::from_secs(5),
            doh_state: DohCheckState::Idle,
            doh_serial: 0,
            search,
            sb_stats: None,
            sb_serial: 0,
            amb_bounds: std::array::from_fn(|_| std::rc::Rc::new(std::cell::Cell::new(Bounds::default()))),
            drag_amb: None,
            _subs: subs,
        };
        page.load_sb_stats(cx);
        page.check_tools(cx);
        if crate::api::auth::signed_in()
            && crate::api::auth::stored_account().is_some_and(|a| a.email.is_none())
        {
            cx.spawn(async move |_, cx| {
                let updated = blocking(crate::api::auth::ensure_account_email).await;
                if updated {
                    let _ = cx.update(|cx| cx.refresh_windows());
                }
            })
            .detach();
        }
        page
    }

    fn amb_frac(bounds: Bounds<Pixels>, x: Pixels) -> f32 {
        let w = f32::from(bounds.size.width);
        if w <= 1.0 {
            0.0
        } else {
            ((f32::from(x) - f32::from(bounds.origin.x)) / w).clamp(0.0, 1.0)
        }
    }

    fn apply_amb_slider(idx: usize, frac: f32, cx: &mut App) {
        let frac = frac.clamp(0.0, 1.0);
        match idx {
            0 => {
                let v = (20.0 + frac * 80.0).round() as u32;
                store::update_settings(|s| s.ambilight_opacity = v.clamp(20, 100));
            }
            1 => {
                let v = (frac * 100.0).round() as u32;
                store::update_settings(|s| s.ambilight_blur = v.min(100));
            }
            2 => {
                let v = (frac * 1000.0).round() as u32;
                store::update_settings(|s| s.ambilight_spread = v.min(1000));
            }
            3 => {
                let v = (frac * 50.0).round() as u32;
                store::update_settings(|s| s.ambilight_fade = v.min(50));
            }
            _ => {}
        }
        crate::player::controller::apply_settings(cx);
        cx.refresh_windows();
    }

    /// Looks for yt-dlp and FFmpeg (again after either was downloaded).
    fn check_tools(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let v = blocking(|| {
                crate::api::streams::ytdlp_path().and_then(|p| {
                    let mut c = std::process::Command::new(p);
                    c.arg("--version");
                    crate::api::streams::hide_window(&mut c);
                    c.output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                })
            })
            .await;
            let ff = blocking(|| crate::downloads::ffmpeg_path().is_some()).await;
            let _ = this.update(cx, |t, cx| {
                t.ytdlp_version = v;
                t.ffmpeg_found = Some(ff);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_sb_stats(&mut self, cx: &mut Context<Self>) {
        let s = store::settings_snapshot();
        self.sb_serial += 1;
        let serial = self.sb_serial;
        self.sb_stats = None;
        if s.sb_user_id.trim().is_empty() {
            cx.notify();
            return;
        }
        let (server, id) = (s.sponsorblock_server.clone(), s.sb_user_id.clone());
        cx.spawn(async move |this, cx| {
            let r = blocking(move || crate::api::services::sponsor_user_info(&server, &id)).await;
            let _ = this.update(cx, |t, cx| {
                if t.sb_serial == serial {
                    t.sb_stats = Some(r.map_err(|e| crate::ui::friendly_error(&e.to_string())));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn input(&self, key: &str) -> Entity<InputState> {
        self.inputs.iter().find(|(k, _, _)| *k == key).map(|(_, _, e)| e.clone()).unwrap()
    }
}

/// Applies a changed setting to the running app (theme, palette, current playback).
fn after_change(id: &str, window: &mut Window, cx: &mut App) {
    if id == "app-language" {
        crate::i18n::apply_component_locale();
        window.set_window_title(&format!("{} - Rova", t("Settings")));
    } else {
        apply_theme(Some(window), cx);
        crate::player::controller::apply_settings(cx);
    }
    crate::ui::app::refresh_all_pages(cx);
}

fn sub_group<T>(label: &str, cx: &mut Context<T>, build: impl FnOnce(&mut Context<T>) -> Div) -> Option<Div> {
    let searching = QUERY.with(|q| !q.borrow().is_empty());
    let before = HITS.with(|h| h.get());
    let body = build(cx);
    let after = HITS.with(|h| h.get());
    if searching && after == before {
        return None;
    }
    let p = pal(cx);
    let heading = if searching {
        USED_SUBGROUP.with(|u| u.set(true));
        let group_name = SEARCH_GROUP.with(|g| g.borrow().clone());
        format!("{group_name} > {}", t(label))
    } else {
        t(label).to_uppercase()
    };
    Some(
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .pb_1p5()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text2)
                    .child(heading),
            )
            .child(body),
    )
}

fn card(cx: &App) -> Div {
    let p = pal(cx);
    CARD_ROW_INDEX.with(|n| n.set(0));
    div().flex().flex_col().rounded_xl().bg(p.surface).px_5().py_2()
}

thread_local! {
    /// Lower-case settings search text while rendering (rows that don't match hide).
    static QUERY: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// Active top-level group name during settings search (for `Group > Section` breadcrumbs).
    static SEARCH_GROUP: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// Whether the current group rendered at least one `sub_group` during settings search.
    static USED_SUBGROUP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Index of the next visible row inside the current `card()` so dividers only go between rows.
    static CARD_ROW_INDEX: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

use crate::player::controller::{CAPTION_COLORS, CAPTION_EDGES, CAPTION_FONTS, CAPTION_OPACITIES as OPACITIES, CAPTION_SIZES};

/// How captions will look with the current settings, over a stand-in for video.
fn caption_preview(s: &Settings) -> AnyElement {
    let rgba = |rgb: u32, pct: u32| {
        let mut c: Hsla = rgb_to(rgb);
        c.a = pct.min(100) as f32 / 100.0;
        c
    };
    let text = div()
        .px_2()
        .py_0p5()
        .font_family(crate::player::controller::caption_font(&s.caption_font))
        // the player's caption size is for a 720p frame; this box is about a third of that
        .text_size(px(s.caption_size as f32 * crate::player::controller::caption_font_scale(&s.caption_font) * 0.45))
        .text_color(rgba(s.caption_color, s.caption_opacity))
        .when(s.caption_background, |d| d.bg(rgba(s.caption_bg_color, s.caption_bg_opacity)))
        .child(t("Captions look like this"));
    div()
        .w(px(320.))
        .h(px(90.))
        .flex()
        .items_end()
        .justify_center()
        .pb_3()
        .rounded_lg()
        .bg(gpui_kit::linear_gradient(
            135.,
            gpui_kit::linear_color_stop(rgb_to(0x5A7FA8), 0.),
            gpui_kit::linear_color_stop(rgb_to(0x2E4A3A), 1.),
        ))
        .child(text)
        .into_any_element()
}

fn rgb_to(c: u32) -> Hsla {
    rgb(c).into()
}

fn row(title: &str, desc: &str, control: impl IntoElement, cx: &App) -> Div {
    row_text(t(title), t(desc), control, cx)
}

fn settings_search_text(text: &str) -> String {
    text.replace(['İ', 'ı'], "i").to_lowercase()
}

thread_local! {
    /// rows that matched the settings search in the section being drawn
    static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn matches_settings_search(labels: &[&str]) -> bool {
    QUERY.with(|query| {
        let query = query.borrow();
        if query.is_empty() {
            return true;
        }
        let hit = labels.iter().any(|label| settings_search_text(label).contains(query.as_str()));
        if hit {
            HITS.with(|h| h.set(h.get() + 1));
        }
        hit
    })
}

fn row_text(title: &str, desc: &str, control: impl IntoElement, cx: &App) -> Div {
    let p = pal(cx);
    if !matches_settings_search(&[title, desc]) {
        return div();
    }
    let idx = CARD_ROW_INDEX.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    div()
        .flex()
        .items_center()
        .justify_between()
        // a control too wide to fit beside the text drops below it
        .flex_wrap()
        .gap_x_6()
        .gap_y_2()
        .min_w_0()
        .py_3()
        .when(idx > 0, |d| d.border_t_1().border_color(p.border))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                // lets a long description wrap instead of widening the page,
                // but never narrower than this
                .min_w(px(240.))
                .gap_0p5()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).child(title.to_string()))
                .when(!desc.is_empty(), |d| d.child(div().text_xs().text_color(p.text2).child(desc.to_string()))),
        )
        .child(div().flex_none().child(control))
}

/// A setting whose control is too wide to sit beside its text: the control goes
/// underneath, across the full width of the card.
fn stacked_row(title: &str, desc: &str, control: impl IntoElement, cx: &App) -> Div {
    let title = t(title);
    let desc = t(desc);
    let p = pal(cx);
    if !matches_settings_search(&[title, desc]) {
        return div();
    }
    let idx = CARD_ROW_INDEX.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    div()
        .flex()
        .flex_col()
        .gap_2()
        .py_3()
        .when(idx > 0, |d| d.border_t_1().border_color(p.border))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).child(title.to_string()))
                .when(!desc.is_empty(), |d| d.child(div().text_xs().text_color(p.text2).child(desc.to_string()))),
        )
        .child(div().w_full().min_w_0().child(control))
}

fn switch(id: &'static str, on: bool, set: fn(&mut Settings, bool), cx: &App) -> impl IntoElement {
    let p = pal(cx);
    let sw_id = format!("st-{id}");
    div()
        .id(id)
        .flex_none()
        .relative()
        .w(px(40.))
        .h(px(22.))
        .rounded_full()
        .cursor_pointer()
        .bg(if on { p.accent } else { p.hover })
        .child(
            canvas(
                move |_, _, _| {},
                move |bounds, _, window, _| {
                    let dot_x = crate::ui::switch_dot_left(&sw_id, on, 3.0, 21.0, window);
                    window.paint_quad(fill(
                        Bounds::new(bounds.origin + point(dot_x, px(3.)), size(px(16.), px(16.))),
                        white(),
                    ).corner_radii(Corners::all(px(8.))));
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_click(move |_, window, cx| {
            store::update_settings(|s| set(s, !on));
            after_change(id, window, cx);
        })
}

/// Inline segmented control, for settings with a few (3 or fewer) options.
fn segmented<T: PartialEq + Clone + 'static>(id: &'static str, options: &[(T, &str)], cur: T, set: fn(&mut Settings, T), cx: &App) -> Div {
    let p = pal(cx);
    let mut d = div().flex().flex_none().p(px(3.)).gap(px(2.)).rounded_lg().bg(p.chip);
    for (i, (v, label)) in options.iter().enumerate() {
        let v2 = v.clone();
        let active = *v == cur;
        d = d.child(
            div()
                .id(SharedString::from(format!("{id}-{i}")))
                .px_3()
                .h(px(28.))
                .flex()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .when(active, |d| d.bg(p.accent).text_color(white()).font_weight(FontWeight::MEDIUM))
                .when(!active, |d| d.text_color(p.text).hover(move |s| s.bg(p.hover)))
                .child(t(label).to_string())
                .on_click(move |_, window, cx| {
                    let v3 = v2.clone();
                    store::update_settings(|s| set(s, v3));
                    after_change(id, window, cx);
                }),
        );
    }
    d
}

fn accent_swatches(cur: u32, cx: &App) -> Div {
    let p = pal(cx);
    let mut d = div().flex().flex_wrap().justify_end().max_w(px(420.)).items_center().gap_1p5();
    for (c, name) in [
        (0xff0033u32, "Red"),
        (0xe11d48, "Rose"),
        (0xf0307e, "Pink"),
        (0xab47bc, "Purple"),
        (0x6366f1, "Indigo"),
        (0x3ea6ff, "Blue"),
        (0x06b6d4, "Cyan"),
        (0x00bfa5, "Teal"),
        (0x10b981, "Emerald"),
        (0x2ba640, "Green"),
        (0xf97316, "Orange"),
        (0xffa000, "Amber"),
    ] {
        let active = c == cur;
        d = d.child(
            div()
                .id(SharedString::from(format!("accent-{name}")))
                .size(px(28.))
                .rounded_full()
                .p(px(3.))
                .border_2()
                .border_color(if active { p.text } else { hsla(0., 0., 0., 0.) })
                .cursor_pointer()
                .child(div().size_full().rounded_full().bg(rgb(c)).flex().items_center().justify_center().when(active, |d| d.child(icon("check").size_3().text_color(white()))))
                .on_click(move |_, window, cx| {
                    store::update_settings(|s| s.accent = c);
                    after_change("accent", window, cx);
                    crate::ui::app_icon::apply(cx);
                }),
        );
    }
    d
}

fn text_field(st: &Entity<InputState>, w: f32, cx: &App) -> impl IntoElement {
    let p = pal(cx);
    div().w(px(w)).px_3().py_1().rounded_lg().border_1().border_color(p.border).bg(p.bg).child(Input::new(st).appearance(false))
}

impl SettingsPage {
    /// The right control for a choice: inline buttons for up to 3 options, a dropdown above that.
    fn choice<T: PartialEq + Clone + 'static>(&self, id: &'static str, options: &[(T, &str)], cur: T, set: fn(&mut Settings, T), cx: &mut Context<Self>) -> AnyElement {
        if options.len() <= 3 {
            return segmented(id, options, cur, set, cx).into_any_element();
        }
        let items: Vec<(String, String, bool, T)> = options.iter().map(|(v, l)| (t(l).to_string(), String::new(), *v == cur, v.clone())).collect();
        let label = items.iter().find(|i| i.2).map(|i| i.0.clone()).unwrap_or_default();
        self.select(id, label, 200., items, set, cx)
    }

    fn app_language(&self, current: AppLanguage, cx: &mut Context<Self>) -> AnyElement {
        let mut label = String::new();
        let items = AppLanguage::OPTIONS.iter().map(|&(language, name)| {
            let selected = language == current;
            if selected {
                label = name.to_string();
            }
            let credit = match language {
                AppLanguage::Azerbaijani => "POMI (MrPOMIDOR4EK)",
                AppLanguage::Russian => "Kushida",
                AppLanguage::Vietnamese => "byocao",
                _ => "",
            };
            (name.to_string(), credit.to_string(), selected, language)
        }).collect();
        self.select("app-language", label, 280., items, set_app_language, cx)
    }

    fn verify_doh(&mut self, cx: &mut Context<Self>) {
        let s = store::settings_snapshot();
        if s.doh_mode != "custom" || !s.proxy.trim().is_empty() {
            self.doh_serial = self.doh_serial.wrapping_add(1);
            self.doh_state = DohCheckState::Idle;
            cx.notify();
            return;
        }
        let label = crate::api::http::doh_provider_label(&s);
        let Some(endpoint) = crate::api::http::doh_endpoint(&s) else {
            self.doh_serial = self.doh_serial.wrapping_add(1);
            self.doh_state = DohCheckState::Failed(label, "Enter a valid https:// DoH provider URL".into());
            cx.notify();
            return;
        };
        self.doh_serial = self.doh_serial.wrapping_add(1);
        let serial = self.doh_serial;
        self.doh_state = DohCheckState::Connecting(label.clone());
        toast(cx, tf!("Connecting to {0}", label));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || crate::api::http::test_doh_connection(&endpoint)).await;
            let _ = this.update(cx, |page, cx| {
                if page.doh_serial != serial {
                    return;
                }
                match res {
                    Ok(()) => {
                        page.doh_state = DohCheckState::Connected(label.clone());
                        toast(cx, tf!("Connected successfully to {0}", label));
                    }
                    Err(e) => {
                        page.doh_state = DohCheckState::Failed(label.clone(), e);
                        if store::settings_snapshot().doh_warn_fallback {
                            toast(cx, tf!("Couldn't connect to {0}", label));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A dropdown button: `items` are (label, detail, active, value).
    fn select<T: Clone + 'static>(&self, id: &'static str, label: String, width: f32, items: Vec<(String, String, bool, T)>, set: fn(&mut Settings, T), cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let blur = store::settings_snapshot().sidebar_blur;
        let menu_bg: Hsla = if !blur {
            p.surface2
        } else if p.dark {
            hsla(0., 0., 0.12, 0.72)
        } else {
            p.surface2.opacity(0.78)
        };
        let is_open = self.open_dd == Some(id);
        let is_closing = self.closing_dd == Some(id) && self.dd_zoom.is_closing();
        let searchable = matches!(id, "app-language" | "dd-lang" | "dd-region");
        let trigger_bounds = self
            .dd_bounds
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| std::rc::Rc::new(std::cell::Cell::new(Bounds::default())))
            .clone();
        let tb_for_canvas = trigger_bounds.clone();
        let mut el = div().relative().flex_none().w(px(width)).child(
            div()
                .id(id)
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .h_9()
                .rounded_lg()
                .border_1()
                .border_color(if is_open { p.accent } else { p.border })
                .bg(p.bg)
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(
                    canvas(
                        move |b, _, _| {
                            tb_for_canvas.set(b);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(div().flex_1().min_w_0().truncate().text_sm().text_color(p.text).child(label))
                .child(icon(if is_open { "chevron-up" } else { "chevron-down" }).size_4().text_color(p.text2))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let just_closed = this.dd_closed_at.elapsed() < std::time::Duration::from_millis(220);
                    if this.open_dd == Some(id) && this.dd_zoom.is_open() {
                        this.closing_dd = Some(id);
                        this.open_dd = None;
                        this.dd_zoom.start_close();
                        this.dd_closed_at = std::time::Instant::now();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_secs_f32(crate::ui::MENU_CLOSE_SECS + 0.02)).await;
                            let _ = this.update(cx, |page, cx| {
                                if page.closing_dd == Some(id) {
                                    page.closing_dd = None;
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    } else if this.closing_dd != Some(id) && !just_closed {
                        this.open_dd = Some(id);
                        this.closing_dd = None;
                        this.dd_zoom = crate::ui::MenuZoom::open_now();
                        if searchable {
                            this.dd_search.update(cx, |inp, cx| inp.set_value("", window, cx));
                            let fh = this.dd_search.read(cx).focus_handle(cx);
                            window.focus(&fh, cx);
                        }
                    }
                    cx.notify();
                })),
        );
        if is_open || is_closing {
            let dd_query = if searchable {
                self.dd_search.read(cx).value().to_string()
            } else {
                String::new()
            };
            let filtered: Vec<_> = items
                .into_iter()
                .filter(|(name, detail, _, _)| !searchable || dropdown_matches(&dd_query, name, detail))
                .collect();
            let list_id = SharedString::from(format!("{id}-list"));
            let mut list_rows = div()
                .id(SharedString::from(format!("{id}-rows")))
                .flex()
                .flex_col()
                .max_h(px(300f32.min(f32::from(cx.global::<crate::ui::app::UiState>().viewport.height) * 0.5 - 88.).max(110.)))
                .overflow_y_scroll()
                .py_1();
            if filtered.is_empty() {
                list_rows = list_rows.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(p.text2)
                        .child(t("No matches")),
                );
            }
            for (i, (name, detail, active, v)) in filtered.into_iter().enumerate() {
                list_rows = list_rows.child(
                    div()
                        .id(SharedString::from(format!("{id}-opt{i}")))
                        .flex()
                        .items_center()
                        .gap_3()
                        .mx_1()
                        .px_2p5()
                        .py_1p5()
                        .rounded_md()
                        .cursor_pointer()
                        .text_sm()
                        .text_color(p.text)
                        .when(active, |d| d.bg(p.hover).font_weight(FontWeight::MEDIUM))
                        .hover(move |s| s.bg(p.hover))
                        .child(div().w_4().flex_none().child(if active { icon("check").size_4().text_color(p.accent).into_any_element() } else { div().into_any_element() }))
                        .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(name))
                        .when(!detail.is_empty(), |d| d.child(div().flex_none().text_xs().text_color(p.text2).child(detail)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let v = v.clone();
                            store::update_settings(|s| set(s, v));
                            this.closing_dd = Some(id);
                            this.open_dd = None;
                            this.dd_zoom.start_close();
                            this.dd_closed_at = std::time::Instant::now();
                            cx.spawn(async move |this, cx| {
                                cx.background_executor().timer(std::time::Duration::from_secs_f32(crate::ui::MENU_CLOSE_SECS + 0.02)).await;
                                let _ = this.update(cx, |page, cx| {
                                    if page.closing_dd == Some(id) {
                                        page.closing_dd = None;
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                            if id == "doh_prov" {
                                this.verify_doh(cx);
                            }
                            after_change(id, window, cx);
                            cx.notify();
                        })),
                );
            }
            let dd_entity = cx.entity().clone();
            let list_el = div()
                .id(list_id)
                .when(is_open, |d| d.occlude())
                .relative()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded_xl()
                .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), menu_bg)))
                .when(!blur, |d| d.bg(p.surface2).border_1().border_color(p.border))
                .shadow_xl()
                .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                    if this.open_dd == Some(id) && this.dd_zoom.is_open() {
                        this.closing_dd = Some(id);
                        this.open_dd = None;
                        this.dd_zoom.start_close();
                        this.dd_closed_at = std::time::Instant::now();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_secs_f32(crate::ui::MENU_CLOSE_SECS + 0.02)).await;
                            let _ = this.update(cx, |page, cx| {
                                if page.closing_dd == Some(id) {
                                    page.closing_dd = None;
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .when(searchable, |d| {
                            d.child(
                                div()
                                    .p_1p5()
                                    .border_b_1()
                                    .border_color(if p.dark { hsla(0., 0., 1., 0.12) } else { p.border })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .px_2p5()
                                            .h_8()
                                            .rounded_lg()
                                            .bg(if p.dark { hsla(0., 0., 1., 0.06) } else { hsla(0., 0., 0., 0.05) })
                                            .child(icon("search").size_3p5().text_color(p.text2))
                                            .child(div().flex_1().min_w_0().child(Input::new(&self.dd_search).appearance(false))),
                                    ),
                            )
                        })
                        .child(nested_scroll(SharedString::from(format!("{id}-wrap")), list_rows)),
                );
            let list = if crate::ui::animations_enabled() {
                if is_closing {
                    let dd_e2 = dd_entity.clone();
                    let list_id_close = SharedString::from(format!("{id}-close"));
                    list_el.relative().with_animation(
                        list_id_close,
                        Animation::new(std::time::Duration::from_secs_f32(crate::ui::MENU_CLOSE_SECS)).with_easing(|t| 1.0 - t * t * t),
                        move |d, p| {
                            if p <= 0.01 {
                                let _ = &dd_e2;
                            }
                            d.opacity(p).top(px((1.0 - p) * -6.0))
                        },
                    )
                    .into_any_element()
                } else {
                    let list_id_open = SharedString::from(format!("{id}-open"));
                    list_el.relative().with_animation(
                        list_id_open,
                        Animation::new(std::time::Duration::from_secs_f32(crate::ui::MENU_OPEN_SECS)).with_easing(ease_out_quint()),
                        |d, t| d.opacity(t).top(px((1.0 - t) * -6.0)),
                    )
                    .into_any_element()
                }
            } else {
                list_el.into_any_element()
            };
            let tb = trigger_bounds.get();
            let anchored_el = if f32::from(tb.size.width) > 1.0 {
                anchored()
                    .attach(tb, Anchor::BottomLeft)
                    .offset(point(px(0.), px(4.)))
                    .child(div().w(px(width)).child(list))
            } else {
                anchored()
                    .snap_to_window_with_margin(px(8.))
                    .child(div().w(px(width)).pt(px(40.)).child(list))
            };
            el = el.child(
                div().absolute().top_0().left_0().w_full().child(
                    deferred(anchored_el).with_priority(5),
                ),
            );
        }
        el.into_any_element()
    }

    /// A dropdown listing `list` (code, name); picks are written with `set`.
    fn dropdown(&self, id: &'static str, list: &'static [(&'static str, &'static str)], cur: String, set: fn(&mut Settings, String), cx: &mut Context<Self>) -> AnyElement {
        let label = format!("{} ({cur})", t(crate::locale::name(list, &cur)));
        let items = list.iter().map(|(code, name)| (t(name).to_string(), code.to_string(), code.eq_ignore_ascii_case(&cur), code.to_string())).collect();
        self.select(id, label, 280., items, set, cx)
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        card(cx)
            .child(row("Theme", "", self.choice("theme", &[("dark".to_string(), "Dark"), ("light".to_string(), "Light"), ("system".to_string(), "System")], s.theme.clone(), |s, v| s.theme = v, cx), cx))
            .child(row("Accent color", "", accent_swatches(s.accent, cx), cx))
            .child(row("Interface size", "", self.choice("scale", &[(0.9f32, "90%"), (1.0, "100%"), (1.1, "110%"), (1.25, "125%")], s.ui_scale, |s, v| s.ui_scale = v, cx), cx))
            .child(row("Density", "", self.choice("density", &[("compact".to_string(), "Compact"), ("default".to_string(), "Default"), ("comfortable".to_string(), "Comfortable")], s.density.clone(), |s, v| s.density = v, cx), cx))
            .child(row("Grid columns", "", self.choice("cols", &[(0u32, "Auto"), (3, "3"), (4, "4"), (5, "5"), (6, "6")], s.grid_columns, |s, v| s.grid_columns = v, cx), cx))
            .child(row("Thumbnail corners", "", self.choice("radius", &[(0.0f32, "Square"), (6.0, "Small"), (12.0, "Rounded"), (18.0, "Large")], s.thumb_radius, |s, v| s.thumb_radius = v, cx), cx))
            .child(row("Up next thumbnail size", "", self.choice("up-next-thumbnail-size", store::UP_NEXT_THUMBNAIL_SIZES, s.up_next_thumbnail_width, |s, v| s.up_next_thumbnail_width = v, cx), cx))
            .child(row(
                "Render Blur",
                "",
                switch("sidebar-blur", s.sidebar_blur, |s, v| s.sidebar_blur = v, cx),
                cx,
            ))
            .child(row(
                "Animation",
                "",
                switch("animations", s.animations, |s, v| s.animations = v, cx),
                cx,
            ))
            .child(row(
                "Always show scrollbars",
                "Otherwise they appear when the pointer is over a page. Drag one, or click its track, to scroll",
                switch("sbar", s.always_scrollbars, |s, v| s.always_scrollbars = v, cx),
                cx,
            ))
            .child(row(
                "Always show tab bar",
                "Keep the tab bar visible even when only one tab is open",
                switch("tbar", s.always_show_tab_bar, |s, v| s.always_show_tab_bar = v, cx),
                cx,
            ))
            .child(row("Start page", "", self.choice("start", &[("home".to_string(), "Home"), ("subscriptions".to_string(), "Subscriptions"), ("history".to_string(), "History")], s.start_page.clone(), |s, v| s.start_page = v, cx), cx))
            .when(cfg!(windows), |card| card.child(row(
                "Minimize to tray",
                "Keep Rova open in the Windows notification area when you minimize or close it",
                switch("minimize-to-tray", s.minimize_to_tray, |s, v| s.minimize_to_tray = v, cx),
                cx,
            )))
    }

    fn account_and_language(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        let incognito = crate::incognito::active();
        let account = crate::api::auth::stored_account().filter(|_| crate::api::auth::has_stored_account());
        let account_ctl = if incognito {
            pill("acct-incognito-off", Some("incognito"), "Turn off Incognito", cx)
                .on_click(|_, _, cx| crate::ui::app::set_incognito(false, cx))
        } else if account.is_some() {
            pill("acct-out", Some("log-out"), "Sign out", cx).on_click(|_, _, cx| crate::ui::app::sign_out(cx))
        } else {
            pill("acct-in", Some("circle-user"), "Sign in", cx).on_click(|_, window, cx| crate::ui::app::open_sign_in(window, cx))
        };
        let account_desc = if incognito {
            match account {
                Some(a) => tf!("{0} · Paused while Incognito is on", a.email.unwrap_or(a.name)),
                None => t("Paused while Incognito is on").into(),
            }
        } else {
            account
                .map(|a| a.email.unwrap_or(a.name))
                .unwrap_or_else(|| t("Personal recommendations, subscriptions, likes and history").into())
        };
        div()
            .flex()
            .flex_col()
            .gap_5()
            .children(sub_group("Account", cx, |cx| {
                card(cx)
                    .child(row_text(t("YouTube account"), &account_desc, account_ctl, cx))
                    .child({
                        let (desc, ctl) = if incognito {
                            let desc = match crate::api::web::stored_account_name().filter(|_| crate::api::web::has_stored_session()) {
                                Some(name) => tf!("{0} · Paused while Incognito is on", name),
                                None => t("Paused while Incognito is on").into(),
                            };
                            (
                                desc,
                                pill("web-incognito-off", Some("incognito"), "Turn off Incognito", cx)
                                    .on_click(|_, _, cx| crate::ui::app::set_incognito(false, cx)),
                            )
                        } else {
                            match crate::api::web::account_name().filter(|_| crate::api::web::connected()) {
                                Some(name) => (
                                    tf!("Connected as {0}. Videos you watch here show in your YouTube history and resume where you stopped on your other devices", name),
                                    pill("web-out", Some("unlink"), "Disconnect", cx).on_click(|_, _, cx| crate::ui::app::disconnect_web(cx)),
                                ),
                                None if crate::api::auth::signed_in() => (
                                    "Your YouTube sign-in already does this: videos you watch here show in your YouTube history and resume on your phone. A browser session is a fallback for when that stops working".to_string(),
                                    pill("web-in", Some("history"), "Connect", cx).on_click(|_, _, cx| crate::ui::app::open_web_sign_in(cx)),
                                ),
                                None => (
                                    "Sign in through your browser so videos you watch here show in your YouTube history and resume on your phone. It also plays age-restricted videos and ones YouTube shows a bot check for".to_string(),
                                    pill("web-in", Some("history"), "Connect", cx).on_click(|_, _, cx| crate::ui::app::open_web_sign_in(cx)),
                                ),
                            }
                        };
                        row("YouTube watch history", &desc, ctl, cx)
                    })
                    .child(row(
                        "Cast over LAN",
                        crate::lan_cast::url(cx).unwrap_or("Send a YouTube link from your phone"),
                        if let Some(url) = crate::lan_cast::url(cx).map(str::to_owned) {
                            div().flex().gap_2()
                                .child(pill("cast-copy", Some("copy"), "Copy link", cx).on_click(move |_, _, cx| copy_to_clipboard(url.clone(), cx)))
                                .child(pill("cast-stop", None, "Stop", cx).on_click(|_, _, cx| crate::lan_cast::stop(cx)))
                        } else {
                            div().child(pill("cast-start", Some("play"), "Start", cx).on_click(|event, window, cx| {
                                let launch = |address, window: &mut Window, cx: &mut App| {
                                    if crate::lan_cast::start(address, window.window_handle(), cx).is_err() {
                                        toast(cx, t("Couldn't connect to the local network"));
                                    }
                                };
                                let addresses = crate::lan_cast::addresses().unwrap_or_default();
                                match addresses.as_slice() {
                                    [] => toast(cx, t("Couldn't connect to the local network")),
                                    [address] => launch(*address, window, cx),
                                    _ => {
                                        let choices = addresses.into_iter().map(|address| {
                                            crate::ui::app::MenuItem::new("network", address.to_string(), move |window, cx| launch(address, window, cx))
                                        }).collect();
                                        crate::ui::app::open_menu_tagged("cast-addr", event.position(), choices, window, cx);
                                    }
                                }
                            }))
                        },
                        cx,
                    ))
            }))
            .children(sub_group("Language & region", cx, |cx| {
                card(cx)
                    .child(row("App language", "", self.app_language(s.app_language, cx), cx))
                    .child(row("YouTube language", "Titles, dates and YouTube's text", self.dropdown("dd-lang", crate::locale::LANGUAGES, s.language.clone(), |s, v| s.language = v, cx), cx))
                    .child(row("Region", "Trending, Explore and search results", self.dropdown("dd-region", crate::locale::REGIONS, s.region.clone(), |s, v| s.region = v, cx), cx))
                    .child(row("Force original audio", "Play the original language instead of auto-dubbed tracks", switch("orig", s.original_audio, |s, v| s.original_audio = v, cx), cx))
                    .child(row(
                        "Disable YouTube auto-translate",
                        "Keep original video titles, chapters and descriptions instead of YouTube's automatic translations",
                        switch("no-yt-translate", s.disable_auto_translate, |s, v| s.disable_auto_translate = v, cx),
                        cx,
                    ))
            }))
            .children(sub_group("Integrations", cx, |cx| {
                card(cx)
                    .child(row(
                        "Discord Rich Presence",
                        "Show what you're watching on your Discord profile",
                        switch("discord-rpc", s.discord_rpc, |s, v| s.discord_rpc = v, cx),
                        cx,
                    ))
                    .child(row(
                        "Developer mode",
                        "Show live diagnostic overlay (layout, player, Ambilight, Discord RPC)",
                        switch("dev-mode", s.dev_mode, |s, v| s.dev_mode = v, cx),
                        cx,
                    ))
            }))
            .children(sub_group("About", cx, |cx| {
                let mpv = crate::player::mpv::available();
                card(cx)
                    .child(row("Rova", "Version 1.5", div(), cx))
                    .child(row("Made by", "h_nguynn0", div(), cx))
                    .child(row("Video engine", if mpv { "libmpv" } else if cfg!(windows) { "libmpv-2.dll not found" } else { "libmpv not found (install the libmpv package)" }, div(), cx))
                    .child(row("yt-dlp", self.ytdlp_version.as_deref().unwrap_or("not installed"), div(), cx))
            }))
    }

    fn playback(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        div()
            .flex()
            .flex_col()
            .gap_5()
            .children(sub_group("Video & quality", cx, |cx| {
                card(cx)
                    .child(row(
                        "Default quality",
                        "Maximum resolution to start videos at",
                        self.choice("q", &[(2160u32, "4K"), (1440, "1440p"), (1080, "1080p"), (720, "720p"), (480, "480p"), (360, "360p")], s.default_quality, |s, v| s.default_quality = v, cx),
                        cx,
                    ))
                    .child(row("Remember last quality", "Use the quality you picked last as the default", switch("rq", s.remember_quality, |s, v| s.remember_quality = v, cx), cx))
                    .child(row(
                        "Preferred codec",
                        "Up to 1080p (2K+ uses VP9, no AV1)",
                        self.choice(
                            "codec",
                            &[("av1".to_string(), "AV1"), ("vp9".to_string(), "VP9"), ("h264".to_string(), "H.264")],
                            s.codec_pref.clone(),
                            |s, v| {
                                s.codec_pref = v;
                                s.codec_pref_custom = true;
                            },
                            cx,
                        ),
                        cx,
                    ))
                    .child(row("Enhanced bitrate", "Picks the highest-bitrate stream YouTube offers for the chosen quality", switch("ebr", s.enhanced_bitrate, |s, v| s.enhanced_bitrate = v, cx), cx))
                    .child(row("Default speed", "", self.choice("speed", &[(0.75f64, "0.75x"), (1.0, "1x"), (1.25, "1.25x"), (1.5, "1.5x"), (1.75, "1.75x"), (2.0, "2x")], s.default_speed, |s, v| s.default_speed = v, cx), cx))
                    .child(row("Hardware decoding", "Takes effect after restart", switch("hw", s.hwdec, |s, v| s.hwdec = v, cx), cx))
            }))
            .children(sub_group("Player appearance", cx, |cx| {
                card(cx)
                    .child(row("Theater mode", "Use the wider player layout when opening a video", switch("theater-mode", s.theater_mode, |s, v| s.theater_mode = v, cx), cx))
                    .child(row("Borderless video", "Remove the rounded frame and border around the video (does not apply to Picture-in-Picture)", switch("video-borderless", s.video_borderless, |s, v| s.video_borderless = v, cx), cx))
                    .child(row("Most replayed graph", "Heat line above the seek bar", switch("heat", s.show_heatmap, |s, v| s.show_heatmap = v, cx), cx))
            }))
            .children(sub_group("Behavior & controls", cx, |cx| {
                card(cx)
                    .child(row("Arrow key seek step", "", self.choice("step", &[(5.0f64, "5s"), (10.0, "10s"), (15.0, "15s"), (30.0, "30s")], s.seek_step, |s, v| s.seek_step = v, cx), cx))
                    .child(row("Autoplay next video", "", switch("autoplay", s.autoplay_next, |s, v| s.autoplay_next = v, cx), cx))
                    .child(row(
                        "Continue playing prompt",
                        "Pause playback after playing for a long time with no interaction",
                        switch("continue-playing", s.continue_watching_prompt, |s, v| s.continue_watching_prompt = v, cx),
                        cx,
                    ))
                    .child(row("Resume where you left off", "", switch("resume", s.resume_playback, |s, v| s.resume_playback = v, cx), cx))
                    .child(row("Loop videos by default", "", switch("loop", s.loop_video, |s, v| s.loop_video = v, cx), cx))
                    .child(row("Play videos on hover", "Muted preview when the pointer rests on a thumbnail", switch("hovp", s.hover_preview, |s, v| s.hover_preview = v, cx), cx))
            }))
            .children(sub_group("Audio & external", cx, |cx| {
                card(cx)
                    .child(row("Background play", "Keep playing when the window is minimized (off: pause, resume on restore)", switch("bgp", s.background_play, |s, v| s.background_play = v, cx), cx))
                    .child(row("Audio only mode", "", switch("ao", s.audio_only, |s, v| s.audio_only = v, cx), cx))
                    .child(row(
                        "Normalize volume",
                        "Turn loud videos down to YouTube's level. Works with the equalizer",
                        switch("norm-vol", s.normalize_volume, |s, v| s.normalize_volume = v, cx),
                        cx,
                    ))
                    .child(row(
                        "External player",
                        &match crate::downloads::detect_player() {
                            Some((name, _)) => tf!("Leave empty to use {0}, which is installed. Or enter the path to another player", name),
                            None => "Leave empty to use VLC or mpv when installed, or your default player. Or enter the path to another player".to_string(),
                        },
                        text_field(&self.input("external"), 320., cx),
                        cx,
                    ))
            }))
    }

    fn captions(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        card(cx)
            .child(row("Captions on by default", "", switch("cc", s.captions_enabled, |s, v| s.captions_enabled = v, cx), cx))
            .child(row("Caption language", "Preferred subtitle track", self.dropdown("dd-cap", crate::locale::CAPTION_LANGUAGES, s.captions_lang.clone(), |s, v| s.captions_lang = v, cx), cx))
            .child(row("Caption size", "", self.choice("capsize", CAPTION_SIZES, s.caption_size, |s, v| s.caption_size = v, cx), cx))
            .child(row(
                "Caption font",
                "",
                self.choice("capfont", &CAPTION_FONTS.iter().map(|&(v, l)| (v.to_string(), l)).collect::<Vec<_>>(), s.caption_font.clone(), |s, v| s.caption_font = v, cx),
                cx,
            ))
            .child(row("Caption color", "", self.choice("capcolor", CAPTION_COLORS, s.caption_color, |s, v| s.caption_color = v, cx), cx))
            .child(row("Caption opacity", "", self.choice("capop", OPACITIES, s.caption_opacity, |s, v| s.caption_opacity = v, cx), cx))
            .child(row("Caption background", "", switch("capbg", s.caption_background, |s, v| s.caption_background = v, cx), cx))
            .when(s.caption_background, |d| {
                d.child(row("Background color", "", self.choice("capbgc", CAPTION_COLORS, s.caption_bg_color, |s, v| s.caption_bg_color = v, cx), cx))
                    .child(row("Background opacity", "", self.choice("capbgo", OPACITIES, s.caption_bg_opacity, |s, v| s.caption_bg_opacity = v, cx), cx))
            })
            .when(!s.caption_background, |d| {
                d.child(row(
                    "Character edge",
                    "Around the text when there's no background",
                    self.choice(
                        "capedge",
                        &CAPTION_EDGES.iter().map(|&(v, l)| (v.to_string(), l)).collect::<Vec<_>>(),
                        s.caption_edge.clone(),
                        |s, v| s.caption_edge = v,
                        cx,
                    ),
                    cx,
                ))
            })
            .child(row("Preview", "", caption_preview(&s), cx))
    }

    fn ambient_light(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        let p = pal(cx);
        let presets: &[(&str, u32, u32, u32, u32)] = &[
            ("Subtle", 55, 40, 140, 15),
            ("Balanced", 85, 32, 212, 0),
            ("Vivid", 100, 24, 360, 0),
            ("Cinema", 95, 65, 520, 20),
        ];
        let preset_row = div().flex().flex_wrap().gap_1p5().children(presets.iter().map(|&(label, op, blur, spread, fade)| {
            let active = s.ambilight_opacity == op && s.ambilight_blur == blur && s.ambilight_spread == spread && s.ambilight_fade == fade;
            chip(SharedString::from(format!("amb-pre-{label}")), t(label), active, cx).on_click(move |_, window, cx| {
                store::update_settings(|st| {
                    st.ambilight_opacity = op;
                    st.ambilight_blur = blur;
                    st.ambilight_spread = spread;
                    st.ambilight_fade = fade;
                });
                after_change("amb-preset", window, cx);
            })
        }));
        let spread_pct = ((s.ambilight_spread as f32 / 10.0).round() as u32).min(100);
        let fade_label = if s.ambilight_fade == 0 {
            t("Off").to_string()
        } else {
            format!("{:.1}s", s.ambilight_fade as f32 * 0.1)
        };
        let sliders = [
            (0usize, "Opacity", format!("{}%", s.ambilight_opacity), ((s.ambilight_opacity.saturating_sub(20)) as f32 / 80.0).clamp(0.0, 1.0)),
            (1usize, "Blur", format!("{}%", s.ambilight_blur), (s.ambilight_blur as f32 / 100.0).clamp(0.0, 1.0)),
            (2usize, "Spread", format!("{spread_pct}%"), (s.ambilight_spread as f32 / 1000.0).clamp(0.0, 1.0)),
            (3usize, "Edge fade", fade_label, (s.ambilight_fade as f32 / 50.0).clamp(0.0, 1.0)),
        ];
        let mut settings_card = card(cx)
            .child(row("Enable Ambient light", "Real-time blurred glow of the video's colors around the player", switch("amb", s.ambilight, |s, v| s.ambilight = v, cx), cx))
            .child(row("Preset", "", preset_row, cx))
            .child(row(
                "Active in layouts",
                "",
                self.choice(
                    "amb-layout",
                    &[("all".to_string(), "All"), ("default".to_string(), "Default only"), ("theater".to_string(), "Theater only")],
                    s.ambilight_layouts.clone(),
                    |s, v| s.ambilight_layouts = v,
                    cx,
                ),
                cx,
            ));
        for (idx, label, val_str, frac) in sliders {
            let cell = self.amb_bounds[idx].clone();
            let slider_el = div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id(SharedString::from(format!("amb-set-sl-{idx}")))
                        .w(px(240.))
                        .h_6()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .relative()
                        .child(canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().size_full())
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(4.))
                                .rounded_full()
                                .bg(p.hover)
                                .child(div().h_full().rounded_full().w(relative(frac)).bg(p.accent))
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(-5.))
                                        .left(relative(frac))
                                        .ml(px(-7.))
                                        .size(px(14.))
                                        .rounded_full()
                                        .bg(p.accent)
                                        .border_2()
                                        .border_color(p.surface),
                                ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                this.drag_amb = Some(idx);
                                let f = Self::amb_frac(this.amb_bounds[idx].get(), ev.position.x);
                                Self::apply_amb_slider(idx, f, cx);
                                cx.notify();
                            }),
                        ),
                )
                .child(div().w(px(46.)).text_right().text_sm().text_color(p.text2).child(val_str));
            settings_card = settings_card.child(row(label, "", slider_el, cx));
        }
        settings_card = settings_card.child(row(
            "Reset to defaults",
            "",
            div()
                .id("amb-reset")
                .px_3()
                .py_1p5()
                .rounded_full()
                .cursor_pointer()
                .bg(p.chip)
                .hover(move |s| s.bg(p.hover))
                .text_sm()
                .text_color(p.text)
                .child(t("Reset"))
                .on_click(|_, window, cx| {
                    store::update_settings(|st| {
                        st.ambilight_opacity = 85;
                        st.ambilight_blur = 32;
                        st.ambilight_spread = 212;
                        st.ambilight_fade = 0;
                        st.ambilight_layouts = "all".into();
                    });
                    after_change("amb-reset", window, cx);
                }),
            cx,
        ));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.ambient_preview.clone())
            .child(settings_card)
    }

    fn shorts(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        card(cx)
            .child(row("Disable Shorts", "", switch("hs", s.hide_shorts, |s, v| s.hide_shorts = v, cx), cx))
            .child(row("Shorts: play next automatically", "Move to the next Short when one ends", switch("sha", s.shorts_autoadvance, |s, v| s.shorts_autoadvance = v, cx), cx))
            .child(row(
                "Preload upcoming Shorts",
                "Buffer the start of this many videos ahead of playback",
                self.choice(
                    "shorts-preload",
                    &[(0, "Off"), (1, "1"), (2, "2"), (3, "3"), (4, "4"), (5, "5")],
                    s.shorts_preload.min(crate::player::shorts_preload::MAX_AHEAD),
                    |s, v| s.shorts_preload = v,
                    cx,
                ),
                cx,
            ))
            .child(row("Open Shorts in the regular player", "", switch("shp", s.shorts_in_player, |s, v| s.shorts_in_player = v, cx), cx))
            .child(row(
                "YouTube-style Shorts layout",
                "Place channel info outside the video (like YouTube) with customizable controls",
                switch("shyt", s.shorts_yt_layout, |s, v| s.shorts_yt_layout = v, cx),
                cx,
            ))
            .when(s.shorts_yt_layout, |d| {
                d.child(row(
                    "Edge navigation buttons",
                    "Place the up/down Short buttons on the far right edge",
                    switch("shen", s.shorts_edge_nav, |s, v| s.shorts_edge_nav = v, cx),
                    cx,
                ))
                .child(row("Show Subscribe button", "", switch("shsub", s.shorts_show_subscribe, |s, v| s.shorts_show_subscribe = v, cx), cx))
                .child(row("Show Dislike button", "", switch("shdis", s.shorts_show_dislike, |s, v| s.shorts_show_dislike = v, cx), cx))
            })
    }

    fn sponsorblock(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let s = store::settings_snapshot();
        let mut c = card(cx)
            .child(row("Enable SponsorBlock", "", switch("sb", s.sponsorblock, |s, v| s.sponsorblock = v, cx), cx))
            .child(row("Show skip notifications", "With an “Unskip” button", switch("sbn", s.sb_notify, |s, v| s.sb_notify = v, cx), cx))
            .child(row("Minimum segment duration (seconds)", "", text_field(&self.input("sb_min"), 100., cx), cx))
            .child(row("Server", "", text_field(&self.input("sb_server"), 320., cx), cx))
            .child(stacked_row(
                "Private user ID",
                "Paste the ID from the SponsorBlock extension or another app, or generate one. Keep it secret.",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child({
                        let p = pal(cx);
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_1()
                            .rounded_lg()
                            .border_1()
                            .border_color(p.border)
                            .bg(p.bg)
                            .child(Input::new(&self.input("sb_user_id")).appearance(false))
                    })
                    .when(!s.sb_user_id.is_empty(), |d| {
                        let id = s.sb_user_id.clone();
                        d.child(pill("sbid-copy", Some("copy"), "Copy", cx).flex_none().on_click(move |_, _, cx| {
                            copy_to_clipboard(id.clone(), cx);
                            toast(cx, t("Private ID copied"));
                        }))
                    })
                    .child(pill("sbid-gen", Some("key-round"), "Generate", cx).flex_none().on_click(cx.listener(|this, _, window, cx| {
                        let id = crate::api::services::new_sb_user_id();
                        store::update_settings(|s| s.sb_user_id = id.clone());
                        this.input("sb_user_id").update(cx, |i, cx| i.set_value(id, window, cx));
                        toast(cx, t("New SponsorBlock ID created"));
                        this.load_sb_stats(cx);
                        after_change("sbid", window, cx);
                    }))),
                cx,
            ));
        for (cat, name, color) in SB_CATEGORIES {
            let cur = s.sb_actions.get(*cat).cloned().unwrap_or_else(|| "off".into());
            let opts: Vec<(String, &str)> = [("skip", "Auto skip"), ("ask", "Ask"), ("show", "Show in seek bar"), ("off", "Off")]
                .into_iter()
                .filter(|(v, _)| !(*cat == "poi_highlight" && (*v == "skip" || *v == "ask")))
                .map(|(v, l)| (v.to_string(), l))
                .collect();
            let items = opts.iter().map(|(v, l)| (t(l).to_string(), String::new(), *v == cur, (cat.to_string(), v.clone()))).collect();
            let label = opts.iter().find(|(v, _)| *v == cur).map(|(_, l)| t(l).to_string()).unwrap_or_default();
            let id: &'static str = Box::leak(format!("sbcat-{cat}").into_boxed_str());
            let ctl = self.select(id, label, 180., items, |s, (c, v): (String, String)| {
                s.sb_actions.insert(c, v);
            }, cx);
            c = c.child(
                row(name, "", div().flex().items_center().gap_3().child(div().size_3().rounded_full().bg(rgb(*color))).child(ctl), cx),
            );
        }
        let _ = p;
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(self.sb_stats_card(cx))
            .child(c)
            .child(
                card(cx)
                    .child(row("DeArrow titles", "", switch("dat", s.dearrow_titles, |s, v| s.dearrow_titles = v, cx), cx))
                    .child(row("DeArrow thumbnails", "", switch("dath", s.dearrow_thumbnails, |s, v| s.dearrow_thumbnails = v, cx), cx))
                    .child(row("Return YouTube Dislike", "", switch("ryd", s.ryd, |s, v| s.ryd = v, cx), cx)),
            )
    }

    /// Contribution stats for the private ID, like the extension's popup.
    fn sb_stats_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let s = store::settings_snapshot();
        if s.sb_user_id.trim().is_empty() || !matches_settings_search(&[t("sponsorblock stats contributions segments saved")]) {
            return div().into_any_element();
        }
        let stat = |value: String, label: &str| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .gap_1()
                .p_4()
                .rounded_lg()
                .bg(p.bg)
                .child(div().text_xl().font_weight(FontWeight::BOLD).text_color(p.text).child(value))
                .child(div().text_xs().text_color(p.text2).child(t(label).to_string()))
        };
        let body = match &self.sb_stats {
            None => div().py_3().text_sm().text_color(p.text2).child(t("Loading your stats…")).into_any_element(),
            Some(Err(e)) => div()
                .flex()
                .items_center()
                .justify_between()
                .py_3()
                .child(div().text_sm().text_color(p.text2).child(tf!("Couldn't load stats: {0}", e)))
                .child(pill("sb-retry", Some("refresh-cw"), "Retry", cx).on_click(cx.listener(|this, _, _, cx| this.load_sb_stats(cx))))
                .into_any_element(),
            Some(Ok(u)) => {
                let fmt = crate::api::services::compact_count;
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .py_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(p.text)
                            .child(icon("shield-check").size_4().text_color(p.accent))
                            .child(if u.user_name.is_empty() { t("Your contributions").to_string() } else { tf!("{0}, your contributions", u.user_name) })
                            .when(u.vip, |d| d.child(div().px_2().rounded_full().bg(p.accent).text_xs().text_color(white()).child("VIP"))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(stat(fmt(u.segments), "segments submitted"))
                            .child(stat(fmt(u.views), "skips by others"))
                            .child(stat(crate::api::services::format_saved_minutes(u.minutes_saved), "of people's time saved"))
                            .child(stat(format!("{:.1}", u.reputation), "reputation")),
                    )
                    .when(u.segments == 0, |d| d.child(div().text_xs().text_color(p.text2).child(t("No submissions yet for this ID. Segments you submit will count here."))))
                    .when(u.warnings > 0, |d| d.child(div().text_xs().text_color(p.text2).child(tf!("{0} active warning(s) on this account", u.warnings))))
                    .into_any_element()
            }
        };
        card(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt_2()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Your SponsorBlock stats")))
                    .child(icon_button("sb-refresh", "refresh-cw", cx).on_click(cx.listener(|this, _, _, cx| this.load_sb_stats(cx)))),
            )
            .child(body)
            .into_any_element()
    }

    fn content(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let s = store::settings_snapshot();
        let mut kw = div().flex().flex_wrap().gap_2();
        for k in s.blocked_keywords.iter() {
            let k2 = k.clone();
            kw = kw.child(
                div()
                    .id(SharedString::from(format!("kw-{k}")))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(p.chip)
                    .text_sm()
                    .cursor_pointer()
                    .child(k.clone())
                    .child(icon("x").size_3().text_color(p.text2))
                    .on_click(move |_, _, cx| {
                        let k3 = k2.clone();
                        store::update_settings(|s| s.blocked_keywords.retain(|x| *x != k3));
                        cx.refresh_windows();
                    }),
            );
        }
        let mut chans = div().flex().flex_col();
        for (id, name) in s.blocked_channels.iter() {
            let id2 = id.clone();
            chans = chans.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .py_1()
                    .child(div().text_sm().child(name.clone()))
                    .child(pill(SharedString::from(format!("unb-{id}")), None, "Unblock", cx).on_click(move |_, _, cx| {
                        let i = id2.clone();
                        store::update_settings(|s| s.blocked_channels.retain(|(c, _)| *c != i));
                        cx.refresh_windows();
                    })),
            );
        }
        let mut hidden = div().flex().flex_col();
        for (id, title) in s.hidden_videos.iter() {
            let id2 = id.clone();
            hidden = hidden.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .py_1()
                    .child(div().min_w_0().flex_1().truncate().text_sm().child(title.clone()))
                    .child(pill(SharedString::from(format!("unh-{id}")), None, "Unhide", cx).on_click(move |_, _, cx| {
                        let i = id2.clone();
                        store::update_settings(|s| s.hidden_videos.retain(|(v, _)| *v != i));
                        cx.refresh_windows();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                card(cx)
                    .child(row("Hide live streams", "", switch("hl", s.hide_live, |s, v| s.hide_live = v, cx), cx))
                    .child(row("Hide upcoming / premieres", "", switch("hu", s.hide_upcoming, |s, v| s.hide_upcoming = v, cx), cx))
                    .child(row("Hide members-only videos", "", switch("hmo", s.hide_members_only, |s, v| s.hide_members_only = v, cx), cx))
                    .child(row("Hide comments", "", switch("hc", s.hide_comments, |s, v| s.hide_comments = v, cx), cx))
                    .child(row("Hide related videos", "", switch("hr", s.hide_related, |s, v| s.hide_related = v, cx), cx))
                    .child(row("Hide description", "", switch("hd", s.hide_description, |s, v| s.hide_description = v, cx), cx))
                    .child(row("Hide view counts", "", switch("hv", s.hide_view_counts, |s, v| s.hide_view_counts = v, cx), cx))
                    .child(row("Hide subscriber counts", "", switch("hsc", s.hide_subscriber_counts, |s, v| s.hide_subscriber_counts = v, cx), cx))
                    .child(row("Hide channel avatars", "", switch("ha", s.hide_channel_avatars, |s, v| s.hide_channel_avatars = v, cx), cx))
                    .child(row("Hide chapters", "", switch("hch", s.hide_chapters, |s, v| s.hide_chapters = v, cx), cx))
                    .child(row("Hide Explore / trending", "", switch("he", s.hide_explore, |s, v| s.hide_explore = v, cx), cx))
                    .child(row("Hide watched videos in feeds", "", switch("hw2", s.hide_watched_in_feed, |s, v| s.hide_watched_in_feed = v, cx), cx)),
            )
            .child(
                card(cx)
                    .child(row("Blocked keywords", "", div().border_b_1().border_color(p.border).w(px(280.)).child(Input::new(&self.keyword).appearance(false)), cx))
                    .child(div().py_3().child(kw)),
            )
            .child(
                card(cx)
                    .child(row(
                        "Blocked channels",
                        "",
                        pill("imp-freetube-hidden", Some("upload"), "Import from FreeTube", cx).on_click(|_, _, cx| {
                            let rx = cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: false,
                                prompt: Some(t("Choose FreeTube's settings.db").into()),
                            });
                            cx.spawn(async move |cx| {
                                if let Ok(Ok(Some(paths))) = rx.await {
                                    if let Some(path) = paths.into_iter().next() {
                                        let res = blocking(move || crate::import::import_freetube_blocked_channels(&path)).await;
                                        let _ = cx.update(|cx| match res {
                                            Ok(n) if n > 0 => {
                                                toast(cx, tf!("Imported {0} blocked channels", n));
                                                cx.refresh_windows();
                                            }
                                            Ok(_) => toast(cx, t("No new blocked channels in this file")),
                                            Err(e) => toast(cx, tf!("Import failed: {0}", e)),
                                        });
                                    }
                                }
                            })
                            .detach();
                        }),
                        cx,
                    ))
                    .child(div().py_2().child(if s.blocked_channels.is_empty() { div().text_xs().text_color(p.text2).child(t("None")).into_any_element() } else { chans.into_any_element() })),
            )
            .child(
                card(cx)
                    .child(row("Hidden videos", "", div(), cx))
                    .child(div().py_2().child(if s.hidden_videos.is_empty() { div().text_xs().text_color(p.text2).child(t("None")).into_any_element() } else { hidden.into_any_element() })),
            )
    }

    fn subscriptions_and_privacy(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        div()
            .flex()
            .flex_col()
            .gap_5()
            .children(sub_group("Subscriptions feed", cx, |cx| {
                card(cx)
                    .child(row(
                        "Feed source",
                        "",
                        self.choice("fs", &[("full".to_string(), "Full"), ("rss".to_string(), "RSS")], s.feed_source.clone(), |s, v| s.feed_source = v, cx),
                        cx,
                    ))
                    .child(row("Include Shorts in feed", "Extra request per channel", switch("fis", s.feed_include_shorts, |s, v| s.feed_include_shorts = v, cx), cx))
                    .child(row("Include live streams in feed", "", switch("fil", s.feed_include_live, |s, v| s.feed_include_live = v, cx), cx))
                    .child(row("Group videos by day", "", switch("fgd", s.feed_group_by_day, |s, v| s.feed_group_by_day = v, cx), cx))
            }))
            .children(sub_group("Privacy & history", cx, |cx| {
                card(cx)
                    .child(row("Save watch history", "Kept on this computer, and in your YouTube history when connected above", switch("he2", s.history_enabled, |s, v| s.history_enabled = v, cx), cx))
                    .child(row("Save search history", "", switch("se", s.search_history_enabled, |s, v| s.search_history_enabled = v, cx), cx))
                    .child(row("Clear search history", "", pill("csh", Some("trash-2"), "Clear", cx).on_click(|_, _, cx| {
                        store::search_history_clear();
                        toast(cx, t("Search history cleared"));
                    }), cx))
                    .child(row("Clear watch history", "", pill("cwh", Some("trash-2"), "Clear", cx).on_click(|_, _, cx| {
                        store::history_clear();
                        cx.default_global::<crate::ui::cards::Watched>().0.clear();
                        toast(cx, t("Watch history cleared"));
                    }), cx))
                    .child(row(
                        "Show only YouTube playlists when saving",
                        "Hide local playlists in the Save to playlist menu when signed in",
                        switch("yt-pl-only", s.only_youtube_playlists_in_save, |s, v| s.only_youtube_playlists_in_save = v, cx),
                        cx,
                    ))
            }))
    }

    fn network(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        let p = pal(cx);
        let is_custom = s.doh_mode == "custom";
        let (badge_bg, badge_icon, status_msg): (Hsla, &'static str, String) = if !s.proxy.trim().is_empty() {
            (
                if p.dark { hsla(0., 0., 1., 0.16) } else { hsla(0., 0., 0., 0.12) },
                "circle-minus-fill",
                "DNS over HTTPS is off (bypassed by proxy)".into(),
            )
        } else if !is_custom {
            (
                if p.dark { hsla(0., 0., 1., 0.16) } else { hsla(0., 0., 0., 0.12) },
                "circle-minus-fill",
                "DNS over HTTPS is off".into(),
            )
        } else {
            match &self.doh_state {
                DohCheckState::Connecting(name) => (p.accent, "loader-circle", format!("Connecting to {name}…")),
                DohCheckState::Connected(name) => (
                    if p.dark { rgb(0x166534).into() } else { rgb(0x15803d).into() },
                    "circle-check-fill",
                    format!("DNS over HTTPS is using {name}"),
                ),
                DohCheckState::Failed(name, _) => (
                    rgb(0xe05252).into(),
                    "circle-alert",
                    format!("Couldn't connect to {name}"),
                ),
                DohCheckState::Idle => {
                    let (kind, msg) = crate::api::http::doh_status(&s);
                    match kind {
                        "on" => (
                            if p.dark { rgb(0x166534).into() } else { rgb(0x15803d).into() },
                            "circle-check-fill",
                            msg,
                        ),
                        "warn" => (rgb(0xffa000).into(), "circle-alert", msg),
                        _ => (
                            if p.dark { hsla(0., 0., 1., 0.16) } else { hsla(0., 0., 0., 0.12) },
                            "circle-minus-fill",
                            msg,
                        ),
                    }
                }
            }
        };
        let radio = |id: &'static str, selected: bool, title: &'static str, desc: &'static str, mode_val: &'static str, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_start()
                .gap_3()
                .cursor_pointer()
                .py_0p5()
                .on_click(cx.listener(move |this, _, _, cx| {
                    store::update_settings(|st| st.doh_mode = mode_val.into());
                    this.verify_doh(cx);
                    cx.refresh_windows();
                    cx.notify();
                }))
                .child(
                    div()
                        .mt_0p5()
                        .size(px(18.))
                        .flex_none()
                        .rounded_full()
                        .border_2()
                        .border_color(if selected { p.accent } else { p.text2 })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(selected, |d| d.child(div().size(px(8.)).rounded_full().bg(p.accent))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).child(t(title)))
                        .child(div().text_xs().text_color(p.text2).child(t(desc))),
                )
        };
        let prov_label = if s.doh_provider == "custom" { t("Custom").to_string() } else { "Cloudflare".to_string() };
        let prov_items = vec![
            ("Cloudflare".to_string(), String::new(), s.doh_provider != "custom", "cloudflare".to_string()),
            (t("Custom").to_string(), String::new(), s.doh_provider == "custom", "custom".to_string()),
        ];
        let doh_card = card(cx).child(
            div()
                .py_3()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).child(t("DNS over HTTPS")))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text2)
                                .child(t("Domain Name System over HTTPS (DoH) encrypts site lookups so it's harder for your internet provider or others to see what websites you're about to visit.")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .pb_3()
                        .border_b_1()
                        .border_color(p.border)
                        .child(
                            div()
                                .size(px(28.))
                                .flex_none()
                                .rounded(px(8.))
                                .bg(badge_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(badge_icon).size_4().text_color(if !is_custom || !s.proxy.trim().is_empty() { p.text2 } else { white() })),
                        )
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).child(status_msg)),
                )
                .child(radio(
                    "doh-default",
                    !is_custom,
                    "Default",
                    "Use your default system DNS resolver",
                    "default",
                    cx,
                ))
                .child(radio(
                    "doh-custom",
                    is_custom,
                    "Custom",
                    "Always use secure DNS with control over your provider",
                    "custom",
                    cx,
                ))
                .when(is_custom, |d| {
                    d.child(
                        div()
                            .pl_7()
                            .pt_0p5()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .id("doh-warn-toggle")
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        store::update_settings(|st| st.doh_warn_fallback ^= true);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .size(px(16.))
                                            .flex_none()
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(if s.doh_warn_fallback { p.accent } else { p.text2 })
                                            .when(s.doh_warn_fallback, |d| d.bg(p.accent))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(s.doh_warn_fallback, |d| d.child(icon("check").size_3().text_color(white()))),
                                    )
                                    .child(div().text_sm().text_color(p.text).child(t("Always warn me if secure DNS isn't available"))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(div().text_xs().text_color(p.text2).child(t("Choose provider:")))
                                    .child(self.select("doh_prov", prov_label, 200., prov_items, |st, v| st.doh_provider = v, cx)),
                            )
                            .when(s.doh_provider == "custom", |d| {
                                d.child(
                                    div()
                                        .pt_0p5()
                                        .child(text_field(&self.input("doh_custom_url"), 320., cx)),
                                )
                            }),
                    )
                }),
        );
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                card(cx)
                    .child(row(
                        "Playback client",
                        "Which YouTube app Rova presents itself as to get video streams. Try another one if videos stop playing or fail to load.",
                        self.choice(
                            "sb2",
                            &[
                                ("auto".to_string(), "Auto (recommended)"),
                                ("tv".to_string(), "TV (plays with your sign-in)"),
                                ("visionos".to_string(), "visionOS"),
                                ("android_vr".to_string(), "Android VR"),
                                ("ytdlp".to_string(), "yt-dlp"),
                            ],
                            if s.stream_backend == "innertube" { "visionos".to_string() } else { s.stream_backend.clone() },
                            |s, v| {
                                s.stream_backend = v;
                                crate::api::streams::clear_cache();
                            },
                            cx,
                        ),
                        cx,
                    ))
                    .child(row("Use IPv4 only", "Force IPv4 for new requests. Turn this off if YouTube flags your IPv4 connection.", switch("ipv4", s.ipv4_only, |s, v| s.ipv4_only = v, cx), cx))
                    .child(row("Proxy", "Restart required", text_field(&self.input("proxy"), 320., cx), cx)),
            )
            .child(doh_card)
    }

    fn downloads(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings_snapshot();
        let dir_input = self.input("download_dir");
        card(cx)
            .child(row(
                "Download folder",
                "",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(text_field(&dir_input, 270., cx))
                    .child(pill("dl-browse", Some("folder-open"), "Browse", cx).on_click(move |_, window, cx| {
                        let wh = window.window_handle();
                        let dir_input = dir_input.clone();
                        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: Some(t("Select download folder").into()),
                        });
                        cx.spawn(async move |cx| {
                            let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|p| p.into_iter().next());
                            if let Some(dir) = picked {
                                let path = dir.to_string_lossy().into_owned();
                                let _ = cx.update(|cx| {
                                    store::update_settings(|s| {
                                        s.download_dir = path.clone();
                                        s.download_dir_chosen = true;
                                    });
                                    let _ = wh.update(cx, |_, window, cx| {
                                        dir_input.update(cx, |i, cx| i.set_value(path, window, cx));
                                    });
                                    cx.refresh_windows();
                                });
                            }
                        })
                        .detach();
                    })),
                cx,
            ))
            .child(row("File name", "Use {title}, {channel} and {id}. Leave empty for the default", text_field(&self.input("download_name"), 360., cx), cx))
            .child(row(
                "Default format",
                "",
                self.choice("df", &crate::downloads::FORMATS.iter().map(|(k, l)| (k.to_string(), *l)).collect::<Vec<_>>(), s.download_format.clone(), |s, v| s.download_format = v, cx),
                cx,
            ))
            .child(row(
                "yt-dlp path",
                &match &self.ytdlp_version {
                    Some(v) => tf!("Detected yt-dlp {0}", v),
                    None => "yt-dlp not found — install it for downloads in all qualities and the fallback extractor".into(),
                },
                text_field(&self.input("ytdlp"), 320., cx),
                cx,
            ))
            .child(row(
                "yt-dlp",
                &match &self.ytdlp_version {
                    Some(v) => tf!("Installed ({0}). Downloads in every quality, with SponsorBlock chapters", v),
                    None => "Needed for downloads above 360p. Rova can fetch it for you".into(),
                },
                if let Some(f) = crate::downloads::ytdlp_fetch() {
                    fetch_progress("ytdlp-prog", f, cx)
                } else if self.ytdlp_version.is_some() {
                    pill("ytu", Some("refresh-cw"), "Update", cx)
                        .on_click(|_, _, cx| {
                            cx.spawn(async move |cx| {
                                let out = blocking(|| {
                                    crate::api::streams::ytdlp_path().map(|p| {
                                        let mut c = std::process::Command::new(p);
                                        c.arg("-U");
                                        crate::api::streams::hide_window(&mut c);
                                        c.output().map(|o| String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("").to_string()).unwrap_or_else(|e| e.to_string())
                                    })
                                })
                                .await;
                                let _ = cx.update(|cx| toast(cx, out.unwrap_or_else(|| "yt-dlp not found".into())));
                            })
                            .detach();
                        })
                        .into_any_element()
                } else {
                    pill("get-ytdlp", Some("download"), &tf!("Get yt-dlp ({0})", crate::downloads::YTDLP_SIZE), cx)
                        .on_click(|_, _, cx| crate::downloads::fetch_ytdlp(cx))
                        .into_any_element()
                },
                cx,
            ))
            .child(row(
                "FFmpeg",
                match self.ffmpeg_found {
                    Some(true) => "Installed. Joins the video and audio of downloads above 360p",
                    Some(false) => "Needed to join video and audio above 360p. Rova can fetch it for you",
                    None => "",
                },
                if let Some(f) = crate::downloads::ffmpeg_fetch() {
                    fetch_progress("ffmpeg-prog", f, cx)
                } else if self.ffmpeg_found == Some(false) {
                    pill("get-ffmpeg", Some("download"), &tf!("Get FFmpeg ({0})", crate::downloads::FFMPEG_SIZE), cx)
                        .on_click(|_, _, cx| crate::downloads::fetch_ffmpeg(cx))
                        .into_any_element()
                } else {
                    div().into_any_element()
                },
                cx,
            ))
    }

    fn data_and_about(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let n_subs = store::subscriptions().len();
        let n_hist = store::progress_map().len();
        let n_pl = store::playlists().len();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().text_sm().text_color(p.text2).px_2().child(tf!("{0} subscriptions, {1} history entries, {2} playlists, stored in {3}", n_subs, n_hist, n_pl, store::data_dir().display())))
            .child(
                card(cx)
                    .child(row(
                        "Import",
                        "Takeout, NewPipe, FreeTube, OPML or Rova backup",
                        pill("imp", Some("upload"), "Choose file…", cx).on_click(|_, _, cx| {
                            let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Import".into()) });
                            cx.spawn(async move |cx| {
                                if let Ok(Ok(Some(paths))) = rx.await {
                                    for path in paths {
                                        let res = blocking(move || crate::import::import_file(&path)).await;
                                        let _ = cx.update(|cx| {
                                            match res {
                                                Ok(r) => toast(cx, r.to_string()),
                                                Err(e) => toast(cx, tf!("Import failed: {0}", e)),
                                            }
                                            cx.set_global(crate::ui::cards::Watched(store::progress_map()));
                                            apply_theme(None, cx);
                                        });
                                    }
                                }
                            })
                            .detach();
                        }),
                        cx,
                    ))
                    .child(row("Export full backup", "", export_button("exp-all", "rova-backup.json", ExportKind::Backup, cx), cx))
                    .child(row("Export subscriptions (NewPipe JSON)", "", export_button("exp-np", "subscriptions.json", ExportKind::Subs, cx), cx))
                    .child(row("Export subscriptions (YouTube CSV)", "", export_button("exp-csv", "subscriptions.csv", ExportKind::Subs, cx), cx))
                    .child(row("Export subscriptions (OPML)", "For RSS readers", export_button("exp-opml", "subscriptions.opml", ExportKind::Subs, cx), cx)),
            )
    }
}

#[derive(Clone, Copy)]
enum ExportKind {
    Backup,
    Subs,
}

fn export_button(id: &'static str, name: &'static str, kind: ExportKind, cx: &App) -> Stateful<Div> {
    pill(id, Some("download"), "Export…", cx).on_click(move |_, _, cx| {
        let dir = dirs::document_dir().unwrap_or_else(std::env::temp_dir);
        let rx = cx.prompt_for_new_path(&dir, Some(name));
        cx.spawn(async move |cx| {
            if let Ok(Ok(Some(path))) = rx.await {
                let p2 = path.clone();
                let res = blocking(move || match kind {
                    ExportKind::Backup => crate::import::export_backup(&p2),
                    ExportKind::Subs => crate::import::export_subscriptions(&p2),
                })
                .await;
                let _ = cx.update(|cx| match res {
                    Ok(_) => toast(cx, tf!("Exported to {0}", path.display())),
                    Err(e) => toast(cx, tf!("Export failed: {0}", e)),
                });
            }
        })
        .detach();
    })
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(&self.search, "Search settings", window, cx);
        localize_placeholder(&self.keyword, "Add a keyword and press Enter", window, cx);
        for (_, source, input) in &self.inputs {
            localize_placeholder(input, source, window, cx);
        }
        let tools_gen = crate::downloads::tools_generation();
        if tools_gen != self.tools_gen {
            // a tool finished downloading: show it as installed without a reload
            self.tools_gen = tools_gen;
            self.check_tools(cx);
        }
        let p = pal(cx);
        let query = settings_search_text(self.search.read(cx).value().trim());
        QUERY.with(|q| *q.borrow_mut() = query.clone());
        let mut nav = div().flex().flex_col().gap_1().w(px(240.)).flex_none().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .mb_3()
                .px_3()
                .h_9()
                .rounded_full()
                .border_1()
                .border_color(p.border)
                .bg(p.bg)
                .child(icon("search").size_4().text_color(p.text2))
                .child(div().flex_1().child(Input::new(&self.search).appearance(false).cleanable(true))),
        );
        for (grp, name, ic) in GROUPS {
            let active = query.is_empty() && *grp == self.group;
            let grp = *grp;
            let ic_name = if active { format!("{ic}-fill") } else { (*ic).to_string() };
            nav = nav.child(
                div()
                    .id(SharedString::from(format!("sec-{name}")))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .h_10()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(p.text)
                    .when(active, |d| d.bg(p.chip).font_weight(FontWeight::SEMIBOLD))
                    .hover(move |s| s.bg(p.hover))
                    .child(icon(&ic_name).size_5().text_color(if active { p.accent } else { p.text }))
                    .child(t(name).to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.group = grp;
                        this.scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    })),
            );
        }
        let render_group = |this: &Self, group: Group, cx: &mut Context<Self>| match group {
            Group::Appearance => this.appearance(cx),
            Group::General => this.account_and_language(cx),
            Group::Playback => this.playback(cx),
            Group::Captions => this.captions(cx),
            Group::AmbientLight => this.ambient_light(cx),
            Group::Shorts => this.shorts(cx),
            Group::SponsorBlock => this.sponsorblock(cx),
            Group::Content => this.content(cx),
            Group::SubscriptionsPrivacy => this.subscriptions_and_privacy(cx),
            Group::Downloads => this.downloads(cx),
            Group::Network => this.network(cx),
            Group::Data => this.data_and_about(cx),
        };
        let ambient_visible = self.group == Group::AmbientLight && query.is_empty() && window.bounds().size.height > px(0.);
        self.ambient_preview.update(cx, |ap, cx| ap.set_active(ambient_visible, cx));
        if !query.is_empty() {
            let mut all = div().flex().flex_col().gap_5();
            let mut any = false;
            for (grp, name, _) in GROUPS {
                HITS.with(|h| h.set(0));
                USED_SUBGROUP.with(|u| u.set(false));
                SEARCH_GROUP.with(|g| *g.borrow_mut() = t(name).to_string());
                let body = render_group(self, *grp, cx);
                if HITS.with(|h| h.get()) > 0 {
                    any = true;
                    if USED_SUBGROUP.with(|u| u.get()) {
                        all = all.child(body);
                    } else {
                        all = all.child(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .px_2()
                                        .pb_1p5()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text2)
                                        .child(t(name).to_uppercase()),
                                )
                                .child(body),
                        );
                    }
                }
            }
            if !any {
                all = all.child(div().text_sm().text_color(p.text2).px_2().child(t("No settings match your search")));
            }
            QUERY.with(|q| q.borrow_mut().clear());
            return page_scroll("settings-scroll", &self.scroll).child(
                div().flex().justify_center().gap_8().px_6().pt_6().pb_24().child(nav).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .flex_1()
                        .max_w(px(860.))
                        .min_w_0()
                        .child(section_title(tf!("Results for “{0}”", query), cx).text_2xl())
                        .child(all),
                ),
            );
        }
        let content = render_group(self, self.group, cx);
        let title = GROUPS.iter().find(|s| s.0 == self.group).map(|s| t(s.1)).unwrap_or("");
        page_scroll("settings-scroll", &self.scroll).child(
            div()
                .flex()
                .justify_center()
                .gap_8()
                .px_6()
                .pt_6()
                .pb_24()
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                    let Some(idx) = this.drag_amb else { return };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.drag_amb = None;
                        return;
                    }
                    let f = Self::amb_frac(this.amb_bounds[idx].get(), ev.position.x);
                    Self::apply_amb_slider(idx, f, cx);
                    cx.notify();
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        this.drag_amb = None;
                    }),
                )
                .child(nav)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .flex_1()
                        .max_w(px(860.))
                        .min_w_0()
                        .child(section_title(title, cx).text_2xl())
                        .child(content),
                ),
        )
    }
}

/// "Downloading… 42%" with a bar, shown in place of a tool's Get button.
fn fetch_progress(id: &'static str, f: crate::downloads::ToolFetch, cx: &App) -> AnyElement {
    let p = pal(cx);
    let (label, frac) = match f {
        crate::downloads::ToolFetch::Downloading(n) => (tf!("Downloading… {0}%", n), n as f32 / 100.0),
        crate::downloads::ToolFetch::Unpacking => (t("Unpacking…").to_string(), 1.0),
    };
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_1()
        .w(px(180.))
        .child(div().text_sm().text_color(p.text2).child(label))
        .child(div().h(px(4.)).w_full().rounded_full().bg(p.hover).child(div().h_full().w(relative(frac)).rounded_full().bg(p.accent)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::settings_search_text;

    #[test]
    fn settings_search_accepts_dotted_and_dotless_i() {
        assert_eq!(settings_search_text("İzleme"), "izleme");
        assert_eq!(settings_search_text("AYARI"), settings_search_text("ayarı"));
    }
}

/// Changes the app language. The YouTube and caption languages follow it while
/// they still match the previous app language, so a separate choice is kept (#122).
fn set_app_language(s: &mut Settings, language: AppLanguage) {
    let old = s.app_language.code();
    if s.language.eq_ignore_ascii_case(old) {
        s.language = language.code().to_string();
    }
    if s.captions_lang.eq_ignore_ascii_case(old) {
        s.captions_lang = language.code().to_string();
    }
    s.app_language = language;
}

#[cfg(test)]
mod app_language_tests {
    use super::{AppLanguage, Settings, set_app_language};

    #[test]
    fn youtube_and_caption_languages_follow_unless_chosen_separately() {
        let mut s = Settings::default();
        set_app_language(&mut s, AppLanguage::Russian);
        assert_eq!((s.language.as_str(), s.captions_lang.as_str()), ("ru", "ru"));

        // captions set to something else on purpose stay as they are
        s.captions_lang = "ja".into();
        set_app_language(&mut s, AppLanguage::German);
        assert_eq!((s.language.as_str(), s.captions_lang.as_str()), ("de", "ja"));
        assert_eq!(s.app_language, AppLanguage::German);
    }
}

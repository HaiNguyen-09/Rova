//! Redesigned player-settings-style download media menu:
//! Main ("Download media option": Video / Audio / Other) stays visible,
//! while Video (scrollable resolutions + codec selector + big bottom Download button)
//! and Other (Transcript .txt / Subtitles .srt) open as floating side submenus
//! with a calmer hover-intent delay, safe-triangle protection, and zoom-from-button
//! open/close animations.
use super::app::{MenuClosedAt, MenuContent, MenuTag, MenuWindow, OpenMenu};
use super::{blocking, icon, pal};
use crate::api::streams;
use crate::api::types::VideoItem;
use crate::i18n::t as translate;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq)]
enum SubKind {
    Video,
    Other,
}

#[derive(Clone, Copy, PartialEq)]
enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

impl VideoCodec {
    fn from_key(k: &str) -> Self {
        match k {
            "hevc" => VideoCodec::Hevc,
            "av1" => VideoCodec::Av1,
            _ => VideoCodec::H264,
        }
    }

    fn key(self) -> &'static str {
        match self {
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
            VideoCodec::Av1 => "av1",
        }
    }

    fn label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "H.265 / HEVC",
            VideoCodec::Av1 => "AV1",
        }
    }

    fn desc(self) -> &'static str {
        match self {
            VideoCodec::H264 => "Best compatibility",
            VideoCodec::Hevc => "Smaller files, sharp detail",
            VideoCodec::Av1 => "Smallest files, newer devices",
        }
    }
}

const DEFAULT_RESOLUTIONS: &[u32] = &[2160, 1440, 1080, 720, 480, 360];

fn pick_default_res(resolutions: &[u32], preferred: u32) -> u32 {
    if resolutions.contains(&preferred) {
        return preferred;
    }
    resolutions
        .iter()
        .copied()
        .find(|&h| h <= preferred)
        .or_else(|| resolutions.first().copied())
        .unwrap_or(1080)
}

pub struct DownloadMenu {
    video: VideoItem,
    pos: Point<Pixels>,
    standalone: bool,
    prefer_left: bool,
    codec: VideoCodec,
    selected_res: u32,
    user_picked_res: bool,
    resolutions: Vec<u32>,
    loading_res: bool,
    pub main_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub sub_bounds: Rc<Cell<Bounds<Pixels>>>,
    row_tops: [Rc<Cell<Pixels>>; 2],
    open_sub: Option<(SubKind, Point<Pixels>, Pixels, bool)>,
    closing_sub: Option<(SubKind, Point<Pixels>, Pixels, bool)>,
    hover_sub: Option<SubKind>,
    in_main: bool,
    in_sub: bool,
    hover_gen: u64,
    grace_gen: u64,
    last_mouse: Point<Pixels>,
    pub zoom: crate::ui::MenuZoom,
    sub_zoom: crate::ui::MenuZoom,
    closing_sub_zoom: crate::ui::MenuZoom,
    /// Shared `(opacity, scale)` driven by parent `ContextMenuView` when nested.
    pub ext_zoom: Rc<Cell<(f32, f32)>>,
    res_scroll: ScrollHandle,
    codec_scroll: ScrollHandle,
}

fn create_inner(
    pos: Point<Pixels>,
    video: VideoItem,
    standalone: bool,
    prefer_left: bool,
    ext_zoom: Rc<Cell<(f32, f32)>>,
    cx: &mut App,
) -> Entity<DownloadMenu> {
    let initial_res = {
        let pl = crate::player::controller::player(cx);
        let r = pl.read(cx);
        if r.video.as_ref().map(|v| &v.id) == Some(&video.id) {
            let q = r.available_qualities();
            (!q.is_empty()).then_some(q)
        } else {
            None
        }
    };
    let loading_res = initial_res.is_none();
    let resolutions = initial_res.unwrap_or_else(|| DEFAULT_RESOLUTIONS.to_vec());
    let vid = video.id.clone();
    cx.new(|cx| {
        let s = crate::store::settings_snapshot();
        let saved_codec = VideoCodec::from_key(&s.download_codec);
        let selected_res = pick_default_res(&resolutions, s.default_quality);
        let menu = DownloadMenu {
            video,
            pos,
            standalone,
            prefer_left,
            codec: saved_codec,
            selected_res,
            user_picked_res: false,
            resolutions,
            loading_res,
            main_bounds: Rc::new(Cell::new(Bounds::default())),
            sub_bounds: Rc::new(Cell::new(Bounds::default())),
            row_tops: [Rc::new(Cell::new(px(0.))), Rc::new(Cell::new(px(0.)))],
            open_sub: None,
            closing_sub: None,
            hover_sub: None,
            in_main: false,
            in_sub: false,
            hover_gen: 0,
            grace_gen: 0,
            last_mouse: pos,
            zoom: crate::ui::MenuZoom::open_now(),
            sub_zoom: crate::ui::MenuZoom::closed(),
            closing_sub_zoom: crate::ui::MenuZoom::closed(),
            ext_zoom,
            res_scroll: ScrollHandle::new(),
            codec_scroll: ScrollHandle::new(),
        };
        if loading_res {
            cx.spawn(async move |this, cx| {
                let fetched = blocking(move || {
                    let info = streams::get_streams(&vid).ok()?;
                    let mut heights: Vec<u32> = info
                        .video
                        .iter()
                        .filter(|f| f.height > 0)
                        .map(streams::fmt_class)
                        .collect();
                    heights.sort_unstable_by(|a, b| b.cmp(a));
                    heights.dedup();
                    Some(heights)
                })
                .await;
                let _ = this.update(cx, |this: &mut DownloadMenu, cx| {
                    this.loading_res = false;
                    if let Some(h) = fetched {
                        if !h.is_empty() {
                            this.resolutions = h;
                            if !this.user_picked_res || !this.resolutions.contains(&this.selected_res) {
                                let pref = crate::store::settings_snapshot().default_quality;
                                this.selected_res = pick_default_res(&this.resolutions, pref);
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        menu
    })
}

pub fn create_with_side(
    pos: Point<Pixels>,
    video: VideoItem,
    prefer_left: bool,
    ext_zoom: Rc<Cell<(f32, f32)>>,
    cx: &mut App,
) -> Entity<DownloadMenu> {
    create_inner(pos, video, false, prefer_left, ext_zoom, cx)
}

pub fn open(pos: Point<Pixels>, video: VideoItem, window: &mut Window, cx: &mut App) {
    if crate::ui::app::should_toggle_close_menu("dl-menu", cx) {
        return;
    }
    let view = create_inner(pos, video, true, false, Rc::new(Cell::new((1.0, 1.0))), cx);
    cx.set_global(MenuWindow(Some(window.window_handle())));
    cx.set_global(OpenMenu(Some((pos, MenuContent::Download(view)))));
    cx.refresh_windows();
}

impl DownloadMenu {
    pub fn is_hovered(&self) -> bool {
        self.in_main || self.in_sub || self.sub_bounds.get().contains(&self.last_mouse)
    }

    pub fn begin_close(&mut self, cx: &mut Context<Self>) {
        if self.zoom.is_closing() {
            return;
        }
        self.zoom.start_close();
        if self.open_sub.is_some() {
            self.sub_zoom.start_close();
        }
        let eid = cx.entity_id();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs_f32(crate::ui::MENU_CLOSE_SECS + 0.04))
                .await;
            let _ = cx.update(|cx| {
                if matches!(&cx.global::<OpenMenu>().0, Some((_, MenuContent::Download(e))) if e.entity_id() == eid) {
                    cx.set_global(OpenMenu(None));
                    cx.refresh_windows();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn begin_close_nested(&mut self, cx: &mut Context<Self>) {
        if self.open_sub.is_some() && self.sub_zoom.is_open() {
            self.sub_zoom.start_close();
            cx.notify();
        }
    }

    fn open_sub_now(&mut self, kind: SubKind, window: &Window, cx: &mut Context<Self>) {
        // Don't replay the animation when clicking or hovering an already-open submenu.
        if self.open_sub.is_some_and(|(k, _, _, _)| k == kind) {
            if self.sub_zoom.is_closing() {
                self.sub_zoom.resume_open();
                cx.notify();
            }
            self.hover_gen = self.hover_gen.wrapping_add(1);
            self.grace_gen = self.grace_gen.wrapping_add(1);
            return;
        }
        let mb = self.main_bounds.get();
        let vp = window.viewport_size();
        let sub_w = if kind == SubKind::Video { px(256.) } else { px(228.) };
        let has_room_left = if f32::from(mb.size.width) > 1.0 {
            mb.origin.x >= sub_w + px(12.)
        } else {
            self.pos.x >= sub_w + px(12.)
        };
        let has_room_right = if f32::from(mb.size.width) > 1.0 {
            mb.origin.x + mb.size.width + sub_w + px(12.) <= vp.width
        } else {
            self.pos.x + px(256.) + sub_w <= vp.width
        };
        let flip_left = if self.prefer_left {
            has_room_left
        } else {
            !has_room_right && has_room_left
        };
        let (idx, fallback_y) = match kind {
            SubKind::Video => (0, px(46.)),
            SubKind::Other => (1, px(110.)),
        };
        let row_y = {
            let y = self.row_tops[idx].get();
            if y > px(0.) { y } else { fallback_y }
        };
        self.hover_gen = self.hover_gen.wrapping_add(1);
        self.grace_gen = self.grace_gen.wrapping_add(1);
        if let Some(prev) = self.open_sub.take() {
            let mut pz = self.sub_zoom;
            pz.start_close();
            self.closing_sub = Some(prev);
            self.closing_sub_zoom = pz;
        }
        self.open_sub = Some((kind, self.last_mouse, row_y, flip_left));
        self.sub_zoom = crate::ui::MenuZoom::open_now();
        cx.notify();
    }

    fn schedule_grace_close(&mut self, cx: &mut Context<Self>) {
        self.grace_gen = self.grace_gen.wrapping_add(1);
        let serial = self.grace_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            let _ = this.update(cx, |m, cx| {
                if m.grace_gen == serial && !m.in_sub && !m.sub_bounds.get().contains(&m.last_mouse) {
                    if let Some((open_kind, _, _, _)) = m.open_sub {
                        if m.hover_sub != Some(open_kind) && m.sub_zoom.is_open() {
                            m.sub_zoom.start_close();
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn on_row_hover(&mut self, target: Option<SubKind>, hovered: bool, window: &Window, cx: &mut Context<Self>) {
        if !hovered {
            if target.is_some() && self.hover_sub == target {
                self.hover_sub = None;
            }
            return;
        }
        self.hover_sub = target;
        let in_tri = self
            .open_sub
            .as_ref()
            .is_some_and(|&(_, trigger, _, flip_left)| {
                crate::ui::app::in_safe_triangle(self.last_mouse, trigger, self.sub_bounds.get(), flip_left)
            });

        if let Some(kind) = target {
            if self.open_sub.is_some_and(|(open_kind, _, _, _)| open_kind == kind) {
                self.grace_gen = self.grace_gen.wrapping_add(1);
                if self.sub_zoom.is_closing() {
                    self.sub_zoom.resume_open();
                    cx.notify();
                }
                return;
            }
            if in_tri {
                self.schedule_grace_close(cx);
            }
            self.hover_gen = self.hover_gen.wrapping_add(1);
            let serial = self.hover_gen;
            let wh = window.window_handle();
            let delay_ms = if in_tri { 320 } else { 280 };
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(delay_ms)).await;
                let _ = cx.update(|cx| {
                    let _ = wh.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |m, cx| {
                            if m.hover_gen == serial && m.hover_sub == Some(kind) {
                                m.open_sub_now(kind, window, cx);
                            }
                        });
                    });
                });
            })
            .detach();
        } else if self.open_sub.is_some() && self.sub_zoom.is_open() {
            self.hover_gen = self.hover_gen.wrapping_add(1);
            if in_tri {
                self.schedule_grace_close(cx);
            } else {
                self.grace_gen = self.grace_gen.wrapping_add(1);
                self.sub_zoom.start_close();
                cx.notify();
            }
        }
    }
}

impl Render for DownloadMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vp = window.viewport_size();
        const MAIN_W: f32 = 256.0;
        const MAIN_H: f32 = 148.0; // 40 header + 3 * 32 rows + 12 padding

        let (op, s, done) = if self.standalone {
            self.zoom.sample(window)
        } else {
            let (_eop, es) = self.ext_zoom.get();
            // Opacity is already applied by the parent `ctx-submenu` wrapper.
            (1.0, es.clamp(0.4, 1.0), false)
        };
        if self.standalone && done {
            let eid = cx.entity_id();
            window.defer(cx, move |_, cx| {
                if matches!(&cx.global::<OpenMenu>().0, Some((_, MenuContent::Download(e))) if e.entity_id() == eid) {
                    cx.set_global(OpenMenu(None));
                    cx.refresh_windows();
                }
            });
            return div().id("dlm-root").into_any_element();
        }

        let (main_fx, main_fy) = crate::ui::place_menu(self.pos, MAIN_W, MAIN_H, vp);
        let (root_x, root_y) = crate::ui::zoom_rect_origin(
            main_fx,
            main_fy,
            MAIN_W,
            MAIN_H,
            f32::from(self.pos.x),
            f32::from(self.pos.y),
            s,
        );

        let p = pal(cx);
        let blur = crate::store::settings_snapshot().sidebar_blur;
        let menu_bg: Hsla = if !blur {
            p.surface2
        } else if p.dark {
            hsla(0., 0., 0.12, 0.72)
        } else {
            p.surface2.opacity(0.78)
        };
        let accent = p.accent;
        let text = p.text;
        let text2 = p.text2;
        let hover = if blur {
            if p.dark { hsla(0., 0., 1., 0.10) } else { hsla(0., 0., 0., 0.08) }
        } else {
            p.hover
        };
        let divider = if p.dark { hsla(0., 0., 1., 0.12) } else { p.border };
        let max_h = (vp.height - px(32.)).max(px(180.));
        let is_anim = s < 0.999;
        let sc = |v: f32| px(v * s);
        let tc = |v: f32| px(v * crate::ui::zoom_text_scale(s));

        let main_cell = self.main_bounds.clone();
        let main_cell_outer = self.main_bounds.clone();
        let sub_cell = self.sub_bounds.clone();
        let open_kind = self.open_sub.map(|(k, _, _, _)| k);

        let video_for_audio = self.video.clone();
        let video_row_top = self.row_tops[0].clone();
        let other_row_top = self.row_tops[1].clone();
        let mc_video = main_cell.clone();
        let mc_other = main_cell.clone();
        let record_layout = !is_anim;

        let main_card = div()
            .id("dlm-main")
            .when(self.standalone && self.zoom.is_open(), |d| d.occlude())
            .when(!self.standalone, |d| d.occlude())
            .relative()
            .w(sc(MAIN_W))
            .when(is_anim, |d| d.h(sc(MAIN_H)))
            .opacity(op)
            .max_h(max_h * s)
            .rounded(sc(12.))
            .overflow_hidden()
            .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), menu_bg)))
            .when(!blur, |d| d.bg(p.surface2).border_1().border_color(p.border))
            .shadow_xl()
            .on_hover(cx.listener(|this, h: &bool, _, _| {
                this.in_main = *h;
            }))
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
                    .relative()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .px(sc(12.))
                            .h(sc(40.))
                            .flex_none()
                            .border_b_1()
                            .border_color(divider)
                            .text_size(tc(14.))
                            .whitespace_nowrap()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(text)
                            .child(translate("Download media option")),
                    )
                    .child(
                        div()
                            .py(sc(6.))
                            .child(
                                div()
                                    .id("dlm-video")
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .gap(sc(10.))
                                    .px(sc(10.))
                                    .mx(sc(6.))
                                    .h(sc(32.))
                                    .rounded(sc(8.))
                                    .flex_none()
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .text_size(tc(14.))
                                    .text_color(text)
                                    .when(open_kind == Some(SubKind::Video) && self.sub_zoom.is_open(), |d| d.bg(hover))
                                    .hover(move |st| st.bg(hover))
                                    .child(
                                        canvas(
                                            move |b, _, _| {
                                                if record_layout {
                                                    video_row_top.set(b.origin.y - mc_video.get().origin.y);
                                                }
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .size_full(),
                                    )
                                    .child(div().w(sc(16.)).flex_none().flex().items_center().justify_center().child(icon("film").size(sc(16.)).text_color(text)))
                                    .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(translate("Video").to_string()))
                                    .child(icon("chevron-right").size(sc(14.)).flex_none().text_color(text2))
                                    .on_hover(cx.listener(|this, h: &bool, window, cx| {
                                        this.on_row_hover(Some(SubKind::Video), *h, window, cx);
                                    }))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_sub_now(SubKind::Video, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("dlm-audio")
                                    .flex()
                                    .items_center()
                                    .gap(sc(10.))
                                    .px(sc(10.))
                                    .mx(sc(6.))
                                    .h(sc(32.))
                                    .rounded(sc(8.))
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .text_size(tc(14.))
                                    .text_color(text)
                                    .hover(move |st| st.bg(hover))
                                    .child(div().w(sc(16.)).flex_none().flex().items_center().justify_center().child(icon("music").size(sc(16.)).text_color(text)))
                                    .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(translate("Audio").to_string()))
                                    .child(div().text_size(tc(12.)).whitespace_nowrap().text_color(text2).flex_none().child("MP3 · 128k"))
                                    .on_hover(cx.listener(|this, h: &bool, window, cx| {
                                        this.on_row_hover(None, *h, window, cx);
                                    }))
                                    .on_click(move |_, _, cx| {
                                        crate::ui::app::close_menu_animated(cx);
                                        cx.set_global(MenuTag(None));
                                        crate::downloads::trigger_pulse();
                                        crate::downloads::start(video_for_audio.clone(), Some("mp3-128".into()), cx);
                                        cx.refresh_windows();
                                    }),
                            )
                            .child(
                                div()
                                    .id("dlm-other")
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .gap(sc(10.))
                                    .px(sc(10.))
                                    .mx(sc(6.))
                                    .h(sc(32.))
                                    .rounded(sc(8.))
                                    .flex_none()
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .text_size(tc(14.))
                                    .text_color(text)
                                    .when(open_kind == Some(SubKind::Other) && self.sub_zoom.is_open(), |d| d.bg(hover))
                                    .hover(move |st| st.bg(hover))
                                    .child(
                                        canvas(
                                            move |b, _, _| {
                                                if record_layout {
                                                    other_row_top.set(b.origin.y - mc_other.get().origin.y);
                                                }
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .size_full(),
                                    )
                                    .child(div().w(sc(16.)).flex_none().flex().items_center().justify_center().child(icon("file-text").size(sc(16.)).text_color(text)))
                                    .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(translate("Other").to_string()))
                                    .child(icon("chevron-right").size(sc(14.)).flex_none().text_color(text2))
                                    .on_hover(cx.listener(|this, h: &bool, window, cx| {
                                        this.on_row_hover(Some(SubKind::Other), *h, window, cx);
                                    }))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_sub_now(SubKind::Other, window, cx);
                                    })),
                            ),
                    ),
            );

        let render_sub = |this: &mut DownloadMenu,
                          entry: (SubKind, Point<Pixels>, Pixels, bool),
                          zoom: crate::ui::MenuZoom,
                          closing: bool,
                          window: &mut Window,
                          cx: &mut Context<DownloadMenu>|
         -> Option<AnyElement> {
            let (kind, _, row_y, flip_left) = entry;
            let (sop, ss, sdone) = zoom.sample(window);
            if sdone {
                return None;
            }
            let ssc = |v: f32| px(v * ss);
            let stc = |v: f32| px(v * crate::ui::zoom_text_scale(ss));
            let s_anim = ss < 0.999;
            let id_pfx = if closing { "dlmc" } else { "dlm" };
            let max_hf = f32::from(max_h);
            let codec_max_hf = (max_hf - 108.0).clamp(48.0, 160.0);
            let res_max_hf = (max_hf - 56.0 - codec_max_hf).clamp(40.0, 200.0);
            let (sub_w, est_h) = match kind {
                SubKind::Other => (228.0_f32, 76.0_f32),
                SubKind::Video => {
                    let res_rows = if this.loading_res { 5 } else { this.resolutions.len() };
                    let est_res = (res_rows as f32 * 40.0 + 8.0).min(res_max_hf);
                    let est_codec = 152.0_f32.min(codec_max_hf);
                    (256.0_f32, (est_res + est_codec + 58.0).min(max_hf))
                }
            };
            let mb = this.main_bounds.get();
            let vp_h = f32::from(vp.height);
            let desired_rel = (f32::from(row_y) - 6.0).max(0.0);
            let rel_top = if f32::from(mb.size.height) > 1.0 {
                let desired_abs = f32::from(mb.origin.y) + desired_rel;
                let max_abs = (vp_h - est_h - 8.0).max(8.0);
                desired_abs.min(max_abs).max(8.0) - f32::from(mb.origin.y)
            } else {
                desired_rel
            };
            let final_sx = if flip_left { -(sub_w + 6.0) } else { MAIN_W + 6.0 };
            let final_sy = rel_top;
            let origin_x = if flip_left { 0.0 } else { MAIN_W };
            let origin_y = f32::from(row_y) + 16.0;
            let (sx, sy) = crate::ui::zoom_rect_origin(final_sx, final_sy, sub_w, est_h, origin_x, origin_y, ss);

            let panel = match kind {
                SubKind::Video => {
                    let codec_key = this.codec.key();
                    let selected_res = this.selected_res;
                    let video_for_start = this.video.clone();

                    let res_list = if this.loading_res {
                        let bar = if p.dark { hsla(0., 0., 1., 0.10) } else { hsla(0., 0., 0., 0.08) };
                        div()
                            .id(SharedString::from(format!("{id_pfx}-res")))
                            .flex()
                            .flex_col()
                            .w_full()
                            .max_h(ssc(res_max_hf))
                            .when(!closing, |d| d.overflow_y_scroll().track_scroll(&this.res_scroll))
                            .when(closing, |d| d.overflow_hidden())
                            .py(ssc(4.))
                            .children((0..5).map(|i| {
                                let w = match i {
                                    0 | 2 => 64.0,
                                    1 => 52.0,
                                    _ => 44.0,
                                };
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(ssc(12.))
                                    .px(ssc(12.))
                                    .mx(ssc(4.))
                                    .h(ssc(40.))
                                    .flex_none()
                                    .child(div().w(ssc(20.)).flex_none())
                                    .child(div().h(ssc(12.)).w(ssc(w)).rounded(ssc(6.)).bg(bar))
                                    .when(i < 3, |d| d.child(div().h(ssc(10.)).w(ssc(34.)).rounded(ssc(4.)).bg(bar)))
                            }))
                            .into_any_element()
                    } else {
                        div()
                            .id(SharedString::from(format!("{id_pfx}-res")))
                            .flex()
                            .flex_col()
                            .w_full()
                            .max_h(ssc(res_max_hf))
                            .when(!closing, |d| d.overflow_y_scroll().track_scroll(&this.res_scroll))
                            .when(closing, |d| d.overflow_hidden())
                            .py(ssc(4.))
                            .children(this.resolutions.iter().copied().map(|h| {
                                let active = this.selected_res == h;
                                let badge = if h >= 2160 {
                                    Some("4K")
                                } else if h >= 1440 {
                                    Some("2K")
                                } else if h >= 1080 {
                                    Some("Full HD")
                                } else {
                                    None
                                };
                                div()
                                    .id(SharedString::from(format!("{id_pfx}-r-{h}")))
                                    .flex()
                                    .items_center()
                                    .gap(ssc(12.))
                                    .px(ssc(12.))
                                    .mx(ssc(4.))
                                    .h(ssc(40.))
                                    .rounded(ssc(8.))
                                    .flex_none()
                                    .overflow_hidden()
                                    .when(!closing, |d| {
                                        d.cursor_pointer()
                                            .hover(move |st| st.bg(hover))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.selected_res = h;
                                                this.user_picked_res = true;
                                                cx.notify();
                                            }))
                                    })
                                    .text_size(stc(14.))
                                    .text_color(text)
                                    .child(
                                        div()
                                            .w(ssc(20.))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(active, |d| d.child(icon("check").size(ssc(16.)).text_color(accent))),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(ssc(6.))
                                            .flex_1()
                                            .min_w_0()
                                            .whitespace_nowrap()
                                            .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                            .child(format!("{h}p"))
                                            .when_some(badge, |d, b| {
                                                d.child(div().text_size(stc(12.)).font_weight(FontWeight::SEMIBOLD).text_color(accent).child(b))
                                            }),
                                    )
                            }))
                            .into_any_element()
                    };
                    let res_wrap = div()
                        .id(SharedString::from(format!("{id_pfx}-res-wrap")))
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .when(!closing, |d| d.on_hover(|h: &bool, window, _| crate::ui::widgets::set_scroll_hover("dlm-res-wrap", *h, window)))
                        .child(res_list)
                        .when(!closing, |d| d.children(crate::ui::widgets::hover_scrollbar_overlay("dlm-res-wrap", &this.res_scroll, window)));

                    let codecs = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];
                    let codec_list = div()
                        .id(SharedString::from(format!("{id_pfx}-codecs")))
                        .flex()
                        .flex_col()
                        .w_full()
                        .max_h(ssc(codec_max_hf))
                        .when(!closing, |d| d.overflow_y_scroll().track_scroll(&this.codec_scroll))
                        .when(closing, |d| d.overflow_hidden())
                        .py(ssc(4.))
                        .children(codecs.into_iter().map(|c| {
                            let active = this.codec == c;
                            div()
                                .id(SharedString::from(format!("{id_pfx}-c-{}", c.key())))
                                .flex()
                                .items_center()
                                .gap(ssc(12.))
                                .px(ssc(12.))
                                .mx(ssc(4.))
                                .py(ssc(8.))
                                .rounded(ssc(8.))
                                .flex_none()
                                .when(!closing, |d| {
                                    d.cursor_pointer()
                                        .hover(move |st| st.bg(hover))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.codec = c;
                                            crate::store::update_settings(move |st| st.download_codec = c.key().into());
                                            cx.notify();
                                        }))
                                })
                                .child(
                                    div()
                                        .w(ssc(20.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(active, |d| d.child(icon("check").size(ssc(16.)).text_color(accent))),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(stc(14.))
                                                .whitespace_nowrap()
                                                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                                .text_color(text)
                                                .child(c.label()),
                                        )
                                        .child(div().text_size(stc(12.)).whitespace_nowrap().text_color(text2).truncate().child(translate(c.desc()))),
                                )
                        }));
                    let codec_wrap = div()
                        .id(SharedString::from(format!("{id_pfx}-codecs-wrap")))
                        .relative()
                        .flex_none()
                        .overflow_hidden()
                        .border_t_1()
                        .border_color(divider)
                        .when(!closing, |d| d.on_hover(|h: &bool, window, _| crate::ui::widgets::set_scroll_hover("dlm-codecs-wrap", *h, window)))
                        .child(codec_list)
                        .when(!closing, |d| d.children(crate::ui::widgets::hover_scrollbar_overlay("dlm-codecs-wrap", &this.codec_scroll, window)));

                    let footer = div()
                        .flex_none()
                        .p(ssc(8.))
                        .border_t_1()
                        .border_color(divider)
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_pfx}-start")))
                                .w_full()
                                .h(ssc(40.))
                                .rounded(ssc(8.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(accent)
                                .text_size(stc(14.))
                                .whitespace_nowrap()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(white())
                                .when(this.loading_res, |d| d.opacity(0.45))
                                .when(!closing && !this.loading_res, |d| {
                                    d.cursor_pointer()
                                        .hover(|st| st.opacity(0.90))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            crate::ui::app::close_menu_animated(cx);
                                            cx.set_global(MenuTag(None));
                                            let fmt = format!("v:{codec_key}:{selected_res}");
                                            crate::downloads::trigger_pulse();
                                            crate::downloads::start(video_for_start.clone(), Some(fmt), cx);
                                            cx.refresh_windows();
                                        })
                                })
                                .child(translate("Download")),
                        );

                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .w(ssc(sub_w))
                        .when(s_anim, |d| d.h(ssc(est_h)))
                        .max_h(ssc(max_hf))
                        .rounded(ssc(12.))
                        .overflow_hidden()
                        .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), menu_bg)))
                        .when(!blur, |d| d.bg(p.surface2).border_1().border_color(p.border))
                        .shadow_xl()
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .child(res_wrap)
                                .child(codec_wrap)
                                .child(footer),
                        )
                        .into_any_element()
                }
                SubKind::Other => {
                    let v_txt = this.video.clone();
                    let v_srt = this.video.clone();
                    let pos = this.pos;
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .w(ssc(sub_w))
                        .when(s_anim, |d| d.h(ssc(est_h)))
                        .rounded(ssc(12.))
                        .overflow_hidden()
                        .when(blur, |d| d.child(crate::ui::backdrop_blur_layer(px(12.), menu_bg)))
                        .when(!blur, |d| d.bg(p.surface2).border_1().border_color(p.border))
                        .shadow_xl()
                        .child(
                            div()
                                .relative()
                                .py(ssc(6.))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("{id_pfx}-txt")))
                                        .flex()
                                        .items_center()
                                        .gap(ssc(10.))
                                        .px(ssc(10.))
                                        .mx(ssc(6.))
                                        .h(ssc(32.))
                                        .rounded(ssc(8.))
                                        .text_size(stc(14.))
                                        .text_color(text)
                                        .when(!closing, |d| {
                                            d.cursor_pointer()
                                                .hover(move |st| st.bg(hover))
                                                .on_click(move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    crate::ui::transcript_menu::open_picker(pos, &v_txt, "txt", window, cx);
                                                })
                                        })
                                        .child(div().w(ssc(16.)).flex_none().flex().items_center().justify_center().child(icon("file-text").size(ssc(16.)).text_color(text)))
                                        .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(translate("Transcript (.txt)").to_string()))
                                        .child(icon("chevron-right").size(ssc(14.)).flex_none().text_color(text2)),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("{id_pfx}-srt")))
                                        .flex()
                                        .items_center()
                                        .gap(ssc(10.))
                                        .px(ssc(10.))
                                        .mx(ssc(6.))
                                        .h(ssc(32.))
                                        .rounded(ssc(8.))
                                        .text_size(stc(14.))
                                        .text_color(text)
                                        .when(!closing, |d| {
                                            d.cursor_pointer()
                                                .hover(move |st| st.bg(hover))
                                                .on_click(move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    crate::ui::transcript_menu::open_picker(pos, &v_srt, "srt", window, cx);
                                                })
                                        })
                                        .child(div().w(ssc(16.)).flex_none().flex().items_center().justify_center().child(icon("captions").size(ssc(16.)).text_color(text)))
                                        .child(div().flex_1().min_w_0().whitespace_nowrap().truncate().child(translate("Subtitles (.srt)").to_string()))
                                        .child(icon("chevron-right").size(ssc(14.)).flex_none().text_color(text2)),
                                ),
                        )
                        .into_any_element()
                }
            };

            let record_sub = !closing && !s_anim && zoom.is_open();
            Some(
                div()
                    .id(SharedString::from(format!("{id_pfx}-submenu")))
                    .when(!closing && zoom.is_open(), |d| d.occlude())
                    .absolute()
                    .left(px(sx))
                    .top(px(sy))
                    .opacity(sop)
                    .when(!closing, |d| {
                        let sc_cell = sub_cell.clone();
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
                            this.in_sub = *h;
                            if *h {
                                this.grace_gen = this.grace_gen.wrapping_add(1);
                            }
                        }))
                    })
                    .child(panel)
                    .into_any_element(),
            )
        };

        let closing_submenu_el = self.closing_sub.and_then(|entry| {
            let el = render_sub(self, entry, self.closing_sub_zoom, true, window, cx);
            if el.is_none() {
                self.closing_sub = None;
            }
            el
        });
        let submenu_el = if let Some(entry) = self.open_sub {
            let el = render_sub(self, entry, self.sub_zoom, false, window, cx);
            if el.is_none() {
                self.open_sub = None;
                self.sub_bounds.set(Bounds::default());
            }
            el
        } else {
            self.sub_bounds.set(Bounds::default());
            None
        };

        let mb_alpha = if self.standalone { crate::ui::zoom_motion_blur_alpha(s) } else { 0.0 };
        let ghost = (mb_alpha > 0.01).then(|| {
            let g_dx = (f32::from(self.pos.x) - root_x) * 0.06;
            let g_dy = (f32::from(self.pos.y) - root_y) * 0.06;
            div()
                .absolute()
                .left(px(g_dx))
                .top(px(g_dy))
                .w(sc(MAIN_W))
                .h(sc(MAIN_H))
                .rounded(sc(12.))
                .bg(menu_bg.opacity(mb_alpha))
        });
        div()
            .id("dlm-root")
            .when(self.standalone, |d| d.absolute().left(px(root_x)).top(px(root_y)))
            .when(!self.standalone, |d| d.relative())
            .children(ghost)
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, _| {
                this.last_mouse = ev.position;
            }))
            .when(self.standalone, |d| {
                d.on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    // Always listen to the mouse: if already closing, dismiss immediately.
                    if this.zoom.is_closing() {
                        let eid = cx.entity_id();
                        if matches!(&cx.global::<OpenMenu>().0, Some((_, MenuContent::Download(e))) if e.entity_id() == eid) {
                            cx.set_global(OpenMenu(None));
                        }
                        cx.set_global(MenuTag(None));
                        cx.refresh_windows();
                        return;
                    }
                    if this.main_bounds.get().contains(&ev.position)
                        || (this.open_sub.is_some() && this.sub_zoom.is_open() && this.sub_bounds.get().contains(&ev.position))
                    {
                        return;
                    }
                    let tag = cx.try_global::<MenuTag>().and_then(|t| t.0.clone());
                    if let Some(t) = tag {
                        cx.set_global(MenuClosedAt(Some((t, std::time::Instant::now()))));
                    }
                    cx.set_global(MenuTag(None));
                    this.begin_close(cx);
                }))
            })
            .child(main_card)
            .children(closing_submenu_el)
            .children(submenu_el)
            .into_any_element()
    }
}

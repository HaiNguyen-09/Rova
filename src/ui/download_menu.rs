//! Redesigned player-settings-style download media menu:
//! Main ("Download media option": Video / Audio / Other),
//! Video (scrollable resolutions with accent 4K/2K/Full HD badges + pinned codec selector at bottom),
//! and Other (Transcript .txt / Subtitles .srt).
use super::app::{MenuContent, MenuWindow, OpenMenu};
use super::{blocking, icon, pal};
use crate::api::streams;
use crate::api::types::VideoItem;
use crate::i18n::t as translate;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Main,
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
    view: View,
    codec: VideoCodec,
    selected_res: u32,
    user_picked_res: bool,
    resolutions: Vec<u32>,
    loading_res: bool,
    res_scroll: ScrollHandle,
    codec_scroll: ScrollHandle,
}

pub fn open(pos: Point<Pixels>, video: VideoItem, window: &mut Window, cx: &mut App) {
    if crate::ui::app::should_toggle_close_menu("dl-menu", cx) {
        return;
    }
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
    let view = cx.new(|cx| {
        let s = crate::store::settings_snapshot();
        let saved_codec = VideoCodec::from_key(&s.download_codec);
        let selected_res = pick_default_res(&resolutions, s.default_quality);
        let menu = DownloadMenu {
            video,
            pos,
            view: View::Main,
            codec: saved_codec,
            selected_res,
            user_picked_res: false,
            resolutions,
            loading_res,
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
    });
    cx.set_global(MenuWindow(Some(window.window_handle())));
    cx.set_global(OpenMenu(Some((pos, MenuContent::View(view.into())))));
    cx.refresh_windows();
}

impl Render for DownloadMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let accent = p.accent;
        let text = p.text;
        let text2 = p.text2;
        let hover = if p.dark { hsla(0., 0., 1., 0.10) } else { hsla(0., 0., 0., 0.08) };
        let divider = if p.dark { hsla(0., 0., 1., 0.14) } else { hsla(0., 0., 0., 0.12) };
        let max_h = (window.viewport_size().height - px(32.)).max(px(180.));

        let row = |id: SharedString, icon_name: Option<&str>, label: String, value: Option<String>, chevron: bool| {
            let has_val = value.is_some();
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .mx_1()
                .h_10()
                .rounded_lg()
                .flex_none()
                .overflow_hidden()
                .cursor_pointer()
                .text_sm()
                .text_color(text)
                .hover(move |s| s.bg(hover))
                .child(
                    div()
                        .w_5()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when_some(icon_name.map(str::to_string), |d, n| d.child(icon(&n).size_5().text_color(text))),
                )
                .child(if has_val {
                    div().flex_none().whitespace_nowrap().child(label)
                } else {
                    div().flex_1().min_w_0().truncate().child(label)
                })
                .when_some(value, |d, v| {
                    d.child(div().flex_1().min_w_0().truncate().text_right().text_color(text2).child(v))
                })
                .when(chevron, |d| d.child(icon("chevron-right").size_4().flex_none().text_color(text)))
        };

        let header = |title: &str, back: View, cx: &mut Context<Self>| {
            div()
                .id("dlm-back")
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .h_12()
                .flex_none()
                .rounded_t_xl()
                .border_b_1()
                .border_color(divider)
                .cursor_pointer()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text)
                .hover(move |s| s.bg(hover))
                .child(icon("chevron-left").size_5().text_color(text))
                .child(translate(title).to_string())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.view = back;
                    cx.notify();
                }))
        };

        let container = div()
            .flex()
            .flex_col()
            .w(px(290.))
            .max_h(max_h)
            .rounded_xl()
            .overflow_hidden();

        match self.view {
            View::Main => {
                let video = self.video.clone();
                container
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .px_4()
                            .h_12()
                            .flex_none()
                            .border_b_1()
                            .border_color(divider)
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(text)
                            .child(translate("Download media option")),
                    )
                    .child(
                        div()
                            .py_2()
                            .child(
                                row("dlm-video".into(), Some("film"), translate("Video").to_string(), None, true)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.view = View::Video;
                                        cx.notify();
                                    })),
                            )
                            .child({
                                div()
                                    .id("dlm-audio")
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .px_3()
                                    .mx_1()
                                    .py_2()
                                    .min_h(px(44.))
                                    .rounded_lg()
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .text_sm()
                                    .text_color(text)
                                    .hover(move |s| s.bg(hover))
                                    .child(icon("music").size_5().text_color(text).flex_none())
                                    .child(div().flex_1().min_w_0().truncate().child(translate("Audio").to_string()))
                                    .child(div().text_xs().text_color(text2).flex_none().child("MP3 · 128k"))
                                    .on_click(move |_, _, cx| {
                                        cx.set_global(OpenMenu(None));
                                        cx.set_global(crate::ui::app::MenuTag(None));
                                        crate::downloads::start(video.clone(), Some("mp3-128".into()), cx);
                                        cx.refresh_windows();
                                    })
                            })
                            .child(
                                row("dlm-other".into(), Some("file-text"), translate("Other").to_string(), None, true)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.view = View::Other;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            View::Video => {
                // Keep codec selector pinned at bottom (at least 1 row visible if window is very short).
                let codec_max_h = (max_h - px(96.)).clamp(px(48.), px(160.));
                // Show top 5 best resolutions initially (5 * 40px = 200px); scroll for the rest.
                let res_max_h = (max_h - px(48.) - codec_max_h).clamp(px(40.), px(200.));
                let codec_key = self.codec.key();
                let selected_res = self.selected_res;
                let video_for_start = self.video.clone();
                let video_header = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h_12()
                    .pr_3()
                    .flex_none()
                    .rounded_t_xl()
                    .border_b_1()
                    .border_color(divider)
                    .child(
                        div()
                            .id("dlm-back")
                            .flex()
                            .items_center()
                            .gap_2()
                            .pl_4()
                            .pr_3()
                            .h_full()
                            .flex_1()
                            .min_w_0()
                            .rounded_tl_xl()
                            .cursor_pointer()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(text)
                            .hover(move |s| s.bg(hover))
                            .child(icon("chevron-left").size_5().text_color(text))
                            .child(translate("Video").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.view = View::Main;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_none()
                            .child(
                                div()
                                    .id("dlm-start")
                                    .flex_none()
                                    .px_3()
                                    .py_1()
                                    .rounded_full()
                                    .bg(accent)
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(white())
                                    .when(self.loading_res, |d| d.opacity(0.45))
                                    .when(!self.loading_res, |d| {
                                        d.cursor_pointer()
                                            .hover(|s| s.opacity(0.88))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                cx.set_global(OpenMenu(None));
                                                cx.set_global(crate::ui::app::MenuTag(None));
                                                let fmt = format!("v:{codec_key}:{selected_res}");
                                                crate::downloads::trigger_pulse();
                                                crate::downloads::start(video_for_start.clone(), Some(fmt), cx);
                                                cx.refresh_windows();
                                            })
                                    })
                                    .child(translate("Download")),
                            ),
                    );
                let res_list = if self.loading_res {
                    let bar = if p.dark { hsla(0., 0., 1., 0.10) } else { hsla(0., 0., 0., 0.08) };
                    div()
                        .id("dlm-res")
                        .flex()
                        .flex_col()
                        .w_full()
                        .max_h(res_max_h)
                        .overflow_y_scroll()
                        .track_scroll(&self.res_scroll)
                        .py_1()
                        .children((0..5).map(|i| {
                            let w = match i {
                                0 | 2 => px(64.),
                                1 => px(52.),
                                _ => px(44.),
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_3()
                                .mx_1()
                                .h_10()
                                .flex_none()
                                .child(div().w_5().flex_none())
                                .child(div().h(px(12.)).w(w).rounded_md().bg(bar))
                                .when(i < 3, |d| d.child(div().h(px(10.)).w(px(34.)).rounded_sm().bg(bar)))
                        }))
                        .into_any_element()
                } else {
                    div()
                        .id("dlm-res")
                        .flex()
                        .flex_col()
                        .w_full()
                        .max_h(res_max_h)
                        .overflow_y_scroll()
                        .track_scroll(&self.res_scroll)
                        .py_1()
                        .children(self.resolutions.iter().copied().map(|h| {
                        let active = self.selected_res == h;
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
                            .id(SharedString::from(format!("dlm-r-{h}")))
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .mx_1()
                            .h_10()
                            .rounded_lg()
                            .flex_none()
                            .overflow_hidden()
                            .cursor_pointer()
                            .text_sm()
                            .text_color(text)
                            .hover(move |s| s.bg(hover))
                            .child(
                                div()
                                    .w_5()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(active, |d| d.child(icon("check").size_4().text_color(accent))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                    .child(format!("{h}p"))
                                    .when_some(badge, |d, b| {
                                        d.child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(accent).child(b))
                                    }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_res = h;
                                this.user_picked_res = true;
                                cx.notify();
                            }))
                    }))
                    .into_any_element()
                };
                let res_wrap = div()
                    .id("dlm-res-wrap")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_hover(|h: &bool, window, _| crate::ui::widgets::set_scroll_hover("dlm-res-wrap", *h, window))
                    .child(res_list)
                    .children(crate::ui::widgets::hover_scrollbar_overlay("dlm-res-wrap", &self.res_scroll, window));

                let codecs = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];
                let codec_list = div()
                    .id("dlm-codecs")
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_h(codec_max_h)
                    .overflow_y_scroll()
                    .track_scroll(&self.codec_scroll)
                    .py_1()
                    .children(codecs.into_iter().map(|c| {
                        let active = self.codec == c;
                        div()
                            .id(SharedString::from(format!("dlm-c-{}", c.key())))
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .mx_1()
                            .py_2()
                            .rounded_lg()
                            .flex_none()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .child(
                                div()
                                    .w_5()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(active, |d| d.child(icon("check").size_4().text_color(accent))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().text_sm().font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM }).text_color(text).child(c.label()))
                                    .child(div().text_xs().text_color(text2).truncate().child(translate(c.desc()))),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.codec = c;
                                crate::store::update_settings(move |s| s.download_codec = c.key().into());
                                cx.notify();
                            }))
                    }));
                let codec_wrap = div()
                    .id("dlm-codecs-wrap")
                    .relative()
                    .flex_none()
                    .overflow_hidden()
                    .border_t_1()
                    .border_color(divider)
                    .on_hover(|h: &bool, window, _| crate::ui::widgets::set_scroll_hover("dlm-codecs-wrap", *h, window))
                    .child(codec_list)
                    .children(crate::ui::widgets::hover_scrollbar_overlay("dlm-codecs-wrap", &self.codec_scroll, window));

                container
                    .child(video_header)
                    .child(res_wrap)
                    .child(codec_wrap)
                    .into_any_element()
            }
            View::Other => {
                let v_txt = self.video.clone();
                let v_srt = self.video.clone();
                let pos = self.pos;
                container
                    .child(header("Other", View::Main, cx))
                    .child(
                        div()
                            .py_2()
                            .child(
                                row("dlm-txt".into(), Some("file-text"), translate("Transcript (.txt)").to_string(), None, true)
                                    .on_click(move |_, window, cx| {
                                        crate::ui::transcript_menu::open_picker(pos, &v_txt, "txt", window, cx);
                                    }),
                            )
                            .child(
                                row("dlm-srt".into(), Some("captions"), translate("Subtitles (.srt)").to_string(), None, true)
                                    .on_click(move |_, window, cx| {
                                        crate::ui::transcript_menu::open_picker(pos, &v_srt, "srt", window, cx);
                                    }),
                            ),
                    )
                    .into_any_element()
            }
        }
    }
}

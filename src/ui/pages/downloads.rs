use crate::downloads::{Downloads, JobStatus};
use crate::i18n::{t, tf};
use crate::store;
use crate::ui::app::{Route, navigate};
use crate::ui::widgets::*;
use crate::ui::*;

pub struct DownloadsPage {
    scroll: ScrollHandle,
    removing: std::collections::HashMap<u64, (std::time::Instant, bool)>,
}

impl DownloadsPage {
    pub fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self {
            scroll: ScrollHandle::new(),
            removing: std::collections::HashMap::new(),
        }
    }
}

impl Render for DownloadsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let done_remove: Vec<(u64, bool)> = self
            .removing
            .iter()
            .filter(|(_, (at, _))| at.elapsed() >= std::time::Duration::from_millis(420))
            .map(|(id, (_, del))| (*id, *del))
            .collect();
        for (id, del) in done_remove {
            self.removing.remove(&id);
            if del {
                crate::downloads::delete_file(id, cx);
            } else {
                crate::downloads::remove(id, cx);
            }
        }
        if !self.removing.is_empty() {
            window.on_next_frame(|window, _| window.refresh());
        }
        let p = pal(cx);
        // read, not `default_global` (that counts as a change and redrew the
        // window on every frame while this page was open)
        let jobs = cx.try_global::<Downloads>().map(|d| d.jobs.lock().clone()).unwrap_or_default();
        let dir = store::settings_snapshot().download_dir.clone();
        let ytdlp = crate::api::streams::ytdlp_path().is_some();
        let radius = rems(0.5 * thumbnail_corner_scale());
        let mut list = div().flex().flex_col().gap_3();
        for j in jobs.iter().rev() {
            let id = j.id;
            let vid = j.video.id.clone();
            let mut file_missing = false;
            let (status, color): (String, Hsla) = match &j.status {
                JobStatus::Queued => (t("Queued").into(), p.text2),
                JobStatus::Running => (if j.detail.is_empty() { t("Starting…").into() } else { j.detail.clone() }, p.text2),
                JobStatus::Paused => (tf!("Paused · {0}%", format_args!("{:.0}", (j.progress * 100.0).clamp(0.0, 100.0))), p.text2),
                JobStatus::Done(path) => {
                    if std::fs::metadata(path).is_ok() {
                        (tf!("Saved to {0}", path), rgb(0x2ba640).into())
                    } else {
                        file_missing = true;
                        (t("File missing").into(), p.text2)
                    }
                }
                JobStatus::Failed(e) => (tf!("Failed: {0}", e), rgb(0xff4e45).into()),
                JobStatus::Cancelled => (t("Cancelled").into(), p.text3),
            };
            let done_path = if let JobStatus::Done(path) = &j.status {
                (!file_missing).then(|| path.clone())
            } else {
                None
            };
            let running = matches!(j.status, JobStatus::Running | JobStatus::Queued);
            let paused = j.status == JobStatus::Paused;
            let in_progress = running || paused;
            let row = div()
                .flex()
                .items_center()
                .gap_4()
                .p_3()
                .rounded_xl()
                .bg(p.surface)
                    .child(
                        div()
                            .id(SharedString::from(format!("dlt-{id}")))
                            .flex_none()
                            .w(px(160.))
                            .h(px(90.))
                            .overflow_hidden()
                            .cursor_pointer()
                            .when(file_missing, |d| d.opacity(0.70))
                            .on_click(move |_, window, cx| navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx))
                            .child(img(SharedString::from(j.video.thumbnail.clone())).size_full().aspect_ratio(16. / 9.).rounded(radius).object_fit(ObjectFit::Cover)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if file_missing { p.text2 } else { p.text })
                                    .when(file_missing, |d| d.line_through())
                                    .truncate()
                                    .child(j.video.title.clone()),
                            )
                            .child(selectable_text(SharedString::from(format!("dl-meta-{id}")), tf!("{0}, format {1}", j.video.channel_name, j.format)).text_xs().text_color(p.text2))
                            .when(in_progress, |d| {
                                d.child(div().w_full().h(px(4.)).rounded_full().bg(p.hover).child(div().h_full().rounded_full().w(relative(j.progress.clamp(0.0, 1.0))).bg(p.accent)))
                            })
                            .child(selectable_text(SharedString::from(format!("dl-status-{id}")), status).text_xs().text_color(color).truncate()),
                    )
                    .when(paused, |d| {
                        d.child(pill(SharedString::from(format!("dlres-{id}")), Some("play"), "Resume", cx).on_click(move |_, _, cx| crate::downloads::resume(id, cx)))
                            .child(pill(SharedString::from(format!("dlc-{id}")), Some("x"), "Cancel", cx).on_click(move |_, _, cx| crate::downloads::cancel(id, cx)))
                    })
                    .when(running, |d| d.child(pill(SharedString::from(format!("dlc-{id}")), Some("x"), "Cancel", cx).on_click(move |_, _, cx| crate::downloads::cancel(id, cx))))
                    .when_some(done_path, |d, path| {
                        let p2 = path.clone();
                        d.child(pill(SharedString::from(format!("dlo-{id}")), Some("play"), "Open", cx).on_click(move |_, _, cx| crate::downloads::open_file(&path, cx)))
                            .child(icon_button(SharedString::from(format!("dlf-{id}")), "folder-open", cx).tooltip(crate::ui::app::sidebar_tooltip("Show in folder", None)).on_click(move |_, _, cx| crate::ui::app::reveal_in_folder(&p2, cx)))
                            .child(icon_button(SharedString::from(format!("dld-{id}")), "trash-2", cx).tooltip(crate::ui::app::sidebar_tooltip("Delete file", None)).on_click(cx.listener(move |this, _, _, cx| {
                                if !crate::ui::animations_enabled() {
                                    crate::downloads::delete_file(id, cx);
                                } else {
                                    this.removing.entry(id).or_insert((std::time::Instant::now(), true));
                                    cx.notify();
                                }
                            })))
                    })
                    .when(!in_progress, |d| d.child(icon_button(SharedString::from(format!("dlr-{id}")), "x", cx).tooltip(crate::ui::app::sidebar_tooltip("Remove from list", None)).on_click(cx.listener(move |this, _, _, cx| {
                        if !crate::ui::animations_enabled() {
                            crate::downloads::remove(id, cx);
                        } else {
                            this.removing.entry(id).or_insert((std::time::Instant::now(), false));
                            cx.notify();
                        }
                    }))));
            if let Some((started, _)) = self.removing.get(&id) {
                let ms = started.elapsed().as_secs_f32() * 1000.0;
                if ms < 220.0 {
                    let t1: f32 = (ms / 220.0).clamp(0.0, 1.0);
                    let e1 = 1.0 - (1.0 - t1).powi(3);
                    list = list.child(div().overflow_hidden().child(row.ml(px(-40.0 * e1)).opacity(1.0 - e1)));
                } else {
                    let t2: f32 = ((ms - 220.0) / 200.0).clamp(0.0, 1.0);
                    let e2 = 1.0 - (1.0 - t2).powi(3);
                    list = list.child(div().h(px(114.0 * (1.0 - e2))).overflow_hidden().opacity(0.));
                }
            } else {
                list = list.child(row);
            }
        }
        if jobs.is_empty() {
            list = list.child(empty_state("download", "No downloads yet", "", cx));
        }
        let dir2 = dir.clone();
        page_scroll("dl-scroll", &self.scroll).child(
            div().flex().justify_center().px_6().pt_6().pb_24().child(
                div()
                    .w(px(900.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(section_title(t("Downloads"), cx).text_3xl())
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .when(jobs.iter().any(|j| !matches!(j.status, JobStatus::Running | JobStatus::Queued | JobStatus::Paused)), |d| {
                                        d.child(pill("dl-clear", Some("list-x"), "Clear list", cx).on_click(cx.listener(|this, _, _, cx| {
                                            if !crate::ui::animations_enabled() {
                                                crate::downloads::clear_history(cx);
                                            } else {
                                                let now = std::time::Instant::now();
                                                if let Some(g) = cx.try_global::<Downloads>() {
                                                    for j in g.jobs.lock().iter() {
                                                        if !matches!(j.status, JobStatus::Running | JobStatus::Queued | JobStatus::Paused) {
                                                            this.removing.entry(j.id).or_insert((now, false));
                                                        }
                                                    }
                                                }
                                                cx.notify();
                                            }
                                        })))
                                    })
                                    .child(pill("dl-change", Some("folder-cog"), "Change folder", cx).on_click(|_, _, cx| {
                                        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t("Save downloads here").into()) });
                                        cx.spawn(async move |cx| {
                                            if let Ok(Ok(Some(paths))) = rx.await {
                                                if let Some(d) = paths.into_iter().next() {
                                                    store::update_settings(|s| {
                                                        s.download_dir = d.to_string_lossy().into_owned();
                                                        s.download_dir_chosen = true;
                                                    });
                                                    let _ = cx.update(|cx| cx.refresh_windows());
                                                }
                                            }
                                        })
                                        .detach();
                                    }))
                                    .child(pill("dl-folder", Some("folder-open"), "Open folder", cx).on_click(move |_, _, _| {
                                        let _ = std::fs::create_dir_all(&dir2);
                                        let _ = open::that(&dir2);
                                    })),
                            ),
                    )
                    .child(selectable_text("dl-dir-info", tf!("Saving to {0}. Engine {1}", dir, if ytdlp { t("yt-dlp (all qualities, SponsorBlock chapters)") } else { t("built-in (combined 360p/720p or audio only). Install yt-dlp for more") })).text_sm().text_color(p.text2))
                    .child(list),
            ),
        )
    }
}

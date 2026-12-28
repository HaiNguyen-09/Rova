use crate::api::innertube::{self, EXPLORE};
use crate::i18n::{t, tf};
use crate::api::types::*;
use crate::store;
use crate::ui::cards::*;
use crate::ui::widgets::*;
use crate::ui::*;
use std::sync::Arc;

/// Marks continuations of the signed-in home feed (they need the TV client).
const ACCOUNT: &str = "acct:";
/// Continuation of the account's music picks.
const MUSIC: &str = "music:";
/// The chip of the "Music" explore page.
const MUSIC_CHIP: usize = 1;
/// Marks continuations of the home feed loaded with the browser sign-in.
const WEB: &str = "web:";

/// Videos at the top of the last home load. A refresh moves them down so it
/// actually shows something new (YouTube returns much the same first page).
static LAST_TOP: parking_lot::Mutex<Vec<String>> = parking_lot::Mutex::new(Vec::new());

fn freshen(items: Vec<Item>) -> Vec<Item> {
    use rand::seq::SliceRandom;
    let last: std::collections::HashSet<String> = LAST_TOP.lock().iter().cloned().collect();
    let id = |i: &Item| if let Item::Video(v) = i { Some(v.id.clone()) } else { None };
    let (mut fresh, mut seen): (Vec<Item>, Vec<Item>) = items.into_iter().partition(|i| id(i).map(|x| !last.contains(&x)).unwrap_or(true));
    let mut rng = rand::rng();
    // keep the feed's rough order but mix it within small windows
    for chunk in fresh.chunks_mut(8) {
        chunk.shuffle(&mut rng);
    }
    seen.shuffle(&mut rng);
    fresh.append(&mut seen);
    *LAST_TOP.lock() = fresh.iter().take(24).filter_map(id).collect();
    fresh
}

/// Where the home feed comes from, so a cached feed is only shown for the same source.
fn feed_source() -> &'static str {
    if crate::api::web::connected() {
        "web"
    } else if crate::api::auth::signed_in() {
        "account"
    } else {
        "local"
    }
}

/// Bumped when the cached items change shape (a new field, a different reading of a
/// tile), so a feed cached by an older version is not shown.
const CACHE_VERSION: i64 = 2;

/// The home feed from the last session, shown at once when the app starts while
/// the new one loads. Kept for three days.
fn cached_home() -> Option<Vec<Item>> {
    if crate::incognito::active() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&store::kv_get("home_cache")?).ok()?;
    if v.get("version").and_then(serde_json::Value::as_i64) != Some(CACHE_VERSION)
        || v.get("source")?.as_str()? != feed_source()
        || crate::api::json::now() - v.get("at")?.as_i64()? > 3 * 24 * 3600
    {
        return None;
    }
    let items: Vec<Item> = serde_json::from_value(v.get("items")?.clone()).ok()?;
    (!items.is_empty()).then_some(items)
}

fn save_home(items: &[Item]) {
    if crate::incognito::active() {
        return;
    }
    let v = serde_json::json!({
        "version": CACHE_VERSION,
        "source": feed_source(),
        "at": crate::api::json::now(),
        "items": items.iter().take(60).collect::<Vec<_>>(),
    });
    store::kv_set("home_cache", &v.to_string());
}

/// The "Recently uploaded" chip (after All and the Explore categories).
const RECENT: usize = usize::MAX;
/// How far back "Recently uploaded" reaches.
const RECENT_DAYS: i64 = 14;

/// Videos from the Home feed and the subscriptions uploaded in the last two
/// weeks, newest first, like youtube.com's "Recently uploaded" chip.
fn recently_uploaded() -> anyhow::Result<Vec<Item>> {
    let mut videos: Vec<VideoItem> = Vec::new();
    let mut add = |p: anyhow::Result<Page>| {
        if let Ok(p) = p {
            videos.extend(p.items.into_iter().filter_map(|i| if let Item::Video(v) = i { Some(v) } else { None }));
        }
    };
    // the personal Home feed, two pages of it, from whichever sign-in there is
    if crate::api::web::connected() {
        let first = crate::api::web::home();
        let next = first.as_ref().ok().and_then(|p| p.continuation.clone());
        add(first);
        if let Some(t) = next {
            add(crate::api::web::browse_continue(&t));
        }
    } else if crate::api::auth::signed_in() {
        let first = crate::api::auth::home();
        let next = first.as_ref().ok().and_then(|p| p.continuation.clone());
        add(first);
        if let Some(t) = next {
            add(crate::api::auth::browse_continue(&t));
        }
    } else if crate::recommend::available() {
        add(Ok(Page { items: crate::recommend::for_you(), continuation: None }));
    }
    // new uploads from the subscriptions
    if crate::api::auth::signed_in() {
        add(crate::api::auth::subscriptions_feed());
    }
    if !crate::incognito::active() && !store::subscriptions().is_empty() {
        let (feed, _) = crate::feed::cached_feed(None);
        videos.extend(feed.into_iter().take(150));
    }
    let since = crate::api::json::now() - RECENT_DAYS * 86400;
    let mut seen = std::collections::HashSet::new();
    let mut recent: Vec<(i64, VideoItem)> = videos
        .into_iter()
        .filter(|v| !v.is_short && !v.is_upcoming && !v.is_live)
        .filter_map(|v| {
            let ts = v.published_ts.or_else(|| v.published_text.as_deref().and_then(crate::api::json::parse_relative_time))?;
            (ts >= since && seen.insert(v.id.clone())).then_some((ts, v))
        })
        .collect();
    if recent.is_empty() {
        anyhow::bail!("{}", tf!("No videos from the last {0} days in your feed yet. Sign in or subscribe to some channels to fill this up.", RECENT_DAYS));
    }
    recent.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(recent
        .into_iter()
        .take(120)
        .map(|(ts, mut v)| {
            // a saved feed keeps the "2 days ago" it was fetched with; say it from
            // the upload time instead, so the dates match the order
            v.published_text = Some(crate::api::json::relative_from_ts(ts));
            Item::Video(v)
        })
        .collect())
}

pub struct HomePage {
    chip: usize,
    items: Load<Arc<Vec<Item>>>,
    continuation: Option<String>,
    loading_more: bool,
    scroll: ListState,
    chip_scroll: ScrollHandle,
    rows: Arc<Vec<FeedRow>>,
    row_size: (Pixels, Pixels),
    serial: u64,
    /// redraws the music mode button when the mode changes elsewhere
    _music: Subscription,
}

#[derive(PartialEq)]
enum FeedRow {
    Cards { indices: Vec<usize>, gap: Pixels },
    Shorts { indices: Vec<usize>, gap: Pixels },
    Loading { columns: usize, gap: Pixels },
}

fn feed_rows(items: &[Item], settings: &store::Settings, columns: usize, width: Pixels, rem: Pixels, cx: &App) -> Vec<FeedRow> {
    feed_rows_with(items, settings, columns, width, rem, |id| is_watched(id, cx))
}

fn feed_rows_with(
    items: &[Item],
    settings: &store::Settings,
    columns: usize,
    width: Pixels,
    rem: Pixels,
    watched: impl Fn(&str) -> bool,
) -> Vec<FeedRow> {
    let columns = columns.max(1);
    let shorts_count = ((f32::from(width + rem) / f32::from(px(200.) + rem)).ceil() as usize).clamp(1, 8);
    let row_gap = grid_row_gap();
    let section_gap = rem * 2.0;
    let mut cards = Vec::new();
    let mut shorts = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if let Item::Video(video) = item {
            if store::is_filtered(video, settings) || (settings.hide_watched_in_feed && watched(&video.id)) {
                continue;
            }
            if video.is_short {
                if !settings.hide_shorts && shorts.len() < shorts_count {
                    shorts.push(index);
                }
                continue;
            }
        }
        cards.push(index);
    }

    let (first, rest) = if shorts.is_empty() {
        (cards.as_slice(), &cards[cards.len()..])
    } else {
        let target = (columns * 2).min(cards.len());
        let split = if target < cards.len() { (target / columns) * columns } else { target };
        cards.split_at(split)
    };
    let mut rows = Vec::new();
    for (index, row) in first.chunks(columns).enumerate() {
        let gap = if index + 1 < first.len().div_ceil(columns) {
            row_gap
        } else if !shorts.is_empty() || !rest.is_empty() {
            section_gap
        } else {
            px(0.)
        };
        rows.push(FeedRow::Cards { indices: row.to_vec(), gap });
    }
    if !shorts.is_empty() {
        rows.push(FeedRow::Shorts { indices: shorts, gap: if rest.is_empty() { px(0.) } else { section_gap } });
    }
    for (index, row) in rest.chunks(columns).enumerate() {
        let gap = if index + 1 < rest.len().div_ceil(columns) { row_gap } else { px(0.) };
        rows.push(FeedRow::Cards { indices: row.to_vec(), gap });
    }
    rows
}

fn render_feed_row(row: &FeedRow, items: &[Item], card_width: Pixels, cx: &mut App) -> AnyElement {
    match row {
        FeedRow::Cards { indices, gap } => grid(
            indices.iter().map(|&index| grid_item(&items[index], card_width, true, cx)).collect(),
            card_width,
        ).flex_nowrap().pb(*gap).into_any_element(),
        FeedRow::Shorts { indices, gap } => {
            let p = pal(cx);
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap_4()
                .pb(*gap)
                .child(div().flex().items_center().gap_2().child(icon("zap").text_color(p.accent)).child(section_title("Shorts", cx)))
                .child(div().flex().gap_4().overflow_hidden().children(
                    indices.iter().filter_map(|&index| items[index].as_video()).map(|video| shorts_card(video, px(200.), cx)),
                ))
                .into_any_element()
        }
        FeedRow::Loading { columns, gap } => div().pb(*gap).child(skeleton_grid_row(*columns, card_width, cx)).into_any_element(),
    }
}

impl HomePage {
    pub fn new(chip: usize, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut s = Self {
            chip,
            items: Load::Loading,
            continuation: None,
            loading_more: false,
            scroll: ListState::new(0, ListAlignment::Top, px(0.)),
            chip_scroll: ScrollHandle::new(),
            rows: Arc::default(),
            row_size: (px(0.), px(0.)),
            serial: 0,
            _music: cx.observe_global::<crate::ui::music::MusicMode>(|this, cx| {
                if this.chip == MUSIC_CHIP {
                    cx.notify();
                }
            }),
        };
        s.load(cx);
        s
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.items = Load::Loading;
        self.continuation = None;
        self.loading_more = false;
        self.scroll.reset(0);
        self.rows = Arc::default();
        self.serial += 1;
        let serial = self.serial;
        let chip = self.chip;
        cx.spawn(async move |this, cx| {
            let res = blocking(move || -> anyhow::Result<(Vec<Item>, Option<String>)> {
                if chip == 0 && crate::api::web::connected() {
                    // the account's home feed exactly as youtube.com builds it
                    for _ in 0..2 {
                        match crate::api::web::home() {
                            Ok(p) if !p.items.is_empty() => return Ok((freshen(p.items), p.continuation.map(|c| format!("{WEB}{c}")))),
                            _ => std::thread::sleep(std::time::Duration::from_millis(400)),
                        }
                    }
                }
                if chip == 0 && crate::api::auth::signed_in() {
                    // YouTube's own recommendations for the account (a failed request is
                    // retried once before falling back, so the feed stays personal)
                    let home = crate::api::auth::home().ok().filter(|p| !p.items.is_empty()).or_else(|| {
                        std::thread::sleep(std::time::Duration::from_millis(400));
                        crate::api::auth::home().ok()
                    });
                    if let Some(p) = home {
                        if !p.items.is_empty() {
                            // shown as soon as the first page is in; the next page loads
                            // when scrolling, instead of making the start wait for it
                            return Ok((freshen(p.items), p.continuation.map(|c| format!("{ACCOUNT}{c}"))));
                        }
                    }
                }
                if chip == 0 && crate::recommend::available() {
                    // no account: videos related to what was watched and searched here,
                    // with new uploads from local subscriptions mixed in
                    let mut picks = crate::recommend::for_you();
                    if !picks.is_empty() {
                        if !store::subscriptions().is_empty() {
                            let (feed, _) = crate::feed::cached_feed(None);
                            let mut subs = feed.into_iter().take(30).map(Item::Video);
                            let mut out = Vec::new();
                            for (i, it) in picks.drain(..).enumerate() {
                                out.push(it);
                                if i % 3 == 2 {
                                    out.extend(subs.next());
                                }
                            }
                            picks = out;
                        }
                        return Ok((freshen(picks), None));
                    }
                }
                if chip == RECENT {
                    return Ok((recently_uploaded()?, None));
                }
                if chip == 0 {
                    if !crate::incognito::active() {
                        let subs = store::subscriptions();
                        if !subs.is_empty() {
                            let (mut feed, oldest) = crate::feed::cached_feed(None);
                            let stale = oldest.map(|o| crate::api::json::now() - o > 3600).unwrap_or(true);
                            let mut failed = 0;
                            if feed.is_empty() || stale {
                                (feed, failed) = crate::feed::refresh(None, |_, _| {});
                            }
                            if feed.is_empty() && failed > 0 {
                                anyhow::bail!("network error");
                            }
                            // only the subscriptions: popular videos from unrelated channels mixed
                            // in here read as random videos in the feed
                            let items: Vec<Item> = feed.into_iter().take(80).map(Item::Video).collect();
                            // newest first, but one channel that uploads a lot doesn't fill the screen (#309)
                            return Ok((freshen(crate::recommend::spread_by_channel(items)), None));
                        }
                    }
                    // no subscriptions: popular from several categories, interleaved
                    let lists: Vec<Option<Vec<Item>>> = std::thread::scope(|s| {
                        let hs: Vec<_> = EXPLORE
                            .iter()
                            .take(4)
                            .map(|(_, id)| s.spawn(move || innertube::explore(id).ok().map(|p| p.items)))
                            .collect();
                        hs.into_iter().map(|h| h.join().ok().flatten()).collect()
                    });
                    if lists.iter().all(|l| l.is_none()) {
                        anyhow::bail!("network error");
                    }
                    let lists: Vec<Vec<Item>> = lists.into_iter().map(Option::unwrap_or_default).collect();
                    let mut out = Vec::new();
                    let mut iters: Vec<_> = lists.into_iter().map(|l| l.into_iter().filter(|i| matches!(i, Item::Video(_)))).collect();
                    let mut seen = std::collections::HashSet::new();
                    loop {
                        let mut any = false;
                        for it in iters.iter_mut() {
                            if let Some(x) = it.next() {
                                any = true;
                                if let Item::Video(v) = &x {
                                    if seen.insert(v.id.clone()) {
                                        out.push(x);
                                    }
                                }
                            }
                        }
                        if !any {
                            break;
                        }
                    }
                    Ok((freshen(out), None))
                } else {
                    if chip == MUSIC_CHIP && crate::api::auth::signed_in() {
                        // the account's own music picks, each opening as a mix
                        if let Ok(p) = crate::api::auth::music() {
                            if !p.items.is_empty() {
                                return Ok((p.items, p.continuation.map(|c| format!("{MUSIC}{c}"))));
                            }
                        }
                    }
                    let p = innertube::explore(EXPLORE[chip - 1].1)?;
                    Ok((p.items, p.continuation))
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.serial != serial {
                    return;
                }
                crate::perf::mark("home feed fetched");
                match res {
                    Ok((items, cont)) => {
                        if chip == 0 && !items.is_empty() {
                            save_home(&items);
                        }
                        this.items = Load::Ready(Arc::new(items));
                        this.continuation = cont;
                    }
                    Err(e) => {
                        if chip == 0 && !crate::incognito::active() {
                            if let Some(cached) = cached_home() {
                                this.items = Load::Ready(Arc::new(cached));
                                cx.notify();
                                return;
                            }
                        }
                        this.items = Load::Error(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        let Some(tok) = self.continuation.clone() else {
            self.loading_more = false;
            return;
        };
        let serial = self.serial;
        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                if let Some(t) = tok.strip_prefix(WEB) {
                    return crate::api::web::browse_continue(t).map(|mut p| {
                        p.continuation = p.continuation.map(|c| format!("{WEB}{c}"));
                        p
                    });
                }
                if let Some(t) = tok.strip_prefix(MUSIC) {
                    return crate::api::auth::music_continue(t).map(|mut p| {
                        p.continuation = p.continuation.map(|c| format!("{MUSIC}{c}"));
                        p
                    });
                }
                match tok.strip_prefix(ACCOUNT) {
                    Some(t) => crate::api::auth::browse_continue(t).map(|mut p| {
                        p.continuation = p.continuation.map(|c| format!("{ACCOUNT}{c}"));
                        p
                    }),
                    None => innertube::browse_continue(&tok),
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.serial != serial {
                    return;
                }
                this.loading_more = false;
                if let Ok(p) = res {
                    if let Some(items) = this.items.ready_mut() {
                        Arc::make_mut(items).extend(p.items);
                    }
                    this.continuation = p.continuation;
                } else {
                    this.continuation = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_rows(&mut self, rows: Vec<FeedRow>, card_width: Pixels, rem: Pixels, window: &Window, cx: &Context<Self>) -> bool {
        let geometry_changed = self.row_size != (card_width, rem);
        if !geometry_changed && self.rows.as_ref() == &rows {
            return false;
        }

        let old_count = self.scroll.item_count();
        let new_count = rows.len();
        let shared = old_count.min(new_count);
        if new_count != old_count {
            self.scroll.splice(shared..old_count, new_count - shared);
        }
        if geometry_changed {
            self.scroll.remeasure();
        } else if let Some(first_changed) = self.rows.iter().zip(&rows).position(|(old, new)| old != new) {
            self.scroll.remeasure_items(first_changed..shared);
        }
        self.rows = Arc::new(rows);
        self.row_size = (card_width, rem);

        // Width changes clear the list's estimates during layout. Seed any still
        // unmeasured rows after that layout so the scrollbar can reach the end.
        let state = self.scroll.clone();
        let entity = cx.entity_id();
        let estimate = card_width * (9. / 16.) + rem * 7.0 + grid_row_gap();
        window.on_next_frame(move |_, cx| {
            state.with_uniform_item_height(estimate);
            cx.notify(entity);
        });
        true
    }
}

impl Render for HomePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let s = store::settings_snapshot();
        let rem = window.rem_size();
        let width = content_width(cx);
        let scale = s.ui_scale.clamp(0.75, 1.5);
        let (columns, card_width) = {
            let vp_w = cx.global::<crate::ui::app::UiState>().viewport.width;
            let ref_w = (vp_w - px(68. * scale) - px(48.)).max(width);
            let cols = grid_columns(ref_w, 340.0 * scale, rem).0;
            let cols = if s.grid_columns == 0 && cols > 4 { 4 } else { cols };
            let gap = f32::from(rem);
            let card = (f32::from(width) - gap * (cols as f32 - 1.0)) / cols as f32;
            (cols, px(card.floor() - 1.0))
        };
        let mut chips: Vec<AnyElement> = vec![
            chip(
                "chip-all",
                if !crate::incognito::active() && (crate::api::auth::signed_in() || crate::api::web::connected() || !store::subscriptions().is_empty()) {
                    t("All")
                } else if crate::recommend::available() {
                    t("For you")
                } else {
                    t("Popular")
                },
                self.chip == 0,
                cx,
            )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.chip = 0;
                    this.load(cx);
                }))
                .into_any_element(),
        ];
        if !crate::incognito::active() {
            chips.push(
                chip("chip-recent", t("Recently uploaded"), self.chip == RECENT, cx)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chip = RECENT;
                        this.load(cx);
                    }))
                    .into_any_element(),
            );
        }
        for (i, (name, _)) in EXPLORE.iter().enumerate() {
            chips.push(
                chip(SharedString::from(format!("chip-{i}")), t(name), self.chip == i + 1, cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.chip = i + 1;
                        this.load(cx);
                    }))
                    .into_any_element(),
            );
        }
        if self.chip == MUSIC_CHIP {
            let on = crate::ui::music::on(cx);
            chips.push(div().flex_1().into_any_element());
            chips.push(
                chip("chip-music-mode", t(if on { "Leave music mode" } else { "Music mode" }), on, cx)
                    .on_click(move |_, _, cx| crate::ui::music::set(!on, cx))
                    .into_any_element(),
            );
        }
        let message = |content: AnyElement| {
            div().absolute().inset_0().px_6().pt_2().pb_24().child(content).into_any_element()
        };
        let body: AnyElement = match &self.items {
            Load::Loading => message(skeleton_grid(width, cx.global::<crate::ui::app::UiState>().viewport.height - px(120.), card_width, columns, cx)),
            Load::Error(e) => message(error_state(e, cx).into_any_element()),
            Load::Ready(items) => {
                let items = items.clone();
                let mut rows = feed_rows(&items, &s, columns, width, rem, cx);
                if rows.is_empty() && self.continuation.is_none() {
                    message(empty_state("tv", "Nothing here yet", "", cx).into_any_element())
                } else {
                    if self.loading_more {
                        rows.push(FeedRow::Loading { columns, gap: rem * 6.0 });
                    } else if let Some(FeedRow::Cards { gap, .. } | FeedRow::Shorts { gap, .. }) = rows.last_mut() {
                        // Include the bottom margin in the last item's measured height
                        // so jumping to the end also reveals the last card's metadata.
                        *gap += rem * 6.0;
                    }
                    let changed = self.sync_rows(rows, card_width, rem, window, cx);
                    if !changed && !self.loading_more && self.continuation.is_some() && near_bottom(&self.scroll, 900.0) {
                        self.loading_more = true;
                        cx.defer_in_entity(|page, cx| page.load_more(cx));
                        cx.notify();
                    }
                    let rows = self.rows.clone();
                    list(self.scroll.clone(), move |index, _, cx| render_feed_row(&rows[index], &items, card_width, cx))
                        .absolute().inset_0().px_6().pt_2().into_any_element()
                }
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(chip_row("home-chips", &self.chip_scroll, chips, cx.entity_id(), cx).py_3().bg(p.bg))
            .child(scroll_viewport_no_bar("home-scroll", &self.scroll, body, window, cx))
    }
}

#[cfg(test)]
mod feed_row_tests {
    use super::{FeedRow, feed_rows_with};
    use crate::api::types::{Item, VideoItem};
    use crate::store;
    use gpui_kit::px;

    fn video(id: &str, is_short: bool) -> Item {
        Item::Video(VideoItem {
            id: id.into(),
            title: id.into(),
            is_short,
            ..Default::default()
        })
    }

    #[test]
    fn rows_fill_every_column_above_shorts_across_widths() {
        let mut items: Vec<Item> = (0..20).map(|i| video(&format!("v{i}"), false)).collect();
        items.push(video("s0", true));
        items.push(video("s1", true));
        let settings = store::Settings::default();
        for cols in 1..=6 {
            let rows = feed_rows_with(&items, &settings, cols, px(1500.), px(16.), |_| false);
            let shorts_pos = rows.iter().position(|r| matches!(r, FeedRow::Shorts { .. })).unwrap();
            for row in &rows[..shorts_pos] {
                if let FeedRow::Cards { indices, .. } = row {
                    assert_eq!(indices.len(), cols, "row above Shorts had partial width for cols={cols}");
                }
            }
        }
    }

    #[test]
    fn rows_stay_continuous_when_no_shorts() {
        let items: Vec<Item> = (0..20).map(|i| video(&format!("v{i}"), false)).collect();
        let settings = store::Settings::default();
        let rows = feed_rows_with(&items, &settings, 5, px(1500.), px(16.), |_| false);
        assert_eq!(rows.len(), 4);
        for row in rows {
            match row {
                FeedRow::Cards { indices, .. } => assert_eq!(indices.len(), 5),
                _ => panic!("expected only card rows"),
            }
        }
    }
}

//! Icon assets: the gpui-kit Lucide subset plus a few icons it lacks.
use gpui_kit::{AssetSource, SharedString};
use std::borrow::Cow;

const SVG_HEAD: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#;

const EXTRA: &[(&str, &str)] = &[
    // solid versions of Lucide icons, as youtube.com draws them: the player's
    // play / pause feedback and a video you liked or disliked
    ("icons/play-fill.svg", r#"<path fill="currentColor" d="M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z"/>"#),
    ("icons/pause-fill.svg", r#"<rect fill="currentColor" x="14" y="3" width="5" height="18" rx="1"/><rect fill="currentColor" x="5" y="3" width="5" height="18" rx="1"/>"#),
    ("icons/thumbs-up-fill.svg", r#"<path fill="currentColor" d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/>"#),
    ("icons/thumbs-down-fill.svg", r#"<path fill="currentColor" d="M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88Z"/>"#),
    ("icons/history.svg", r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l4 2"/>"#),
    ("icons/incognito.svg", r#"<path d="M14 18a2 2 0 0 0-4 0"/><path d="m19 11-2.11-6.657a2 2 0 0 0-2.752-1.148l-1.276.61A2 2 0 0 1 12 4H8.5a2 2 0 0 0-1.925 1.456L5 11"/><path d="M2 11h20"/><circle cx="17" cy="18" r="3"/><circle cx="7" cy="18" r="3"/>"#),
    ("icons/trash-2.svg", r#"<path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/><line x1="10" x2="10" y1="11" y2="17"/><line x1="14" x2="14" y1="11" y2="17"/>"#),
    ("icons/sparkles.svg", r#"<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/><path d="M20 3v4"/><path d="M22 5h-4"/>"#),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if path == "brand/logo-28.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo/28.png"))));
        }
        if path == "brand/logo-32.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo/32.png"))));
        }
        if path == "brand/logo-42.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo/42.png"))));
        }
        if path == "brand/logo-56.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo/56.png"))));
        }
        if path == "brand/logo-64.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo/64.png"))));
        }
        if path == "brand/logo-128.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo/128.png"))));
        }
        if path == "brand/logo-256.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo/256.png"))));
        }
        if path == "brand/logo.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo.png"))));
        }
        if path == "brand/logo.svg" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo.svg"))));
        }
        if path == "brand/union.svg" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo/union.svg"))));
        }
        if let Some(w_str) = path.strip_prefix("brand/union-").and_then(|p| p.strip_suffix(".svg")) {
            if let Ok(w) = w_str.parse::<u32>() {
                let w = w.clamp(16, 512);
                let h = ((w as f64) * 1405.0 / 1350.0).round() as u32;
                let svg = include_str!("../assets/logo/union.svg")
                    .replacen("width=\"1350\" height=\"1405\"", &format!("width=\"{w}\" height=\"{h}\""), 1);
                return Ok(Some(Cow::Owned(svg.into_bytes())));
            }
        }
        if let Some(hex) = path.strip_prefix("brand/logo-").and_then(|p| p.strip_suffix(".svg")) {
            if let Ok(accent) = u32::from_str_radix(hex, 16) {
                return Ok(Some(Cow::Owned(crate::ui::app_icon::logo_svg(accent).into_bytes())));
            }
        }
        if let Some((_, body)) = EXTRA.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Owned(format!("{SVG_HEAD}{body}</svg>").into_bytes())));
        }
        gpui_kit::assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui_kit::assets::AllAssets.list(path)
    }
}

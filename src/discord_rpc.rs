//! Pure-Rust local Discord Rich Presence IPC client (zero external crates).
use gpui_kit::App;
use serde_json::json;
use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default Discord Application ID for Rova (override in settings via `discord_app_id`).
pub const DEFAULT_DISCORD_APP_ID: &str = "1586788386763702324";

fn rpc_status() -> &'static parking_lot::Mutex<String> {
    static STATUS: std::sync::OnceLock<parking_lot::Mutex<String>> = std::sync::OnceLock::new();
    STATUS.get_or_init(|| parking_lot::Mutex::new("idle".into()))
}

fn set_status(msg: impl Into<String>) {
    *rpc_status().lock() = msg.into();
}

pub fn status_summary() -> String {
    rpc_status().lock().clone()
}

#[derive(Clone, Debug, PartialEq)]
struct PresenceState {
    app_id: String,
    video_id: String,
    title: String,
    channel: String,
    thumbnail: String,
    paused: bool,
    is_live: bool,
    speed: f64,
    timestamps: Option<(i64, i64)>,
}

#[derive(Clone, Debug)]
enum Command {
    Update(Option<PresenceState>),
}

#[derive(Clone, Debug, PartialEq)]
struct LastSentKey {
    app_id: String,
    video_id: String,
    paused: bool,
    is_live: bool,
    speed_bits: u64,
    expected_start_secs: i64,
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) && end > 0 {
        end -= 1;
    }
    s[..end].to_string()
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(windows)]
fn connect_pipe() -> Option<std::fs::File> {
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(&path) {
            return Some(f);
        }
    }
    None
}

#[cfg(unix)]
fn connect_pipe() -> Option<std::os::unix::net::UnixStream> {
    let dirs = [
        std::env::var_os("XDG_RUNTIME_DIR"),
        std::env::var_os("TMPDIR"),
        std::env::var_os("TMP"),
        std::env::var_os("TEMP"),
        Some("/tmp".into()),
    ];
    for dir in dirs.into_iter().flatten() {
        for i in 0..10 {
            let path = std::path::PathBuf::from(&dir).join(format!("discord-ipc-{i}"));
            if let Ok(s) = std::os::unix::net::UnixStream::connect(&path) {
                return Some(s);
            }
        }
    }
    None
}

fn write_frame<W: Write>(stream: &mut W, opcode: u32, payload: &serde_json::Value) -> std::io::Result<()> {
    let data = serde_json::to_vec(payload)?;
    let mut header = [0u8; 8];
    header[0..4].copy_from_slice(&opcode.to_le_bytes());
    header[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
    stream.write_all(&header)?;
    stream.write_all(&data)?;
    stream.flush()
}

fn read_frame<R: Read>(stream: &mut R) -> std::io::Result<Option<serde_json::Value>> {
    let mut header = [0u8; 8];
    stream.read_exact(&mut header)?;
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > 0 && len < 1024 * 1024 {
        let mut buf = vec![0u8; len];
        stream.read_exact(&mut buf)?;
        return Ok(serde_json::from_slice(&buf).ok());
    }
    Ok(None)
}

fn build_activity_payload(state: Option<&PresenceState>, nonce: u64, include_type: bool, include_display_type: bool) -> serde_json::Value {
    let pid = std::process::id();
    let activity = match state {
        None => serde_json::Value::Null,
        Some(st) => {
            let details = truncate_utf8(&st.title, 128);
            let ch = if st.channel.trim().is_empty() { "Rova" } else { st.channel.trim() };
            let state_text = truncate_utf8(ch, 128);
            let mut obj = json!({
                "details": details,
                "state": state_text,
            });
            if include_type {
                obj["type"] = json!(2);
                if include_display_type {
                    obj["status_display_type"] = json!(2);
                }
            }
            if st.thumbnail.starts_with("https://") || st.thumbnail.starts_with("http://") {
                obj["assets"] = json!({
                    "large_image": st.thumbnail,
                });
            }
            if let Some((start_secs, end_secs)) = st.timestamps {
                obj["timestamps"] = json!({
                    "start": start_secs,
                    "end": end_secs,
                });
            }
            obj
        }
    };
    json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": pid,
            "activity": activity,
        },
        "nonce": nonce.to_string(),
    })
}

fn worker_loop(rx: Receiver<Command>) {
    let mut current: Option<PresenceState> = None;
    let mut conn = None;
    let mut connected_app_id = String::new();
    let mut include_display_type = true;
    let mut nonce: u64 = 1;
    let mut needs_send = false;

    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Command::Update(next)) => {
                current = next;
                needs_send = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        // Drain any newer queued updates so we only send the latest state.
        while let Ok(Command::Update(next)) = rx.try_recv() {
            current = next;
            needs_send = true;
        }

        let Some(ref st) = current else {
            if let Some(mut s) = conn.take() {
                nonce += 1;
                let _ = write_frame(&mut s, 1, &build_activity_payload(None, nonce, true, include_display_type));
            }
            connected_app_id.clear();
            needs_send = false;
            set_status("cleared");
            continue;
        };

        if connected_app_id != st.app_id {
            conn = None;
            connected_app_id.clear();
            include_display_type = true;
            needs_send = true;
        }

        if conn.is_none() {
            let Some(mut s) = connect_pipe() else {
                set_status("pipe not found");
                continue;
            };
            let handshake = json!({ "v": 1, "client_id": st.app_id });
            if write_frame(&mut s, 0, &handshake).is_ok() && read_frame(&mut s).is_ok() {
                connected_app_id = st.app_id.clone();
                conn = Some(s);
                needs_send = true;
                set_status("connected");
            } else {
                set_status("handshake failed");
                continue;
            }
        }

        if !needs_send {
            continue;
        }
        needs_send = false;

        if let Some(ref mut s) = conn {
            nonce += 1;
            let payload = build_activity_payload(Some(st), nonce, true, include_display_type);
            match write_frame(s, 1, &payload).and_then(|_| read_frame(s)) {
                Ok(Some(resp)) if resp.get("evt").and_then(|e| e.as_str()) == Some("ERROR") => {
                    if include_display_type {
                        include_display_type = false;
                        nonce += 1;
                        let retry = build_activity_payload(Some(st), nonce, true, false);
                        if write_frame(s, 1, &retry).and_then(|_| read_frame(s)).is_err() {
                            conn = None;
                            connected_app_id.clear();
                            set_status("error (retry failed)");
                        } else {
                            set_status(format!("active (no display_type) • {}", st.video_id));
                        }
                    } else {
                        conn = None;
                        connected_app_id.clear();
                        set_status("error");
                    }
                }
                Ok(_) => set_status(format!("active • {}", st.video_id)),
                Err(_) => {
                    conn = None;
                    connected_app_id.clear();
                    set_status("disconnected");
                }
            }
        }
    }
}

pub fn init(cx: &mut App) {
    let (tx, rx): (Sender<Command>, Receiver<Command>) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("discord-rpc".into())
        .spawn(move || worker_loop(rx));

    cx.spawn(async move |cx| {
        let mut last_key: Option<LastSentKey> = None;
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            cx.update(|cx| {
                let s = crate::store::settings_snapshot();
                if !s.discord_rpc || crate::incognito::active() {
                    if last_key.is_some() {
                        last_key = None;
                        let _ = tx.send(Command::Update(None));
                    }
                    return;
                }
                let pl = crate::player::controller::player(cx);
                let r = pl.read(cx);
                let Some(video) = r.video.as_ref() else {
                    if last_key.is_some() {
                        last_key = None;
                        let _ = tx.send(Command::Update(None));
                    }
                    return;
                };
                let app_id = if s.discord_app_id.trim().is_empty() {
                    DEFAULT_DISCORD_APP_ID.to_string()
                } else {
                    s.discord_app_id.trim().to_string()
                };
                let is_live = r.streams.as_ref().map(|st| st.is_live).unwrap_or(false);
                let speed = r.speed.max(0.1);
                let now_secs = now_unix_secs();
                let expected_start_secs = now_secs - (r.time / speed) as i64;
                let key = LastSentKey {
                    app_id: app_id.clone(),
                    video_id: video.id.clone(),
                    paused: r.paused,
                    is_live,
                    speed_bits: speed.to_bits(),
                    expected_start_secs,
                };
                let changed = match &last_key {
                    None => true,
                    Some(prev) => {
                        prev.app_id != key.app_id
                            || prev.video_id != key.video_id
                            || prev.paused != key.paused
                            || prev.is_live != key.is_live
                            || prev.speed_bits != key.speed_bits
                            || (!key.paused && !key.is_live && (prev.expected_start_secs - key.expected_start_secs).abs() > 2)
                    }
                };
                if changed {
                    let timestamps = if !r.paused && !is_live && r.duration > 0.0 {
                        let start_secs = expected_start_secs;
                        let end_secs = start_secs + (r.duration / speed) as i64;
                        Some((start_secs, end_secs))
                    } else {
                        None
                    };
                    let st = PresenceState {
                        app_id,
                        video_id: video.id.clone(),
                        title: video.title.clone(),
                        channel: video.channel_name.clone(),
                        thumbnail: video.thumbnail.clone(),
                        paused: r.paused,
                        is_live,
                        speed,
                        timestamps,
                    };
                    last_key = Some(key);
                    let _ = tx.send(Command::Update(Some(st)));
                }
            });
        }
    })
    .detach();
}

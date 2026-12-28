//! Google account sign-in using YouTube's TV device flow (the same method SmartTube
//! uses). The app opens youtube.com/activate in the default browser with the code
//! already filled in, so the user only picks an account and allows access. The
//! resulting token authorizes the TV Innertube client for the personal home feed,
//! subscriptions, likes and watch history.
use super::http;
use super::innertube::collect_items;
use super::types::*;
use anyhow::{Result, anyhow};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use url::Url;

// Public OAuth client of the YouTube TV app.
const CLIENT_ID: &str = "861556708454-d6dlm3lh05idd8npek18k6be8ba3oc68.apps.googleusercontent.com";
const CLIENT_SECRET: &str = "SboVhoG9s0rNafixCSGGKXAT";
const SCOPE: &str = "http://gdata.youtube.com https://www.googleapis.com/auth/youtube-paid-content";
const TV_VERSION: &str = "7.20251120.13.00";
// YouTube's own activation page. Unlike google.com/device it also lets the user
// pick a brand account (a channel).
const ACTIVATE_URL: &str = "https://www.youtube.com/activate";
const TV_UA: &str = "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/25.lts.30.1034943-gold (unlike Gecko), Unknown_TV_Unknown_0/Unknown (Unknown, Unknown)";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub handle: Option<String>,
    pub avatar: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Stored {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    account: Option<Account>,
    #[serde(skip)]
    session: Arc<()>,
    #[serde(default)]
    history_key: Option<u64>,
}

#[derive(Clone)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub interval: u64,
    pub expires_in: u64,
}

impl DeviceCode {
    /// The activation page with the code filled in.
    pub fn sign_in_url(&self) -> Url {
        sign_in_url(&self.user_code)
    }

    /// Where to enter the code by hand, for another device.
    pub fn manual_url() -> &'static str {
        ACTIVATE_URL.trim_start_matches("https://www.")
    }
}

fn sign_in_url(user_code: &str) -> Url {
    let mut url = Url::parse(ACTIVATE_URL).expect("valid activation URL");
    url.query_pairs_mut().append_pair("user_code", user_code);
    url
}

#[derive(Clone, Debug)]
pub struct SavedAccount {
    pub key: String,
    pub account: Account,
    pub active: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct AccountStore {
    active: Option<usize>,
    accounts: Vec<Stored>,
}

impl AccountStore {
    fn key_for(s: &Stored) -> String {
        format!("{:016x}", s.history_key.unwrap_or(0))
    }

    fn same_account(a: &Account, b: &Account) -> bool {
        match (a.handle.as_deref().filter(|h| !h.is_empty()), b.handle.as_deref().filter(|h| !h.is_empty())) {
            (Some(ha), Some(hb)) => ha.eq_ignore_ascii_case(hb),
            _ => !a.name.is_empty() && a.name == b.name,
        }
    }

    fn normalize(&mut self) -> bool {
        let mut changed = false;
        for entry in &mut self.accounts {
            if entry.history_key.is_none() {
                entry.history_key = Some(rand::random());
                changed = true;
            }
        }
        if let Some(i) = self.active {
            if i >= self.accounts.len() {
                self.active = (!self.accounts.is_empty()).then_some(0);
                changed = true;
            }
        } else if !self.accounts.is_empty() {
            self.active = Some(0);
            changed = true;
        }
        changed
    }

    fn active_entry(&self) -> Option<&Stored> {
        self.active.and_then(|i| self.accounts.get(i))
    }

    fn upsert_and_activate(&mut self, mut entry: Stored) -> Account {
        let account = entry.account.clone().unwrap_or_default();
        if let Some(idx) = self
            .accounts
            .iter()
            .position(|existing| existing.account.as_ref().is_some_and(|acc| Self::same_account(acc, &account)))
        {
            if entry.history_key.is_none() {
                entry.history_key = self.accounts[idx].history_key;
            }
            if entry.history_key.is_none() {
                entry.history_key = Some(rand::random());
            }
            entry.session = Arc::new(());
            self.accounts[idx] = entry;
            self.active = Some(idx);
        } else {
            if entry.history_key.is_none() {
                entry.history_key = Some(rand::random());
            }
            entry.session = Arc::new(());
            self.accounts.push(entry);
            self.active = Some(self.accounts.len() - 1);
        }
        account
    }

    fn switch_to(&mut self, key: &str) -> Option<Stored> {
        let idx = self.accounts.iter().position(|s| Self::key_for(s) == key)?;
        self.active = Some(idx);
        self.accounts[idx].session = Arc::new(());
        Some(self.accounts[idx].clone())
    }

    fn remove_active(&mut self) -> Option<Stored> {
        let idx = self.active?;
        if idx < self.accounts.len() {
            self.accounts.remove(idx);
        }
        self.active = (!self.accounts.is_empty()).then_some(0);
        if let Some(next_idx) = self.active {
            self.accounts[next_idx].session = Arc::new(());
        }
        self.active_entry().cloned()
    }

    fn saved_list(&self) -> Vec<SavedAccount> {
        self.accounts
            .iter()
            .enumerate()
            .map(|(i, s)| SavedAccount {
                key: Self::key_for(s),
                account: s.account.clone().unwrap_or_else(|| Account { name: "YouTube account".into(), ..Default::default() }),
                active: self.active == Some(i),
            })
            .collect()
    }
}

fn persist_active(s: &Option<Stored>) {
    match s {
        Some(v) => crate::store::kv_set("auth", &serde_json::to_string(v).unwrap_or_default()),
        None => crate::store::kv_set("auth", ""),
    }
}

fn persist_store(store: &AccountStore) {
    crate::store::kv_set("auth_accounts", &serde_json::to_string(store).unwrap_or_default());
    persist_active(&store.active_entry().cloned());
}

fn accounts_store() -> &'static Mutex<AccountStore> {
    static A: std::sync::OnceLock<Mutex<AccountStore>> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        let mut store: AccountStore = crate::store::kv_get("auth_accounts")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let mut migrated = store.normalize();
        if store.accounts.is_empty() {
            if let Some(mut legacy) = crate::store::kv_get("auth").and_then(|s| serde_json::from_str::<Stored>(&s).ok()) {
                if !legacy.refresh_token.is_empty() {
                    if legacy.history_key.is_none() {
                        legacy.history_key = Some(rand::random());
                    }
                    store.accounts.push(legacy);
                    store.active = Some(0);
                    migrated = true;
                }
            }
        }
        if migrated {
            persist_store(&store);
        }
        Mutex::new(store)
    })
}

static STATE: std::sync::OnceLock<Mutex<Option<Stored>>> = std::sync::OnceLock::new();
static ACTIVE_HISTORY_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn update_active_history_key(active: Option<&Stored>) {
    let key = active
        .filter(|s| !s.refresh_token.is_empty())
        .and_then(|s| s.history_key)
        .unwrap_or(0);
    ACTIVE_HISTORY_KEY.store(key, std::sync::atomic::Ordering::Release);
}

fn state() -> &'static Mutex<Option<Stored>> {
    STATE.get_or_init(|| {
        let active = accounts_store().lock().active_entry().cloned();
        update_active_history_key(active.as_ref());
        Mutex::new(active)
    })
}

fn sync_active_to_state(store: &AccountStore) {
    persist_store(store);
    let next = store.active_entry().cloned();
    update_active_history_key(next.as_ref());
    if let Some(s) = STATE.get() {
        *s.lock() = next;
    } else {
        let _ = STATE.set(Mutex::new(next));
    }
}

pub fn saved_accounts() -> Vec<SavedAccount> {
    accounts_store().lock().saved_list()
}

pub fn switch_account(key: &str) -> Option<Account> {
    crate::incognito::set(false);
    let mut store = accounts_store().lock();
    let switched = store.switch_to(key)?;
    sync_active_to_state(&store);
    drop(store);
    avatar_cache().lock().clear();
    crate::recommend::clear();
    crate::api::web::disconnect();
    crate::api::streams::clear_cache();
    switched.account
}

pub fn has_stored_account() -> bool {
    state().lock().as_ref().map(|s| !s.refresh_token.is_empty()).unwrap_or(false)
}

pub fn stored_account() -> Option<Account> {
    state().lock().as_ref().and_then(|s| s.account.clone())
}

pub fn signed_in() -> bool {
    !crate::incognito::active() && has_stored_account()
}

pub fn active_profile_key() -> String {
    if crate::incognito::active() {
        return "guest".to_string();
    }
    if STATE.get().is_none() {
        let _ = state();
    }
    match ACTIVE_HISTORY_KEY.load(std::sync::atomic::Ordering::Acquire) {
        0 => "guest".to_string(),
        k => format!("acc:{k:016x}"),
    }
}

pub(crate) fn session_identity() -> Option<Arc<()>> {
    if crate::incognito::active() {
        return None;
    }
    state()
        .lock()
        .as_ref()
        .filter(|s| !s.refresh_token.is_empty())
        .map(|s| s.session.clone())
}

pub(crate) fn is_current_session(session: &Arc<()>) -> bool {
    session_identity().is_some_and(|current| Arc::ptr_eq(&current, session))
}

pub fn account() -> Option<Account> {
    if crate::incognito::active() {
        return None;
    }
    stored_account()
}

pub fn sign_out() -> Option<String> {
    crate::incognito::set(false);
    let mut store = accounts_store().lock();
    let removed_key = store.active_entry().and_then(|e| e.history_key).map(|k| format!("acc:{k:016x}"));
    store.remove_active();
    sync_active_to_state(&store);
    drop(store);
    avatar_cache().lock().clear();
    crate::recommend::clear();
    crate::api::web::disconnect();
    crate::api::web::sweep_cookie_files();
    crate::api::streams::clear_cache();
    removed_key
}

fn oauth_post(url: &str, body: Value) -> Result<(u16, Value)> {
    http::post_json_status(url, &body, &[("User-Agent", TV_UA)])
}

#[cfg(test)]
mod sign_in_url_tests {
    use super::{DeviceCode, sign_in_url};

    #[test]
    fn opens_the_activation_page_with_the_code_filled_in() {
        assert_eq!(sign_in_url("HDZ-QKX-JSMD").as_str(), "https://www.youtube.com/activate?user_code=HDZ-QKX-JSMD");
        assert_eq!(sign_in_url("A&B C").as_str(), "https://www.youtube.com/activate?user_code=A%26B+C");
        assert_eq!(DeviceCode::manual_url(), "youtube.com/activate");
    }
}

/// Step 1: get a code for the user to approve at youtube.com/activate.
pub fn start_login() -> Result<DeviceCode> {
    let device_id: String = {
        use rand::Rng;
        let mut r = rand::rng();
        (0..32).map(|_| format!("{:x}", r.random_range(0..16u8))).collect()
    };
    let (_, v) = oauth_post(
        "https://www.youtube.com/o/oauth2/device/code",
        json!({ "client_id": CLIENT_ID, "scope": SCOPE, "device_id": device_id, "device_model": "ytlr::" }),
    )?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    Ok(DeviceCode {
        device_code: s("device_code").ok_or_else(|| anyhow!("no device code"))?,
        user_code: s("user_code").ok_or_else(|| anyhow!("no user code"))?,
        interval: v.get("interval").and_then(Value::as_u64).unwrap_or(5),
        expires_in: v.get("expires_in").and_then(Value::as_u64).unwrap_or(1800),
    })
}

pub enum PollResult {
    Pending,
    SlowDown,
    Approved(LoginGrant),
}

pub struct LoginGrant {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    account: Account,
}

impl LoginGrant {
    /// Activate only after the caller confirms this sign-in attempt is still open.
    pub fn activate(self) -> Account {
        crate::incognito::set(false);
        let mut store = accounts_store().lock();
        let account = store.upsert_and_activate(Stored {
            access_token: self.access_token,
            refresh_token: self.refresh_token,
            expires_at: self.expires_at,
            account: Some(self.account),
            session: Arc::new(()),
            history_key: Some(rand::random()),
        });
        sync_active_to_state(&store);
        drop(store);
        avatar_cache().lock().clear();
        crate::recommend::clear();
        crate::api::streams::clear_cache();
        account
    }
}

/// Step 2: poll until the user has approved the code. The grant stays inactive until accepted by the app.
pub fn poll_login(dc: &DeviceCode) -> Result<PollResult> {
    let (_, v) = oauth_post(
        "https://www.youtube.com/o/oauth2/token",
        json!({
            "client_id": CLIENT_ID, "client_secret": CLIENT_SECRET, "code": dc.device_code,
            "grant_type": "http://oauth.net/grant_type/device/1.0"
        }),
    )?;
    if let Some(err) = v.get("error").and_then(Value::as_str) {
        return match err {
            "authorization_pending" => Ok(PollResult::Pending),
            "slow_down" => Ok(PollResult::SlowDown),
            "expired_token" => Err(anyhow!("The code expired. Try again.")),
            "access_denied" => Err(anyhow!("Sign-in was cancelled.")),
            e => Err(anyhow!("Sign-in failed: {e}")),
        };
    }
    let access = v.get("access_token").and_then(Value::as_str).ok_or_else(|| anyhow!("no access token"))?;
    let refresh = v
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| anyhow!("Sign-in failed: no refresh token"))?;
    let expires = v.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
    let expires_at = crate::api::json::now() + expires - 60;
    let account = fetch_account(access).unwrap_or_else(|_| Account { name: "YouTube account".into(), ..Default::default() });
    Ok(PollResult::Approved(LoginGrant {
        access_token: access.to_string(),
        refresh_token: refresh.to_string(),
        expires_at,
        account,
    }))
}

/// A valid access token, refreshed when needed.
pub fn access_token() -> Option<String> {
    if crate::incognito::active() {
        return None;
    }
    let cur = state().lock().clone()?;
    access_token_for(cur)
}

fn access_token_for(cur: Stored) -> Option<String> {
    if cur.expires_at > crate::api::json::now() && !cur.access_token.is_empty() {
        return Some(cur.access_token);
    }
    let (status, v) = oauth_post(
        "https://www.youtube.com/o/oauth2/token",
        json!({
            "client_id": CLIENT_ID, "client_secret": CLIENT_SECRET,
            "refresh_token": cur.refresh_token, "grant_type": "refresh_token"
        }),
    )
    .ok()?;
    if let Some(tok) = v.get("access_token").and_then(Value::as_str) {
        let exp = v.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
        let mut store = accounts_store().lock();
        let mut s = state().lock();
        let st = s.as_mut().filter(|st| Arc::ptr_eq(&st.session, &cur.session))?;
        st.access_token = tok.to_string();
        st.expires_at = crate::api::json::now() + exp - 60;
        if let Some(entry) = store.accounts.iter_mut().find(|e| e.history_key == st.history_key) {
            entry.access_token = st.access_token.clone();
            entry.expires_at = st.expires_at;
        }
        persist_store(&store);
        return Some(tok.to_string());
    }
    // the grant was revoked from the Google account page
    if status == 400 || status == 401 {
        let mut store = accounts_store().lock();
        if store.active_entry().is_some_and(|st| st.history_key == cur.history_key) {
            store.remove_active();
            sync_active_to_state(&store);
        }
    }
    None
}

fn tv_context() -> Value {
    let s = crate::store::settings_snapshot();
    if s.disable_auto_translate {
        json!({ "client": { "clientName": "TVHTML5", "clientVersion": TV_VERSION, "gl": s.region } })
    } else {
        json!({ "client": { "clientName": "TVHTML5", "clientVersion": TV_VERSION, "hl": s.language, "gl": s.region } })
    }
}

/// Authorized call to the TV Innertube client.
pub fn tv_call(endpoint: &str, body: Value) -> Result<Value> {
    tv_call_for_session(endpoint, body, None)
}

fn tv_call_for_session(endpoint: &str, body: Value, session: Option<&Arc<()>>) -> Result<Value> {
    anyhow::ensure!(session.is_none_or(is_current_session), "YouTube account changed");
    let token = access_token().ok_or_else(|| anyhow!("not signed in"))?;
    anyhow::ensure!(session.is_none_or(is_current_session), "YouTube account changed");
    tv_call_with(&token, endpoint, body)
}

fn tv_call_with(token: &str, endpoint: &str, mut body: Value) -> Result<Value> {
    body["context"] = tv_context();
    let auth = format!("Bearer {token}");
    http::post_json(
        &format!("https://www.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false"),
        &body,
        &[
            ("User-Agent", TV_UA),
            ("Authorization", &auth),
            ("X-YouTube-Client-Name", "7"),
            ("X-YouTube-Client-Version", TV_VERSION),
            ("Origin", "https://www.youtube.com"),
        ],
    )
}

#[derive(Clone)]
pub(super) struct HistorySession {
    identity: Arc<()>,
    pub(super) key: u64,
}

impl HistorySession {
    pub(super) fn current() -> Option<Self> {
        if crate::incognito::active() {
            return None;
        }
        let active = state().lock();
        let s = active.as_ref().filter(|s| !s.refresh_token.is_empty())?;
        Some(Self { identity: s.session.clone(), key: s.history_key? })
    }

    pub(super) fn if_current<T>(&self, f: impl FnOnce() -> T) -> Option<T> {
        if crate::incognito::active() {
            return None;
        }
        let active = state().lock();
        active.as_ref().filter(|s| Arc::ptr_eq(&s.session, &self.identity)).map(|_| f())
    }

    pub(super) fn access_token(&self) -> Result<String> {
        if crate::incognito::active() {
            return Err(anyhow!("not signed in"));
        }
        let session = state().lock().as_ref().filter(|s| Arc::ptr_eq(&s.session, &self.identity)).cloned();
        session.and_then(access_token_for).ok_or_else(|| anyhow!("not signed in"))
    }

    pub(super) fn call(&self, endpoint: &str, body: Value) -> Result<Value> {
        let token = self.access_token()?;
        anyhow::ensure!(self.if_current(|| ()).is_some(), "YouTube history account changed");
        tv_call_with(&token, endpoint, body)
    }
}

fn find_email_in_json(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            if !t.is_empty()
                && !t.starts_with('@')
                && !t.contains(char::is_whitespace)
                && t.contains('@')
                && t.split('@').nth(1).is_some_and(|dom| dom.contains('.'))
            {
                Some(t.to_string())
            } else {
                None
            }
        }
        Value::Array(arr) => arr.iter().find_map(find_email_in_json),
        Value::Object(map) => {
            for k in ["email", "emailAddress", "title", "simpleText", "runs"] {
                if let Some(found) = map.get(k).and_then(find_email_in_json) {
                    return Some(found);
                }
            }
            map.values().find_map(find_email_in_json)
        }
        _ => None,
    }
}

fn fetch_account(token: &str) -> Result<Account> {
    let r = tv_call_with(token, "account/accounts_list", json!({ "accountReadMask": { "returnOwner": true } }))?;
    let item = crate::api::json::find(&r, "accountItem").or_else(|| crate::api::json::find(&r, "accountItemRenderer")).unwrap_or(&r);
    let name = item
        .get("accountName")
        .map(crate::api::json::text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "YouTube account".into());
    let handle = item.get("channelHandle").map(crate::api::json::text).filter(|s| !s.is_empty());
    let avatar = item.get("accountPhoto").and_then(crate::api::json::best_thumb);
    let email = crate::api::json::find(&r, "accountItemSectionHeaderRenderer")
        .and_then(|h| h.get("title"))
        .and_then(find_email_in_json)
        .or_else(|| crate::api::json::find(&r, "googleAccountHeaderRenderer").and_then(|h| h.get("email")).and_then(find_email_in_json))
        .or_else(|| find_email_in_json(&r));
    Ok(Account { name, handle, avatar, email })
}

/// Fetches and stores the active account's email if it wasn't saved yet.
pub fn ensure_account_email() -> bool {
    if crate::incognito::active() {
        return false;
    }
    let session = {
        let s = state().lock();
        match s.as_ref().filter(|s| !s.refresh_token.is_empty()) {
            Some(st) if st.account.as_ref().is_some_and(|a| a.email.is_some()) => return false,
            Some(st) => st.clone(),
            None => return false,
        }
    };
    let Some(token) = access_token_for(session) else {
        return false;
    };
    let Ok(fresh) = fetch_account(&token) else {
        return false;
    };
    let Some(email) = fresh.email else {
        return false;
    };
    let mut store = accounts_store().lock();
    if let Some(active) = store.active.and_then(|i| store.accounts.get_mut(i)) {
        let mut acc = active.account.clone().unwrap_or_default();
        acc.email = Some(email);
        if acc.avatar.is_none() {
            acc.avatar = fresh.avatar;
        }
        if acc.handle.is_none() {
            acc.handle = fresh.handle;
        }
        active.account = Some(acc);
        sync_active_to_state(&store);
        return true;
    }
    false
}

/// Channel id -> avatar url, kept across launches. TV feed tiles carry no
/// channel avatar, so they are filled in from here. Only exact channel IDs are
/// cached — never name-search guesses, which could assign another creator's avatar.
fn avatar_cache() -> &'static parking_lot::Mutex<std::collections::HashMap<String, String>> {
    static CACHE: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let saved = crate::store::kv_get("channel_avatar_cache_v2").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        parking_lot::Mutex::new(saved)
    })
}

fn fill_avatars(page: &mut Page) {
    let cache = avatar_cache();
    let subs = crate::store::subscriptions();
    let mut sub_by_name: std::collections::HashMap<String, Option<(String, String)>> = std::collections::HashMap::new();
    for s in &subs {
        if let Some(a) = &s.avatar {
            let key = s.name.trim().to_lowercase();
            sub_by_name
                .entry(key)
                .and_modify(|slot| *slot = None)
                .or_insert_with(|| Some((s.channel_id.clone(), a.clone())));
        }
    }
    let (by_id, by_vid): (Vec<String>, Vec<String>) = {
        let mut c = cache.lock();
        for s in &subs {
            if let Some(a) = &s.avatar {
                c.entry(format!("id:{}", s.channel_id)).or_insert_with(|| a.clone());
            }
        }
        let mut by_id = Vec::new();
        let mut by_vid = Vec::new();
        for it in &page.items {
            let Item::Video(v) = it else { continue };
            match (&v.channel_id, &v.channel_avatar) {
                (Some(id), Some(a)) => {
                    c.entry(format!("id:{id}")).or_insert_with(|| a.clone());
                }
                (Some(id), None) if !c.contains_key(&format!("id:{id}")) && !by_id.contains(id) => by_id.push(id.clone()),
                (None, None) => {
                    let sub_hit = !v.channel_name.is_empty()
                        && matches!(sub_by_name.get(&v.channel_name.trim().to_lowercase()), Some(Some(_)));
                    if !sub_hit && !c.contains_key(&format!("vid:{}", v.id)) && !by_vid.contains(&v.id) && by_vid.len() < 24 {
                        by_vid.push(v.id.clone());
                    }
                }
                _ => {}
            }
        }
        (by_id, by_vid)
    };
    if !by_id.is_empty() || !by_vid.is_empty() {
        let found: Vec<(String, String)> = std::thread::scope(|s| {
            let mut handles = Vec::new();
            for id in &by_id {
                handles.push(s.spawn(move || {
                    crate::api::innertube::channel_avatar(id).ok().flatten().map(|a| vec![(format!("id:{id}"), a)]).unwrap_or_default()
                }));
            }
            for vid in &by_vid {
                handles.push(s.spawn(move || match crate::api::innertube::video_channel_info(vid) {
                    Ok(Some((cid, a))) => {
                        let mut out = vec![(format!("vid:{vid}"), format!("{cid}|{a}"))];
                        if !cid.is_empty() {
                            out.push((format!("id:{cid}"), a));
                        }
                        out
                    }
                    Ok(None) => vec![(format!("vid:{vid}"), String::new())],
                    Err(_) => vec![],
                }));
            }
            handles.into_iter().filter_map(|h| h.join().ok()).flatten().collect()
        });
        if !found.is_empty() {
            let mut c = cache.lock();
            // kept across launches, so bounded
            if c.len() > 5000 {
                c.retain(|k, v| (k.starts_with("id:") || k.starts_with("vid:")) && !v.is_empty());
                if c.len() > 5000 {
                    c.clear();
                }
            }
            c.extend(found);
            if let Ok(s) = serde_json::to_string(&*c) {
                crate::store::kv_set("channel_avatar_cache_v2", &s);
            }
        }
    }
    let c = cache.lock();
    for it in page.items.iter_mut() {
        let Item::Video(v) = it else { continue };
        if v.channel_avatar.is_some() {
            continue;
        }
        if let Some(id) = &v.channel_id {
            v.channel_avatar = c.get(&format!("id:{id}")).cloned();
        } else if let Some((cid, a)) = c.get(&format!("vid:{}", v.id)).and_then(|e| e.split_once('|')) {
            if !cid.is_empty() {
                v.channel_id = Some(cid.to_string());
            }
            v.channel_avatar = Some(a.to_string());
        } else if !v.channel_name.is_empty() {
            // Only fill from subscriptions when there is a single unambiguous exact-name match.
            if let Some(Some((id, a))) = sub_by_name.get(&v.channel_name.trim().to_lowercase()) {
                v.channel_id = Some(id.clone());
                v.channel_avatar = Some(a.clone());
            }
        }
    }
}

/// Videos only, deduplicated, in feed order, with channel avatars filled in.
fn videos(page: Page) -> Page {
    let mut page = videos_only(page);
    fill_avatars(&mut page);
    page
}

fn videos_only(page: Page) -> Page {
    let mut seen = std::collections::HashSet::new();
    Page {
        items: page
            .items
            .into_iter()
            .filter_map(|i| match i {
                Item::Video(mut v) if seen.insert(v.id.clone()) => {
                    if v.published_ts.is_none() {
                        v.published_ts = v.published_text.as_deref().and_then(crate::api::json::parse_relative_time);
                    }
                    Some(Item::Video(v))
                }
                _ => None,
            })
            .collect(),
        continuation: page.continuation,
    }
}

/// The signed-in user's personal home feed (YouTube's own recommendations).
pub fn home() -> Result<Page> {
    let r = tv_call("browse", json!({ "browseId": "FEwhat_to_watch" }))?;
    Ok(videos(collect_items(&r)))
}

/// Brings the account's recent searches (made on the phone, TV or web) into the
/// local search history. YouTube offers them as the suggestions for an empty
/// query when the request is signed in; signed out the list is empty.
pub fn sync_search_history() -> Result<usize> {
    if crate::incognito::active() || !crate::store::settings_snapshot().search_history_enabled {
        return Ok(0);
    }
    let session = HistorySession::current().ok_or_else(|| anyhow!("not signed in"))?;
    let token = session.access_token()?;
    let auth = format!("Bearer {token}");
    let hl = crate::store::settings_snapshot().language.clone();
    let url = format!("https://suggestqueries-clients6.youtube.com/complete/search?client=youtube-lr&ds=yt&xhr=t&q=&hl={}", http::urlencode(&hl));
    let body = http::get_bytes(&url, &[("Authorization", &auth), ("User-Agent", TV_UA)])?;
    let v: Value = serde_json::from_slice(&body)?;
    let queries: Vec<String> = v
        .get(1)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get(0).or(Some(e)).and_then(Value::as_str).map(str::to_string))
        .filter(|q| !q.trim().is_empty())
        .collect();
    // oldest first so the most recent remote search sorts highest among them
    let base = chrono::Utc::now().timestamp() - 7 * 86400;
    session.if_current(|| {
        queries.iter().enumerate()
            .filter(|(i, q)| crate::store::search_history_merge_remote(q, base - *i as i64 * 60))
            .count()
    }).ok_or_else(|| anyhow!("YouTube search history account changed"))
}

/// The signed-in user's subscriptions feed.
pub fn subscriptions_feed() -> Result<Page> {
    let r = tv_call("browse", json!({ "browseId": "FEsubscriptions" }))?;
    Ok(videos(collect_items(&r)))
}

/// The account's music picks: the Music tab of YouTube's TV app, which is
/// personal when signed in. Each video opens as its YouTube Mix (radio), so it
/// plays on into similar songs.
pub fn music() -> Result<Page> {
    let r = tv_call("browse", json!({ "browseId": "FEtopics_music" }))?;
    Ok(as_mixes(videos(collect_items(&r))))
}

pub fn music_continue(token: &str) -> Result<Page> {
    let r = tv_call("browse", json!({ "continuation": token }))?;
    Ok(as_mixes(videos(collect_items(&r))))
}

/// Opens each video with its YouTube Mix ("RD" + video id) queued after it.
fn as_mixes(mut page: Page) -> Page {
    for item in &mut page.items {
        if let Item::Video(v) = item {
            v.playlist_id = Some(format!("RD{}", v.id));
        }
    }
    page
}

pub fn browse_continue(token: &str) -> Result<Page> {
    let r = tv_call("browse", json!({ "continuation": token }))?;
    Ok(videos(collect_items(&r)))
}

/// Pulls a "UC…" channel id out of base64 protobuf browse params.
fn channel_id_from_params(params: &str) -> Option<String> {
    use base64::Engine;
    let p = params.replace("%3D", "=").replace("%3d", "=");
    let p = p.trim_end_matches('=');
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(p)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(p))
        .ok()?;
    let s = String::from_utf8_lossy(&bytes);
    let i = s.find("UC")?;
    let id: String = s[i..].chars().take(24).collect();
    (id.len() == 24 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).then_some(id)
}

/// Channels the account is subscribed to (the per-channel tabs of the TV subscriptions page).
pub fn subscribed_channels() -> Result<Vec<ChannelItem>> {
    let r = tv_call("browse", json!({ "browseId": "FEsubscriptions" }))?;
    let mut tabs = Vec::new();
    crate::api::json::find_all(&r, "tabRenderer", &mut tabs);
    let mut out: Vec<ChannelItem> = Vec::new();
    for t in tabs {
        let Some(ep) = t.pointer("/endpoint/browseEndpoint").or_else(|| crate::api::json::find(t, "browseEndpoint")) else { continue };
        // older responses link straight to the channel; newer ones keep the
        // channel id inside the protobuf `params` of an FEsubscriptions link
        let id = ep
            .get("browseId")
            .and_then(Value::as_str)
            .filter(|b| b.starts_with("UC"))
            .map(str::to_string)
            .or_else(|| ep.get("params").and_then(Value::as_str).and_then(channel_id_from_params));
        let Some(id) = id else { continue };
        if out.iter().any(|c| c.id == id) {
            continue;
        }
        let name = t.get("title").map(crate::api::json::text).unwrap_or_default();
        let avatar = t.get("thumbnail").and_then(crate::api::json::best_thumb);
        out.push(ChannelItem { id: id.to_string(), name, avatar, ..Default::default() });
    }
    Ok(out)
}

/// The account's subscriptions feed, following a few continuations.
pub fn subscriptions_videos(max_pages: usize) -> Result<(Vec<VideoItem>, Option<String>)> {
    let mut page = subscriptions_feed()?;
    let mut out: Vec<VideoItem> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for n in 0..max_pages {
        out.extend(page.items.drain(..).filter_map(|i| match i {
            Item::Video(v) if seen.insert(v.id.clone()) => Some(v),
            _ => None,
        }));
        match page.continuation.as_deref() {
            Some(tok) if n + 1 < max_pages => match browse_continue(tok) {
                Ok(p) => page = p,
                Err(_) => break,
            },
            _ => break,
        }
    }
    Ok((out, page.continuation))
}

/// Which local subscriptions came from which account, so that signing in with
/// another account takes the previous account's channels out of the local list.
/// Channels followed locally (signed out) are not in it and stay.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct AccountSubscriptions {
    account: String,
    channels: Vec<String>,
}

const ACCOUNT_SUBSCRIPTIONS: &str = "account_subscriptions";

/// Identifies the signed-in account in [`AccountSubscriptions`].
fn account_key() -> Option<String> {
    let a = account()?;
    a.handle.filter(|h| !h.is_empty()).or_else(|| Some(a.name).filter(|n| !n.is_empty()))
}

fn load_account_subscriptions() -> Option<AccountSubscriptions> {
    crate::store::kv_get(ACCOUNT_SUBSCRIPTIONS).and_then(|s| serde_json::from_str(&s).ok())
}

fn save_account_subscriptions(record: &AccountSubscriptions) {
    if let Ok(s) = serde_json::to_string(record) {
        crate::store::kv_set(ACCOUNT_SUBSCRIPTIONS, &s);
    }
}

/// What a sync does to the local list: the previous account's channels that the
/// current account doesn't follow go, and the record now lists `current`'s.
fn plan_account_switch(previous: Option<&AccountSubscriptions>, account: &str, current: &[String]) -> (Vec<String>, AccountSubscriptions) {
    let mut channels: Vec<String> = current.to_vec();
    let mut remove = Vec::new();
    match previous {
        Some(prev) if prev.account != account => {
            remove = prev.channels.iter().filter(|c| !current.contains(c)).cloned().collect();
        }
        // the same account: keep what it followed before (the list YouTube
        // returns may not hold every channel) as long as it's still subscribed
        Some(prev) => {
            for c in &prev.channels {
                if !channels.contains(c) && crate::store::is_subscribed(c) {
                    channels.push(c.clone());
                }
            }
        }
        None => {}
    }
    (remove, AccountSubscriptions { account: account.to_string(), channels })
}

/// Copies the account's subscriptions into the local list. Returns how many
/// were new, and how many of a previously signed-in account's left the list
/// (after an account switch, those go first).
pub fn sync_subscriptions() -> Result<(usize, usize)> {
    let key = account_key();
    let chans = subscribed_channels()?;
    let mut removed = 0;
    if let Some(key) = &key {
        let ids: Vec<String> = chans.iter().map(|c| c.id.clone()).collect();
        let (remove, record) = plan_account_switch(load_account_subscriptions().as_ref(), key, &ids);
        if crate::perf::on() {
            eprintln!("[subs] {} from the account, {} of the previous account's removed", ids.len(), remove.len());
        }
        for id in &remove {
            crate::store::unsubscribe(id);
        }
        removed = remove.len();
        save_account_subscriptions(&record);
    }
    let mut added = 0;
    for c in chans {
        if !crate::store::is_subscribed(&c.id) {
            added += 1;
        }
        crate::store::subscribe(&c.id, &c.name, c.avatar.as_deref());
    }
    Ok((added, removed))
}

/// Keeps the account's record in step with a subscribe/unsubscribe made in the app.
fn note_account_subscription(channel_id: &str, on: bool) {
    let Some(key) = account_key() else { return };
    let mut record = load_account_subscriptions().filter(|r| r.account == key).unwrap_or_else(|| AccountSubscriptions { account: key, channels: Vec::new() });
    record.channels.retain(|c| c != channel_id);
    if on {
        record.channels.push(channel_id.to_string());
    }
    save_account_subscriptions(&record);
}

pub fn like(video_id: &str, kind: &str) -> Result<()> {
    // kind: "like" | "dislike" | "removelike"
    tv_call(&format!("like/{kind}"), json!({ "target": { "videoId": video_id } }))?;
    Ok(())
}

pub fn subscribe(channel_id: &str, on: bool) -> Result<()> {
    let ep = if on { "subscription/subscribe" } else { "subscription/unsubscribe" };
    tv_call(ep, json!({ "channelIds": [channel_id] }))?;
    note_account_subscription(channel_id, on);
    Ok(())
}

/// The signed-in account's playlists (own and saved), incl. Watch later and Liked.
pub fn my_playlists() -> Result<Vec<PlaylistItem>> {
    let r = tv_call("browse", json!({ "browseId": "FEplaylist_aggregation" }))?;
    let mut tiles = Vec::new();
    crate::api::json::find_all(&r, "tileRenderer", &mut tiles);
    let mut out: Vec<PlaylistItem> = Vec::new();
    for t in tiles {
        if t.get("contentType").and_then(Value::as_str) != Some("TILE_CONTENT_TYPE_PLAYLIST") {
            continue;
        }
        let Some(id) = t.get("contentId").and_then(Value::as_str) else { continue };
        if out.iter().any(|p| p.id == id) {
            continue;
        }
        let md = t.pointer("/metadata/tileMetadataRenderer");
        let title = md.and_then(|m| crate::api::json::opt_text(m.get("title"))).unwrap_or_default();
        let mut lines = Vec::new();
        if let Some(m) = md {
            crate::api::json::find_all(m, "lineItemRenderer", &mut lines);
        }
        let sub: Vec<String> = lines.iter().filter_map(|l| crate::api::json::opt_text(l.get("text"))).filter(|s| s.trim() != "•").collect();
        let thumb = t
            .pointer("/header/tileHeaderRenderer/thumbnail/thumbnails")
            .and_then(Value::as_array)
            .and_then(|a| a.last())
            .and_then(|x| x.get("url"))
            .and_then(Value::as_str)
            .map(|u| if u.starts_with("//") { format!("https:{u}") } else { u.to_string() });
        out.push(PlaylistItem {
            id: id.to_string(),
            title,
            thumbnail: thumb,
            video_count_text: if sub.is_empty() { None } else { Some(sub.join(" • ")) },
            ..Default::default()
        });
    }
    Ok(out)
}

/// A playlist as the signed-in account sees it (works for private / unlisted ones).
pub fn playlist(playlist_id: &str) -> Result<PlaylistPage> {
    let r = tv_call("browse", json!({ "browseId": format!("VL{playlist_id}") }))?;
    let page = videos_only(collect_items(&r));
    let mut info = PlaylistItem { id: playlist_id.to_string(), ..Default::default() };
    if let Some(m) = crate::api::json::find(&r, "entityMetadataRenderer") {
        info.title = crate::api::json::opt_text(m.get("title")).unwrap_or_default();
        let mut lines = Vec::new();
        crate::api::json::find_all(m, "lineItemRenderer", &mut lines);
        let parts: Vec<String> = lines.iter().filter_map(|l| crate::api::json::opt_text(l.get("text"))).filter(|s| s.trim() != "•").collect();
        if let Some(c) = parts.iter().find(|p| p.to_lowercase().contains("video")) {
            info.video_count_text = Some(c.clone());
        }
        if let Some(o) = parts.first().filter(|p| !p.to_lowercase().contains("video")) {
            info.channel_name = Some(o.clone());
        }
    }
    let videos: Vec<VideoItem> = page
        .items
        .into_iter()
        .filter_map(|i| match i {
            Item::Video(v) => Some(v),
            _ => None,
        })
        .collect();
    info.thumbnail = videos.first().map(|v| v.thumbnail.clone());
    info.first_video_id = videos.first().map(|v| v.id.clone());
    Ok(PlaylistPage { info, description: None, videos, continuation: page.continuation })
}

/// Adds a video to one of the signed-in account's playlists.
pub fn add_to_playlist(playlist_id: &str, video_id: &str) -> Result<()> {
    edit_playlist(playlist_id, json!([{ "action": "ACTION_ADD_VIDEO", "addedVideoId": video_id }]), None)
}

pub(crate) fn set_account_playlist_saved(session: &Arc<()>, playlist_id: &str, video_id: &str, saved: bool) -> Result<()> {
    let action = if saved {
        json!({ "action": "ACTION_ADD_VIDEO", "addedVideoId": video_id })
    } else {
        json!({ "action": "ACTION_REMOVE_VIDEO_BY_VIDEO_ID", "removedVideoId": video_id })
    };
    edit_playlist(playlist_id, json!([action]), Some(session))
}

fn edit_playlist(playlist_id: &str, actions: Value, session: Option<&Arc<()>>) -> Result<()> {
    let r = tv_call_for_session(
        "browse/edit_playlist",
        json!({ "playlistId": playlist_id, "actions": actions }),
        session,
    )?;
    if let Some(s) = r.get("status").and_then(Value::as_str).filter(|s| *s != "STATUS_SUCCEEDED") {
        return Err(anyhow!("edit_playlist: {s}"));
    }
    Ok(())
}

/// Removes several videos from one of the signed-in account's playlists.
pub fn remove_many_from_playlist(playlist_id: &str, video_ids: &[String]) -> Result<()> {
    for chunk in video_ids.chunks(50) {
        let actions: Vec<Value> = chunk.iter().map(|id| json!({ "action": "ACTION_REMOVE_VIDEO_BY_VIDEO_ID", "removedVideoId": id })).collect();
        edit_playlist(playlist_id, json!(actions), None)?;
    }
    Ok(())
}

/// Which of the account's playlists already hold `video_id`, in one request, as
/// youtube.com's "Save to playlist" dialog asks (#336): playlist id -> contains.
/// Empty when the client gets no such list back.
pub(crate) fn playlists_containing(session: &Arc<()>, video_id: &str) -> Result<std::collections::HashMap<String, bool>> {
    let r = tv_call_for_session("playlist/get_add_to_playlist", json!({ "videoIds": [video_id] }), Some(session))?;
    let mut options = Vec::new();
    crate::api::json::find_all(&r, "playlistAddToOptionRenderer", &mut options);
    Ok(options
        .into_iter()
        .filter_map(|o| {
            let id = o.get("playlistId")?.as_str()?;
            let contains = o.get("containsSelectedVideos")?.as_str()? == "ALL";
            Some((id.to_string(), contains))
        })
        .collect())
}

pub(crate) fn account_playlist_contains(session: &Arc<()>, playlist_id: &str, video_id: &str) -> Result<bool> {
    let mut query = json!({ "browseId": format!("VL{playlist_id}") });
    let mut cursors = std::collections::HashSet::new();
    loop {
        let response = tv_call_for_session("browse", query, Some(session))?;
        let page = collect_items(&response);
        if page.items.iter().any(|item| matches!(item, Item::Video(video) if video.id == video_id)) {
            return Ok(true);
        }
        let Some(token) = page.continuation else { return Ok(false) };
        anyhow::ensure!(cursors.insert(token.clone()), "YouTube repeated the playlist continuation");
        query = json!({ "continuation": token });
    }
}

/// Posts a message to a live stream's chat as the signed-in account.
pub fn send_live_chat(channel_id: &str, video_id: &str, message: &str) -> Result<()> {
    // protobuf { 1: { 5: { 1: channel, 2: video } }, 2: 1, 3: 4 }
    fn field(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
        out.push(tag);
        let mut n = bytes.len();
        while n >= 0x80 {
            out.push((n as u8 & 0x7f) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
        out.extend_from_slice(bytes);
    }
    use base64::Engine;
    let mut ids = Vec::new();
    field(&mut ids, 0x0a, channel_id.as_bytes());
    field(&mut ids, 0x12, video_id.as_bytes());
    let mut inner = Vec::new();
    field(&mut inner, 0x2a, &ids);
    let mut buf = Vec::new();
    field(&mut buf, 0x0a, &inner);
    buf.extend_from_slice(&[0x10, 0x01, 0x18, 0x04]);
    let b64 = base64::engine::general_purpose::STANDARD;
    let params = b64.encode(crate::api::http::urlencode(&b64.encode(&buf)));
    let client_id = format!("st{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let r = tv_call(
        "live_chat/send_message",
        json!({ "params": params, "clientMessageId": client_id, "richMessage": { "textSegments": [{ "text": message }] } }),
    )?;
    if let Some(err) = crate::api::json::find(&r, "liveChatRestrictedParticipationRenderer").or_else(|| crate::api::json::find(&r, "errorMessage")) {
        let t = crate::api::json::text(err.get("message").unwrap_or(err));
        anyhow::bail!(if t.is_empty() { "YouTube did not accept the message".to_string() } else { t });
    }
    Ok(())
}

#[cfg(test)]
mod account_switch_tests {
    use super::{AccountSubscriptions, plan_account_switch};

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn another_account_takes_the_previous_accounts_channels_away() {
        let prev = AccountSubscriptions { account: "@old".into(), channels: ids(&["UCa", "UCb", "UCshared"]) };
        let (remove, record) = plan_account_switch(Some(&prev), "@new", &ids(&["UCshared", "UCc"]));
        assert_eq!(remove, ids(&["UCa", "UCb"]));
        assert_eq!(record, AccountSubscriptions { account: "@new".into(), channels: ids(&["UCshared", "UCc"]) });
    }

    #[test]
    fn first_sync_removes_nothing() {
        let (remove, record) = plan_account_switch(None, "@me", &ids(&["UCa"]));
        assert!(remove.is_empty());
        assert_eq!(record.channels, ids(&["UCa"]));
    }

    #[test]
    fn multi_account_store_preserves_and_switches_accounts() {
        use super::{Account, AccountStore, Stored};
        let mut store = AccountStore::default();
        let a1 = Stored {
            access_token: "t1".into(),
            refresh_token: "r1".into(),
            expires_at: 1000,
            account: Some(Account { name: "Alice".into(), handle: Some("@alice".into()), avatar: None, email: None }),
            history_key: Some(111),
            ..Default::default()
        };
        let a2 = Stored {
            access_token: "t2".into(),
            refresh_token: "r2".into(),
            expires_at: 2000,
            account: Some(Account { name: "Bob".into(), handle: Some("@bob".into()), avatar: None, email: None }),
            history_key: Some(222),
            ..Default::default()
        };
        store.upsert_and_activate(a1);
        store.upsert_and_activate(a2);
        let list = store.saved_list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].account.name, "Alice");
        assert!(!list[0].active);
        assert_eq!(list[1].account.name, "Bob");
        assert!(list[1].active);

        let alice_key = list[0].key.clone();
        let switched = store.switch_to(&alice_key).unwrap();
        assert_eq!(switched.account.unwrap().name, "Alice");
        assert!(store.saved_list()[0].active);
        assert!(!store.saved_list()[1].active);

        let next = store.remove_active().unwrap();
        assert_eq!(next.account.unwrap().name, "Bob");
        assert_eq!(store.saved_list().len(), 1);
    }

    #[test]
    fn active_profile_key_does_not_deadlock_while_state_lock_is_held() {
        let _guard = super::state().lock();
        let _ = super::active_profile_key();
    }
}

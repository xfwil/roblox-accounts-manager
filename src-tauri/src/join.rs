//! Launching an account into a game, or to the Roblox home screen: used by the UI
//! and by the local Web API.
//!
//! Also remembers the last game each account joined, so Neva Sleep can send an
//! account back without being told where it was.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::commands::{resolve_redirect, AppSettings, JoinPreset};
use crate::error::{AppError, AppResult};
use crate::roblox::{LaunchOptions, RobloxClient};
use crate::state::AppState;

/// Where to send an account.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JoinRequest {
    pub place_id: u64,
    pub job_id: Option<String>,
    pub follow_user_id: Option<u64>,
    /// Private server code: the numeric link code or a share code.
    pub link_code: Option<String>,
    pub launch_args: Option<String>,
}

// ───────────────────────────── last game ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastJoin {
    pub place_id: u64,
    #[serde(default)]
    pub link_code: Option<String>,
    pub at_ms: u64,
}

/// The last game each account joined, by account id. Job ids are left out: the
/// public server is usually gone by the time an account needs to go back.
pub struct LastJoins {
    path: PathBuf,
    map: Mutex<HashMap<Uuid, LastJoin>>,
}

impl LastJoins {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("last_joins.json");
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self { path, map: Mutex::new(map) }
    }

    pub fn get(&self, account: &Uuid) -> Option<LastJoin> {
        self.map.lock().ok()?.get(account).cloned()
    }

    fn remember(&self, account: Uuid, join: LastJoin) {
        let Ok(mut map) = self.map.lock() else { return };
        map.insert(account, join);
        // Write to a temp file first, so a crash can't leave half a file.
        let tmp = self.path.with_extension("json.tmp");
        let saved = serde_json::to_string(&*map)
            .map_err(std::io::Error::other)
            .and_then(|json| std::fs::write(&tmp, json))
            .and_then(|()| std::fs::rename(&tmp, &self.path));
        if let Err(e) = saved {
            log::warn!("Could not save last joins: {}", e);
        }
    }
}

// ───────────────────────────── launching ─────────────────────────────

/// Launch Roblox for `account`. Returns the client's PID.
pub async fn launch(
    state: &AppState,
    last: &LastJoins,
    settings: &AppSettings,
    account: Uuid,
    req: JoinRequest,
) -> AppResult<u32> {
    wait_turn(state, &account).await;
    let place_id = req.place_id;
    let cookie = lock(state)?.get_cookie(&account)?;

    // If we have a link_code, resolve the access_code (UUID) and numeric linkCode.
    // PlaceLauncher REQUIRES a valid accessCode — launching without it gives Error 524.
    let (access_code, numeric_link_code) = match &req.link_code {
        Some(code) => {
            log::info!("[{}] Resolving access code for place_id={}", account, place_id);
            let (access, numeric) = state.roblox.resolve_access_code(&cookie, place_id, code).await.map_err(|e| {
                log::error!("[{}] Failed to resolve access code: {}", account, e);
                AppError::RobloxApi(format!(
                    "Could not resolve private server access code: {}. Make sure the link is valid and not expired.", e
                ))
            })?;
            (Some(access), numeric)
        }
        None => (None, None),
    };

    let auth_ticket = state.roblox.get_auth_ticket(&cookie).await?;

    // PlaceLauncher expects linkCode to be a numeric privateServerLinkCode, not
    // the share code. If the original code is numeric, use it directly.
    let numeric = |c: &String| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit());
    let options = LaunchOptions {
        place_id,
        job_id: req.job_id,
        follow_user_id: req.follow_user_id,
        link_code: numeric_link_code.or_else(|| req.link_code.clone().filter(numeric)),
        access_code,
        launch_args: req.launch_args,
        live_version: state.roblox.live_client_version().await,
    };

    let pid = start(state, settings, &account, |tracker| RobloxClient::launch_roblox(&auth_ticket, &options, tracker))?;
    if place_id > 0 {
        let at_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        last.remember(account, LastJoin { place_id, link_code: req.link_code, at_ms });
    }
    Ok(pid)
}

/// Open Roblox on its home screen, logged in as `account`. Returns the client's
/// PID. The last game stays what it was: this isn't one.
pub async fn launch_home(state: &AppState, settings: &AppSettings, account: Uuid) -> AppResult<u32> {
    wait_turn(state, &account).await;
    let cookie = lock(state)?.get_cookie(&account)?;
    let auth_ticket = state.roblox.get_auth_ticket(&cookie).await?;
    let live_version = state.roblox.live_client_version().await;
    start(state, settings, &account, |tracker| {
        RobloxClient::launch_home(&auth_ticket, live_version.as_deref(), tracker)
    })
}

/// Throttle: wait if we launched too recently to avoid CAPTCHA/rate-limit
async fn wait_turn(state: &AppState, account: &Uuid) {
    let mut throttle = state.join_throttle.lock().await;
    let elapsed = throttle.last_join.elapsed();
    let min_delay = Duration::from_millis(throttle.min_delay_ms);
    if elapsed < min_delay {
        let wait = min_delay - elapsed;
        log::info!("[{}] Throttling join: waiting {}ms", account, wait.as_millis());
        tokio::time::sleep(wait).await;
    }
    throttle.last_join = Instant::now();
}

/// Get this PC ready for one more client, then start it with `open`, which is
/// given the launch's browser tracker id.
fn start(
    state: &AppState,
    settings: &AppSettings,
    account: &Uuid,
    open: impl FnOnce(u64) -> AppResult<u32>,
) -> AppResult<u32> {
    let browser_tracker_id = rand::random::<u64>() % 1_000_000_000;

    // Update last_used timestamp
    {
        let mut store = lock(state)?;
        let mut acc = store.get_account(account)?.clone();
        acc.last_used = Some(chrono::Utc::now());
        store.update_account(acc)?;
    }

    // Re-claim the singleton names in case a Roblox client grabbed them since startup.
    #[cfg(windows)]
    crate::multi_roblox::ensure();
    // As late as possible: a client that closes in the meantime saves its own size.
    if settings.roblox_width > 0 && settings.roblox_height > 0 {
        crate::window_size::apply(settings.roblox_width, settings.roblox_height);
    }
    let pid = open(browser_tracker_id)?;
    // Lets the live monitor tell which Roblox window belongs to this account.
    #[cfg(windows)]
    crate::monitor::record_launch(&account.to_string(), browser_tracker_id, pid);
    Ok(pid)
}

fn lock(state: &AppState) -> AppResult<std::sync::MutexGuard<'_, crate::storage::AccountStore>> {
    state.store.lock().map_err(|e| AppError::Other(format!("Lock poisoned: {}", e)))
}

/// Turn a failed launch into a code Neva Sleep can act on. Roblox reports a dead
/// cookie in several shapes, so an unclear failure is checked against the account.
pub async fn failure_code(state: &AppState, account: &Uuid, err: &AppError) -> &'static str {
    match err {
        AppError::InvalidCookie(_) => return "cookie_invalid",
        AppError::Moderated(_) => return "moderated",
        AppError::AccountNotFound(_) => return "not_found",
        AppError::RobloxApi(msg) if msg.contains("429") => return "rate_limited",
        AppError::RobloxApi(_) => {}
        _ => return "launch_failed",
    }
    let Ok(cookie) = lock(state).and_then(|s| s.get_cookie(account)) else {
        return "launch_failed";
    };
    match state.roblox.get_authenticated_user(&cookie).await {
        Err(AppError::InvalidCookie(_)) => "cookie_invalid",
        Err(AppError::Moderated(_)) => "moderated",
        _ => "launch_failed",
    }
}

// ───────────────────────────── presets ─────────────────────────────

/// The game a saved preset points at. Mirrors the parsing in JoinGameBar.tsx.
/// A job id in the preset is ignored, for the reason given on `LastJoins`.
pub async fn preset_target(roblox: &RobloxClient, cookie: &str, preset: &JoinPreset) -> AppResult<Option<JoinRequest>> {
    target(roblox, cookie, parse_place_id(&preset.place_id, true), &preset.ps_link).await
}

/// The game behind one typed value: a Place ID, or a link to a game or private server.
pub async fn place_target(roblox: &RobloxClient, cookie: &str, place: &str) -> AppResult<Option<JoinRequest>> {
    // A plain number is always the place. Long ones look like a server code too.
    if let Ok(place_id) = place.trim().parse() {
        return Ok(Some(JoinRequest { place_id, ..Default::default() }));
    }
    target(roblox, cookie, None, place).await
}

async fn target(
    roblox: &RobloxClient,
    cookie: &str,
    place_id: Option<u64>,
    link: &str,
) -> AppResult<Option<JoinRequest>> {
    let link = link.trim();
    let link_code = parse_link_code(link);
    if let Some(place_id) = place_id.or_else(|| parse_place_id(link, false)) {
        return Ok(Some(JoinRequest { place_id, link_code, ..Default::default() }));
    }
    if link.is_empty() || parse_job_id(link).is_some() {
        return Ok(None);
    }
    let found = share_target(roblox, cookie, link).await?;
    Ok(found.map(|(place_id, code)| JoinRequest { place_id, link_code: Some(code), ..Default::default() }))
}

/// Place and server code behind a link that doesn't name its place. None: the
/// link is invalid or expired.
pub async fn share_target(roblox: &RobloxClient, cookie: &str, link: &str) -> AppResult<Option<(u64, String)>> {
    match parse_link_code(link) {
        Some(code) => Ok(roblox.share_place(cookie, &code).await?.map(|place_id| (place_id, code))),
        None => resolve_redirect(link).await.map(Some),
    }
}

fn to_url(input: &str) -> Option<reqwest::Url> {
    if input.contains("://") {
        reqwest::Url::parse(input).ok()
    } else {
        reqwest::Url::parse(&format!("https://{input}")).ok()
    }
}

fn query(url: &reqwest::Url, name: &str) -> Option<String> {
    url.query_pairs().find(|(k, v)| k == name && !v.is_empty()).map(|(_, v)| v.into_owned())
}

fn parse_job_id(input: &str) -> Option<String> {
    let is_uuid = |s: &str| s.len() == 36 && Uuid::parse_str(s).is_ok();
    if is_uuid(input) {
        return Some(input.to_string());
    }
    query(&to_url(input)?, "gameInstanceId").filter(|id| is_uuid(id))
}

/// `loose` also accepts the first run of 4+ digits. Only for the Place ID field:
/// share codes often contain digit runs that are not place ids.
fn parse_place_id(input: &str, loose: bool) -> Option<u64> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if input.bytes().all(|b| b.is_ascii_digit()) {
        return input.parse().ok();
    }
    if let Some(url) = to_url(input) {
        let mut parts = url.path().split('/').skip_while(|p| *p != "games").skip(1);
        let from_path = parts.next().and_then(|p| p.parse().ok());
        if let Some(id) = from_path.or_else(|| query(&url, "placeId")?.parse().ok()) {
            return Some(id);
        }
    }
    if !loose {
        return None;
    }
    input.split(|c: char| !c.is_ascii_digit()).find(|run| run.len() >= 4)?.parse().ok()
}

fn parse_link_code(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() || parse_job_id(input).is_some() {
        return None;
    }
    if let Some(code) = to_url(input).and_then(|u| query(&u, "privateServerLinkCode").or_else(|| query(&u, "code"))) {
        return Some(code);
    }
    (input.len() >= 16 && input.bytes().all(|b| b.is_ascii_hexdigit())).then(|| input.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOB: &str = "0a1b2c3d-0a1b-4c3d-8e9f-0a1b2c3d4e5f";

    #[test]
    fn place_ids() {
        assert_eq!(parse_place_id(" 126884695634066 ", true), Some(126884695634066));
        assert_eq!(parse_place_id("https://www.roblox.com/games/123456/Some-Game", true), Some(123456));
        assert_eq!(parse_place_id("roblox.com/games/123456?x=1", false), Some(123456));
        assert_eq!(parse_place_id("https://www.roblox.com/games/start?placeId=777", false), Some(777));
        assert_eq!(parse_place_id("my game 98765", true), Some(98765));
        assert_eq!(parse_place_id("https://www.roblox.com/share?code=12345678abcd&type=Server", false), None);
        assert_eq!(parse_place_id("", true), None);
    }

    #[test]
    fn link_codes() {
        let old = "https://www.roblox.com/games/1/x?privateServerLinkCode=12345678901234567890";
        assert_eq!(parse_link_code(old).as_deref(), Some("12345678901234567890"));
        let share = "https://www.roblox.com/share?code=0123456789abcdef&type=Server";
        assert_eq!(parse_link_code(share).as_deref(), Some("0123456789abcdef"));
        assert_eq!(parse_link_code("0123456789abcdef").as_deref(), Some("0123456789abcdef"));
        assert_eq!(parse_link_code(JOB), None);
        assert_eq!(parse_link_code("https://www.roblox.com/games/1/x"), None);
        assert_eq!(parse_link_code(""), None);
    }

    #[test]
    fn job_ids() {
        assert_eq!(parse_job_id(JOB).as_deref(), Some(JOB));
        let link = format!("roblox://experiences/start?placeId=1&gameInstanceId={JOB}");
        assert_eq!(parse_job_id(&link).as_deref(), Some(JOB));
        assert_eq!(parse_job_id("0123456789abcdef"), None);
    }

    fn preset(place_id: &str, ps_link: &str) -> JoinPreset {
        JoinPreset { id: "1".into(), name: "p".into(), place_id: place_id.into(), ps_link: ps_link.into(), created_at: 0 }
    }

    #[tokio::test]
    async fn preset_targets_that_need_no_lookup() {
        let roblox = RobloxClient::new();
        let link = "https://www.roblox.com/games/55/x?privateServerLinkCode=1234567890";
        let got = preset_target(&roblox, "", &preset("", link)).await.unwrap().unwrap();
        assert_eq!((got.place_id, got.link_code.as_deref()), (55, Some("1234567890")));
        let got = preset_target(&roblox, "", &preset("77", "")).await.unwrap().unwrap();
        assert_eq!((got.place_id, got.link_code), (77, None));
        // A public server link still gives the place, without the dead job id.
        let got = preset_target(&roblox, "", &preset("77", JOB)).await.unwrap().unwrap();
        assert_eq!((got.place_id, got.job_id, got.link_code), (77, None, None));
        assert_eq!(preset_target(&roblox, "", &preset("", "")).await.unwrap(), None);
        assert_eq!(preset_target(&roblox, "", &preset("", JOB)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn typed_places_that_need_no_lookup() {
        let roblox = RobloxClient::new();
        for (typed, want) in [
            (" 8737899170 ", Some((8737899170, None))),
            ("1234567890123456", Some((1234567890123456, None))),
            ("https://www.roblox.com/games/55/Some-Game", Some((55, None))),
            ("roblox.com/games/55?privateServerLinkCode=1234567890", Some((55, Some("1234567890")))),
            ("", None),
            (JOB, None),
        ] {
            let got = place_target(&roblox, "", typed).await.unwrap();
            assert_eq!(got.as_ref().map(|r| (r.place_id, r.link_code.as_deref())), want, "{typed}");
        }
    }

    #[test]
    fn last_joins_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("ram-join-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let id = Uuid::new_v4();
        let join = LastJoin { place_id: 9, link_code: Some("abc".into()), at_ms: 5 };
        LastJoins::load(&dir).remember(id, join.clone());
        let again = LastJoins::load(&dir);
        assert_eq!(again.get(&id), Some(join));
        assert_eq!(again.get(&Uuid::new_v4()), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

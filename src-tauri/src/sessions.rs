//! What each account is doing right now, for `GET /sessions`.
//!
//! The rule that matters: an account is only reported as out of game when Roblox
//! said so. A failed check is "unknown", because Neva Sleep closes clients that
//! are out of game, and closing one that is still playing is the worst outcome.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::commands::{load_presets, JoinDataPath};
use crate::error::{AppError, AppResult};
use crate::join::LastJoins;
use crate::models::Account;
use crate::state::AppState;

/// How long a presence answer is reused.
const PRESENCE_TTL: Duration = Duration::from_secs(20);
const PRESENCE_TIMEOUT: Duration = Duration::from_secs(8);
/// Accounts checked with their own cookie at the same time.
const OWN_CHECKS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    InGame,
    Online,
    Studio,
    Offline,
    CookieInvalid,
    Moderated,
    Unknown,
}

impl Presence {
    fn from_type(presence_type: u8) -> Self {
        match presence_type {
            0 => Presence::Offline,
            1 => Presence::Online,
            2 => Presence::InGame,
            3 => Presence::Studio,
            _ => Presence::Unknown,
        }
    }
}

#[derive(Serialize)]
pub struct Client {
    pub pid: u32,
    pub started_ms: u64,
    pub mem_mb: u64,
    /// False while loading, or when Roblox was left running in the background.
    pub has_window: bool,
}

impl Client {
    fn rank(&self) -> (bool, u64) {
        (self.has_window, self.started_ms)
    }

    fn key(&self) -> ClientKey {
        (self.pid, self.started_ms)
    }
}

#[derive(Serialize)]
pub struct LastGame {
    pub place_id: u64,
    pub private: bool,
    pub at_ms: u64,
}

#[derive(Serialize)]
pub struct Session {
    pub id: Uuid,
    pub username: String,
    /// On Roblox, for showing the avatar.
    pub user_id: Option<u64>,
    pub alias: Option<String>,
    pub groups: Vec<String>,
    /// The account's running Roblox client, if any.
    pub client: Option<Client>,
    /// Only checked while a client is running.
    pub presence: Presence,
    pub last_game: Option<LastGame>,
}

#[derive(Serialize)]
pub struct PresetName {
    pub id: String,
    pub name: String,
}

#[derive(Serialize)]
pub struct Sessions {
    pub version: &'static str,
    pub accounts: Vec<Session>,
    /// Roblox windows that could not be tied to an account.
    pub unmatched_pids: Vec<u32>,
    /// Names only: the links stay on this PC.
    pub presets: Vec<PresetName>,
}

/// Running clients by account, and the windows nobody owns. With several for one
/// account, the one with a window counts, then the newest: Roblox can leave an
/// old process behind without a window.
pub async fn running(accounts: &[Account]) -> AppResult<(HashMap<Uuid, Client>, Vec<u32>)> {
    let mut by_account: HashMap<Uuid, Client> = HashMap::new();
    let mut unmatched = Vec::new();
    #[cfg(windows)]
    {
        let by_user: HashMap<u64, String> =
            accounts.iter().filter_map(|a| Some((a.user_id?, a.id.to_string()))).collect();
        let found = tauri::async_runtime::spawn_blocking(move || crate::monitor::clients(&by_user))
            .await
            .map_err(|e| AppError::Other(e.to_string()))?;
        for c in found {
            let client = Client { pid: c.pid, started_ms: c.started_ms, mem_mb: c.mem_mb, has_window: c.has_window };
            match c.account_id.and_then(|id| Uuid::parse_str(&id).ok()) {
                Some(id) if by_account.get(&id).is_none_or(|old| old.rank() < client.rank()) => {
                    by_account.insert(id, client);
                }
                Some(_) => {}
                None if client.has_window => unmatched.push(client.pid),
                None => {}
            }
        }
    }
    #[cfg(not(windows))]
    let _ = accounts;
    Ok((by_account, unmatched))
}

pub async fn snapshot(app: &AppHandle) -> AppResult<Sessions> {
    let state = app.state::<AppState>();
    let accounts = state.store.lock().map_err(|_| AppError::Other("Lock poisoned".into()))?.list_accounts();
    let (mut clients, unmatched_pids) = running(&accounts).await?;

    let to_check: Vec<(Uuid, u64, ClientKey)> = accounts
        .iter()
        .filter_map(|a| Some((a.id, a.user_id?, clients.get(&a.id)?.key())))
        .collect();
    let presence = check_presence(app, to_check).await;

    let last = app.state::<LastJoins>();
    let presets = load_presets(&app.state::<JoinDataPath>().0);
    Ok(Sessions {
        version: env!("CARGO_PKG_VERSION"),
        accounts: accounts
            .into_iter()
            .map(|a| Session {
                client: clients.remove(&a.id),
                presence: presence.get(&a.id).copied().unwrap_or(Presence::Unknown),
                last_game: last.get(&a.id).map(|l| LastGame {
                    place_id: l.place_id,
                    private: l.link_code.is_some(),
                    at_ms: l.at_ms,
                }),
                groups: a.effective_groups(),
                id: a.id,
                username: a.username,
                user_id: a.user_id,
                alias: a.alias.filter(|s| !s.trim().is_empty()),
            })
            .collect(),
        unmatched_pids,
        presets: presets.into_iter().map(|p| PresetName { id: p.id, name: p.name }).collect(),
    })
}

// ───────────────────────────── presence ─────────────────────────────

/// Which process an answer was about: a reopened account must not inherit the
/// "in game" of the client that just crashed.
type ClientKey = (u32, u64);
type Cache = HashMap<Uuid, (ClientKey, Presence, Instant)>;

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn cached(cache: &Cache, id: &Uuid, client: ClientKey) -> Option<Presence> {
    let (about, presence, _) = cache.get(id)?;
    (*about == client).then_some(*presence)
}

async fn check_presence(app: &AppHandle, accounts: Vec<(Uuid, u64, ClientKey)>) -> HashMap<Uuid, Presence> {
    let mut known: HashMap<Uuid, Presence> = HashMap::new();
    let mut stale = Vec::new();
    let clients: HashMap<Uuid, ClientKey> = accounts.iter().map(|(id, _, client)| (*id, *client)).collect();
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (_, _, at)| at.elapsed() < PRESENCE_TTL);
        for (id, user, client) in accounts {
            match cached(&cache, &id, client) {
                Some(p) => {
                    known.insert(id, p);
                }
                None => stale.push((id, user)),
            }
        }
    }
    if stale.is_empty() {
        return known;
    }

    let fresh = ask_roblox(app, stale).await;
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    for (id, p) in fresh {
        // "Unknown" is asked again next time instead of being remembered.
        if p != Presence::Unknown {
            cache.insert(id, (clients[&id], p, Instant::now()));
        }
        known.insert(id, p);
    }
    known
}

/// First one request for everyone, then each account that didn't come back
/// in-game asks about itself: accounts can hide their status from others, and a
/// hidden status looks exactly like being offline.
async fn ask_roblox(app: &AppHandle, accounts: Vec<(Uuid, u64)>) -> HashMap<Uuid, Presence> {
    let mut result: HashMap<Uuid, Presence> = HashMap::new();
    let users: Vec<u64> = accounts.iter().map(|(_, user)| *user).collect();
    for (id, _) in accounts.iter().take(3) {
        match ask(app, id, &users).await {
            Ok(types) => {
                for (id, user) in &accounts {
                    if types.get(user) == Some(&2) {
                        result.insert(*id, Presence::InGame);
                    }
                }
                break;
            }
            // This account can't ask. Another one might.
            Err(AppError::InvalidCookie(_) | AppError::Moderated(_)) => {}
            // Roblox or the network is the problem: nobody gets an answer.
            Err(e) => {
                log::warn!("Presence check failed: {}", e);
                return accounts.into_iter().map(|(id, _)| (id, Presence::Unknown)).collect();
            }
        }
    }

    let slots = Arc::new(Semaphore::new(OWN_CHECKS));
    let mut tasks = JoinSet::new();
    for (id, user) in accounts.into_iter().filter(|(id, _)| !result.contains_key(id)) {
        let (app, slots) = (app.clone(), slots.clone());
        tasks.spawn(async move {
            let _slot = slots.acquire_owned().await;
            let presence = match ask(&app, &id, &[user]).await {
                Ok(types) => types.get(&user).map_or(Presence::Unknown, |t| Presence::from_type(*t)),
                Err(AppError::InvalidCookie(_)) => Presence::CookieInvalid,
                Err(AppError::Moderated(_)) => Presence::Moderated,
                Err(_) => Presence::Unknown,
            };
            (id, presence)
        });
    }
    while let Some(done) = tasks.join_next().await {
        if let Ok((id, presence)) = done {
            result.insert(id, presence);
        }
    }
    result
}

/// Presence types by user id, asked with `account`'s cookie.
async fn ask(app: &AppHandle, account: &Uuid, users: &[u64]) -> AppResult<HashMap<u64, u8>> {
    let state = app.state::<AppState>();
    let cookie = state.store.lock().map_err(|_| AppError::Other("Lock poisoned".into()))?.get_cookie(account)?;
    let found = tokio::time::timeout(PRESENCE_TIMEOUT, state.roblox.get_user_presences(&cookie, users))
        .await
        .map_err(|_| AppError::Http("Roblox did not answer in time".into()))??;
    Ok(found.into_iter().map(|p| (p.user_id, p.presence_type)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_client_does_not_inherit_the_old_answer() {
        let id = Uuid::new_v4();
        let cache = Cache::from([(id, ((10, 111), Presence::InGame, Instant::now()))]);
        assert_eq!(cached(&cache, &id, (10, 111)), Some(Presence::InGame));
        assert_eq!(cached(&cache, &id, (20, 222)), None, "reopened");
        assert_eq!(cached(&cache, &id, (10, 222)), None, "same pid, other process");
    }

    #[test]
    fn presence_names_are_the_api_contract() {
        let names: Vec<String> = [0, 1, 2, 3, 9]
            .into_iter()
            .map(|t| serde_json::to_string(&Presence::from_type(t)).unwrap())
            .collect();
        assert_eq!(names, ["\"offline\"", "\"online\"", "\"in_game\"", "\"studio\"", "\"unknown\""]);
        assert_eq!(serde_json::to_string(&Presence::CookieInvalid).unwrap(), "\"cookie_invalid\"");
    }
}

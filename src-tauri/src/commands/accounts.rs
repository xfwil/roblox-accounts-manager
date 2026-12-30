use tauri::State;
use uuid::Uuid;

use crate::error::AppResult;
use crate::models::{Account, AccountView};
use crate::state::AppState;

/// List all accounts (returns views without secrets)
#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>) -> AppResult<Vec<AccountView>> {
    let store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;
    let accounts = store.list_accounts();
    Ok(accounts.iter().map(|a| a.to_view()).collect())
}

/// Get a single account by ID
#[tauri::command]
pub async fn get_account(id: String, state: State<'_, AppState>) -> AppResult<AccountView> {
    let uuid = Uuid::parse_str(&id)
        .map_err(|e| crate::error::AppError::Other(format!("Invalid UUID: {}", e)))?;
    let store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;
    let account = store.get_account(&uuid)?;
    Ok(account.to_view())
}

/// Add a new account with a cookie.
/// If an account with the same user_id already exists, update its cookie and data.
#[tauri::command]
pub async fn add_account(
    cookie: String,
    group: Option<String>,
    alias: Option<String>,
    state: State<'_, AppState>,
) -> AppResult<AccountView> {
    // Validate cookie by fetching user info
    let user = state.roblox.get_authenticated_user(&cookie).await?;

    // Fetch additional info in parallel
    let (robux, premium, avatar_url, details, standing, violations) = tokio::join!(
        state.roblox.get_robux(user.id, &cookie),
        state.roblox.is_premium(user.id, &cookie),
        state.roblox.get_avatar_url(user.id),
        state.roblox.get_user_details(user.id, &cookie),
        state.roblox.get_account_standing(&cookie),
        state.roblox.get_violation_count(user.id, &cookie),
    );

    let mut store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;

    // Check if account with same user_id already exists
    let existing = store.list_accounts().iter()
        .find(|a| a.user_id == Some(user.id))
        .map(|a| a.id);

    if let Some(existing_id) = existing {
        // Update existing account's cookie and data
        let mut account = store.get_account(&existing_id)?.clone();
        account.username = user.name;
        account.display_name = Some(user.display_name);
        account.robux = robux.ok();
        account.is_premium = premium.ok();
        account.avatar_url = avatar_url.ok().flatten();
        if let Ok(details) = details {
            account.description = details.description;
        }
        if !standing.is_empty() { account.fields.insert("safety_status".into(), standing.clone()); }
        account.fields.insert("violation_count".into(), violations.to_string());
        account.last_used = Some(chrono::Utc::now());
        // Only update group/alias if provided
        if group.is_some() { account.group = group; }
        if alias.is_some() { account.alias = alias; }

        store.update_cookie(&existing_id, &cookie)?;
        let view = account.to_view();
        store.update_account(account)?;
        Ok(view)
    } else {
        // Create new account
        let mut account = Account::new(user.name.clone());
        account.user_id = Some(user.id);
        account.display_name = Some(user.display_name);
        account.group = group;
        account.alias = alias;
        account.robux = robux.ok();
        account.is_premium = premium.ok();
        account.avatar_url = avatar_url.ok().flatten();
        if let Ok(details) = details {
            account.description = details.description;
        }
        if !standing.is_empty() { account.fields.insert("safety_status".into(), standing); }
        account.fields.insert("violation_count".into(), violations.to_string());

        let view = account.to_view();
        store.add_account(account, &cookie)?;
        Ok(view)
    }
}

/// Remove an account
#[tauri::command]
pub async fn remove_account(id: String, state: State<'_, AppState>) -> AppResult<()> {
    let uuid = Uuid::parse_str(&id)
        .map_err(|e| crate::error::AppError::Other(format!("Invalid UUID: {}", e)))?;
    let mut store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;
    store.remove_account(&uuid)?;
    Ok(())
}

/// Update account metadata (alias, group, fields, etc.)
#[tauri::command]
pub async fn update_account(
    id: String,
    alias: Option<String>,
    group: Option<String>,
    description: Option<String>,
    fields: Option<std::collections::HashMap<String, String>>,
    state: State<'_, AppState>,
) -> AppResult<AccountView> {
    let uuid = Uuid::parse_str(&id)
        .map_err(|e| crate::error::AppError::Other(format!("Invalid UUID: {}", e)))?;

    let mut store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;

    let mut account = store.get_account(&uuid)?.clone();

    if let Some(alias) = alias {
        account.alias = if alias.is_empty() { None } else { Some(alias) };
    }
    if let Some(group) = group {
        // Keep the multi-group list in sync with a single-group edit.
        if group.is_empty() {
            account.group = None;
            account.groups = Vec::new();
        } else {
            account.group = Some(group.clone());
            account.groups = vec![group];
        }
    }
    if let Some(desc) = description {
        account.description = if desc.is_empty() { None } else { Some(desc) };
    }
    if let Some(fields) = fields {
        account.fields = fields;
    }

    let view = account.to_view();
    store.update_account(account)?;

    Ok(view)
}

/// Manual "Check unlock": presses Unlock via the API and reports which
/// challenge Roblox asks for (captcha / biometric), or that it unlocked.
#[tauri::command]
pub async fn check_unlock(id: String, app: tauri::AppHandle, state: State<'_, AppState>) -> AppResult<String> {
    let uuid = Uuid::parse_str(&id)
        .map_err(|e| crate::error::AppError::Other(format!("Invalid UUID: {}", e)))?;
    let (cookie, username) = {
        let store = state.store.lock().map_err(|e| crate::error::AppError::Other(format!("Lock poisoned: {}", e)))?;
        (store.get_cookie(&uuid)?, store.get_account(&uuid)?.username.clone())
    };
    let (status, challenge, body) = state.roblox.press_unlock(&cookie).await?;
    log::info!("[{username}] check unlock: status={status} challenge={challenge:?} body={}", body.chars().take(300).collect::<String>());
    if status == 401 {
        if let Ok(mut store) = state.store.lock() {
            let _ = store.set_flag(&uuid, "cookie_dead", true);
        }
        return Err(crate::error::AppError::InvalidCookie("Cookie is invalid or expired".into()));
    }
    // 2xx alone isn't proof of unlock (see refresh_account): confirm with a re-check.
    let unlocked = challenge.is_none() && (200..300).contains(&status)
        && state.roblox.get_authenticated_user(&cookie).await.is_ok();
    let message = crate::commands::apply_unlock_result(&app, uuid, challenge.as_deref(), status, unlocked)
        .unwrap_or_else(|| format!("{username}: no challenge (HTTP {status}). {}", body.chars().take(160).collect::<String>()));
    use tauri::Emitter;
    let _ = app.emit("browser-cookie", serde_json::json!({ "saved": true, "message": message }));
    Ok(message)
}

/// Default place to probe for the join captcha check. Account-risk challenges
/// return before place validation, so any valid public place works.
/// ponytail: fixed probe place; take a placeId from the UI if per-game checks matter.
const DEFAULT_CAPTCHA_PLACE: u64 = 113290951185459;

/// Manual "Check captcha": calls the game-join API with the account's own cookie
/// and reports whether Roblox demands a captcha (CAPTCHA_V1 / CAPTCHA_V2 / UNKNOWN)
/// or the account is clear. Read-only — it detects the challenge, never solves it.
#[tauri::command]
pub async fn check_captcha(id: String, place_id: Option<String>, app: tauri::AppHandle, state: State<'_, AppState>) -> AppResult<String> {
    let uuid = Uuid::parse_str(&id)
        .map_err(|e| crate::error::AppError::Other(format!("Invalid UUID: {}", e)))?;
    let (cookie, username) = {
        let store = state.store.lock().map_err(|e| crate::error::AppError::Other(format!("Lock poisoned: {}", e)))?;
        (store.get_cookie(&uuid)?, store.get_account(&uuid)?.username.clone())
    };
    let place = place_id.as_deref().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(DEFAULT_CAPTCHA_PLACE);
    let (status, challenge, body) = state.roblox.check_join_captcha(&cookie, place).await?;
    log::info!("[{username}] check captcha: place={place} status={status} challenge={challenge:?} body={}", body.chars().take(200).collect::<String>());

    if status == 401 {
        if let Ok(mut store) = state.store.lock() {
            let _ = store.set_flag(&uuid, "cookie_dead", true);
        }
        return Err(crate::error::AppError::InvalidCookie("Cookie is invalid or expired".into()));
    }

    let message = match challenge.as_deref() {
        Some(c) if c.eq_ignore_ascii_case("captchav2") => format!("{username}: captcha required — CAPTCHA_V2"),
        Some(c) if c.eq_ignore_ascii_case("captchav1") => format!("{username}: captcha required — CAPTCHA_V1"),
        Some(c) => format!("{username}: captcha required — UNKNOWN ({c})"),
        None if status == 200 => format!("{username}: no captcha — join allowed"),
        None => format!("{username}: no captcha (HTTP {status})"),
    };
    use tauri::Emitter;
    let _ = app.emit("browser-cookie", serde_json::json!({ "saved": false, "message": message }));
    Ok(message)
}

/// Refresh account info from Roblox API.
/// This is the one-stop health check: it determines moderated/banned, cookie
/// death, face-lock (by pressing Unlock on a moderated-not-banned account), and
/// whether joining a game demands a captcha (V1/V2) — all from the API.
#[tauri::command]
pub async fn refresh_account(id: String, app: tauri::AppHandle, state: State<'_, AppState>) -> AppResult<AccountView> {
    let uuid = Uuid::parse_str(&id)
        .map_err(|e| crate::error::AppError::Other(format!("Invalid UUID: {}", e)))?;

    let (cookie, known_id, known_name) = {
        let store = state.store.lock().map_err(|e| {
            crate::error::AppError::Other(format!("Lock poisoned: {}", e))
        })?;
        let acc = store.get_account(&uuid)?;
        (store.get_cookie(&uuid)?, acc.user_id, acc.username.clone())
    };

    let user = match state.roblox.get_authenticated_user(&cookie).await {
        Ok(u) => u,
        Err(e) => {
            // Moderated: ask the public profile whether it's a permanent ban.
            // Unknown (lookup failed) leaves the banned flag as it was.
            let banned = match &e {
                crate::error::AppError::Moderated(_) => match state.roblox.is_banned(known_id, &known_name).await {
                    Ok(b) => {
                        log::info!("[{known_name}] moderated, isBanned={b}");
                        Some(b)
                    }
                    Err(err) => {
                        log::warn!("[{known_name}] ban check failed: {err}");
                        None
                    }
                },
                _ => None,
            };
            // Persist durable account states; network/5xx blips flag nothing.
            //  - 401 InvalidCookie  → cookie is dead (re-login needed)
            //  - 403 Moderated      → cookie alive but account is banned/moderated
            if let Ok(mut store) = state.store.lock() {
                match &e {
                    crate::error::AppError::InvalidCookie(_) => {
                        let _ = store.set_flag(&uuid, "cookie_dead", true);
                        let _ = store.set_flag(&uuid, "moderated", false);
                    }
                    crate::error::AppError::Moderated(_) => {
                        let _ = store.set_flag(&uuid, "moderated", true);
                        let _ = store.set_flag(&uuid, "cookie_dead", false);
                        if let Some(b) = banned {
                            let _ = store.set_flag(&uuid, "banned", b);
                        }
                    }
                    _ => {}
                }
            }
            // Moderated but not permanently banned: press Unlock to classify the
            // challenge (Facelock vs Captcha Login), same as the manual Check unlock.
            // A 2xx does NOT prove it's unlocked: some accounts get unlocked, others answer
            // 2xx and stay moderated. Re-check; if it now authenticates, carry on as a normal refresh.
            let mut unlocked = None;
            if matches!(&e, crate::error::AppError::Moderated(_)) && banned != Some(true) {
                if let Ok((status, challenge, _body)) = state.roblox.press_unlock(&cookie).await {
                    if challenge.is_none() && (200..300).contains(&status) {
                        unlocked = state.roblox.get_authenticated_user(&cookie).await.ok();
                    }
                    let _ = crate::commands::apply_unlock_result(&app, uuid, challenge.as_deref(), status, unlocked.is_some());
                }
            }
            match unlocked {
                Some(u) => u,
                None => return Err(e),
            }
        }
    };

    // Healthy auth: probe game-join to see if this account hits a captcha (V1/V2).
    // Read-only status check — sends one join-game request, solves nothing.
    let captcha_kind = match state.roblox.check_join_captcha(&cookie, DEFAULT_CAPTCHA_PLACE).await {
        Ok((_s, Some(c), _b)) => Some(c.to_lowercase()),
        _ => None,
    };

    let (robux, premium, avatar_url, details, standing, violations) = tokio::join!(
        state.roblox.get_robux(user.id, &cookie),
        state.roblox.is_premium(user.id, &cookie),
        state.roblox.get_avatar_url(user.id),
        state.roblox.get_user_details(user.id, &cookie),
        state.roblox.get_account_standing(&cookie),
        state.roblox.get_violation_count(user.id, &cookie),
    );

    let mut store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;

    let mut account = store.get_account(&uuid)?.clone();
    account.username = user.name;
    account.user_id = Some(user.id);
    account.display_name = Some(user.display_name);
    account.robux = robux.ok();
    account.is_premium = premium.ok();
    account.avatar_url = avatar_url.ok().flatten();
    if let Ok(details) = details {
        account.description = details.description;
    }
    if !standing.is_empty() { account.fields.insert("safety_status".into(), standing); }
    account.fields.insert("violation_count".into(), violations.to_string());
    store.update_account(account)?;

    // Refresh succeeded → cookie alive, good standing; clear stale problem
    // markers (set_flag keeps the history counts). Face-lock is a login-time
    // gate — a clean authenticated refresh means it's unlocked, so drop it too.
    let _ = store.set_flag(&uuid, "cookie_dead", false);
    let _ = store.set_flag(&uuid, "moderated", false); // also clears banned + unlock_challenge
    let _ = store.set_flag(&uuid, "facelock", false);
    // Join captcha result: flag + type (captchav1/captchav2) for V1/V2 display.
    let _ = store.set_flag(&uuid, "captcha", captcha_kind.is_some());
    let _ = store.set_field(&uuid, "captcha_type", captcha_kind.as_deref());

    let view = store.get_account(&uuid)?.to_view();
    Ok(view)
}

/// Reorder accounts
#[tauri::command]
pub async fn reorder_accounts(
    ids: Vec<String>,
    state: State<'_, AppState>,
) -> AppResult<()> {
    let uuids: Result<Vec<Uuid>, _> = ids.iter().map(|id| Uuid::parse_str(id)).collect();
    let uuids = uuids.map_err(|e| crate::error::AppError::Other(format!("Invalid UUID: {}", e)))?;

    let mut store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;
    store.reorder(&uuids)?;
    Ok(())
}

/// Get all group names
#[tauri::command]
pub async fn get_groups(state: State<'_, AppState>) -> AppResult<Vec<String>> {
    let store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;
    Ok(store.get_groups())
}

fn parse_ids(ids: &[String]) -> AppResult<Vec<Uuid>> {
    ids.iter()
        .map(|id| Uuid::parse_str(id).map_err(|e| crate::error::AppError::Other(format!("Invalid UUID: {}", e))))
        .collect()
}

/// Give accounts the same alias. An empty one removes it.
#[tauri::command]
pub async fn set_alias(ids: Vec<String>, alias: String, state: State<'_, AppState>) -> AppResult<Vec<AccountView>> {
    let ids = parse_ids(&ids)?;
    let mut store = state.store.lock().map_err(|e| crate::error::AppError::Other(format!("Lock poisoned: {}", e)))?;
    store.set_alias(&ids, &alias)?;
    ids.iter().map(|id| Ok(store.get_account(id)?.to_view())).collect()
}

/// Add accounts to groups and take them out of others. Their other groups stay.
#[tauri::command]
pub async fn edit_account_groups(
    ids: Vec<String>,
    add: Vec<String>,
    remove: Vec<String>,
    state: State<'_, AppState>,
) -> AppResult<Vec<AccountView>> {
    let ids = parse_ids(&ids)?;
    let mut store = state.store.lock().map_err(|e| crate::error::AppError::Other(format!("Lock poisoned: {}", e)))?;
    store.edit_account_groups(&ids, &add, &remove)?;
    ids.iter().map(|id| Ok(store.get_account(id)?.to_view())).collect()
}

/// Create an empty group.
#[tauri::command]
pub async fn create_group(name: String, state: State<'_, AppState>) -> AppResult<Vec<String>> {
    let mut store = state.store.lock().map_err(|e| crate::error::AppError::Other(format!("Lock poisoned: {}", e)))?;
    store.create_group(&name)?;
    Ok(store.get_groups())
}

/// Rename a group across all accounts.
#[tauri::command]
pub async fn rename_group(from: String, to: String, state: State<'_, AppState>) -> AppResult<Vec<String>> {
    let mut store = state.store.lock().map_err(|e| crate::error::AppError::Other(format!("Lock poisoned: {}", e)))?;
    store.rename_group(&from, &to)?;
    Ok(store.get_groups())
}

/// Delete a group and remove it from all accounts.
#[tauri::command]
pub async fn delete_group(name: String, state: State<'_, AppState>) -> AppResult<Vec<String>> {
    let mut store = state.store.lock().map_err(|e| crate::error::AppError::Other(format!("Lock poisoned: {}", e)))?;
    store.delete_group(&name)?;
    Ok(store.get_groups())
}

/// Get account count
#[tauri::command]
pub async fn get_account_count(state: State<'_, AppState>) -> AppResult<usize> {
    let store = state.store.lock().map_err(|e| {
        crate::error::AppError::Other(format!("Lock poisoned: {}", e))
    })?;
    Ok(store.count())
}

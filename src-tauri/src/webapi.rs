//! Local Web API (127.0.0.1 only). Every request needs the token from
//! `<app data>/api_token`, see `local_auth`.

use std::net::SocketAddr;
use std::sync::{Arc, MutexGuard};

use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State as AxumState};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

use crate::commands::{load_presets, AppSettings, JoinDataPath, SettingsPath};
use crate::error::AppError;
use crate::join::{self, JoinRequest, LastJoins};
use crate::local_auth::LocalAuth;
use crate::models::AccountView;
use crate::sessions;
use crate::state::AppState;
use crate::storage::AccountStore;

/// API error response. `code` is stable; `error` is for people.
#[derive(Serialize)]
struct ApiError {
    error: String,
    code: &'static str,
}

type ApiFailure = (StatusCode, Json<ApiError>);
type ApiResult<T> = Result<Json<ApiResponse<T>>, ApiFailure>;

/// API success response wrapper
#[derive(Serialize)]
struct ApiResponse<T: Serialize> {
    success: bool,
    data: T,
}

fn ok<T: Serialize>(data: T) -> ApiResult<T> {
    Ok(Json(ApiResponse { success: true, data }))
}

fn fail(status: StatusCode, code: &'static str, msg: impl Into<String>) -> ApiFailure {
    (status, Json(ApiError { error: msg.into(), code }))
}

fn internal(e: AppError) -> ApiFailure {
    fail(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string())
}

fn not_found() -> ApiFailure {
    fail(StatusCode::NOT_FOUND, "not_found", "Account not found")
}

fn parse_id(id: &str) -> Result<Uuid, ApiFailure> {
    Uuid::parse_str(id).map_err(|_| fail(StatusCode::BAD_REQUEST, "bad_request", "Invalid UUID"))
}

fn lock(state: &AppState) -> Result<MutexGuard<'_, AccountStore>, ApiFailure> {
    state.store.lock().map_err(|_| internal(AppError::Other("Lock poisoned".into())))
}

/// Query params for listing accounts
#[derive(Deserialize)]
struct ListQuery {
    group: Option<String>,
}

/// Run the local Web API server on the given port
pub async fn start_web_api(app: AppHandle, auth: Arc<LocalAuth>, port: u16) {
    let routes = Router::new()
        .route("/accounts", get(list_accounts))
        .route("/accounts/count", get(get_count))
        .route("/accounts/{id}", get(get_account))
        .route("/accounts/{id}/cookie", get(get_cookie))
        .route("/accounts/{id}/join", post(join_account))
        .route("/groups", get(get_groups))
        .route("/sessions", get(get_sessions))
        .route("/health", get(health))
        .with_state(app);
    let routes = guarded(routes, auth);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    log::info!("Web API server starting on http://{}", addr);

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            log::error!("Failed to bind Web API server on port {}: {}", port, e);
            return;
        }
    };

    if let Err(e) = axum::serve(listener, routes).await {
        log::error!("Web API server error: {}", e);
    }
}

/// Put the token check in front of every route, unknown ones included.
fn guarded(routes: Router, auth: Arc<LocalAuth>) -> Router {
    routes.layer(middleware::from_fn_with_state(auth, check_token))
}

async fn check_token(AxumState(auth): AxumState<Arc<LocalAuth>>, req: Request, next: Next) -> Response {
    if auth.allows(req.headers(), None) {
        next.run(req).await
    } else {
        fail(StatusCode::UNAUTHORIZED, "unauthorized", "Missing or wrong API token").into_response()
    }
}

/// GET /health
async fn health() -> impl IntoResponse {
    Json(serde_json::json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// GET /accounts?group=optional
async fn list_accounts(
    AxumState(app): AxumState<AppHandle>,
    Query(query): Query<ListQuery>,
) -> ApiResult<Vec<AccountView>> {
    let state = app.state::<AppState>();
    let mut accounts: Vec<AccountView> = lock(&state)?.list_accounts().iter().map(|a| a.to_view()).collect();
    if let Some(group) = query.group {
        accounts.retain(|a| a.group.as_deref() == Some(&group));
    }
    ok(accounts)
}

/// GET /accounts/:id
async fn get_account(AxumState(app): AxumState<AppHandle>, Path(id): Path<String>) -> ApiResult<AccountView> {
    let id = parse_id(&id)?;
    let state = app.state::<AppState>();
    let view = lock(&state)?.get_account(&id).map_err(|_| not_found())?.to_view();
    ok(view)
}

/// GET /accounts/:id/cookie
async fn get_cookie(AxumState(app): AxumState<AppHandle>, Path(id): Path<String>) -> ApiResult<serde_json::Value> {
    let id = parse_id(&id)?;
    let state = app.state::<AppState>();
    let cookie = lock(&state)?.get_cookie(&id).map_err(|_| not_found())?;
    ok(serde_json::json!({ "cookie": cookie }))
}

/// GET /accounts/count
async fn get_count(AxumState(app): AxumState<AppHandle>) -> ApiResult<serde_json::Value> {
    let state = app.state::<AppState>();
    let count = lock(&state)?.count();
    ok(serde_json::json!({ "count": count }))
}

/// GET /groups
async fn get_groups(AxumState(app): AxumState<AppHandle>) -> ApiResult<Vec<String>> {
    let state = app.state::<AppState>();
    let groups = lock(&state)?.get_groups();
    ok(groups)
}

/// GET /sessions: every account, its running client and whether it is in game
async fn get_sessions(AxumState(app): AxumState<AppHandle>) -> ApiResult<sessions::Sessions> {
    ok(sessions::snapshot(&app).await.map_err(internal)?)
}

#[derive(Deserialize, Default)]
struct JoinBody {
    /// A preset saved in RAM.
    preset_id: Option<String>,
    /// A Place ID, or a link to a game or private server. With neither, the
    /// account goes to its last game.
    place: Option<String>,
}

#[derive(Serialize)]
struct Joined {
    pid: u32,
    place_id: u64,
    source: &'static str,
}

/// POST /accounts/:id/join
async fn join_account(
    AxumState(app): AxumState<AppHandle>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Joined> {
    let id = parse_id(&id)?;
    let body: JoinBody = if body.is_empty() {
        JoinBody::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| fail(StatusCode::BAD_REQUEST, "bad_request", format!("Invalid body: {}", e)))?
    };
    let state = app.state::<AppState>();
    let last = app.state::<LastJoins>();

    let accounts = lock(&state)?.list_accounts();
    if !accounts.iter().any(|a| a.id == id) {
        return Err(not_found());
    }
    // A second client for the same account would kick the first one out.
    if sessions::running(&accounts).await.map_err(internal)?.0.contains_key(&id) {
        return Err(fail(StatusCode::CONFLICT, "already_running", "Roblox is already open for this account"));
    }

    let no_game = || fail(StatusCode::CONFLICT, "no_game", "No game to join yet");
    let unresolved = |e: AppError| fail(StatusCode::BAD_GATEWAY, "launch_failed", e.to_string());
    let (request, source) = match (body.preset_id, body.place) {
        (Some(preset_id), _) => {
            let preset = load_presets(&app.state::<JoinDataPath>().0)
                .into_iter()
                .find(|p| p.id == preset_id)
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, "preset_not_found", "Preset not found"))?;
            let target = join::preset_target(&state.roblox, &preset).await.map_err(unresolved)?;
            (target.ok_or_else(no_game)?, "preset")
        }
        (None, Some(place)) => {
            let target = join::place_target(&state.roblox, &place).await.map_err(unresolved)?;
            (target.ok_or_else(no_game)?, "place")
        }
        (None, None) => {
            let game = last.get(&id).ok_or_else(no_game)?;
            let request = JoinRequest { place_id: game.place_id, link_code: game.link_code, ..Default::default() };
            (request, "last")
        }
    };

    let place_id = request.place_id;
    let settings = AppSettings::load(&app.state::<SettingsPath>().0);
    match join::launch(&state, &last, &settings, id, request).await {
        Ok(pid) => ok(Joined { pid, place_id, source }),
        Err(e) => {
            let code = join::failure_code(&state, &id, &e).await;
            log::warn!("[{}] Join over the Web API failed ({}): {}", id, code, e);
            Err(fail(StatusCode::BAD_GATEWAY, code, e.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_route_needs_the_token() {
        let dir = std::env::temp_dir().join(format!("ram-webapi-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let auth = Arc::new(LocalAuth::load_or_create(&dir).unwrap());
        let token = std::fs::read_to_string(dir.join("api_token")).unwrap();
        let routes = guarded(Router::new().route("/health", get(health)), auth);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { axum::serve(listener, routes).await });

        let http = reqwest::Client::new();
        let get = |path: &str| http.get(format!("http://127.0.0.1:{port}{path}"));
        let status = |r: reqwest::RequestBuilder| async move { r.send().await.unwrap().status().as_u16() };
        assert_eq!(status(get("/health").bearer_auth(&token)).await, 200);
        assert_eq!(status(get("/health")).await, 401);
        assert_eq!(status(get("/health").bearer_auth("nope")).await, 401);
        assert_eq!(status(get("/health").bearer_auth(&token).header("origin", "http://evil.example")).await, 401);
        assert_eq!(status(get("/health").bearer_auth(&token).header("host", "evil.example")).await, 401);
        // Unknown paths don't reveal themselves either.
        assert_eq!(status(get("/nope")).await, 401);
        assert_eq!(status(get("/nope").bearer_auth(&token)).await, 404);

        server.abort();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

use crate::error::{AppError, AppResult};

use super::RobloxClient;

/// Cache for resolved access codes: (place_id, link_code) → (access_code, numeric_link_code)
/// Prevents redundant API calls when multiple accounts join the same PS.
static ACCESS_CODE_CACHE: std::sync::LazyLock<Mutex<HashMap<(u64, String), (String, Option<String>)>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// The place behind a share code. It never changes, and many accounts can be
/// sent to the same server.
static SHARED_PLACES: std::sync::LazyLock<Mutex<HashMap<String, u64>>> = std::sync::LazyLock::new(Default::default);

/// Start a program that shares nothing with this one. `Command` hands on open
/// connections, and Roblox would keep them long after RAM is closed. Returns the PID.
#[cfg(windows)]
fn start_alone(exe: &std::path::Path, args: &[&str]) -> std::io::Result<u32> {
    use std::io::{Error, ErrorKind};
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};

    // Tickets and addresses never need quoting; anything that does isn't one.
    if args.iter().any(|a| a.is_empty() || a.contains(|c: char| c.is_whitespace() || c == '"')) {
        return Err(Error::new(ErrorKind::InvalidInput, "unexpected character in a launch argument"));
    }
    let program: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut line = std::ffi::OsString::from("\"");
    line.push(exe);
    line.push("\" ");
    line.push(args.join(" "));
    let mut line: Vec<u16> = line.encode_wide().chain([0]).collect();
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut started = PROCESS_INFORMATION::default();
    // SAFETY: both strings end in a zero, and every pointer outlives the call.
    let ok = unsafe {
        CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0, // inherit nothing
            0,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut started,
        )
    };
    if ok == 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: both handles are ours, and used nowhere else.
    unsafe {
        CloseHandle(started.hThread);
        CloseHandle(started.hProcess);
    }
    Ok(started.dwProcessId)
}

/// What the sharelinks API says about a private server link. More than one shape
/// is read: Roblox may change it.
fn invite_data(json: &serde_json::Value) -> Option<&serde_json::Value> {
    ["privateServerInviteData", "linkData", "data"].iter().filter_map(|key| json.get(key)).find(|d| !d.is_null())
}

fn invited_place(json: &serde_json::Value) -> Option<u64> {
    let invite = invite_data(json)?;
    if matches!(invite.get("status").and_then(|s| s.as_str()), Some("Invalid" | "Expired")) {
        return None;
    }
    let place = invite.get("placeId")?;
    place.as_u64().or_else(|| place.as_str()?.parse().ok()).filter(|&id| id > 0)
}

/// Roblox game launch options
#[derive(Debug, Clone, serde::Deserialize)]
pub struct LaunchOptions {
    /// Place ID to join
    pub place_id: u64,
    /// Specific server job ID (optional)
    pub job_id: Option<String>,
    /// Whether to follow a specific user
    pub follow_user_id: Option<u64>,
    /// Private server link code (numeric string from URL param)
    pub link_code: Option<String>,
    /// Private server access code (UUID resolved from API)
    pub access_code: Option<String>,
    /// Launch arguments
    pub launch_args: Option<String>,
    /// Current LIVE client folder name (e.g. "version-2c6fd5e09aaf4cfa"), if known
    pub live_version: Option<String>,
}

/// Arguments for starting `RobloxPlayerBeta.exe` directly. Without a game it opens
/// on the home screen. The tracker id is how the live monitor finds the account
/// again; joins carry it in the game's address.
fn direct_args(auth_ticket: &str, game_url: Option<&str>, browser_tracker_id: u64) -> Vec<String> {
    let last = match game_url {
        Some(url) => ["-j".to_string(), url.to_string()],
        None => ["-b".to_string(), browser_tracker_id.to_string()],
    };
    ["--app", "-t", auth_ticket].map(String::from).into_iter().chain(last).collect()
}

/// The same launch as a `roblox-player:` address (legacy format, still works).
fn protocol_uri(auth_ticket: &str, game_url: Option<&str>, browser_tracker_id: u64, launch_time: i64) -> String {
    let (mode, game) = match game_url {
        Some(url) => {
            let encoded = url
                .replace(':', "%3A")
                .replace('/', "%2F")
                .replace('?', "%3F")
                .replace('&', "%26")
                .replace('=', "%3D");
            ("play", format!("+placelauncherurl:{encoded}"))
        }
        None => ("app", String::new()),
    };
    format!(
        "roblox-player:1+launchmode:{mode}+gameinfo:{auth_ticket}+launchtime:{launch_time}{game}+browsertrackerid:{browser_tracker_id}+robloxLocale:en_us+gameLocale:en_us+channel:+LaunchExp:InApp"
    )
}

impl RobloxClient {
    /// Get an authentication ticket for launching Roblox.
    /// Retries once on 403 (stale CSRF token).
    pub async fn get_auth_ticket(&self, cookie: &str) -> AppResult<String> {
        let cookie_header = format!(".ROBLOSECURITY={}", cookie.trim_start_matches(".ROBLOSECURITY="));
        let mut csrf = self.get_csrf_token(cookie).await?;

        for attempt in 0..2 {
            let resp = self
                .client()
                .post("https://auth.roblox.com/v1/authentication-ticket/")
                .header("Cookie", &cookie_header)
                .header("x-csrf-token", &csrf)
                .header("Content-Type", "application/json")
                .header("Origin", "https://www.roblox.com")
                .header("Referer", "https://www.roblox.com/")
                .header("Sec-Fetch-Dest", "empty")
                .header("Sec-Fetch-Mode", "cors")
                .header("Sec-Fetch-Site", "same-site")
                .body("{}")
                .send()
                .await?;

            if resp.status().as_u16() == 403 && attempt == 0 {
                if let Some(new_csrf) = resp.headers().get("x-csrf-token").and_then(|v| v.to_str().ok()) {
                    log::info!("Auth ticket CSRF rejected, retrying with token from response");
                    csrf = new_csrf.to_string();
                    continue;
                }
                csrf = self.get_csrf_token(cookie).await?;
                continue;
            }

            if !resp.status().is_success() {
                return Err(AppError::RobloxApi(format!(
                    "Failed to get auth ticket: {}",
                    resp.status()
                )));
            }

            return resp.headers()
                .get("rbx-authentication-ticket")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
                .ok_or_else(|| AppError::RobloxApi("No auth ticket in response".into()));
        }
        Err(AppError::RobloxApi("Auth ticket: CSRF token rejected after retry".into()))
    }

    /// Get the Roblox Player installation path
    pub fn get_roblox_path() -> AppResult<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            use std::process::Command as Cmd;

            let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();

            // Helper: scan a Versions directory for the most recently modified RobloxPlayerBeta.exe
            let scan_versions_dir = |versions_dir: &PathBuf| -> Option<PathBuf> {
                if !versions_dir.exists() {
                    return None;
                }
                let entries = std::fs::read_dir(versions_dir).ok()?;
                let mut latest: Option<PathBuf> = None;
                let mut latest_time = std::time::SystemTime::UNIX_EPOCH;

                for entry in entries.flatten() {
                    let path = entry.path();
                    let player = path.join("RobloxPlayerBeta.exe");
                    if player.exists() {
                        if let Ok(meta) = player.metadata() {
                            if let Ok(modified) = meta.modified() {
                                if modified > latest_time {
                                    latest_time = modified;
                                    latest = Some(player);
                                }
                            }
                        }
                    }
                }
                latest
            };

            // 0. Roblox's own registry entry — the installer keeps it pointing at the current client.
            //    Newest-mtime is NOT reliable: after a channel rollback an outdated folder can hold the
            //    newest exe, and launching it forces an update that drops our join args.
            {
                use std::os::windows::process::CommandExt;
                let out = Cmd::new("reg")
                    .args(["query", r"HKCU\Software\ROBLOX Corporation\Environments\roblox-player", "/v", "clientExe"])
                    .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                    .output();
                if let Ok(out) = out {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if let Some(exe) = stdout.lines().find_map(|l| l.split("REG_SZ").nth(1)).map(|v| PathBuf::from(v.trim())) {
                        if exe.exists() {
                            return Ok(exe);
                        }
                    }
                }
            }

            // 1. Check standard Roblox install
            let roblox_versions = PathBuf::from(&local_app_data).join("Roblox").join("Versions");
            if let Some(path) = scan_versions_dir(&roblox_versions) {
                return Ok(path);
            }

            // 2. Check Bloxstrap/Fishstrap/Froststrap managed installs
            for launcher in &["Bloxstrap", "Fishstrap", "Froststrap"] {
                let versions_dir = PathBuf::from(&local_app_data).join(launcher).join("Versions");
                if let Some(path) = scan_versions_dir(&versions_dir) {
                    return Ok(path);
                }
            }

            // 3. Check Program Files
            let program_files = std::env::var("ProgramFiles(x86)")
                .or_else(|_| std::env::var("ProgramFiles"))
                .unwrap_or_default();
            let pf_versions = PathBuf::from(&program_files).join("Roblox").join("Versions");
            if let Some(path) = scan_versions_dir(&pf_versions) {
                return Ok(path);
            }

            // 4. Check registry protocol handler for roblox-player
            //    Format: "C:\path\to\launcher.exe" -player "%1"
            //    If it's a strap launcher, look for Versions dir next to it
            let reg_output = Cmd::new("reg")
                .args([
                    "query",
                    r"HKCU\Software\Classes\roblox-player\shell\open\command",
                    "/ve",
                ])
                .output();

            if let Ok(output) = reg_output {
                let stdout = String::from_utf8_lossy(&output.stdout);
                for line in stdout.lines() {
                    if line.contains("REG_SZ") {
                        if let Some(val) = line.split("REG_SZ").nth(1) {
                            let val = val.trim().trim_matches('"');
                            // Extract the exe path (before any arguments)
                            let exe_path = if val.starts_with('"') {
                                val.trim_start_matches('"').split('"').next().unwrap_or("")
                            } else {
                                val.split_whitespace().next().unwrap_or("")
                            };
                            let exe = PathBuf::from(exe_path);
                            if exe.exists() {
                                // Check for Versions dir next to the launcher exe
                                if let Some(parent) = exe.parent() {
                                    let versions = parent.join("Versions");
                                    if let Some(path) = scan_versions_dir(&versions) {
                                        return Ok(path);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            Err(AppError::Other(
                "Could not find Roblox installation. Please make sure Roblox is installed.".into(),
            ))
        }

        #[cfg(not(target_os = "windows"))]
        {
            Err(AppError::Other(
                "Roblox launching is only supported on Windows".into(),
            ))
        }
    }

    /// Launch Roblox with the given auth ticket and options.
    pub fn launch_roblox(
        auth_ticket: &str,
        options: &LaunchOptions,
        browser_tracker_id: u64,
    ) -> AppResult<u32> {
        // Build the PlaceLauncher URL
        let launcher_url = if let Some(ref access_code) = options.access_code {
            // Pass both accessCode and linkCode (numeric privateServerLinkCode) — same as original RAM C#.
            // link_code should already be filtered to numeric-only by game.rs.
            let link_code = options.link_code.as_deref().unwrap_or("");
            format!(
                "https://assetgame.roblox.com/game/PlaceLauncher.ashx?request=RequestPrivateGame&browserTrackerId={}&placeId={}&accessCode={}&linkCode={}",
                browser_tracker_id, options.place_id, access_code, link_code
            )
        } else if let Some(ref job_id) = options.job_id {
            format!(
                "https://assetgame.roblox.com/game/PlaceLauncher.ashx?request=RequestGameJob&browserTrackerId={}&placeId={}&gameId={}&isPlayTogetherGame=false",
                browser_tracker_id, options.place_id, job_id
            )
        } else if let Some(follow_id) = options.follow_user_id {
            format!(
                "https://assetgame.roblox.com/game/PlaceLauncher.ashx?request=RequestFollowUser&browserTrackerId={}&userId={}&placeId={}",
                browser_tracker_id, follow_id, options.place_id
            )
        } else {
            format!(
                "https://assetgame.roblox.com/game/PlaceLauncher.ashx?request=RequestGame&browserTrackerId={}&placeId={}&isPlayTogetherGame=false",
                browser_tracker_id, options.place_id
            )
        };

        log::info!(
            "Launching place {} ({})",
            options.place_id,
            if options.access_code.is_some() { "private server" } else { "public" }
        );

        Self::start_client(auth_ticket, Some(&launcher_url), options.live_version.as_deref(), browser_tracker_id)
    }

    /// Open Roblox on its home screen, logged in, without joining a game.
    pub fn launch_home(auth_ticket: &str, live_version: Option<&str>, browser_tracker_id: u64) -> AppResult<u32> {
        log::info!("Launching the Roblox home screen");
        Self::start_client(auth_ticket, None, live_version, browser_tracker_id)
    }

    /// Start a client that joins `game_url`, or stays on the home screen without one.
    fn start_client(
        auth_ticket: &str,
        game_url: Option<&str>,
        live_version: Option<&str>,
        browser_tracker_id: u64,
    ) -> AppResult<u32> {
        let protocol_uri =
            protocol_uri(auth_ticket, game_url, browser_tracker_id, chrono::Utc::now().timestamp_millis());

        // When a strap launcher (Fishstrap/Bloxstrap/Froststrap) is installed, it registers itself
        // as the roblox-player:// protocol handler and manages Roblox updates. Launching
        // RobloxPlayerBeta.exe directly bypasses that, so we skip to Method 2 instead.
        let strap_launcher_path: Option<PathBuf> = {
            let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();
            ["Fishstrap", "Bloxstrap", "Froststrap"].iter().find_map(|name| {
                let exe = PathBuf::from(&local_app_data)
                    .join(name)
                    .join(format!("{}.exe", name));
                if exe.exists() {
                    log::info!("Strap launcher detected: {:?}", exe);
                    Some(exe)
                } else {
                    None
                }
            })
        };

        // Method 1: Direct exe launch with --app flag (like original RAM C#).
        // Only used when no strap launcher is managing Roblox — otherwise updates are skipped.
        if strap_launcher_path.is_none() {
            // Roblox puts accounts in different test channels (each with its own build) and
            // remembers the last account's channel here. Launching an account from another
            // channel then force-updates mid-launch and the join is lost. Pin every launch to
            // production ("" = LIVE) so all accounts share one build.
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                let _ = Command::new("reg")
                    .args([
                        "add", r"HKCU\Software\ROBLOX Corporation\Environments\RobloxPlayer\Channel",
                        "/v", "www.roblox.com", "/t", "REG_SZ", "/d", "", "/f",
                    ])
                    .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                    .status();
            }
            // A running session background-installs its account's channel build and re-points
            // the registry at it, so prefer the LIVE folder when it's on disk.
            let live_exe = live_version
                .map(|v| PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default())
                    .join("Roblox").join("Versions").join(v).join("RobloxPlayerBeta.exe"))
                .filter(|p| p.exists());
            match live_exe.map(Ok).unwrap_or_else(Self::get_roblox_path) {
                Ok(roblox_path) => {
                    log::info!("Found Roblox at: {:?}", roblox_path);
                    let args = direct_args(auth_ticket, game_url, browser_tracker_id);
                    let args: Vec<&str> = args.iter().map(String::as_str).collect();
                    match start_alone(&roblox_path, &args) {
                        Ok(pid) => {
                            log::info!("Launched Roblox (PID: {})", pid);
                            return Ok(pid);
                        }
                        Err(e) => log::warn!("Direct exe spawn failed: {}, falling back to protocol handler", e),
                    }
                }
                Err(e) => log::warn!("Could not find Roblox path: {}, falling back to protocol handler", e),
            }
        }

        // Method 2: Open via OS protocol handler (roblox-player://).
        // When a strap launcher is installed it intercepts this URI, runs its update check,
        // and launches the correct Roblox version. For stock Roblox this is the fallback path.
        #[cfg(target_os = "windows")]
        {
            if let Some(ref strap) = strap_launcher_path {
                log::info!("Launching via strap launcher: {:?}", strap);
            }

            let child = Command::new("cmd")
                .args(["/C", "start", "", &protocol_uri])
                .spawn()
                .map_err(|e| {
                    AppError::Other(format!("Failed to launch Roblox via protocol handler: {}", e))
                })?;

            log::info!("Launched Roblox via protocol handler");
            return Ok(child.id());
        }

        #[cfg(not(target_os = "windows"))]
        {
            Err(AppError::Other(
                "Roblox launching is only supported on Windows".into(),
            ))
        }
    }

    /// Resolve a privateServerLinkCode to an accessCode (UUID).
    /// Returns (access_code, Option<numeric_link_code>) — the numeric linkCode is needed by PlaceLauncher.
    /// Tries multiple methods:
    /// 1. Sharelinks API → privateServerId → private-servers list → accessCode
    /// 2. Game page HTML parsing on www.roblox.com
    /// 3. Game page HTML parsing on web.roblox.com (redirect fallback)
    pub async fn resolve_access_code(
        &self,
        cookie: &str,
        place_id: u64,
        link_code: &str,
    ) -> AppResult<(String, Option<String>)> {
        // Check cache first — another account may have already resolved this
        let cache_key = (place_id, link_code.to_string());
        if let Ok(cache) = ACCESS_CODE_CACHE.lock() {
            if let Some(cached) = cache.get(&cache_key) {
                log::info!("Using cached access code for place_id={}", place_id);
                return Ok(cached.clone());
            }
        }

        let cookie_header = format!(
            ".ROBLOSECURITY={}",
            cookie.trim_start_matches(".ROBLOSECURITY=")
        );

        // Detect code type:
        // - privateServerLinkCode: purely numeric, typically 10-20 digits (e.g. "12345678901234")
        // - share code: alphanumeric hex, typically 16+ chars (e.g. "a1b2c3d4e5f6a7b8")
        // - UUID access code: already resolved (e.g. "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx")
        let is_private_server_link_code = link_code.chars().all(|c| c.is_ascii_digit()) && link_code.len() >= 8;
        let is_uuid = link_code.len() == 36 && link_code.chars().filter(|&c| c == '-').count() == 4;

        // If it's already a UUID, it IS the access code
        if is_uuid {
            log::info!("link_code is already a UUID access code");
            let result = (link_code.to_string(), None);
            if let Ok(mut cache) = ACCESS_CODE_CACHE.lock() {
                cache.insert(cache_key, result.clone());
            }
            return Ok(result);
        }

        log::info!(
            "Resolving access code: place_id={}, type={}",
            place_id,
            if is_private_server_link_code { "privateServerLinkCode" } else { "shareCode" }
        );

        if is_private_server_link_code {
            // Old-format privateServerLinkCode: use HTML parsing (original RAM method)
            // then fall back to sharelinks API
            self.resolve_private_server_link_code(&cookie_header, cookie, place_id, link_code, &cache_key).await
        } else {
            // New-format share code: use sharelinks API with retries
            // HTML parsing won't work for share codes
            self.resolve_share_code(&cookie_header, cookie, place_id, link_code, &cache_key).await
        }
    }

    /// Resolve access code from an old-format privateServerLinkCode (numeric).
    /// Uses HTML parsing first (like original RAM), then sharelinks API as fallback.
    async fn resolve_private_server_link_code(
        &self,
        cookie_header: &str,
        cookie: &str,
        place_id: u64,
        link_code: &str,
        cache_key: &(u64, String),
    ) -> AppResult<(String, Option<String>)> {
        // Try up to 3 attempts
        for attempt in 0..3 {
            if attempt > 0 {
                let delay = 500 * (1 << attempt); // 1000ms, 2000ms
                log::info!("Retry attempt {} after {}ms delay", attempt + 1, delay);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }

            let csrf = match self.get_csrf_token(cookie).await {
                Ok(t) => t,
                Err(e) => {
                    log::warn!("Failed to get CSRF token (attempt {}): {}", attempt + 1, e);
                    continue;
                }
            };

            // For numeric link codes, the numeric_link_code is the link_code itself
            let nlc = Some(link_code.to_string());

            // Method 1: HTML parsing on www.roblox.com (original RAM method)
            match self.parse_access_code_from_page(
                &format!("https://www.roblox.com/games/{}?privateServerLinkCode={}", place_id, link_code),
                cookie_header, &csrf,
            ).await {
                Ok(code) => {
                    log::info!("Resolved via HTML (www)");
                    let result = (code, nlc);
                    if let Ok(mut cache) = ACCESS_CODE_CACHE.lock() {
                        cache.insert(cache_key.clone(), result.clone());
                    }
                    return Ok(result);
                }
                Err(e) => log::warn!("HTML parse (www) attempt {}: {}", attempt + 1, e),
            }

            // Method 2: HTML parsing on web.roblox.com (redirect fallback)
            match self.parse_access_code_from_page(
                &format!("https://web.roblox.com/games/{}?privateServerLinkCode={}", place_id, link_code),
                cookie_header, &csrf,
            ).await {
                Ok(code) => {
                    log::info!("Resolved via HTML (web)");
                    let result = (code, nlc);
                    if let Ok(mut cache) = ACCESS_CODE_CACHE.lock() {
                        cache.insert(cache_key.clone(), result.clone());
                    }
                    return Ok(result);
                }
                Err(e) => log::warn!("HTML parse (web) attempt {}: {}", attempt + 1, e),
            }

            // Method 3: Try sharelinks API as fallback (may work if Roblox maps old codes)
            match self.resolve_via_sharelinks_api(cookie_header, &csrf, place_id, link_code).await {
                Ok(code) => {
                    log::info!("Resolved via sharelinks API (fallback)");
                    let result = (code, nlc);
                    if let Ok(mut cache) = ACCESS_CODE_CACHE.lock() {
                        cache.insert(cache_key.clone(), result.clone());
                    }
                    return Ok(result);
                }
                Err(e) => log::warn!("Sharelinks API (fallback) attempt {}: {}", attempt + 1, e),
            }

            // Check cache — another concurrent call may have populated it
            if let Ok(cache) = ACCESS_CODE_CACHE.lock() {
                if let Some(cached) = cache.get(cache_key) {
                    log::info!("Found cached access code after attempt {}", attempt + 1);
                    return Ok(cached.clone());
                }
            }
        }

        Err(AppError::RobloxApi(
            "Could not resolve access code from privateServerLinkCode. The link may be invalid or expired.".into()
        ))
    }

    /// Resolve access code from a new-format share code (alphanumeric).
    /// Uses sharelinks API exclusively with exponential backoff retries.
    /// Returns (access_code, Option<numeric_link_code>).
    async fn resolve_share_code(
        &self,
        cookie_header: &str,
        cookie: &str,
        place_id: u64,
        link_code: &str,
        cache_key: &(u64, String),
    ) -> AppResult<(String, Option<String>)> {
        let mut last_error = String::new();

        // Try up to 4 attempts with exponential backoff
        for attempt in 0..4 {
            if attempt > 0 {
                let delay = 500 * (1 << attempt); // 1000ms, 2000ms, 4000ms
                log::info!("Share code retry attempt {} after {}ms delay", attempt + 1, delay);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }

            // Fresh CSRF token each attempt
            let csrf = match self.get_csrf_token(cookie).await {
                Ok(t) => t,
                Err(e) => {
                    log::warn!("Failed to get CSRF token (attempt {}): {}", attempt + 1, e);
                    last_error = format!("CSRF token failed: {}", e);
                    continue;
                }
            };

            match self.resolve_via_sharelinks_api_with_status(cookie_header, &csrf, place_id, link_code).await {
                Ok((access_code, numeric_lc)) => {
                    log::info!("Resolved share code via sharelinks API (attempt {})", attempt + 1);
                    let result = (access_code, numeric_lc);
                    if let Ok(mut cache) = ACCESS_CODE_CACHE.lock() {
                        cache.insert(cache_key.clone(), result.clone());
                    }
                    return Ok(result);
                }
                Err((e, retryable)) => {
                    last_error = e.clone();
                    if retryable {
                        log::warn!("Sharelinks API transient failure (attempt {}): {}", attempt + 1, e);
                    } else {
                        log::error!("Sharelinks API permanent failure: {}", e);
                        break; // Don't retry on permanent errors (400, 404)
                    }
                }
            }

            // Check cache — another concurrent call may have populated it
            if let Ok(cache) = ACCESS_CODE_CACHE.lock() {
                if let Some(cached) = cache.get(cache_key) {
                    log::info!("Found cached access code after attempt {}", attempt + 1);
                    return Ok(cached.clone());
                }
            }
        }

        Err(AppError::RobloxApi(format!(
            "Could not resolve share code. Last error: {}. The link may be invalid or expired.", last_error
        )))
    }

    /// Resolve accessCode via the modern sharelinks API.
    /// Returns just the access_code string (used as fallback in resolve_private_server_link_code).
    async fn resolve_via_sharelinks_api(
        &self,
        cookie_header: &str,
        csrf: &str,
        place_id: u64,
        link_code: &str,
    ) -> AppResult<String> {
        match self.resolve_via_sharelinks_api_with_status(cookie_header, csrf, place_id, link_code).await {
            Ok((code, _)) => Ok(code),
            Err((msg, _)) => Err(AppError::RobloxApi(msg)),
        }
    }

    /// The place a private server share code (`share?code=...`) belongs to. The
    /// link itself doesn't say, and Roblox only tells an account that is logged in.
    /// None: the link is invalid or expired.
    pub async fn share_place(&self, cookie: &str, code: &str) -> AppResult<Option<u64>> {
        if let Some(place_id) = SHARED_PLACES.lock().ok().and_then(|known| known.get(code).copied()) {
            return Ok(Some(place_id));
        }
        let cookie_header = format!(".ROBLOSECURITY={}", cookie.trim_start_matches(".ROBLOSECURITY="));
        let mut last_error = String::new();
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(attempt)).await;
            }
            let csrf = self.get_csrf_token(cookie).await?;
            match self.ask_sharelinks(&cookie_header, &csrf, code).await {
                Ok((json, _)) => {
                    let place_id = invited_place(&json);
                    if let (Some(place_id), Ok(mut known)) = (place_id, SHARED_PLACES.lock()) {
                        known.insert(code.to_string(), place_id);
                    }
                    return Ok(place_id);
                }
                Err((e, retryable)) => {
                    last_error = e;
                    if !retryable {
                        break;
                    }
                }
            }
        }
        Err(AppError::RobloxApi(format!("Could not look up the private server link: {}", last_error)))
    }

    /// Ask Roblox about a share code. Returns the answer and the CSRF token that
    /// worked, or Err((message, is_retryable)).
    /// Retries once inline on CSRF 403 (token from response header).
    async fn ask_sharelinks(
        &self,
        cookie_header: &str,
        csrf: &str,
        link_code: &str,
    ) -> Result<(serde_json::Value, String), (String, bool)> {
        let mut token = csrf.to_string();
        for attempt in 0..2 {
            let resp = self
                .client()
                .post("https://apis.roblox.com/sharelinks/v1/resolve-link")
                .header("Cookie", cookie_header)
                .header("x-csrf-token", &token)
                .header("Content-Type", "application/json")
                .header("Origin", "https://www.roblox.com")
                .header("Referer", "https://www.roblox.com/")
                .header("Sec-Fetch-Dest", "empty")
                .header("Sec-Fetch-Mode", "cors")
                .header("Sec-Fetch-Site", "same-site")
                .json(&serde_json::json!({
                    "linkId": link_code,
                    "linkType": "Server"
                }))
                .send()
                .await
                .map_err(|e| (format!("HTTP error: {}", e), true))?;

            let status = resp.status();
            let new_csrf = resp.headers().get("x-csrf-token")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let body = resp.text().await.unwrap_or_default();
            log::info!("Sharelinks API (attempt {}): status={}", attempt + 1, status);

            if status.as_u16() == 403 && attempt == 0 {
                if let Some(fresh) = new_csrf {
                    log::info!("Sharelinks CSRF rejected, retrying with token from response");
                    token = fresh;
                    continue;
                }
                return Err((format!("Forbidden (403): {}", &body[..body.floor_char_boundary(200)]), true));
            }

            // Classify HTTP status for retry logic
            if status.as_u16() == 429 {
                return Err(("Rate limited (429)".into(), true));
            }
            if status.is_server_error() {
                return Err((format!("Server error: {}", status), true));
            }
            if status.as_u16() == 403 {
                return Err((format!("Forbidden (403): {}", &body[..body.floor_char_boundary(200)]), true));
            }
            if status.as_u16() == 400 || status.as_u16() == 404 {
                return Err((format!("Invalid link code ({}): {}", status, &body[..body.floor_char_boundary(200)]), false));
            }
            if !status.is_success() {
                return Err((format!("Unexpected status {}: {}", status, &body[..body.floor_char_boundary(200)]), true));
            }

            return serde_json::from_str(&body)
                .map(|json| (json, token))
                .map_err(|_| ("Invalid JSON response".to_string(), false));
        }
        Err(("Sharelinks: CSRF token rejected after retry".into(), true))
    }

    /// Sharelinks API resolution with retryable error indication.
    /// Returns Ok((access_code, Option<numeric_link_code>)) or Err((message, is_retryable)).
    async fn resolve_via_sharelinks_api_with_status(
        &self,
        cookie_header: &str,
        csrf: &str,
        place_id: u64,
        link_code: &str,
    ) -> Result<(String, Option<String>), (String, bool)> {
        let (json, token) = self.ask_sharelinks(cookie_header, csrf, link_code).await?;

        let invite_data = match invite_data(&json) {
            Some(d) => d,
            None => {
                if let Some(ac) = json.get("accessCode").and_then(|v| v.as_str()) {
                    return Ok((ac.to_string(), None));
                }
                if let Some(lc) = json.get("linkCode").and_then(|v| v.as_str()) {
                    if lc.len() == 36 && lc.chars().filter(|&c| c == '-').count() == 4 {
                        return Ok((lc.to_string(), None));
                    }
                }
                return Err(("No invite data in response".into(), false));
            }
        };

        if let Some(ac) = invite_data.get("accessCode").and_then(|v| v.as_str()) {
            let nlc = invite_data.get("linkCode").and_then(|v| {
                v.as_str().map(|s| s.to_string())
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            }).filter(|s| s.chars().all(|c| c.is_ascii_digit()));
            return Ok((ac.to_string(), nlc));
        }

        if let Some(lc) = invite_data.get("linkCode").and_then(|v| {
            v.as_str().map(|s| s.to_string())
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        }) {
            if lc.len() == 36 && lc.chars().filter(|&c| c == '-').count() == 4 {
                log::info!("Sharelinks returned linkCode as UUID accessCode");
                return Ok((lc, None));
            }
            if !lc.is_empty() {
                log::info!("Sharelinks returned a numeric linkCode, resolving via HTML parsing");
                let numeric_lc = Some(lc.clone());
                let resolved_place_id = invite_data.get("placeId")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(place_id);

                if let Ok(access_code) = self.parse_access_code_from_page(
                    &format!("https://www.roblox.com/games/{}?privateServerLinkCode={}", resolved_place_id, lc),
                    cookie_header, &token,
                ).await {
                    log::info!("Resolved accessCode via HTML from sharelinks linkCode");
                    return Ok((access_code, numeric_lc));
                }
                if let Ok(access_code) = self.parse_access_code_from_page(
                    &format!("https://web.roblox.com/games/{}?privateServerLinkCode={}", resolved_place_id, lc),
                    cookie_header, &token,
                ).await {
                    log::info!("Resolved accessCode via HTML (web) from sharelinks linkCode");
                    return Ok((access_code, numeric_lc));
                }
                log::warn!("HTML parsing failed for sharelinks linkCode");
            }
        }

        let ps_id = invite_data.get("privateServerId")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| ("No privateServerId, accessCode, or linkCode in sharelinks response".to_string(), false))?;

        self.resolve_access_code_by_server_id(cookie_header, &token, place_id, ps_id)
            .await
            .map(|ac| (ac, None))
            .map_err(|e| (format!("Failed to resolve by server ID: {}", e), true))
    }

    /// Fetch accessCode for a private server by its privateServerId.
    async fn resolve_access_code_by_server_id(
        &self,
        cookie_header: &str,
        csrf: &str,
        place_id: u64,
        private_server_id: u64,
    ) -> AppResult<String> {
        // Try private-servers list first
        let resp = self
            .client()
            .get(format!(
                "https://games.roblox.com/v1/games/{}/private-servers?limit=100",
                place_id
            ))
            .header("Cookie", cookie_header)
            .header("x-csrf-token", csrf)
            .header("Referer", "https://www.roblox.com")
            .send()
            .await?;

        let body = resp.text().await.unwrap_or_default();
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(servers) = json.get("data").and_then(|v| v.as_array()) {
                for server in servers {
                    let vid = server.get("vipServerId").and_then(|v| v.as_u64()).unwrap_or(0);
                    if vid == private_server_id {
                        if let Some(ac) = server.get("accessCode").and_then(|v| v.as_str()) {
                            return Ok(ac.to_string());
                        }
                    }
                }
            }
        }

        // Fallback: direct VIP server endpoint
        let resp = self
            .client()
            .get(format!(
                "https://games.roblox.com/v1/vip-servers/{}",
                private_server_id
            ))
            .header("Cookie", cookie_header)
            .header("x-csrf-token", csrf)
            .header("Referer", "https://www.roblox.com")
            .send()
            .await?;

        let body = resp.text().await.unwrap_or_default();
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(ac) = json.get("accessCode").and_then(|v| v.as_str()) {
                return Ok(ac.to_string());
            }
        }

        Err(AppError::RobloxApi(format!(
            "Could not find accessCode for privateServerId={}", private_server_id
        )))
    }

    /// Parse access code from a Roblox game page HTML (legacy method).
    async fn parse_access_code_from_page(
        &self,
        url: &str,
        cookie_header: &str,
        csrf: &str,
    ) -> AppResult<String> {
        let resp = self
            .client()
            .get(url)
            .header("Cookie", cookie_header)
            .header("x-csrf-token", csrf)
            .header("Referer", "https://www.roblox.com/games/4924922222/Brookhaven-RP")
            .send()
            .await?;

        if !resp.status().is_success() {
            return Err(AppError::RobloxApi(format!(
                "Game page returned status: {}", resp.status()
            )));
        }

        let body = resp.text().await?;

        // Pattern 1: Roblox.GameLauncher.joinPrivateGame(placeId, 'UUID')
        let re = r"Roblox\.GameLauncher\.joinPrivateGame\(\d+,\s*'([0-9a-fA-F\-]{36})'";
        if let Some(caps) = regex_lite::Regex::new(re).ok().and_then(|r| r.captures(&body)) {
            if let Some(m) = caps.get(1) {
                return Ok(m.as_str().to_string());
            }
        }

        // Pattern 2: "accessCode":"UUID" in embedded JSON
        let re2 = r#""accessCode"\s*:\s*"([0-9a-fA-F\-]{36})""#;
        if let Some(caps) = regex_lite::Regex::new(re2).ok().and_then(|r| r.captures(&body)) {
            if let Some(m) = caps.get(1) {
                return Ok(m.as_str().to_string());
            }
        }

        Err(AppError::RobloxApi("Access code not found in page HTML".into()))
    }

    /// Launch Roblox to join a share link directly via protocol handler.
    pub fn launch_share_link(share_code: &str) -> AppResult<u32> {
        let uri = format!(
            "roblox://navigation/share_links?type=Server&code={}",
            share_code
        );

        #[cfg(target_os = "windows")]
        {
            let child = Command::new("cmd")
                .args(["/C", "start", "", &uri])
                .spawn()
                .map_err(|e| {
                    AppError::Other(format!("Failed to open share link: {}", e))
                })?;

            return Ok(child.id());
        }

        #[cfg(not(target_os = "windows"))]
        {
            Err(AppError::Other(
                "Roblox launching is only supported on Windows".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn programs_start_with_the_arguments_as_given() {
        let out = std::env::temp_dir().join(format!("ram-start-{}", std::process::id()));
        let cmd = std::path::PathBuf::from(std::env::var("COMSPEC").unwrap());
        let echo = format!("/c,echo,placeId=5^&x=%2F>{}", out.display());
        assert!(start_alone(&cmd, &[&echo]).unwrap() > 0);
        let mut text = String::new();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            text = std::fs::read_to_string(&out).unwrap_or_default();
            if !text.is_empty() { break; }
        }
        let _ = std::fs::remove_file(&out);
        assert_eq!(text.trim(), "placeId=5&x=%2F");
        assert!(start_alone(&cmd, &["two words"]).is_err());
        assert!(start_alone(std::path::Path::new("Z:/no such.exe"), &["x"]).is_err());
    }

    #[test]
    fn a_launch_goes_to_a_game_or_to_the_home_screen() {
        let game = "https://x/P.ashx?request=RequestGame&browserTrackerId=7";
        assert_eq!(direct_args("T", Some(game), 7), ["--app", "-t", "T", "-j", game]);
        assert_eq!(direct_args("T", None, 7), ["--app", "-t", "T", "-b", "7"]);
        assert_eq!(
            protocol_uri("T", Some(game), 7, 5),
            "roblox-player:1+launchmode:play+gameinfo:T+launchtime:5+placelauncherurl:https%3A%2F%2Fx%2FP.ashx%3Frequest%3DRequestGame%26browserTrackerId%3D7+browsertrackerid:7+robloxLocale:en_us+gameLocale:en_us+channel:+LaunchExp:InApp"
        );
        assert_eq!(
            protocol_uri("T", None, 7, 5),
            "roblox-player:1+launchmode:app+gameinfo:T+launchtime:5+browsertrackerid:7+robloxLocale:en_us+gameLocale:en_us+channel:+LaunchExp:InApp"
        );
    }

    #[test]
    fn the_place_of_a_private_server_link() {
        let place = |text: &str| invited_place(&serde_json::from_str(text).unwrap());
        let valid = r#"{"experienceInviteData":null,"privateServerInviteData":{"status":"Valid","universeId":7,"privateServerId":8,"linkCode":"123","placeId":9}}"#;
        assert_eq!(place(valid), Some(9));
        assert_eq!(place(r#"{"privateServerInviteData":{"status":"Expired","placeId":9}}"#), None);
        assert_eq!(place(r#"{"privateServerInviteData":{"status":"Invalid","placeId":0}}"#), None);
        assert_eq!(place(r#"{"privateServerInviteData":null}"#), None);
    }
}

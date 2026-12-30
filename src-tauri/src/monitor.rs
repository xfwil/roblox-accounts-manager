//! Live Monitor Wall (Windows only).
//!
//! - Finds running Roblox clients (`RobloxPlayerBeta.exe` with a visible window).
//! - Maps each one to the RAM account that launched it.
//! - Mirrors their windows into the monitor window with DWM thumbnails, the same
//!   live previews Alt-Tab uses. They are composited by Windows itself: we never
//!   read or touch Roblox's memory, and the cost is close to zero.
//! - Click-to-focus: brings the real Roblox window to the front.
//!
//! Mapping a process to its account, in order:
//!   1. A process we already matched (keyed by pid + creation time, persisted, so
//!      it survives restarting RAM).
//!   2. The `browserTrackerId` in the process command line. Every launch uses a
//!      fresh random id, recorded against the account in `record_launch`.
//!   3. The PID `launch_roblox` returned (exact when the exe was spawned directly).
//!   4. Launch time: the first unclaimed client started shortly after the launch.
//!   5. Roblox's own log: the Player log opened when the client started records
//!      `userid:N` once it joins, matched to the account with that user id.
//!      Covers clients launched outside RAM or by an older RAM.

#![cfg(windows)]

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::core::BOOL;

use crate::commands::TileRect;
use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, RECT, UNICODE_STRING};
use windows::Win32::Graphics::Dwm::{
    DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::System::ProcessStatus::{K32EnumProcesses, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_ACCESS_RIGHTS,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClientRect, GetForegroundWindow, GetWindow,
    GetWindowPlacement, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, SetForegroundWindow, ShowWindow, GW_OWNER, SW_RESTORE, WINDOWPLACEMENT,
};

// ───────────────────────── account ↔ process registry ─────────────────────────

#[derive(Serialize, Deserialize, Default)]
struct Registry {
    /// browserTrackerId → (account id, launched at, epoch ms)
    #[serde(default)]
    trackers: HashMap<u64, (String, u64)>,
    /// "pid:creation_ms" → account id, for clients already matched
    #[serde(default)]
    procs: HashMap<String, String>,
}

struct Pending {
    account_id: String,
    pid: u32,
    at_ms: u64,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::default()));
static PENDING: LazyLock<Mutex<Vec<Pending>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static REGISTRY_PATH: OnceLock<PathBuf> = OnceLock::new();

const TRACKER_TTL_MS: u64 = 3 * 24 * 3600 * 1000;
const PENDING_TTL_MS: u64 = 3 * 60 * 1000;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Load the persisted registry. Call once at startup.
pub fn init(app_data_dir: PathBuf) {
    let path = app_data_dir.join("live_sessions.json");
    if let Ok(data) = std::fs::read_to_string(&path) {
        if let Ok(reg) = serde_json::from_str::<Registry>(&data) {
            *REGISTRY.lock().unwrap() = reg;
        }
    }
    let _ = REGISTRY_PATH.set(path);
}

fn save(reg: &Registry) {
    if let Some(path) = REGISTRY_PATH.get() {
        if let Ok(json) = serde_json::to_string(reg) {
            let _ = std::fs::write(path, json);
        }
    }
}

/// Remember which account a launch belongs to.
pub fn record_launch(account_id: &str, tracker_id: u64, pid: u32) {
    let now = now_ms();
    {
        let mut reg = REGISTRY.lock().unwrap();
        reg.trackers.retain(|_, (_, at)| now.saturating_sub(*at) < TRACKER_TTL_MS);
        reg.trackers.insert(tracker_id, (account_id.to_string(), now));
        save(&reg);
    }
    let mut pending = PENDING.lock().unwrap();
    pending.retain(|p| now.saturating_sub(p.at_ms) < PENDING_TTL_MS);
    pending.push(Pending { account_id: account_id.to_string(), pid, at_ms: now });
}

// ───────────────────────────── process helpers ─────────────────────────────

struct Proc(HANDLE);
impl Drop for Proc {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open_process(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Option<Proc> {
    unsafe { OpenProcess(access, false, pid).ok().map(Proc) }
}

fn image_path(p: &Proc) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn filetime_to_unix_ms(ft: FILETIME) -> u64 {
    let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    // FILETIME counts 100ns since 1601-01-01.
    (ticks / 10_000).saturating_sub(11_644_473_600_000)
}

fn creation_ms(p: &Proc) -> u64 {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe {
        if GetProcessTimes(p.0, &mut c, &mut e, &mut k, &mut u).is_ok() {
            return filetime_to_unix_ms(c);
        }
    }
    0
}

fn working_set_bytes(p: &Proc) -> u64 {
    let mut pmc = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    unsafe {
        if K32GetProcessMemoryInfo(p.0, &mut pmc, pmc.cb).as_bool() {
            return pmc.WorkingSetSize as u64;
        }
    }
    0
}

/// Read a process's command line (Windows 8.1+, needs only
/// PROCESS_QUERY_LIMITED_INFORMATION: no memory reads).
fn command_line(p: &Proc) -> Option<String> {
    unsafe {
        let mut needed = 0u32;
        let _ = NtQueryInformationProcess(p.0, ProcessCommandLineInformation, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 || needed > 1 << 20 {
            return None;
        }
        // u64 backing keeps the UNICODE_STRING header aligned.
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let status = NtQueryInformationProcess(
            p.0,
            ProcessCommandLineInformation,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        );
        if status.is_err() {
            return None;
        }
        let us = &*(buf.as_ptr() as *const UNICODE_STRING);
        if us.Buffer.is_null() || us.Length == 0 {
            return None;
        }
        let chars = std::slice::from_raw_parts(us.Buffer.0, (us.Length / 2) as usize);
        Some(String::from_utf16_lossy(chars))
    }
}

/// Pull the launch's browserTrackerId out of a Roblox command line. Direct
/// launches carry it in the PlaceLauncher URL (`browserTrackerId=N`, maybe
/// URL-encoded); protocol launches also pass it as `-b N`.
fn tracker_from_cmdline(cmd: &str) -> Option<u64> {
    static RE: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
        regex_lite::Regex::new(r"(?i)browsertrackerid(?:=|:|%3d)(\d+)|(?:^|\s)-b\s+(\d+)").unwrap()
    });
    let caps = RE.captures(cmd)?;
    caps.get(1).or_else(|| caps.get(2))?.as_str().parse().ok()
}

/// Whether this command line logs an account in without sending it to a game.
fn opens_home(cmd: &str) -> bool {
    if let Some((_, uri)) = cmd.split_once("roblox-player:") {
        return uri.contains("launchmode:app");
    }
    let has = |flag: &str| cmd.split_whitespace().any(|arg| arg == flag);
    has("-t") && !has("-j")
}

// ───────────────────────────── window discovery ─────────────────────────────

#[derive(Serialize, Clone)]
pub struct LiveInstance {
    pub pid: u32,
    /// Source window handle, as a number (stable while the window lives).
    pub hwnd: i64,
    pub account_id: Option<String>,
    pub mem_mb: u64,
    pub minimized: bool,
    pub started_ms: u64,
    /// Client-area size of the window (0 when minimized).
    pub client_w: i32,
    pub client_h: i32,
}

struct Candidate {
    hwnd: HWND,
    pid: u32,
    area: i64,
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<Candidate>);
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    // Top-level, unowned windows with a title only (skips tooltips and popups).
    if GetWindow(hwnd, GW_OWNER).map(|h| !h.is_invalid()).unwrap_or(false) {
        return BOOL(1);
    }
    if GetWindowTextLengthW(hwnd) == 0 {
        return BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    // Minimized windows sit at -32000 with a tiny rect; size them by their
    // restored placement instead.
    let mut r = RECT::default();
    if IsIconic(hwnd).as_bool() {
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if GetWindowPlacement(hwnd, &mut wp).is_ok() {
            r = wp.rcNormalPosition;
        }
    } else {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    let area = ((r.right - r.left) as i64) * ((r.bottom - r.top) as i64);
    out.push(Candidate { hwnd, pid, area });
    BOOL(1)
}

/// User id of the account logged into the client started at `created_ms`,
/// read from the Roblox Player log that client opened (named with its UTC
/// start time, e.g. `0.750.0_20261209T072613Z_Player_73633_last.log`).
fn user_id_from_logs(created_ms: u64) -> Option<u64> {
    static USERID: LazyLock<regex_lite::Regex> = LazyLock::new(|| regex_lite::Regex::new(r"userid:(\d+)").unwrap());
    let dir = PathBuf::from(std::env::var("LOCALAPPDATA").ok()?).join("Roblox").join("logs");
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.contains("_Player_") || name.contains("CrashHandler") || !name.ends_with(".log") {
            continue;
        }
        let Some(stamp) = name.split('_').nth(1) else { continue };
        let Ok(t) = chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%dT%H%M%SZ") else { continue };
        let log_ms = t.and_utc().timestamp_millis().max(0) as u64;
        // The log opens a moment after the process starts.
        if log_ms + 2_000 < created_ms || log_ms > created_ms + 20_000 {
            continue;
        }
        let gap = log_ms.abs_diff(created_ms);
        if best.as_ref().map(|(g, _)| gap < *g).unwrap_or(true) {
            best = Some((gap, entry.path()));
        }
    }
    let bytes = std::fs::read(best?.1).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    USERID.captures_iter(&text).last()?.get(1)?.as_str().parse().ok()
}

/// Largest visible window of each process that has one.
fn main_windows() -> HashMap<u32, Candidate> {
    let mut cands: Vec<Candidate> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut cands as *mut _ as isize));
    }
    let mut best: HashMap<u32, Candidate> = HashMap::new();
    for c in cands.into_iter().filter(|c| c.area >= 100 * 100) {
        if best.get(&c.pid).is_none_or(|b| b.area < c.area) {
            best.insert(c.pid, c);
        }
    }
    best
}

struct ClientProc {
    pid: u32,
    proc: Proc,
    created: u64,
}

/// Every running Roblox client, oldest first, with or without a window.
fn client_procs() -> Vec<ClientProc> {
    let mut pids = vec![0u32; 4096];
    let mut bytes = 0u32;
    let size = (pids.len() * std::mem::size_of::<u32>()) as u32;
    if !unsafe { K32EnumProcesses(pids.as_mut_ptr(), size, &mut bytes) }.as_bool() {
        return Vec::new();
    }
    pids.truncate(bytes as usize / std::mem::size_of::<u32>());
    let mut procs: Vec<ClientProc> = pids
        .into_iter()
        .filter_map(|pid| {
            let proc = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
            if !image_path(&proc)?.to_ascii_lowercase().ends_with("\\robloxplayerbeta.exe") {
                return None;
            }
            let created = creation_ms(&proc);
            Some(ClientProc { pid, proc, created })
        })
        .collect();
    // Oldest first, so launch-time matching pairs launches and clients in order.
    procs.sort_by_key(|p| p.created);
    procs
}

/// Work out which account each client belongs to. Clients without a window are
/// only matched on hard evidence: launch time and logs could pick a stray
/// background process instead of the real client.
fn identify(
    procs: &[ClientProc],
    windows: &HashMap<u32, Candidate>,
    accounts_by_user: &HashMap<u64, String>,
) -> HashMap<u32, String> {
    let now = now_ms();
    let mut reg = REGISTRY.lock().unwrap();
    let mut pending = PENDING.lock().unwrap();
    pending.retain(|p| now.saturating_sub(p.at_ms) < PENDING_TTL_MS);
    let mut dirty = false;
    let mut live_keys: HashSet<String> = HashSet::new();
    let mut found: HashMap<u32, String> = HashMap::new();

    for ClientProc { pid, proc, created } in procs {
        let (pid, created) = (*pid, *created);
        let key = format!("{}:{}", pid, created);
        live_keys.insert(key.clone());

        let mut account = reg.procs.get(&key).cloned();
        if account.is_none() {
            account = command_line(proc)
                .and_then(|cmd| tracker_from_cmdline(&cmd))
                .and_then(|t| reg.trackers.get(&t).map(|(a, _)| a.clone()));
        }
        if account.is_none() {
            account = pending.iter().find(|x| x.pid == pid).map(|x| x.account_id.clone());
        }
        if account.is_none() && windows.contains_key(&pid) {
            // Client started within [launch - 3s, launch + 2min] of a pending launch.
            account = pending
                .iter()
                .filter(|x| created + 3_000 >= x.at_ms && created <= x.at_ms + PENDING_TTL_MS)
                .min_by_key(|x| x.at_ms)
                .map(|x| x.account_id.clone());
            if account.is_none() && !accounts_by_user.is_empty() {
                account = user_id_from_logs(created).and_then(|uid| accounts_by_user.get(&uid).cloned());
            }
        }
        if let Some(a) = account {
            // An older client of the same account doesn't settle a newer launch.
            pending.retain(|x| x.account_id != a || created + 3_000 < x.at_ms);
            if reg.procs.get(&key) != Some(&a) {
                reg.procs.insert(key, a.clone());
                dirty = true;
            }
            found.insert(pid, a);
        }
    }

    let before = reg.procs.len();
    reg.procs.retain(|k, _| live_keys.contains(k));
    if dirty || reg.procs.len() != before {
        save(&reg);
    }
    found
}

/// Scan for running Roblox windows and map them to accounts. `accounts_by_user`
/// maps Roblox user ids to RAM account ids (for the log fallback); pass an
/// empty map when only the windows matter.
pub fn scan(accounts_by_user: &HashMap<u64, String>) -> Vec<LiveInstance> {
    let mut windows = main_windows();
    let procs = client_procs();
    let mut accounts = identify(&procs, &windows, accounts_by_user);
    procs
        .into_iter()
        .filter_map(|p| {
            let c = windows.remove(&p.pid)?;
            let (client_w, client_h) = client_size(c.hwnd);
            Some(LiveInstance {
                pid: p.pid,
                hwnd: c.hwnd.0 as isize as i64,
                account_id: accounts.remove(&p.pid),
                mem_mb: working_set_bytes(&p.proc) / (1024 * 1024),
                minimized: unsafe { IsIconic(c.hwnd).as_bool() },
                started_ms: p.created,
                client_w,
                client_h,
            })
        })
        .collect()
}

pub struct RunningClient {
    pub pid: u32,
    pub account_id: Option<String>,
    pub has_window: bool,
    /// Started on the home screen, not into a game. It may have joined one since.
    pub opened_home: bool,
    pub mem_mb: u64,
    pub started_ms: u64,
}

/// Every Roblox client, including ones that have no window (yet, or any more).
pub fn clients(accounts_by_user: &HashMap<u64, String>) -> Vec<RunningClient> {
    let windows = main_windows();
    let procs = client_procs();
    let mut accounts = identify(&procs, &windows, accounts_by_user);
    procs
        .into_iter()
        .map(|p| RunningClient {
            pid: p.pid,
            account_id: accounts.remove(&p.pid),
            has_window: windows.contains_key(&p.pid),
            opened_home: command_line(&p.proc).is_some_and(|cmd| opens_home(&cmd)),
            mem_mb: working_set_bytes(&p.proc) / (1024 * 1024),
            started_ms: p.created,
        })
        .collect()
}

// ───────────────────────────── DWM thumbnails ─────────────────────────────

struct Thumb {
    id: isize,
    dest: isize,
}

/// Source window → registered thumbnail.
static THUMBS: LazyLock<Mutex<HashMap<isize, Thumb>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn hwnd_from(v: i64) -> HWND {
    HWND(v as isize as *mut c_void)
}

/// Make the thumbnails on `dest` exactly match `tiles`: register new ones,
/// move existing ones, drop the rest. Each thumbnail keeps the source's aspect
/// ratio, centred in its tile.
pub fn sync_thumbnails(dest_raw: isize, tiles: &[TileRect]) {
    let dest = HWND(dest_raw as *mut c_void);
    let mut thumbs = THUMBS.lock().unwrap();

    let wanted: HashSet<isize> = tiles.iter().map(|t| t.hwnd as isize).collect();
    thumbs.retain(|src, t| {
        let keep = t.dest == dest_raw && wanted.contains(src) && unsafe { IsWindow(Some(hwnd_from(*src as i64))).as_bool() };
        if !keep {
            unsafe {
                let _ = DwmUnregisterThumbnail(t.id);
            }
        }
        keep
    });

    for tile in tiles {
        let src = hwnd_from(tile.hwnd);
        if unsafe { !IsWindow(Some(src)).as_bool() } {
            continue;
        }
        let id = match thumbs.get(&(tile.hwnd as isize)) {
            Some(t) => t.id,
            None => match unsafe { DwmRegisterThumbnail(dest, src) } {
                Ok(id) => {
                    thumbs.insert(tile.hwnd as isize, Thumb { id, dest: dest_raw });
                    id
                }
                Err(e) => {
                    log::warn!("DwmRegisterThumbnail failed for {:?}: {}", src, e);
                    continue;
                }
            },
        };

        // Fill the tile completely (no letterbox bars): crop the source's
        // client area to the tile's aspect ratio, centred.
        let (sw, sh) = client_size(src);
        let mut flags = DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY | DWM_TNP_OPACITY;
        let mut source = RECT::default();
        if sw > 0 && sh > 0 && tile.w > 0 && tile.h > 0 {
            let tile_ratio = tile.w as f64 / tile.h as f64;
            let src_ratio = sw as f64 / sh as f64;
            source = if src_ratio > tile_ratio {
                let cw = (sh as f64 * tile_ratio).round() as i32;
                let x0 = (sw - cw) / 2;
                RECT { left: x0, top: 0, right: x0 + cw, bottom: sh }
            } else {
                let ch = (sw as f64 / tile_ratio).round() as i32;
                let y0 = (sh - ch) / 2;
                RECT { left: 0, top: y0, right: sw, bottom: y0 + ch }
            };
            flags |= DWM_TNP_RECTSOURCE;
        }

        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: flags,
            rcDestination: RECT { left: tile.x, top: tile.y, right: tile.x + tile.w, bottom: tile.y + tile.h },
            rcSource: source,
            opacity: 255,
            fVisible: BOOL(1),
            fSourceClientAreaOnly: BOOL(1),
        };
        unsafe {
            let _ = DwmUpdateThumbnailProperties(id, &props);
        }
    }
}

/// Client-area size of a window, or (0, 0) when minimized or gone.
fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        if IsIconic(hwnd).as_bool() || GetClientRect(hwnd, &mut r).is_err() {
            return (0, 0);
        }
    }
    (r.right - r.left, r.bottom - r.top)
}

/// Drop every thumbnail drawn on `dest` (monitor window closed or hidden).
pub fn clear_thumbnails(dest_raw: isize) {
    let mut thumbs = THUMBS.lock().unwrap();
    thumbs.retain(|_, t| {
        if t.dest == dest_raw {
            unsafe {
                let _ = DwmUnregisterThumbnail(t.id);
            }
            false
        } else {
            true
        }
    });
}

// ───────────────────────────── focus & input ─────────────────────────────

/// Press and release a key (used for the Alt foreground-unlock below).
fn tap_key(vk: VIRTUAL_KEY) {
    unsafe {
        let scan = MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16;
        let make = |up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(&[make(false), make(true)], std::mem::size_of::<INPUT>() as i32);
    }
}

/// Bring a window to the foreground, restoring it if minimized. Windows only
/// lets the foreground process change focus, so when we are not it, a lone
/// Alt tap (the documented "last input" exemption) unlocks the switch.
pub fn focus_window(hwnd_raw: i64) -> bool {
    let hwnd = hwnd_from(hwnd_raw);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = BringWindowToTop(hwnd);
        if SetForegroundWindow(hwnd).as_bool() && GetForegroundWindow() == hwnd {
            return true;
        }
        tap_key(VK_MENU);
        let _ = SetForegroundWindow(hwnd);
        GetForegroundWindow() == hwnd
    }
}

#[cfg(test)]
mod tests {
    use super::{opens_home, tracker_from_cmdline};

    #[test]
    fn knows_a_home_launch_from_a_join() {
        let exe = r#""C:\R\RobloxPlayerBeta.exe""#;
        assert!(opens_home(&format!("{exe} --app -t abc -b 7")));
        assert!(opens_home(&format!("{exe} roblox-player:1+launchmode:app+gameinfo:abc+browsertrackerid:7")));
        assert!(!opens_home(&format!("{exe} --app -t abc -j https://x/PlaceLauncher.ashx?browserTrackerId=7")));
        assert!(!opens_home(&format!("{exe} roblox-player:1+launchmode:play+gameinfo:abc+browsertrackerid:7")));
        // Opened by hand or by Windows: nobody was sent anywhere.
        assert!(!opens_home(&format!("{exe} --launch-to-tray")));
        assert!(!opens_home(exe));
    }

    #[test]
    fn parses_tracker_ids() {
        assert_eq!(
            tracker_from_cmdline(r#""C:\R\RobloxPlayerBeta.exe" --app -t abc -j https://assetgame.roblox.com/game/PlaceLauncher.ashx?request=RequestGame&browserTrackerId=123456&placeId=1"#),
            Some(123456)
        );
        assert_eq!(tracker_from_cmdline("RobloxPlayerBeta.exe -t x -j y -b 987 --launchtime=1"), Some(987));
        assert_eq!(tracker_from_cmdline("placelauncherurl:https%3A%2F%2Fx%3FbrowserTrackerId%3D42%26placeId%3D1"), Some(42));
        assert_eq!(tracker_from_cmdline("RobloxPlayerBeta.exe --launch-to-tray"), None);
    }
}

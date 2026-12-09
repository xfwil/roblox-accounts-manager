//! Live Monitor Wall commands. The work lives in `crate::monitor` (Windows only).

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use crate::error::{AppError, AppResult};
use crate::state::AppState;

#[cfg(windows)]
use crate::monitor;

pub const MONITOR_LABEL: &str = "monitor";

/// A tile rect in the monitor window's client area, in physical pixels.
#[derive(Deserialize, Debug)]
pub struct TileRect {
    pub hwnd: i64,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Serialize)]
pub struct MonitorInstance {
    pub pid: u32,
    pub hwnd: i64,
    pub account_id: Option<String>,
    pub username: Option<String>,
    pub alias: Option<String>,
    pub mem_mb: u64,
    pub minimized: bool,
    pub started_ms: u64,
    pub client_w: i32,
    pub client_h: i32,
}

#[derive(Serialize)]
pub struct MonitorSnapshot {
    pub instances: Vec<MonitorInstance>,
}

#[cfg(not(windows))]
fn windows_only<T>() -> AppResult<T> {
    Err(AppError::Other("The live monitor is only available on Windows".into()))
}

fn monitor_hwnd(app: &AppHandle) -> AppResult<isize> {
    let win = app
        .get_webview_window(MONITOR_LABEL)
        .ok_or_else(|| AppError::Other("Live monitor window is not open".into()))?;
    #[cfg(windows)]
    {
        win.hwnd().map(|h| h.0 as isize).map_err(|e| AppError::Other(e.to_string()))
    }
    #[cfg(not(windows))]
    {
        let _ = win;
        windows_only()
    }
}

/// Open (or focus) the Live Monitor window.
#[tauri::command]
pub async fn open_monitor_window(app: AppHandle) -> AppResult<()> {
    if let Some(win) = app.get_webview_window(MONITOR_LABEL) {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return Ok(());
    }
    let win = WebviewWindowBuilder::new(&app, MONITOR_LABEL, WebviewUrl::App("index.html".into()))
        .title("RAM — Live Monitor")
        .inner_size(1440.0, 860.0)
        .min_inner_size(640.0, 420.0)
        .center()
        .build()
        .map_err(|e| AppError::Other(format!("Could not open the live monitor: {}", e)))?;

    // Thumbnails die with the window; forget them so a reopened wall re-registers.
    #[cfg(windows)]
    {
        let raw = win.hwnd().map(|h| h.0 as isize).unwrap_or(0);
        win.on_window_event(move |event| {
            if let WindowEvent::Destroyed = event {
                monitor::clear_thumbnails(raw);
            }
        });
    }
    #[cfg(not(windows))]
    let _ = (win, WindowEvent::Destroyed);
    Ok(())
}

/// Running Roblox clients, each mapped to its account when known.
#[tauri::command]
pub async fn monitor_list(state: State<'_, AppState>) -> AppResult<MonitorSnapshot> {
    #[cfg(windows)]
    {
        let accounts = {
            let store = state.store.lock().map_err(|e| AppError::Other(format!("Lock poisoned: {}", e)))?;
            store.list_accounts()
        };
        let by_user: std::collections::HashMap<u64, String> = accounts
            .iter()
            .filter_map(|a| a.user_id.map(|uid| (uid, a.id.to_string())))
            .collect();
        let live = tauri::async_runtime::spawn_blocking(move || monitor::scan(&by_user))
            .await
            .map_err(|e| AppError::Other(e.to_string()))?;
        let instances = live
            .into_iter()
            .map(|i| {
                let acc = i.account_id.as_ref().and_then(|id| accounts.iter().find(|a| a.id.to_string() == *id));
                MonitorInstance {
                    pid: i.pid,
                    hwnd: i.hwnd,
                    username: acc.map(|a| a.username.clone()),
                    alias: acc.and_then(|a| a.alias.clone()).filter(|s| !s.trim().is_empty()),
                    account_id: i.account_id,
                    mem_mb: i.mem_mb,
                    minimized: i.minimized,
                    started_ms: i.started_ms,
                    client_w: i.client_w,
                    client_h: i.client_h,
                }
            })
            .collect();
        Ok(MonitorSnapshot { instances })
    }
    #[cfg(not(windows))]
    {
        let _ = state;
        windows_only()
    }
}

/// Place the live thumbnails. `tiles` are in the monitor window's client area,
/// in physical pixels; an empty list hides them all.
#[tauri::command]
pub async fn monitor_sync(app: AppHandle, tiles: Vec<TileRect>) -> AppResult<()> {
    let dest = monitor_hwnd(&app)?;
    #[cfg(windows)]
    monitor::sync_thumbnails(dest, &tiles);
    #[cfg(not(windows))]
    let _ = (dest, tiles);
    Ok(())
}

/// Bring a Roblox window to the front.
#[tauri::command]
pub async fn monitor_focus(hwnd: i64) -> AppResult<bool> {
    #[cfg(windows)]
    {
        Ok(monitor::focus_window(hwnd))
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        windows_only()
    }
}

/// Keep the monitor window above other windows.
#[tauri::command]
pub async fn monitor_set_pin(app: AppHandle, pinned: bool) -> AppResult<()> {
    let win = app.get_webview_window(MONITOR_LABEL).ok_or_else(|| AppError::Other("Live monitor window is not open".into()))?;
    win.set_always_on_top(pinned).map_err(|e| AppError::Other(e.to_string()))
}

#[tauri::command]
pub async fn monitor_set_fullscreen(app: AppHandle, fullscreen: bool) -> AppResult<()> {
    let win = app.get_webview_window(MONITOR_LABEL).ok_or_else(|| AppError::Other("Live monitor window is not open".into()))?;
    win.set_fullscreen(fullscreen).map_err(|e| AppError::Other(e.to_string()))
}

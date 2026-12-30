#[cfg(windows)]
mod capture;
mod commands;
mod crypto;
mod error;
mod join;
mod local_auth;
mod models;
#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod multi_roblox;
mod nexus;
mod roblox;
mod sessions;
mod state;
mod storage;
mod webapi;
mod window_size;

use commands::{AppSettings, SettingsPath};
use state::AppState;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, RunEvent, WebviewWindowBuilder};
use tauri_plugin_notification::NotificationExt;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Must come first. With RAM living in the tray, opening it again has to
        // show the running one: two copies would overwrite each other's accounts.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            // Always enable logging (both debug and release) — writes to app log dir
            app.handle().plugin(
                tauri_plugin_log::Builder::default()
                    .level(log::LevelFilter::Info)
                    .build(),
            )?;

            // Initialize data directory
            let app_data_dir = app
                .path()
                .app_data_dir()
                .expect("Failed to get app data directory");
            std::fs::create_dir_all(&app_data_dir)
                .expect("Failed to create app data directory");

            // Generate or load encryption key
            let key_path = app_data_dir.join("key.bin");
            let encryption_key = if key_path.exists() {
                let key_bytes = std::fs::read(&key_path)
                    .expect("Failed to read encryption key");
                let mut key = [0u8; 32];
                key.copy_from_slice(&key_bytes[..32]);
                key
            } else {
                let key = crypto::generate_key();
                std::fs::write(&key_path, &key)
                    .expect("Failed to write encryption key");
                key
            };

            // Initialize account store (shared via Arc for web API + Nexus)
            let store = storage::AccountStore::new(app_data_dir.clone(), encryption_key)
                .expect("Failed to initialize account store");
            let store = Arc::new(Mutex::new(store));

            // Load settings
            let settings_path = app_data_dir.join("settings.json");
            let settings = AppSettings::load(&settings_path);

            // Live monitor: load the account <-> Roblox client registry
            #[cfg(windows)]
            monitor::init(app_data_dir.clone());

            // Manage settings path
            app.manage(SettingsPath(settings_path));

            // Manage join data path (presets + recent history)
            let join_data_path = app_data_dir.join("join_data.json");
            app.manage(commands::JoinDataPath(join_data_path));


            // Acquire Roblox singleton mutex for multi-instance support.
            // We intentionally never release this — it must be held for the app's lifetime.
            #[cfg(target_os = "windows")]
            {
                let _ = multi_roblox::ensure();
            }

            // Manage app state
            app.manage(join::LastJoins::load(&app_data_dir));
            app.manage(AppState {
                store: store.clone(),
                roblox: roblox::RobloxClient::new(),
                join_throttle: std::sync::Arc::new(tokio::sync::Mutex::new(
                    state::JoinThrottle::new(),
                )),
            });

            // Local servers for other programs on this PC. Without a token there is
            // no way to tell who is asking, so they stay off.
            match local_auth::LocalAuth::load_or_create(&app_data_dir) {
                Ok(auth) => {
                    let auth = Arc::new(auth);
                    if settings.api_port > 0 {
                        let api = webapi::start_web_api(app.handle().clone(), auth.clone(), settings.api_port);
                        tauri::async_runtime::spawn(api);
                    }
                    if settings.nexus_port > 0 {
                        tauri::async_runtime::spawn(nexus::start_nexus(store, auth, settings.nexus_port));
                    }
                }
                Err(e) => log::error!("Web API and Nexus are off, could not save the API token: {}", e),
            }

            // Set up system tray
            setup_tray(app)?;

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Account CRUD
            commands::list_accounts,
            commands::get_account,
            commands::add_account,
            commands::remove_account,
            commands::update_account,
            commands::refresh_account,
            commands::check_unlock,
            commands::check_captcha,
            commands::reorder_accounts,
            commands::get_groups,
            commands::set_alias,
            commands::edit_account_groups,
            commands::create_group,
            commands::rename_group,
            commands::delete_group,
            commands::get_account_count,
            // Game launching & servers
            commands::join_game,
            commands::open_home,
            commands::get_servers,
            commands::get_game_details,
            commands::get_roblox_path,
            commands::resolve_private_server,
            commands::resolve_share_link,
            // Account utilities
            commands::change_password,
            commands::change_email,
            commands::get_privacy_settings,
            commands::set_account_description,
            commands::set_display_name,
            commands::get_gender,
            commands::get_birthdate,
            // Import/Export
            commands::import_cookies,
            commands::import_user_pass_cookie,
            commands::import_json,
            commands::export_accounts,
            commands::get_account_cookie,
            commands::update_account_cookie,
            // Settings
            commands::get_settings,
            commands::save_settings,
            commands::get_themes,
            // Presets & Recent History
            commands::get_recent_place_ids,
            commands::get_recent_ps_links,
            commands::add_recent_place_id,
            commands::add_recent_ps_link,
            commands::remove_recent_place_id,
            commands::remove_recent_ps_link,
            commands::get_presets,
            commands::add_preset,
            commands::update_preset,
            commands::remove_preset,
            // Login & Browser
            commands::open_login_window,
            commands::open_browser,
            commands::start_bulk_login,
            commands::cancel_bulk_login,
            commands::focus_bulk_window,
            // Presence
            commands::get_account_presences,
            commands::get_single_presence,
            // Legacy import
            commands::import_legacy_accounts,
            // Live monitor wall
            commands::open_monitor_window,
            commands::monitor_list,
            commands::monitor_sync,
            commands::monitor_focus,
            commands::monitor_set_pin,
            commands::monitor_set_fullscreen,

        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| {
            // `code` is only set by an explicit exit (tray > Quit).
            if let RunEvent::ExitRequested { code: None, api, .. } = event {
                if AppSettings::load(&app.state::<SettingsPath>().0).close_to_tray {
                    api.prevent_exit();
                    tell_still_running(app);
                }
            }
        });
}

/// Show the main window. It is destroyed when closed, which frees the memory its
/// web view used, so it usually has to be built again.
fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    // Building a window inside an event handler deadlocks on Windows.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let built = match app.config().app.windows.first() {
            Some(config) => WebviewWindowBuilder::from_config(&app, config).and_then(|b| b.build()),
            None => return,
        };
        match built {
            Ok(window) => {
                let _ = window.set_focus();
            }
            Err(e) => log::error!("Could not open the main window: {}", e),
        }
    });
}

/// Once per run: closing the window used to quit RAM.
fn tell_still_running(app: &AppHandle) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !TOLD.swap(true, Ordering::Relaxed) {
        let _ = app
            .notification()
            .builder()
            .title("RAM is still running")
            .body("Right-click the tray icon to open it again or quit.")
            .show();
    }
}

fn setup_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::menu::{MenuBuilder, MenuItemBuilder};
    use tauri::tray::TrayIconBuilder;

    let show = MenuItemBuilder::with_id("show", "Show Window").build(app)?;
    let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;

    let menu = MenuBuilder::new(app)
        .item(&show)
        .separator()
        .item(&quit)
        .build()?;

    let _tray = TrayIconBuilder::new()
        .icon(app.default_window_icon().cloned().unwrap())
        .menu(&menu)
        .tooltip("Roblox Account Manager")
        .on_menu_event(|app, event| {
            match event.id().as_ref() {
                "show" => show_main(app),
                "quit" => {
                    app.exit(0);
                }
                _ => {}
            }
        })
        .build(app)?;

    Ok(())
}


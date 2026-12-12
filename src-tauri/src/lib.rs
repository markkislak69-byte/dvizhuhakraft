pub mod admin;
pub mod anticheat;
pub mod assets;
pub mod auth;
pub mod launch;
pub mod launcher;
pub mod manifest;
pub mod mods;
pub mod oauth;
pub mod ui;
pub mod ui_logic;
mod presence;
mod paths;
pub mod runtime;
mod state;
pub mod util;
pub mod version;

use tauri::Manager;

#[tauri::command]
fn dv_debug(app: tauri::AppHandle, msg: String) {
    ui::debug_log(&app, &msg);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // A second launch (e.g. the browser's OAuth redirect opening the app)
            // only brings the launcher forward; argv carries the callback URL.
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.set_focus();
            }
            let _ = argv;
        }))
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(|window, event| {
            // Closing the launcher hides it instead of quitting, so the running game
            // is unaffected and the app can be reopened from the Dock / taskbar.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .manage(state::AppState::default())
        .invoke_handler(tauri::generate_handler![
            launcher::get_versions,
            launcher::get_settings,
            launcher::set_settings,
            launcher::system_info,
            launcher::install_loader,
            launcher::prepare_version,
            launcher::loader_installed,
            launcher::launch,
            launcher::open_folder,
            launcher::skin_status,
            launcher::choose_skin,
            launcher::reset_skin,
            launcher::window_action,
            launcher::drag_lock,
            launcher::mc_login_start,
            launcher::mc_login_poll,
            launcher::mc_account,
            launcher::mc_logout,
            ui_logic::boot,
            ui_logic::ui_event,
            ui_logic::win_action,
            mods::list_mods,
            mods::mods_dir_path,
            mods::import_mods,
            mods::import_mod_file,
            mods::remove_mod,
            mods::remove_all_mods,
            mods::open_mods_folder,
            mods::curseforge_status,
            mods::curseforge_search,
            mods::curseforge_install,
            mods::set_curseforge_key,
            dv_debug,
            presence::rpc_set_activity,
            presence::rpc_clear,
            admin::admin_status,
            admin::admin_bind_self,
            admin::lock_mode_mods,
        ])
        .on_page_load(|webview, payload| {
            // Everything on the page is driven by Rust, so the shim and the click
            // bindings must be injected after each page load (first load, reloads).
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                // Only the launcher window: a second hidden window would also
                // receive shortcut keystrokes (Escape), and typing in it while
                // playing could make Minecraft lose keyboard focus.
                if webview.label() == "main" {
                    ui_logic::boot(webview.app_handle().clone());
                }
            }
        })
        .setup(|app| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

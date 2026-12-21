// SPDX-License-Identifier: GPL-3.0-or-later
mod commands;
mod config;
pub mod crypto;
pub mod local;
pub mod locks;
mod manifest;
pub mod s3;
pub mod sync;
pub mod telemetry;
pub mod workspace;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;

use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    Emitter, Manager, WindowEvent,
};

use commands::AppState;

/// Set once the tray icon exists. Without it, a hidden window has no way back.
static TRAY_READY: AtomicBool = AtomicBool::new(false);

/// Whether the window's close button hides the window instead of quitting.
/// Never on Linux: a tray that builds can still be invisible (GNOME without
/// the AppIndicator extension), and a hidden window there is lost for good.
fn hide_on_close(tray_ready: bool) -> bool {
    tray_ready && !cfg!(target_os = "linux")
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _sentry_guard = telemetry::init_if_enabled();

    tauri::Builder::default()
        // Registered first, as the plugin requires: a second launch shows
        // the running window instead of starting a second engine.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_window_state::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .manage(AppState {
            engine: Arc::new(RwLock::new(None)),
            batch_cancel: Arc::new(std::sync::Mutex::new(None)),
        })
        .setup(|app| {
            // Native macOS menu bar — gives us the standard App/Edit/View/
            // Window menus, which is the only way Cmd+C / Cmd+V / Cmd+A /
            // Cmd+Z work reliably inside Tauri's webview text inputs on
            // macOS. Without this, the menu bar is empty and users hit
            // dead-key shortcuts.
            #[cfg(target_os = "macos")]
            {
                let default_menu = Menu::default(app.handle())?;
                app.set_menu(default_menu)?;
            }

            // System tray. Right-click opens the menu; left-click toggles the
            // window visibility. The menu is intentionally minimal in v1; a
            // future iteration can populate "Check in: <file>" entries from
            // the frontend's locked-by-you list.
            let header = MenuItem::with_id(app, "header", "Kerveros", false, None::<&str>)?;
            let show = MenuItem::with_id(app, "show", "Show window", true, None::<&str>)?;
            let hide = MenuItem::with_id(app, "hide", "Hide window", true, None::<&str>)?;
            let refresh =
                MenuItem::with_id(app, "refresh", "Refresh files", true, Some("CmdOrCtrl+R"))?;
            // No accelerator on the tray Quit — Cmd+Q is owned by the macOS
            // app menu (registered via `Menu::default` below) so duplicate
            // registration would conflict.
            let quit = MenuItem::with_id(app, "quit", "Quit Kerveros", true, None::<&str>)?;
            let separator_a = PredefinedMenuItem::separator(app)?;
            let separator_b = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(
                app,
                &[
                    &header,
                    &separator_a,
                    &show,
                    &hide,
                    &refresh,
                    &separator_b,
                    &quit,
                ],
            )?;

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .tooltip("Kerveros")
                .menu(&menu)
                .show_menu_on_left_click(false);
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let tray = tray_builder
                .on_menu_event(|app, event| {
                    let id = event.id().as_ref().to_string();
                    if id == "show" {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    } else if id == "hide" {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.hide();
                        }
                    } else if id == "refresh" {
                        let _ = app.emit("tray_refresh", ());
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    } else if id == "quit" {
                        app.exit(0);
                    } else if let Some(file_id) = id.strip_prefix("checkin:") {
                        let _ = app.emit("tray_checkin", file_id.to_string());
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                })
                .on_tray_icon_event(|tray: &tauri::tray::TrayIcon, event| {
                    if let tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        button_state: tauri::tray::MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(w) = app.get_webview_window("main") {
                            if w.is_visible().unwrap_or(false) {
                                let _ = w.hide();
                            } else {
                                let _ = w.show();
                                let _ = w.unminimize();
                                let _ = w.set_focus();
                            }
                        }
                    }
                })
                .build(app);
            // No tray (Linux without an AppIndicator library): run without
            // one instead of failing to start.
            match tray {
                Ok(_) => TRAY_READY.store(true, Ordering::SeqCst),
                Err(e) => eprintln!("[kerveros] no system tray: {e}"),
            }
            Ok(())
        })
        // Red-X close on macOS (and Cmd+W) should hide the window so the tray
        // icon can bring it back, instead of destroying the only window and
        // stranding the app with no UI. The JS-side `onCloseRequested` was
        // racing because it awaited `window.confirm` after Tauri had already
        // committed to closing — moving the policy to Rust is synchronous and
        // unambiguous. Locks are TTL-based and survive a quit, so we don't
        // need a "you have files checked out" warning on every close.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" && hide_on_close(TRAY_READY.load(Ordering::SeqCst)) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::setup_bucket,
            commands::list_files,
            commands::upload_file,
            commands::upload_folder,
            commands::upload_files_batch,
            commands::cancel_upload,
            commands::garbage_collect,
            commands::cleanup_stale_locks,
            commands::checkout_file,
            commands::checkin_file,
            commands::delete_file,
            commands::force_unlock_file,
            commands::cancel_checkout_file,
            commands::download_copy_file,
            commands::backup_all,
            commands::get_file_history,
            commands::load_saved_config,
            commands::load_saved_passphrase,
            commands::check_file_modified,
            commands::check_modified_files,
            commands::list_folders,
            commands::move_file,
            commands::export_invite,
            commands::parse_invite,
            commands::test_connection,
            commands::disconnect,
            commands::reveal_file,
            commands::accept_current_manifest,
            commands::update_config,
            commands::get_current_config,
            commands::get_telemetry,
            commands::set_telemetry,
            commands::update_tray_menu,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            // macOS dock-icon click when the window is hidden — standard Mac
            // pattern is to reopen the existing window. Tauri fires
            // RunEvent::Reopen for this; `has_visible_windows` is false when
            // the user has closed all our windows (i.e. clicked X earlier).
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen {
                has_visible_windows,
                ..
            } = event
            {
                if !has_visible_windows {
                    if let Some(w) = app_handle.get_webview_window("main") {
                        let _ = w.show();
                        let _ = w.unminimize();
                        let _ = w.set_focus();
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = app_handle;
                let _ = event;
            }
        });
}

#[cfg(test)]
mod tests {
    use super::hide_on_close;

    #[test]
    fn close_hides_only_with_a_tray_and_never_on_linux() {
        assert!(!hide_on_close(false));
        assert_eq!(hide_on_close(true), !cfg!(target_os = "linux"));
    }
}

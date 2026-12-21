// SPDX-License-Identifier: GPL-3.0-or-later
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::sync::RwLock;

use crate::config::{self, SavedConfig};
use crate::locks::{LockHistoryEntry, LockType};
use crate::s3::{BucketConfig, Capabilities, S3Client};
use crate::sync::{
    cancel_batch, BackupReport, CancelHandle, CheckoutResult, FileInfo, SyncConfig, SyncEngine,
};
use crate::workspace;

// ---------------------------------------------------------------------------
// AppState
// ---------------------------------------------------------------------------

/// The shared engine handle. RwLock (not Mutex) so commands that only need
/// `&self` (the common case) can run concurrently — without this, a long
/// upload_files_batch would block list_files, cancel_upload, and every other
/// IPC for the duration of the batch (cancel button effectively a no-op).
/// Writes (setup, disconnect, update_config) take the write lock briefly.
pub struct AppState {
    pub engine: Arc<RwLock<Option<SyncEngine>>>,
    /// Cancel flag of the running batch, outside the engine lock so Cancel
    /// works even while a writer waits for that lock.
    pub batch_cancel: CancelHandle,
}

/// Display names are counted in characters, not bytes: a Greek name of 29
/// letters is 55 bytes.
fn validate_display_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Display name cannot be empty.".to_string());
    }
    if trimmed.chars().count() > 50 {
        return Err("Display name is too long (max 50 characters).".to_string());
    }
    Ok(trimmed.to_string())
}

/// Plain-language note when the provider does not enforce conditional
/// writes, or None when it does.
fn capability_warning(caps: Capabilities) -> Option<String> {
    if !caps.if_none_match {
        Some(
            "This storage provider ignores conditional writes (If-None-Match). Kerveros still \
             works, but it cannot fully stop two people from taking the same file at the same \
             moment. A provider with conditional writes gives safe locking."
                .to_string(),
        )
    } else if !caps.if_match {
        Some(
            "This storage provider ignores If-Match. Kerveros still works, but two changes to \
             the file list at the same moment are less well protected."
                .to_string(),
        )
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// SetupParams
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SetupParams {
    pub endpoint: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub region: String,
    pub passphrase: String,
    pub display_name: String,
    pub default_lock_type: String,
    pub default_ttl_hours: i64,
    pub workspace_dir: Option<String>,
}

// ---------------------------------------------------------------------------
// Helper: get a locked engine reference or return an error
// ---------------------------------------------------------------------------

fn parse_lock_type(s: Option<String>) -> LockType {
    match s.as_deref() {
        Some("indefinite") => LockType::Indefinite,
        _ => LockType::Timed,
    }
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn setup_bucket(state: State<'_, AppState>, params: SetupParams) -> Result<(), String> {
    let display_name = validate_display_name(&params.display_name)?;
    let existing = config::load_config().ok().flatten();

    let passphrase = params.passphrase.clone();
    let bucket_config = BucketConfig {
        endpoint: params.endpoint.clone(),
        bucket: params.bucket.clone(),
        access_key: params.access_key.clone(),
        secret_key: params.secret_key.clone(),
        region: params.region.clone(),
    };
    let s3 = S3Client::new(bucket_config).map_err(|e| e.to_string())?;

    // Test the connection and probe conditional-write support. The result
    // stays in the client.
    let caps = s3.test_connection().await.map_err(|e| e.to_string())?;
    if let Some(warning) = capability_warning(caps) {
        eprintln!("[kerveros] {}", warning);
    }

    // Wrap in Zeroizing so the key is wiped on any early return / error path
    let mut master_key = workspace::open_workspace(&s3, &passphrase).await?;

    // The Settings range. Auto-connect sends the saved value, so an old or
    // hand-edited config is brought into range, not refused.
    let default_ttl_hours = params
        .default_ttl_hours
        .clamp(crate::locks::MIN_TTL_HOURS, crate::locks::MAX_TTL_HOURS);

    let same_workspace = existing
        .as_ref()
        .is_some_and(|c| c.bucket == params.bucket && c.endpoint == params.endpoint);
    let local_cache_dir = match params.workspace_dir.as_deref().map(str::trim) {
        Some(dir) if !dir.is_empty() => {
            crate::local::resolve_workspace_dir(dir, dirs::home_dir().as_deref())?
        }
        _ => {
            let legacy = existing.as_ref().is_some_and(|c| {
                same_workspace
                    && c.workspace_dir
                        .as_deref()
                        .is_none_or(|d| d.trim().is_empty())
            });
            if legacy {
                config::legacy_workspace_dir().map_err(|e| e.to_string())?
            } else {
                config::default_workspace_dir().map_err(|e| e.to_string())?
            }
        }
    };
    let install_id = existing
        .as_ref()
        .and_then(|c| c.install_id.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    let saved = SavedConfig {
        endpoint: params.endpoint.clone(),
        bucket: params.bucket.clone(),
        access_key: params.access_key.clone(),
        secret_key: params.secret_key.clone(),
        region: params.region.clone(),
        display_name: display_name.clone(),
        default_lock_type: params.default_lock_type.clone(),
        default_ttl_hours,
        workspace_dir: Some(local_cache_dir.to_string_lossy().to_string()),
        install_id: Some(install_id.clone()),
    };

    // ~/.kerveros: the rollback marks stay when the workspace folder changes.
    let state_dir = crate::config::config_path()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .ok_or_else(|| "Could not find your home folder.".to_string())?;
    let config = SyncConfig {
        display_name,
        owner_id: install_id,
        default_lock_type: parse_lock_type(Some(params.default_lock_type)),
        default_ttl_hours,
        local_cache_dir,
        state_dir,
    };

    // Move the key out of the Zeroizing wrapper into the engine (engine owns it now)
    let key_copy = *master_key;
    use zeroize::Zeroize;
    master_key.zeroize();

    let engine =
        SyncEngine::new(s3, key_copy, config).with_cancel_handle(Arc::clone(&state.batch_cancel));
    engine.pin_legacy_records().await;

    let mut guard = state.engine.write().await;
    *guard = Some(engine);
    drop(guard);

    // Persist config (everything except the passphrase) to disk
    config::save_config(&saved).map_err(|e| e.to_string())?;

    // Store the passphrase in the OS keychain
    config::save_passphrase(&saved.bucket, &passphrase).map_err(|e| e.to_string())?;

    Ok(())
}

/// F1: accept the bucket's current file list after a deliberate restore of
/// an older copy.
#[tauri::command]
pub async fn accept_current_manifest(state: State<'_, AppState>) -> Result<(), String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .accept_current_manifest()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_files(state: State<'_, AppState>) -> Result<Vec<FileInfo>, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine.list_files().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn upload_file(
    state: State<'_, AppState>,
    file_path: String,
    folder: Option<String>,
) -> Result<String, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .upload_file(Path::new(&file_path), folder.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn upload_folder(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    folder_path: String,
    recursive: Option<bool>,
    target_folder: Option<String>,
) -> Result<Vec<String>, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .upload_folder(
            Path::new(&folder_path),
            recursive.unwrap_or(true),
            target_folder.as_deref(),
            Some(&app),
        )
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn upload_files_batch(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    file_paths: Vec<String>,
    folder: Option<String>,
) -> Result<Vec<String>, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    let paths: Vec<std::path::PathBuf> = file_paths
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect();
    engine
        .upload_files_batch(paths, folder.as_deref(), Some(&app))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn cancel_upload(state: State<'_, AppState>) -> Result<(), String> {
    cancel_batch(&state.batch_cancel);
    Ok(())
}

#[tauri::command]
pub async fn cleanup_stale_locks(
    state: State<'_, AppState>,
    max_indefinite_age_days: Option<i64>,
    max_expired_grace_hours: Option<i64>,
) -> Result<u32, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    let max_indef = max_indefinite_age_days.unwrap_or(30);
    let max_grace = max_expired_grace_hours.unwrap_or(24);
    engine
        .cleanup_stale_locks(max_indef, max_grace)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn garbage_collect(state: State<'_, AppState>) -> Result<u32, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine.garbage_collect().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn checkout_file(
    state: State<'_, AppState>,
    file_id: String,
    lock_type: Option<String>,
) -> Result<CheckoutResult, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    // No lock type from the UI means the user's default from Settings.
    let lt = lock_type.map(|s| parse_lock_type(Some(s)));
    engine
        .checkout(&file_id, lt)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
/// Returns the file's id after the check-in (a new version gets a new id).
pub async fn checkin_file(
    state: State<'_, AppState>,
    file_id: String,
) -> Result<crate::sync::CheckinResult, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .checkin_detailed(&file_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_file(state: State<'_, AppState>, file_id: String) -> Result<(), String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .delete_file(&file_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn force_unlock_file(
    state: State<'_, AppState>,
    file_id: String,
    reason: String,
) -> Result<(), String> {
    // Sanitize reason: strip newlines (breaks JSONL), cap at 200 chars
    let sanitized_reason: String = reason
        .chars()
        .filter(|c| *c != '\n' && *c != '\r')
        .take(200)
        .collect();

    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .force_unlock(&file_id, &sanitized_reason)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn cancel_checkout_file(
    state: State<'_, AppState>,
    file_id: String,
) -> Result<Option<String>, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    // Some(path): a changed local file was kept, not deleted.
    engine
        .cancel_checkout(&file_id)
        .await
        .map(|kept| kept.map(|p| p.to_string_lossy().into_owned()))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn download_copy_file(
    state: State<'_, AppState>,
    file_id: String,
) -> Result<String, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .download_copy(&file_id)
        .await
        .map(|p| p.to_string_lossy().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn backup_all(
    state: State<'_, AppState>,
    backup_dir: String,
) -> Result<BackupReport, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .backup_all(Path::new(&backup_dir))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_file_history(
    state: State<'_, AppState>,
    file_id: String,
) -> Result<Vec<LockHistoryEntry>, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .get_lock_history(&file_id)
        .await
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Config / keychain commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn load_saved_config() -> Result<Option<SavedConfig>, String> {
    saved_connection()
}

/// The saved config, or None when there is none or it was forgotten.
fn saved_connection() -> Result<Option<SavedConfig>, String> {
    Ok(config::load_config()
        .map_err(|e| e.to_string())?
        .filter(SavedConfig::has_connection))
}

#[tauri::command]
pub async fn load_saved_passphrase(bucket: String) -> Result<Option<String>, String> {
    config::load_passphrase(&bucket).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn check_file_modified(
    state: State<'_, AppState>,
    file_id: String,
) -> Result<bool, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .is_locally_modified(&file_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn check_modified_files(
    state: State<'_, AppState>,
    file_ids: Vec<String>,
) -> Result<Vec<String>, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .check_modified_files(&file_ids)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_folders(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine.list_folders().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn move_file(
    state: State<'_, AppState>,
    file_id: String,
    new_folder: String,
) -> Result<(), String> {
    let guard = state.engine.read().await;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?;
    engine
        .move_file(&file_id, &new_folder)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn update_config(
    state: State<'_, AppState>,
    display_name: Option<String>,
    default_lock_type: Option<String>,
    default_ttl_hours: Option<i64>,
    workspace_dir: Option<String>,
) -> Result<(), String> {
    // Load the current saved config from disk so we can merge changes
    let mut saved = config::load_config()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "No saved config found. Connect to a bucket first.".to_string())?;

    let display_name = display_name
        .as_deref()
        .map(validate_display_name)
        .transpose()?;
    if let Some(ttl) = default_ttl_hours {
        if !(crate::locks::MIN_TTL_HOURS..=crate::locks::MAX_TTL_HOURS).contains(&ttl) {
            return Err("Lock TTL must be between 1 and 168 hours.".to_string());
        }
    }
    // An empty folder means "back to the default folder".
    let local_cache_dir = match workspace_dir.as_deref().map(str::trim) {
        Some("") => Some(config::default_workspace_dir().map_err(|e| e.to_string())?),
        Some(dir) => Some(crate::local::resolve_workspace_dir(
            dir,
            dirs::home_dir().as_deref(),
        )?),
        None => None,
    };

    if let Some(ref name) = display_name {
        saved.display_name = name.clone();
    }
    if let Some(ref lt) = default_lock_type {
        saved.default_lock_type = lt.clone();
    }
    if let Some(ttl) = default_ttl_hours {
        saved.default_ttl_hours = ttl;
    }
    if let Some(ref dir) = local_cache_dir {
        saved.workspace_dir = Some(dir.to_string_lossy().to_string());
    }

    config::save_config(&saved).map_err(|e| e.to_string())?;

    // Shared access is enough: the engine keeps its config behind its own
    // lock, so a running batch never blocks this.
    let guard = state.engine.read().await;
    if let Some(engine) = guard.as_ref() {
        engine.update_config(
            display_name,
            default_lock_type.map(|s| parse_lock_type(Some(s))),
            default_ttl_hours,
            local_cache_dir,
        );
    }

    Ok(())
}

#[tauri::command]
pub async fn get_current_config() -> Result<Option<SavedConfig>, String> {
    saved_connection()
}

// ---------------------------------------------------------------------------
// Invite / share commands
// ---------------------------------------------------------------------------

/// Invite payload — contains everything a teammate needs except the passphrase.
#[derive(Serialize, Deserialize)]
struct InvitePayload {
    v: u8, // version
    endpoint: String,
    bucket: String,
    access_key: String,
    secret_key: String,
    region: String,
}

#[tauri::command]
pub async fn export_invite() -> Result<String, String> {
    let config = config::load_config()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "No saved config. Connect to a bucket first.".to_string())?;

    let payload = InvitePayload {
        v: 1,
        endpoint: config.endpoint,
        bucket: config.bucket,
        access_key: config.access_key,
        secret_key: config.secret_key,
        region: config.region,
    };

    let json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    use base64::Engine;
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json.as_bytes());
    Ok(format!("kerv:{}", encoded))
}

#[tauri::command]
pub async fn parse_invite(code: String) -> Result<TestConnectionParams, String> {
    let encoded = code
        .strip_prefix("kerv:")
        .ok_or_else(|| "Invalid invite code — must start with kerv:".to_string())?;

    use base64::Engine;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| "Invalid invite code — corrupted data".to_string())?;

    let payload: InvitePayload = serde_json::from_slice(&bytes)
        .map_err(|_| "Invalid invite code — cannot read payload".to_string())?;

    if payload.v != 1 {
        return Err(format!(
            "Invite code version {} not supported. Please update Kerveros.",
            payload.v
        ));
    }

    Ok(TestConnectionParams {
        endpoint: payload.endpoint,
        bucket: payload.bucket,
        access_key: payload.access_key,
        secret_key: payload.secret_key,
        region: payload.region,
    })
}

#[derive(Serialize, Deserialize)]
pub struct TestConnectionParams {
    pub endpoint: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub region: String,
}

#[tauri::command]
/// Returns a plain-language warning when the provider ignores conditional
/// writes, or None.
pub async fn test_connection(params: TestConnectionParams) -> Result<Option<String>, String> {
    let bucket_config = BucketConfig {
        endpoint: params.endpoint,
        bucket: params.bucket,
        access_key: params.access_key,
        secret_key: params.secret_key,
        region: params.region,
    };
    let s3 = S3Client::new(bucket_config).map_err(|e| e.to_string())?;
    let caps = s3.test_connection().await.map_err(|e| e.to_string())?;
    Ok(capability_warning(caps))
}

#[tauri::command]
/// `forget`: also remove the saved bucket settings and the passphrase from
/// this computer ("Forget on this computer"). Checked-out files stay.
pub async fn disconnect(state: State<'_, AppState>, forget: Option<bool>) -> Result<(), String> {
    if forget.unwrap_or(false) {
        // Forget first: on a failure nothing is disconnected and the user can
        // retry. The keychain call can block on an OS prompt, so it runs on a
        // blocking thread (never the main thread).
        tauri::async_runtime::spawn_blocking(config::forget_connection)
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("Could not forget this computer: {e}"))?;
    }
    // Stop a running batch first, so the write lock below is not held up
    // until the whole batch ends.
    cancel_batch(&state.batch_cancel);
    let mut guard = state.engine.write().await;
    if let Some(engine) = guard.as_mut() {
        engine.remove_view_copies().await;
        engine.wipe().await;
    }
    *guard = None;
    Ok(())
}

#[tauri::command]
pub async fn reveal_file(state: State<'_, AppState>, path: String) -> Result<(), String> {
    // Only an existing file in the workspace (a checkout or a read-only
    // copy): the command starts the system file manager, and on Linux
    // `xdg-open` would open a URL as well.
    let ws = {
        let guard = state.engine.read().await;
        guard
            .as_ref()
            .ok_or_else(|| "Not connected — please connect to your workspace first".to_string())?
            .workspace_dir()
    };
    crate::local::check_reveal_path(&ws, std::path::Path::new(&path))?;
    #[cfg(target_os = "macos")]
    {
        tokio::process::Command::new("open")
            .arg("-R")
            .arg(&path)
            .status()
            .await
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "windows")]
    {
        tokio::process::Command::new("explorer")
            .arg(format!("/select,{}", &path))
            .status()
            .await
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        let parent = std::path::Path::new(&path)
            .parent()
            .unwrap_or(std::path::Path::new("."));
        tokio::process::Command::new("xdg-open")
            .arg(parent)
            .status()
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Telemetry
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_telemetry() -> String {
    crate::telemetry::read_consent()
}

#[tauri::command]
pub fn set_telemetry(value: String) -> Result<(), String> {
    crate::telemetry::write_consent(&value)?;
    crate::telemetry::apply_consent(&value);
    Ok(())
}

#[derive(Deserialize)]
pub struct TrayItem {
    pub file_id: String,
    pub name: String,
}

/// Rebuild the system-tray menu with a list of currently-locked-by-you files.
/// Each entry shows up as "Check in: <name>" and emits a `tray_checkin`
/// event with the file_id when the user clicks it.
#[tauri::command]
pub fn update_tray_menu(app: tauri::AppHandle, items: Vec<TrayItem>) -> Result<(), String> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};

    // No tray on this desktop (see lib.rs): nothing to update.
    let Some(tray) = app.tray_by_id("main-tray") else {
        return Ok(());
    };

    let mut builders: Vec<Box<dyn tauri::menu::IsMenuItem<tauri::Wry>>> = Vec::new();
    let header = MenuItem::with_id(&app, "header", "Kerveros", false, None::<&str>)
        .map_err(|e| e.to_string())?;
    builders.push(Box::new(header));
    builders.push(Box::new(
        PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?,
    ));
    let show = MenuItem::with_id(&app, "show", "Show window", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    builders.push(Box::new(show));
    let hide = MenuItem::with_id(&app, "hide", "Hide window", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    builders.push(Box::new(hide));
    let refresh = MenuItem::with_id(&app, "refresh", "Refresh files", true, Some("CmdOrCtrl+R"))
        .map_err(|e| e.to_string())?;
    builders.push(Box::new(refresh));

    if !items.is_empty() {
        builders.push(Box::new(
            PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?,
        ));
        let active_header = MenuItem::with_id(
            &app,
            "active_header",
            format!("Your active edits ({})", items.len()),
            false,
            None::<&str>,
        )
        .map_err(|e| e.to_string())?;
        builders.push(Box::new(active_header));
        for item in items.iter().take(10) {
            // Truncate the file name so the menu doesn't blow out horizontally.
            let display = truncate_for_menu(&item.name, 40);
            let id = format!("checkin:{}", item.file_id);
            let mi = MenuItem::with_id(
                &app,
                &id,
                format!("Check in: {}", display),
                true,
                None::<&str>,
            )
            .map_err(|e| e.to_string())?;
            builders.push(Box::new(mi));
        }
    }

    builders.push(Box::new(
        PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?,
    ));
    let quit = MenuItem::with_id(&app, "quit", "Quit Kerveros", true, Some("CmdOrCtrl+Q"))
        .map_err(|e| e.to_string())?;
    builders.push(Box::new(quit));

    let refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
        builders.iter().map(|b| b.as_ref()).collect();
    let new_menu = Menu::with_items(&app, &refs).map_err(|e| e.to_string())?;
    tray.set_menu(Some(new_menu)).map_err(|e| e.to_string())
}

/// Char-safe truncation for tray-menu labels. The previous byte-index slice
/// (`&name[..40]`) panicked on any name whose 40th byte fell inside a
/// multi-byte UTF-8 sequence — e.g. Greek or emoji file names — and a panic
/// inside an IPC handler takes the whole command down.
fn truncate_for_menu(name: &str, max_chars: usize) -> String {
    if name.chars().count() > max_chars {
        let truncated: String = name.chars().take(max_chars).collect();
        format!("{}…", truncated)
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::truncate_for_menu;

    #[test]
    fn truncate_ascii_names() {
        assert_eq!(truncate_for_menu("short.txt", 40), "short.txt");
        let long = "a".repeat(50);
        assert_eq!(truncate_for_menu(&long, 40), format!("{}…", "a".repeat(40)));
    }

    #[test]
    fn truncate_multibyte_names_does_not_panic() {
        // 50 Greek letters = 100 bytes; byte index 40 falls mid-codepoint.
        let greek = "Σ".repeat(50);
        let out = truncate_for_menu(&greek, 40);
        assert_eq!(out, format!("{}…", "Σ".repeat(40)));
        // Emoji (4-byte codepoints).
        let emoji = "📄".repeat(20);
        assert_eq!(truncate_for_menu(&emoji, 40), emoji);
    }
}

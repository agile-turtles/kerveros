// SPDX-License-Identifier: GPL-3.0-or-later
import { invoke } from "@tauri-apps/api/core";

export interface SetupParams {
  endpoint: string;
  bucket: string;
  access_key: string;
  secret_key: string;
  region: string;
  passphrase: string;
  display_name: string;
  default_lock_type: string;
  default_ttl_hours: number;
  workspace_dir?: string;
}

export interface FileInfo {
  file_id: string;
  name: string;
  folder: string;
  size: number;
  uploaded_by: string;
  uploaded_at: string;
  version: number;
  status: "Available" | "LockedByYou" | "LockedByOther" | "LockedExpired";
  locked_by?: string;
  locked_at?: string;
  expires_at?: string;
  lock_type?: string;
  /** LockedByYou only: the lock passed its expiry, but Save still works. */
  expired?: boolean;
}

/** Result of checkin_file. */
export interface CheckinResult {
  file_id: string;
  kept_edits: string | null;
}

/** Result of checkout_file. */
export interface CheckoutResult {
  /** The local file to edit. */
  path: string;
  /** Set when this computer held edits of an older version: they stay in
   * this file, and `path` holds the current version. */
  kept_copy: string | null;
}

/** Result of backup_all. */
export interface BackupReport {
  saved: string[];
  skipped: { name: string; reason: string }[];
}

export interface UploadProgress {
  completed: number;
  total: number;
  current_file: string;
  skipped: number;
  failed: number;
}

/** Per-file outcome emitted as the `upload_batch_outcome` event. */
export type BatchEntryOutcome =
  | { kind: "uploaded"; file_id: string; name: string; size: number }
  | {
      kind: "skipped_duplicate";
      file_id: string;
      name: string;
      existing_name: string;
    }
  | { kind: "skipped_name_conflict"; name: string }
  | { kind: "rejected"; name: string; reason: string }
  | { kind: "failed"; name: string; reason: string };

export interface LockHistoryEntry {
  file_id: string;
  action: "locked" | "unlocked" | "force_unlocked";
  by: string;
  at: string;
  lock_type?: "timed" | "indefinite";
  expires_at?: string;
  reason?: string;
}

export interface SavedConfig {
  endpoint: string;
  bucket: string;
  access_key: string;
  secret_key: string;
  region: string;
  display_name: string;
  default_lock_type: string;
  default_ttl_hours: number;
  workspace_dir?: string;
}

export const api = {
  setupBucket: (params: SetupParams) =>
    invoke<void>("setup_bucket", { params }),

  listFiles: () => invoke<FileInfo[]>("list_files"),

  // NOTE: Tauri v2 IPC wire format is camelCase by default — its serde
  // config converts Rust snake_case parameter names to camelCase at the
  // boundary. The CLAUDE.md "snake_case at the network/jsapi layer"
  // mandate applies to actual HTTP APIs, not Tauri local IPC. Keep these
  // camelCase or every command 4xx-equivalent fails.
  uploadFile: (filePath: string, folder?: string) =>
    invoke<string>("upload_file", { filePath, folder }),

  uploadFolder: (
    folderPath: string,
    recursive?: boolean,
    targetFolder?: string,
  ) =>
    invoke<string[]>("upload_folder", {
      folderPath,
      recursive: recursive ?? true,
      targetFolder,
    }),

  uploadFilesBatch: (filePaths: string[], folder?: string) =>
    invoke<string[]>("upload_files_batch", { filePaths, folder }),

  cancelUpload: () => invoke<void>("cancel_upload"),

  garbageCollect: () => invoke<number>("garbage_collect"),

  cleanupStaleLocks: (params?: {
    maxIndefiniteAgeDays?: number;
    maxExpiredGraceHours?: number;
  }) => invoke<number>("cleanup_stale_locks", params ?? {}),

  listFolders: () => invoke<string[]>("list_folders"),

  moveFile: (fileId: string, newFolder: string) =>
    invoke<void>("move_file", { fileId, newFolder }),

  checkoutFile: (fileId: string, lockType?: string) =>
    invoke<CheckoutResult>("checkout_file", { fileId, lockType }),

  /** A new version gets a new id. `kept_edits`: the local copy changed again
   * during the upload, so it stays (Edit continues it). */
  checkinFile: (fileId: string) =>
    invoke<CheckinResult>("checkin_file", { fileId }),

  deleteFile: (fileId: string) => invoke<void>("delete_file", { fileId }),

  forceUnlockFile: (fileId: string, reason: string) =>
    invoke<void>("force_unlock_file", { fileId, reason }),

  /** Returns the path of a changed local file that Discard kept, else null. */
  cancelCheckoutFile: (fileId: string) =>
    invoke<string | null>("cancel_checkout_file", { fileId }),

  downloadCopyFile: (fileId: string) =>
    invoke<string>("download_copy_file", { fileId }),

  backupAll: (backupDir: string) =>
    invoke<BackupReport>("backup_all", { backupDir }),

  getFileHistory: (fileId: string) =>
    invoke<LockHistoryEntry[]>("get_file_history", { fileId }),

  loadSavedConfig: () => invoke<SavedConfig | null>("load_saved_config"),

  loadSavedPassphrase: (bucket: string) =>
    invoke<string | null>("load_saved_passphrase", { bucket }),

  checkFileModified: (fileId: string) =>
    invoke<boolean>("check_file_modified", { fileId }),

  checkModifiedFiles: (fileIds: string[]) =>
    invoke<string[]>("check_modified_files", { fileIds }),

  exportInvite: () => invoke<string>("export_invite"),

  parseInvite: (code: string) =>
    invoke<{
      endpoint: string;
      bucket: string;
      access_key: string;
      secret_key: string;
      region: string;
    }>("parse_invite", { code }),

  testConnection: (params: {
    endpoint: string;
    bucket: string;
    access_key: string;
    secret_key: string;
    region: string;
  }) =>
    // A warning when the provider ignores conditional writes, else null.
    invoke<string | null>("test_connection", { params }),

  /** `forget`: also remove the saved settings and passphrase. */
  disconnect: (forget = false) => invoke<void>("disconnect", { forget }),

  revealFile: (path: string) => invoke<void>("reveal_file", { path }),

  /** F1: accept the bucket's current file list after a deliberate restore. */
  acceptCurrentManifest: () => invoke<void>("accept_current_manifest"),

  // NOTE: unlike the struct-typed `setup_bucket` payload (whose serde fields
  // stay snake_case), these are individual command arguments — Tauri matches
  // them by camelCase key. Sending snake_case keys here made every key miss;
  // because all four Rust params are Option<_>, they all silently became
  // None and "Save settings" was a no-op that still reported success.
  updateConfig: (params: {
    displayName?: string;
    defaultLockType?: string;
    defaultTtlHours?: number;
    workspaceDir?: string;
  }) => invoke<void>("update_config", params),

  getCurrentConfig: () => invoke<SavedConfig | null>("get_current_config"),

  updateTrayMenu: (items: { file_id: string; name: string }[]) =>
    invoke<void>("update_tray_menu", { items }),
};

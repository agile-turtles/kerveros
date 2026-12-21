// SPDX-License-Identifier: GPL-3.0-or-later
// Playwright init script for scripts/ui-mock/shoot.sh and regress.mjs: fakes
// the Tauri IPC (window.__TAURI_INTERNALS__) so the production frontend runs
// in a plain browser, with no Rust backend, keychain or bucket.
// Scenario comes from ?scenario=setup|consent|tour|browser.
// Wire shapes follow src-tauri/src (FileStatus is flattened into FileInfo).
// Test hooks: window.__H__ (handlers, overridable), window.__STATE__ (data the
// handlers read), window.__CALLS__ ({cmd, args, t}) and window.__emit(event,
// payload) for backend events.
// Add a handler here when the UI starts calling a new command on these screens.
(() => {
  const params = new URLSearchParams(location.search);
  const scenario = params.get("scenario") || "setup";
  const now = Date.now();
  const iso = (minsAgo) => new Date(now - minsAgo * 60_000).toISOString();
  const isoAhead = (mins) => new Date(now + mins * 60_000).toISOString();

  // Earlier scenarios in the same run share this storage, so "tour" must clear it.
  if (scenario === "tour") localStorage.removeItem("kerveros.tour_completed");
  else localStorage.setItem("kerveros.tour_completed", "true");

  const config = {
    endpoint: "https://fly.storage.tigris.dev",
    bucket: "acme-legal",
    access_key: "tid_EXAMPLE",
    secret_key: "tsec_EXAMPLE",
    region: "auto",
    display_name: "Maria",
    default_lock_type: "timed",
    default_ttl_hours: 24,
    workspace_dir: "/Users/maria/Kerveros",
  };
  const files = [
    { file_id: "a1", name: "Q3-payroll.xlsx", folder: "Finance", size: 482_113, uploaded_by: "Maria", uploaded_at: iso(90), version: 4, status: "Available" },
    { file_id: "a2", name: "Lease-agreement-2026.pdf", folder: "Contracts", size: 2_391_004, uploaded_by: "Nikos", uploaded_at: iso(3000), version: 2, status: "LockedByOther", locked_by: "Nikos", locked_at: iso(45), expires_at: isoAhead(600), lock_type: "Timed" },
    { file_id: "a3", name: "Patient-intake-form.docx", folder: "Clinic", size: 88_220, uploaded_by: "Maria", uploaded_at: iso(20), version: 1, status: "LockedByYou", locked_at: iso(10), expires_at: null, lock_type: "Indefinite", expired: false },
    { file_id: "a4", name: "Brand-Logo-v3.svg", folder: "", size: 14_002, uploaded_by: "Eleni", uploaded_at: iso(9000), version: 3, status: "Available" },
    { file_id: "a5", name: "Board-minutes-Σεπτέμβριος.pdf", folder: "", size: 731_550, uploaded_by: "Eleni", uploaded_at: iso(15000), version: 1, status: "LockedExpired", locked_by: "Eleni", locked_at: iso(3000) },
  ];
  const history = [
    { file_id: "a2", action: "locked", by: "Nikos", at: iso(45), lock_type: "timed", expires_at: isoAhead(600) },
    { file_id: "a2", action: "unlocked", by: "Maria", at: iso(400) },
    { file_id: "a2", action: "locked", by: "Maria", at: iso(700), lock_type: "indefinite" },
    { file_id: "a2", action: "force_unlocked", by: "Eleni", at: iso(2000), reason: "Maria was out sick" },
  ];
  const connected = scenario !== "setup" && scenario !== "consent";
  const state = {
    files,
    folders: ["Clinic", "Contracts", "Finance"],
    config,
    history,
    telemetry: scenario === "consent" ? "unset" : "off",
  };
  window.__STATE__ = state;

  const handlers = {
    load_saved_config: () => (connected ? state.config : null),
    get_current_config: () => (connected ? state.config : null),
    load_saved_passphrase: () => (connected ? "correct horse battery staple" : null),
    setup_bucket: () => null,
    test_connection: () => null,
    list_files: () => state.files.map((f) => ({ ...f })),
    list_folders: () => state.folders.slice(),
    get_file_history: () => state.history,
    get_telemetry: () => state.telemetry,
    set_telemetry: ({ value }) => {
      state.telemetry = value;
      return null;
    },
    check_modified_files: () => [],
    check_file_modified: () => false,
    update_tray_menu: () => null,
    cleanup_stale_locks: () => 0,
    checkout_file: ({ fileId }) => ({ path: `/Users/maria/Kerveros/${fileId}.docx`, kept_copy: null }),
    checkin_file: ({ fileId }) => ({ file_id: fileId, kept_edits: null }),
    cancel_checkout_file: () => null,
    download_copy_file: ({ fileId }) => `/Users/maria/Kerveros/.readonly/${fileId}/file`,
    reveal_file: () => null,
    update_config: () => null,
    disconnect: () => null,
    upload_file: ({ filePath }) => filePath.slice(-12),
    upload_files_batch: () => [],
    upload_folder: () => [],
    cancel_upload: () => null,
    move_file: () => null,
    delete_file: () => null,
    export_invite: () => "kerveros-invite:v1:" + "A".repeat(600),
    "plugin:updater|check": () => null,
    "plugin:app|version": () => "2.0.0",
    "plugin:app|name": () => "Kerveros",
    "plugin:app|tauri_version": () => "2.11.1",
  };
  window.__H__ = handlers;

  const callbacks = new Map();
  const listeners = new Map();
  window.__KERVEROS_MOCK_CALLS__ = [];
  window.__CALLS__ = [];
  window.__emit = (event, payload) => {
    for (const id of listeners.get(event) || []) {
      const cb = callbacks.get(id);
      if (cb) cb({ event, id: 0, payload });
    }
  };
  window.__TAURI_INTERNALS__ = {
    metadata: {
      currentWindow: { label: "main" },
      currentWebview: { windowLabel: "main", label: "main" },
    },
    transformCallback(cb, once = false) {
      const id = crypto.getRandomValues(new Uint32Array(1))[0];
      callbacks.set(id, (d) => {
        if (once) callbacks.delete(id);
        return cb && cb(d);
      });
      return id;
    },
    unregisterCallback(id) {
      callbacks.delete(id);
    },
    runCallback(id, d) {
      const cb = callbacks.get(id);
      if (cb) cb(d);
    },
    callbacks,
    convertFileSrc: (p) => p,
    async invoke(cmd, args, options) {
      window.__KERVEROS_MOCK_CALLS__.push(cmd);
      // plugin-fs sends file contents as the raw body and the path in headers.
      const body = args instanceof Uint8Array ? new TextDecoder("utf-8", { ignoreBOM: true }).decode(args) : args;
      window.__CALLS__.push({ cmd, args: body, headers: options?.headers, t: Date.now() });
      if (cmd === "plugin:event|listen") {
        if (!listeners.has(args.event)) listeners.set(args.event, []);
        listeners.get(args.event).push(args.handler);
        return args.handler;
      }
      if (cmd.startsWith("plugin:event|")) return null;
      const h = window.__H__[cmd];
      return h ? await h(args) : null;
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
})();

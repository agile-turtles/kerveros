// SPDX-License-Identifier: GPL-3.0-or-later
import { useCallback, useEffect, useState } from "react";
import type { Update } from "@tauri-apps/plugin-updater";
import { Toaster } from "@/components/ui/sonner";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { UpdateToast } from "@/components/UpdateToast";
import { TelemetryConsentDialog } from "@/components/TelemetryConsentDialog";
import { BucketSetup } from "@/pages/BucketSetup";
import { FileBrowser } from "@/pages/FileBrowser";
import { api, type SavedConfig } from "@/lib/tauri";
import { check_for_update } from "@/lib/updater";
import { load_consent } from "@/lib/telemetry";

type Page = "loading" | "setup" | "browser";

const UPDATE_CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000;
const SNOOZE_KEY = "kerveros.update_snoozed_until";

function App() {
  const [page, setPage] = useState<Page>("loading");
  // A failed auto-connect keeps the saved settings for the wizard and its
  // Retry button.
  const [autoConnectError, setAutoConnectError] = useState<string | null>(null);
  const [savedConfig, setSavedConfig] = useState<SavedConfig | null>(null);
  const [setupNotice, setSetupNotice] = useState<string | null>(null);
  const [available_update, set_available_update] = useState<Update | null>(
    null,
  );
  const [show_telemetry_consent, set_show_telemetry_consent] = useState(false);

  useEffect(() => {
    let cancelled = false;
    const run_check = async () => {
      const snoozed_until = Number(localStorage.getItem(SNOOZE_KEY) ?? 0);
      if (Date.now() < snoozed_until) return;
      const update = await check_for_update();
      if (!cancelled && update) set_available_update(update);
    };
    void run_check();
    const interval = window.setInterval(run_check, UPDATE_CHECK_INTERVAL_MS);
    return () => {
      cancelled = true;
      window.clearInterval(interval);
    };
  }, []);

  useEffect(() => {
    void load_consent().then((state) => {
      if (state === "unset") set_show_telemetry_consent(true);
    });
  }, []);

  const tryAutoConnect = useCallback(async () => {
    let saved: SavedConfig | null = null;
    try {
      saved = await api.loadSavedConfig();
      if (!saved) {
        setPage("setup");
        return;
      }
      setSavedConfig(saved);

      const passphrase = await api.loadSavedPassphrase(saved.bucket);
      if (!passphrase) {
        setSetupNotice(
          "This computer has no saved passphrase for your workspace. Your other settings are filled in: enter the passphrase in the Security step.",
        );
        setPage("setup");
        return;
      }

      await api.setupBucket({
        endpoint: saved.endpoint,
        bucket: saved.bucket,
        access_key: saved.access_key,
        secret_key: saved.secret_key,
        region: saved.region,
        passphrase,
        display_name: saved.display_name,
        default_lock_type: saved.default_lock_type,
        default_ttl_hours: saved.default_ttl_hours,
        workspace_dir: saved.workspace_dir,
      });

      setAutoConnectError(null);
      setPage("browser");
    } catch (e) {
      setAutoConnectError(e instanceof Error ? e.message : String(e));
      setPage("setup");
    }
  }, []);

  useEffect(() => {
    void tryAutoConnect();
  }, [tryAutoConnect]);

  // Back to the wizard after a disconnect. The settings this computer kept
  // (none after "Forget on this computer") fill it, so a reconnect keeps the
  // workspace folder and the lock defaults.
  const showSetup = useCallback(async () => {
    const saved = await api.loadSavedConfig().catch(() => null);
    setAutoConnectError(null);
    setSetupNotice(null);
    setSavedConfig(saved);
    setPage("setup");
  }, []);

  // Leave the browser for the wizard: the engine must stop too, or it keeps
  // the workspace open behind the setup screen.
  const disconnectToSetup = useCallback(async () => {
    await api.disconnect().catch(() => {});
    await showSetup();
  }, [showSetup]);

  if (page === "loading") {
    return (
      <div className="flex min-h-screen flex-col items-center justify-center gap-3">
        <div className="inline-flex items-center justify-center w-12 h-12 rounded-2xl bg-primary text-primary-foreground text-xl font-bold">
          K
        </div>
        <p className="text-sm text-muted-foreground animate-pulse">
          Connecting...
        </p>
      </div>
    );
  }

  return (
    <>
      <Toaster />
      {page === "setup" ? (
        <BucketSetup
          onConnected={() => {
            setAutoConnectError(null);
            setSetupNotice(null);
            setPage("browser");
          }}
          saved={savedConfig}
          autoConnectError={autoConnectError}
          notice={setupNotice}
          onRetry={tryAutoConnect}
        />
      ) : (
        <ErrorBoundary onDisconnect={() => void disconnectToSetup()}>
          <FileBrowser onDisconnect={() => void showSetup()} />
        </ErrorBoundary>
      )}
      {available_update && (
        <UpdateToast
          update={available_update}
          on_dismiss={() => set_available_update(null)}
        />
      )}
      <TelemetryConsentDialog
        open={show_telemetry_consent}
        on_done={() => set_show_telemetry_consent(false)}
      />
    </>
  );
}

export default App;

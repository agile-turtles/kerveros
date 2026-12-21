// SPDX-License-Identifier: GPL-3.0-or-later
import { useState } from "react";
import type { Update } from "@tauri-apps/plugin-updater";
import { X, Download, RefreshCw, AlertCircle } from "lucide-react";

import { Button } from "@/components/ui/button";
import { download_and_install, relaunch_app } from "@/lib/updater";

interface Props {
  update: Update;
  on_dismiss: () => void;
}

type Phase =
  | { kind: "available" }
  | { kind: "downloading"; progress: number }
  | { kind: "ready" }
  | { kind: "error"; message: string };

const SNOOZE_KEY = "kerveros.update_snoozed_until";
const SNOOZE_MS = 24 * 60 * 60 * 1000;

export function UpdateToast({ update, on_dismiss }: Props) {
  const [phase, set_phase] = useState<Phase>({ kind: "available" });

  const handle_install = async () => {
    set_phase({ kind: "downloading", progress: 0 });
    try {
      await download_and_install(update, (progress) =>
        set_phase({ kind: "downloading", progress }),
      );
      set_phase({ kind: "ready" });
    } catch (err) {
      set_phase({
        kind: "error",
        message: err instanceof Error ? err.message : String(err),
      });
    }
  };

  const handle_snooze = () => {
    localStorage.setItem(SNOOZE_KEY, String(Date.now() + SNOOZE_MS));
    on_dismiss();
  };

  return (
    <div className="fixed bottom-4 right-4 w-80 rounded-lg border bg-card p-4 shadow-lg z-50">
      <div className="flex items-start justify-between mb-3">
        <div>
          <p className="font-medium text-sm">Update available</p>
          <p className="text-xs text-muted-foreground mt-0.5">
            Version {update.version}
          </p>
        </div>
        {phase.kind !== "downloading" && (
          <button
            onClick={phase.kind === "available" ? handle_snooze : on_dismiss}
            aria-label="Dismiss"
            className="text-muted-foreground hover:text-foreground"
          >
            <X className="size-4" />
          </button>
        )}
      </div>

      {phase.kind === "available" && (
        <div className="flex gap-2">
          <Button size="sm" onClick={handle_install} className="flex-1">
            <Download className="size-3.5 mr-1.5" />
            Install now
          </Button>
          <Button size="sm" variant="ghost" onClick={handle_snooze}>
            Later
          </Button>
        </div>
      )}

      {phase.kind === "downloading" && (
        <div>
          <div className="h-1.5 bg-secondary rounded-full overflow-hidden">
            <div
              className="h-full bg-primary transition-all"
              style={{ width: `${Math.round(phase.progress * 100)}%` }}
            />
          </div>
          <p className="text-xs text-muted-foreground mt-2">
            Downloading… {Math.round(phase.progress * 100)}%
          </p>
        </div>
      )}

      {phase.kind === "ready" && (
        <Button size="sm" onClick={relaunch_app} className="w-full">
          <RefreshCw className="size-3.5 mr-1.5" />
          Restart to apply
        </Button>
      )}

      {phase.kind === "error" && (
        <p className="text-xs text-destructive flex items-start gap-1.5">
          <AlertCircle className="size-3.5 shrink-0 mt-0.5" />
          <span>Update failed: {phase.message}</span>
        </p>
      )}
    </div>
  );
}

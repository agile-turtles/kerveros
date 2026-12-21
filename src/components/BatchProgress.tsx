// SPDX-License-Identifier: GPL-3.0-or-later
import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  CheckCircle2,
  Copy,
  Ban,
  AlertCircle,
  XCircle,
  Loader2,
} from "lucide-react";

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import type { BatchEntryOutcome, UploadProgress } from "@/lib/tauri";
import { api } from "@/lib/tauri";

interface Props {
  /** Id of the batch this dialog shows; null keeps the dialog closed. A new
   * id starts a fresh summary. Events outside a batch are ignored. */
  run: number | null;
  /** True while the batch command is still running. */
  running: boolean;
  /** The batch command's error, if it failed. */
  error: string | null;
  /** Called when the user closes the finished summary. */
  on_close: () => void;
}

interface Counts {
  uploaded: number;
  duplicate: number;
  name_conflict: number;
  rejected: number;
  failed: number;
}

const ZERO_COUNTS: Counts = {
  uploaded: 0,
  duplicate: 0,
  name_conflict: 0,
  rejected: 0,
  failed: 0,
};

export function BatchProgress({ run, running, error, on_close }: Props) {
  const [progress, set_progress] = useState<UploadProgress | null>(null);
  const [outcomes, set_outcomes] = useState<BatchEntryOutcome[]>([]);
  const [cancelling, set_cancelling] = useState(false);
  // The user clicked Cancel in this batch: the end is "cancelled", not
  // "complete".
  const [cancel_asked, set_cancel_asked] = useState(false);
  // The listeners below are registered once; they read the open batch here.
  const run_ref = useRef<number | null>(run);
  run_ref.current = run;

  // Reset state every time a new batch starts.
  useEffect(() => {
    set_progress(null);
    set_outcomes([]);
    set_cancelling(false);
    set_cancel_asked(false);
  }, [run]);

  // Subscribe to backend events for the duration of the component. listen()
  // is async — guard against the cleanup-before-resolve race so a fast remount
  // doesn't strand listeners (each re-mount otherwise leaks one pair, and the
  // dangling listeners would call set_state on a dead component instance).
  useEffect(() => {
    let cancelled = false;
    let unlisten_progress: (() => void) | null = null;
    let unlisten_outcome: (() => void) | null = null;
    void listen<UploadProgress>("upload_progress", (e) => {
      if (cancelled || run_ref.current === null) return;
      set_progress(e.payload);
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten_progress = fn;
      })
      .catch((err) => {
        console.error("[kerveros] upload_progress listen failed:", err);
      });
    void listen<BatchEntryOutcome>("upload_batch_outcome", (e) => {
      if (cancelled || run_ref.current === null) return;
      set_outcomes((prev) => [...prev, e.payload]);
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten_outcome = fn;
      })
      .catch((err) => {
        console.error("[kerveros] upload_batch_outcome listen failed:", err);
      });
    return () => {
      cancelled = true;
      unlisten_progress?.();
      unlisten_outcome?.();
    };
  }, []);

  const counts: Counts = useMemo(() => {
    const c: Counts = { ...ZERO_COUNTS };
    for (const o of outcomes) {
      switch (o.kind) {
        case "uploaded":
          c.uploaded++;
          break;
        case "skipped_duplicate":
          c.duplicate++;
          break;
        case "skipped_name_conflict":
          c.name_conflict++;
          break;
        case "rejected":
          c.rejected++;
          break;
        case "failed":
          c.failed++;
          break;
      }
    }
    return c;
  }, [outcomes]);

  const total = progress?.total ?? outcomes.length;
  const completed = progress?.completed ?? outcomes.length;
  const fraction = total > 0 ? Math.min(1, completed / total) : 0;
  // The batch command returned (success or error): the user can close.
  const finished = run !== null && !running;
  const has_problems =
    counts.failed + counts.rejected + counts.name_conflict > 0;

  const handle_cancel = async () => {
    set_cancelling(true);
    set_cancel_asked(true);
    try {
      await api.cancelUpload();
    } finally {
      set_cancelling(false);
    }
  };

  if (run === null) return null;

  return (
    <Dialog
      open
      onOpenChange={(o) => {
        if (!o && finished) on_close();
      }}
    >
      <DialogContent className="max-w-lg" showCloseButton={finished}>
        <DialogHeader>
          <DialogTitle>
            {running
              ? "Uploading…"
              : error
                ? "Upload stopped"
                : cancel_asked
                  ? "Upload cancelled"
                  : "Upload complete"}
          </DialogTitle>
          <DialogDescription>
            {progress
              ? `${completed} of ${total} processed`
              : outcomes.length > 0
                ? `${outcomes.length} files processed`
                : running
                  ? "Preparing…"
                  : "No files were uploaded."}
          </DialogDescription>
        </DialogHeader>

        {/* Progress bar */}
        <div className="h-2 bg-secondary rounded-full overflow-hidden">
          <div
            className="h-full bg-primary transition-all"
            style={{ width: `${Math.round(fraction * 100)}%` }}
          />
        </div>

        {/* Summary chips */}
        <div className="grid grid-cols-2 gap-x-4 gap-y-1 text-sm">
          <SummaryRow
            icon={
              <CheckCircle2 className="size-3.5 text-emerald-600 dark:text-emerald-400" />
            }
            label="Uploaded"
            count={counts.uploaded}
          />
          <SummaryRow
            icon={<Copy className="size-3.5 text-muted-foreground" />}
            label="Already in workspace"
            count={counts.duplicate}
          />
          <SummaryRow
            icon={
              <Ban className="size-3.5 text-amber-600 dark:text-amber-400" />
            }
            label="Name conflict"
            count={counts.name_conflict}
          />
          <SummaryRow
            icon={
              <AlertCircle className="size-3.5 text-amber-600 dark:text-amber-400" />
            }
            label="Rejected"
            count={counts.rejected}
          />
          <SummaryRow
            icon={<XCircle className="size-3.5 text-destructive" />}
            label="Failed"
            count={counts.failed}
          />
        </div>

        {error && (
          <p className="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
            {error}
          </p>
        )}

        {/* Per-file detail when there are problems */}
        {has_problems && (
          <div className="max-h-48 overflow-y-auto rounded-lg border bg-card text-xs">
            {outcomes
              .filter(
                (o) =>
                  o.kind === "failed" ||
                  o.kind === "rejected" ||
                  o.kind === "skipped_name_conflict",
              )
              .map((o, i) => (
                <div
                  key={i}
                  className="flex items-start gap-2 px-3 py-1.5 border-b last:border-b-0"
                >
                  <OutcomeIcon kind={o.kind} />
                  <div className="flex-1 min-w-0">
                    <p className="font-medium truncate">{o.name}</p>
                    <p className="text-muted-foreground">
                      {describeOutcome(o)}
                    </p>
                  </div>
                </div>
              ))}
          </div>
        )}

        <DialogFooter>
          {running ? (
            <Button
              variant="outline"
              onClick={() => void handle_cancel()}
              disabled={cancelling}
            >
              {cancelling ? (
                <Loader2 className="size-3.5 animate-spin mr-1.5" />
              ) : null}
              Cancel batch
            </Button>
          ) : (
            <Button onClick={on_close}>Close</Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function SummaryRow({
  icon,
  label,
  count,
}: {
  icon: React.ReactNode;
  label: string;
  count: number;
}) {
  return (
    <div
      className={`flex items-center gap-2 ${count === 0 ? "text-muted-foreground/60" : ""}`}
    >
      {icon}
      <span className="flex-1">{label}</span>
      <span className="font-mono">{count}</span>
    </div>
  );
}

function OutcomeIcon({ kind }: { kind: BatchEntryOutcome["kind"] }) {
  switch (kind) {
    case "failed":
      return <XCircle className="size-3.5 text-destructive shrink-0 mt-0.5" />;
    case "rejected":
      return (
        <AlertCircle className="size-3.5 text-amber-600 dark:text-amber-400 shrink-0 mt-0.5" />
      );
    case "skipped_name_conflict":
      return (
        <Ban className="size-3.5 text-amber-600 dark:text-amber-400 shrink-0 mt-0.5" />
      );
    default:
      return null;
  }
}

function describeOutcome(o: BatchEntryOutcome): string {
  switch (o.kind) {
    case "failed":
      return o.reason;
    case "rejected":
      return o.reason;
    case "skipped_name_conflict":
      return "A different file with this name already exists. Rename the source and retry.";
    case "skipped_duplicate":
      return `Already in workspace as "${o.existing_name}".`;
    case "uploaded":
      return "Uploaded";
  }
}

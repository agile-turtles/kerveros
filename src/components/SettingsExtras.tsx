// SPDX-License-Identifier: GPL-3.0-or-later
import { useEffect, useState } from "react";
import { open as open_url } from "@tauri-apps/plugin-shell";
import { save as save_dialog } from "@tauri-apps/plugin-dialog";
import { writeTextFile } from "@tauri-apps/plugin-fs";
import { LICENSE_URL, PRIVACY_URL } from "@/lib/links";
import { toast } from "sonner";
import {
  ExternalLink,
  ShieldCheck,
  FileText,
  FileSpreadsheet,
  Loader2,
} from "lucide-react";

import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { api } from "@/lib/tauri";
import { friendly_error } from "@/lib/file-helpers";
import { load_consent, set_consent, type ConsentState } from "@/lib/telemetry";

export function csv_escape(field: string): string {
  // Prefix a single quote when the field starts with =, +, -, @ or tab/CR so
  // Excel and LibreOffice don't interpret it as a formula. A maliciously
  // named file (e.g. `=HYPERLINK(...)`) otherwise executes when the audit log
  // is opened by the compliance reviewer.
  const safe = /^[=+\-@\t\r]/.test(field) ? "'" + field : field;
  return `"${safe.replace(/"/g, '""')}"`;
}

export function SettingsExtras() {
  const [consent, set_consent_state] = useState<ConsentState | null>(null);
  const [busy, set_busy] = useState(false);

  useEffect(() => {
    void load_consent().then(set_consent_state);
  }, []);

  const handle_toggle_consent = async () => {
    if (!consent) return;
    const next = consent === "on" ? "off" : "on";
    set_busy(true);
    try {
      await set_consent(next);
      set_consent_state(next);
    } finally {
      set_busy(false);
    }
  };

  const [exporting, set_exporting] = useState(false);
  const [export_progress, set_export_progress] = useState<{
    done: number;
    total: number;
  } | null>(null);
  const handle_export_audit = async () => {
    const path = await save_dialog({
      defaultPath: `kerveros-audit-${new Date().toISOString().slice(0, 10)}.csv`,
      filters: [{ name: "CSV", extensions: ["csv"] }],
    });
    if (!path) return;
    set_exporting(true);
    set_export_progress(null);
    try {
      const files = await api.listFiles();
      set_export_progress({ done: 0, total: files.length });
      const header = [
        "file_id",
        "file_name",
        "folder",
        "action",
        "by",
        "at",
        "lock_type",
        "expires_at",
        "reason",
      ]
        .map(csv_escape)
        .join(",");

      // Bound concurrency at 8 — matches the upload pool. A 10k-file
      // workspace would otherwise serialize to ~16 minutes; with 8-way
      // parallelism it's ~2 minutes and the dialog can show progress.
      const CONCURRENCY = 8;
      const skipped: string[] = [];
      let next = 0;
      let done = 0;
      const file_rows: string[][] = new Array(files.length);

      const worker = async () => {
        while (true) {
          const idx = next++;
          if (idx >= files.length) return;
          const f = files[idx];
          try {
            const history = await api.getFileHistory(f.file_id);
            file_rows[idx] = history.map((h) =>
              [
                f.file_id,
                f.name,
                f.folder ?? "",
                h.action,
                h.by,
                h.at,
                h.lock_type ?? "",
                h.expires_at ?? "",
                h.reason ?? "",
              ]
                .map((v) => csv_escape(String(v)))
                .join(","),
            );
          } catch {
            file_rows[idx] = [];
            skipped.push(`${f.name} (${f.file_id})`);
          } finally {
            done++;
            set_export_progress({ done, total: files.length });
          }
        }
      };

      await Promise.all(
        Array.from({ length: Math.min(CONCURRENCY, files.length) }, () =>
          worker(),
        ),
      );

      const lines = [header];
      for (const rows of file_rows) {
        if (rows) lines.push(...rows);
      }
      // Surface skipped files inside the CSV itself so a compliance
      // reviewer is never silently handed an incomplete log. RFC 4180 has
      // no comment syntax, so a `# WARNING:` line would be parsed as a
      // malformed data row. Emit them as proper rows with a sentinel in
      // the file_id column ("__warning__") so strict importers parse
      // cleanly and a filter on file_id flags them immediately.
      if (skipped.length > 0) {
        const blank_tail = ",,,,,,,";
        lines.push(
          [
            csv_escape("__warning__"),
            csv_escape(
              `${skipped.length} file${skipped.length === 1 ? "" : "s"} omitted due to errors`,
            ),
          ].join(",") + blank_tail,
        );
        for (const s of skipped) {
          lines.push(
            [csv_escape("__warning__"), csv_escape(s)].join(",") + blank_tail,
          );
        }
      }
      // The BOM makes Excel read the file as UTF-8 (Greek names otherwise
      // turn into mojibake).
      await writeTextFile(path, "\uFEFF" + lines.join("\n") + "\n");
      if (skipped.length > 0) {
        toast.warning(
          `Audit log exported without ${skipped.length} file${skipped.length === 1 ? "" : "s"}: their history could not be read. The CSV lists them at the end.`,
          { duration: 15000 },
        );
      } else {
        toast.success("Audit log exported");
      }
    } catch (e) {
      // A failed listFiles/write previously rejected into a voided promise:
      // the spinner stopped and nothing told the user the export failed.
      toast.error(`Audit export failed: ${friendly_error(e)}`);
    } finally {
      set_exporting(false);
      set_export_progress(null);
    }
  };

  return (
    <>
      {/* Privacy --- telemetry */}
      <div className="flex flex-col gap-1.5 pt-2 border-t">
        <Label>Privacy</Label>
        <div className="flex items-center gap-3 rounded-lg border bg-card px-3 py-2 text-sm">
          <ShieldCheck className="size-4 text-muted-foreground shrink-0" />
          <div className="flex-1">
            <p className="font-medium">Anonymous crash reports</p>
            <p className="text-xs text-muted-foreground">
              {consent === "on"
                ? "On — sends errors and stack traces, without file names or paths."
                : "Off — nothing is sent."}
            </p>
          </div>
          <Button
            variant={consent === "on" ? "outline" : "default"}
            size="sm"
            onClick={() => void handle_toggle_consent()}
            disabled={busy || consent === null}
          >
            {consent === "on" ? "Turn off" : "Turn on"}
          </Button>
        </div>
      </div>

      {/* Audit */}
      <div className="flex flex-col gap-1.5 pt-2 border-t">
        <Label>Compliance</Label>
        <div className="rounded-lg border bg-card px-3 py-2 text-sm">
          <p className="font-medium">Audit log export</p>
          <p className="text-xs text-muted-foreground">
            CSV of the lock history recorded for each file in this workspace:
            check-outs, check-ins and broken locks. Useful for compliance
            reviews.
          </p>
          <Button
            variant="outline"
            size="sm"
            className="mt-2"
            onClick={() => void handle_export_audit()}
            disabled={exporting}
          >
            {exporting ? (
              <Loader2 className="size-3.5 mr-1.5 animate-spin" />
            ) : (
              <FileSpreadsheet className="size-3.5 mr-1.5" />
            )}
            {exporting && export_progress
              ? `Exporting ${export_progress.done}/${export_progress.total}…`
              : "Export audit log"}
          </Button>
        </div>
      </div>

      {/* Legal */}
      <div className="flex flex-col gap-1.5 pt-2 border-t">
        <Label>Legal</Label>
        <div className="grid grid-cols-2 gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => void open_url(LICENSE_URL)}
          >
            <FileText className="size-3.5 mr-1.5" />
            License
            <ExternalLink className="size-3 ml-1.5 opacity-60" />
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => void open_url(PRIVACY_URL)}
          >
            <FileText className="size-3.5 mr-1.5" />
            Privacy
            <ExternalLink className="size-3 ml-1.5 opacity-60" />
          </Button>
        </div>
      </div>
    </>
  );
}

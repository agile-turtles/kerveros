// SPDX-License-Identifier: GPL-3.0-or-later
import { useState } from "react";
import { Shield } from "lucide-react";

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { set_consent } from "@/lib/telemetry";

interface Props {
  open: boolean;
  on_done: () => void;
}

export function TelemetryConsentDialog({ open, on_done }: Props) {
  const [busy, set_busy] = useState(false);

  const handle_choice = async (value: "on" | "off") => {
    set_busy(true);
    try {
      await set_consent(value);
    } finally {
      set_busy(false);
      on_done();
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={() => {
        /* required choice — cannot dismiss */
      }}
    >
      <DialogContent className="max-w-md" showCloseButton={false}>
        <DialogHeader>
          <div className="flex size-10 items-center justify-center rounded-full bg-primary/10 mb-2">
            <Shield className="size-5 text-primary" />
          </div>
          <DialogTitle>Help fix bugs?</DialogTitle>
          <DialogDescription>
            Kerveros runs locally and never sends your files. If you agree, it
            sends a short report when it crashes: the error, a stack trace, the
            app version and your operating system. File names, folder paths and
            your computer&apos;s name are removed first. You can turn this off
            in Settings, and it stops at once.
          </DialogDescription>
        </DialogHeader>
        <DialogFooter className="gap-2">
          <Button
            variant="ghost"
            onClick={() => handle_choice("off")}
            disabled={busy}
          >
            No thanks
          </Button>
          <Button onClick={() => handle_choice("on")} disabled={busy}>
            Yes, send reports
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

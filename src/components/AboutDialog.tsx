// SPDX-License-Identifier: GPL-3.0-or-later
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { open as open_url } from "@tauri-apps/plugin-shell";
import { ExternalLink } from "lucide-react";
import { LICENSE_URL, SOURCE_URL } from "@/lib/links";

declare const __APP_VERSION__: string;

interface Props {
  open: boolean;
  on_close: () => void;
}

export function AboutDialog({ open, on_close }: Props) {
  return (
    <Dialog open={open} onOpenChange={on_close}>
      <DialogContent className="max-w-sm">
        <DialogHeader>
          <div className="flex items-center gap-3 mb-2">
            <div className="flex size-10 items-center justify-center rounded-xl bg-primary text-primary-foreground font-bold text-lg">
              K
            </div>
            <div>
              <DialogTitle>Kerveros</DialogTitle>
              <DialogDescription>Version {__APP_VERSION__}</DialogDescription>
            </div>
          </div>
        </DialogHeader>
        <div className="flex flex-col gap-3 text-sm text-muted-foreground">
          <p>
            Encrypted file collaboration for teams handling sensitive data.
            Local-first, zero-trust, powered by your own S3-compatible storage.
          </p>
          <div className="rounded-lg bg-secondary/50 border px-3 py-2 text-xs space-y-1">
            <p>
              <span className="font-medium text-foreground">Encryption:</span>{" "}
              XChaCha20-Poly1305 + Argon2id
            </p>
            <p>
              <span className="font-medium text-foreground">Storage:</span>{" "}
              S3-compatible (BYOB)
            </p>
            <p>
              <span className="font-medium text-foreground">Architecture:</span>{" "}
              Local-first, no central server
            </p>
            <p>
              <span className="font-medium text-foreground">License:</span>{" "}
              GPL-3.0-or-later
            </p>
          </div>
          <div className="grid grid-cols-2 gap-2">
            <Button
              variant="outline"
              size="sm"
              onClick={() => void open_url(SOURCE_URL)}
            >
              Source code
              <ExternalLink className="size-3 ml-1.5 opacity-60" />
            </Button>
            <Button
              variant="outline"
              size="sm"
              onClick={() => void open_url(LICENSE_URL)}
            >
              License
              <ExternalLink className="size-3 ml-1.5 opacity-60" />
            </Button>
          </div>
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={on_close}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

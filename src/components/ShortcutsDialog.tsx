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
import { MOD_KEY } from "@/lib/platform";

interface Props {
  open: boolean;
  on_close: () => void;
}

const SHORTCUTS: ReadonlyArray<readonly [string, string]> = [
  ["Focus search", `${MOD_KEY}K`],
  ["Refresh file list", `${MOD_KEY}R`],
  ["Upload file", `${MOD_KEY}U`],
  ["Open settings", `${MOD_KEY},`],
  ["Show this help", `${MOD_KEY}?`],
  ["Select a file / move up or down", "↑ / ↓"],
  ["Select the first / last file", "Home / End"],
  ["Main action on the selected file", "Enter"],
  ["Clear the selection or search", "Esc"],
];

export function ShortcutsDialog({ open, on_close }: Props) {
  return (
    <Dialog open={open} onOpenChange={on_close}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Keyboard shortcuts</DialogTitle>
          <DialogDescription>
            Press {MOD_KEY}? at any time to open this list.
          </DialogDescription>
        </DialogHeader>
        <div className="grid grid-cols-2 gap-x-6 gap-y-2 text-sm">
          {SHORTCUTS.map(([label, key]) => (
            <div key={label} className="contents">
              <span className="text-muted-foreground">{label}</span>
              <kbd className="font-mono text-xs">{key}</kbd>
            </div>
          ))}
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

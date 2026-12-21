// SPDX-License-Identifier: GPL-3.0-or-later
import { useCallback, useRef, useState, type ReactNode } from "react";

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";

export interface ConfirmOptions {
  title: string;
  body: ReactNode;
  confirm: string;
  cancel?: string;
  destructive?: boolean;
  /** Label of an optional checkbox; its state comes back in the result. */
  checkbox?: string;
}

export interface ConfirmResult {
  ok: boolean;
  checked: boolean;
}

/**
 * An in-app confirm dialog. `window.confirm` does not block under Tauri (the
 * dialog plugin replaces it with an async call), so a "Cancel" there never
 * stopped anything. Render the returned element once; `ask` resolves when
 * the user answers.
 */
export function useConfirm(): [
  (options: ConfirmOptions) => Promise<ConfirmResult>,
  ReactNode,
] {
  const [options, set_options] = useState<ConfirmOptions | null>(null);
  const [checked, set_checked] = useState(false);
  const resolver = useRef<((r: ConfirmResult) => void) | null>(null);

  const ask = useCallback(
    (o: ConfirmOptions) =>
      new Promise<ConfirmResult>((resolve) => {
        resolver.current?.({ ok: false, checked: false });
        resolver.current = resolve;
        set_checked(false);
        set_options(o);
      }),
    [],
  );

  const finish = (ok: boolean) => {
    const resolve = resolver.current;
    resolver.current = null;
    set_options(null);
    resolve?.({ ok, checked: ok && checked });
  };

  const element = (
    <Dialog
      open={options !== null}
      onOpenChange={(open) => {
        if (!open) finish(false);
      }}
    >
      <DialogContent className="max-w-md">
        <DialogHeader>
          <DialogTitle>{options?.title}</DialogTitle>
          <DialogDescription render={<div />}>
            {options?.body}
          </DialogDescription>
        </DialogHeader>
        {options?.checkbox && (
          <label className="flex items-start gap-2 text-sm">
            <input
              type="checkbox"
              className="mt-0.5 size-4 accent-primary"
              checked={checked}
              onChange={(e) => set_checked(e.target.checked)}
            />
            <span>{options.checkbox}</span>
          </label>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={() => finish(false)}>
            {options?.cancel ?? "Cancel"}
          </Button>
          <Button
            variant={options?.destructive ? "destructive" : "default"}
            onClick={() => finish(true)}
          >
            {options?.confirm}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );

  return [ask, element];
}

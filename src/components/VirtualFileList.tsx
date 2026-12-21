// SPDX-License-Identifier: GPL-3.0-or-later
import { useEffect, useRef, type KeyboardEvent, type RefObject } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import { FileRow, type FileRowActions } from "@/components/FileRow";
import type { FileInfo } from "@/lib/tauri";

const ROW_HEIGHT = 68;

interface Props {
  files: FileInfo[];
  busyFileIds: Set<string>;
  modifiedFileIds: Set<string>;
  actions: FileRowActions;
  searchQuery?: string;
  /** Index of the keyboard-selected row, if any. */
  focusedIndex?: number | null;
  /** The focusable list; Enter on it runs the selected row's action. */
  listRef?: RefObject<HTMLDivElement | null>;
  onListKeyDown?: (e: KeyboardEvent<HTMLDivElement>) => void;
  /** Show each file's folder (the All Files view). */
  showFolder?: boolean;
  /** The default lock type from Settings ("timed" or "indefinite"). */
  defaultLockType?: string;
}

export function VirtualFileList({
  files,
  busyFileIds,
  modifiedFileIds,
  actions,
  searchQuery,
  focusedIndex,
  listRef,
  onListKeyDown,
  showFolder,
  defaultLockType,
}: Props) {
  const ownRef = useRef<HTMLDivElement>(null);
  const parentRef = listRef ?? ownRef;

  const virtualizer = useVirtualizer({
    count: files.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 10,
  });

  // Keep the focused row in view as the user arrow-keys through the list.
  useEffect(() => {
    if (focusedIndex == null || focusedIndex < 0) return;
    if (focusedIndex >= files.length) return;
    virtualizer.scrollToIndex(focusedIndex, { align: "auto" });
  }, [focusedIndex, files.length, virtualizer]);

  return (
    <div
      ref={parentRef}
      tabIndex={0}
      aria-label="Files. Use the arrow keys to select a file and Enter to open it."
      onKeyDown={onListKeyDown}
      className="max-h-[calc(100vh-220px)] overflow-y-auto rounded-lg outline-none focus-visible:ring-1 focus-visible:ring-ring/50"
    >
      <div
        className="relative w-full"
        style={{ height: virtualizer.getTotalSize() }}
      >
        {virtualizer.getVirtualItems().map((virtualRow) => {
          const file = files[virtualRow.index];
          const focused = focusedIndex === virtualRow.index;
          return (
            <div
              key={file.file_id}
              className={`absolute left-0 w-full ${
                focused ? "ring-2 ring-primary/70 rounded-lg" : ""
              }`}
              style={{
                height: virtualRow.size,
                transform: `translateY(${virtualRow.start}px)`,
              }}
              data-focused={focused || undefined}
              aria-current={focused || undefined}
            >
              <FileRow
                file={file}
                actions={actions}
                isBusy={busyFileIds.has(file.file_id)}
                isModified={modifiedFileIds.has(file.file_id)}
                searchQuery={searchQuery}
                showFolder={showFolder}
                defaultLockType={defaultLockType}
              />
            </div>
          );
        })}
      </div>
    </div>
  );
}

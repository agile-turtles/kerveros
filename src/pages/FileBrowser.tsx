// SPDX-License-Identifier: GPL-3.0-or-later
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { listen } from "@tauri-apps/api/event";
import { toast } from "sonner";
import {
  ArrowUpDown,
  Copy,
  FolderOpen,
  FolderPlus,
  Loader2,
  Monitor,
  Moon,
  MoveRight,
  Search,
  Settings,
  Share2,
  Sun,
  X,
} from "lucide-react";
import { SettingsExtras } from "@/components/SettingsExtras";
import { AboutDialog } from "@/components/AboutDialog";
import { ShortcutsDialog } from "@/components/ShortcutsDialog";
import { OnboardingTour } from "@/components/OnboardingTour";
import { BatchProgress } from "@/components/BatchProgress";
import { useConfirm } from "@/components/ConfirmDialog";
import { MOD_KEY } from "@/lib/platform";
import { check_lock_ttls } from "@/lib/lock-watchdog";
import { useTheme } from "next-themes";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Badge } from "@/components/ui/badge";
import { formatRelativeTime } from "@/components/FileRow";
import { SyncIndicator } from "@/components/SyncIndicator";
import { ActivityLog } from "@/pages/ActivityLog";
import { api } from "@/lib/tauri";
import type { FileInfo, LockHistoryEntry } from "@/lib/tauri";

interface FileBrowserProps {
  onDisconnect: () => void;
}

const REFRESH_INTERVAL_MS = 60_000;

/** The lock TTLs update_config accepts: whole hours, 1 to 168. */
const ttlValid = (hours: number) =>
  Number.isInteger(hours) && hours >= 1 && hours <= 168;

// Helpers + components extracted to neighboring files
import {
  sort_files as sortFiles,
  friendly_error as friendlyError,
  parse_lock_holder,
  type SortKey,
} from "@/lib/file-helpers";
import { VirtualFileList } from "@/components/VirtualFileList";

export function FileBrowser({ onDisconnect }: FileBrowserProps) {
  const { theme, setTheme } = useTheme();
  const [files, setFiles] = useState<FileInfo[]>([]);
  const [isSyncing, setIsSyncing] = useState(false);
  const [isFirstLoad, setIsFirstLoad] = useState(true);
  // Ref-mirror so `refresh` (useCallback with `[]` deps) reads the LATEST
  // value rather than freezing `true` from the initial render. Without this
  // every periodic refresh failure fires an error toast, contradicting the
  // "periodic failures are silent" intent.
  const isFirstLoadRef = useRef(true);
  const [lastSyncedAt, setLastSyncedAt] = useState<Date | null>(null);
  const [syncFailed, setSyncFailed] = useState(false);
  // F1: the bucket's file list is older than one this computer saw.
  const [rollback, setRollback] = useState(false);
  const [accepting, setAccepting] = useState(false);
  // Drives the "Connection lost" banner. Was a ref originally, but mutating
  // a ref doesn't re-render — the banner could miss the threshold transition
  // and either fail to appear or fail to clear.
  const [syncFailCount, setSyncFailCount] = useState(0);
  const [busyFileIds, setBusyFileIds] = useState<Set<string>>(new Set());
  const [modifiedFileIds, setModifiedFileIds] = useState<Set<string>>(
    new Set(),
  );

  // Folders
  const [serverFolders, setFolders] = useState<string[]>([]);
  // Folders exist in the manifest only through their files. A folder made
  // here stays in this list until a file lands in it.
  const [pendingFolders, setPendingFolders] = useState<string[]>([]);
  const folders = useMemo(
    () =>
      Array.from(new Set([...serverFolders, ...pendingFolders])).sort((a, b) =>
        a.localeCompare(b),
      ),
    [serverFolders, pendingFolders],
  );
  const [currentFolder, setCurrentFolder] = useState<string>("");
  // The drop listener is registered once; it reads the open folder here.
  const currentFolderRef = useRef("");
  currentFolderRef.current = currentFolder;
  const [defaultLockType, setDefaultLockType] = useState<string>("timed");
  const [ask, confirmElement] = useConfirm();
  const [newFolderOpen, setNewFolderOpen] = useState(false);
  const [newFolderName, setNewFolderName] = useState("");

  // Move file dialog
  const [moveFileId, setMoveFileId] = useState<string | null>(null);
  const [moveFileName, setMoveFileName] = useState("");
  const [moveSourceFolder, setMoveSourceFolder] = useState("");
  const [moveTargetFolder, setMoveTargetFolder] = useState("");
  const [moveOpen, setMoveOpen] = useState(false);

  // Delete folder dialog
  const [deleteFolderName, setDeleteFolderName] = useState("");
  const [deleteFolderOpen, setDeleteFolderOpen] = useState(false);
  const folderBusyRef = useRef(false);

  // Drag and drop
  const [isDragOver, setIsDragOver] = useState(false);

  // Search & sort
  const [searchQuery, setSearchQuery] = useState("");
  const [sortKey, setSortKey] = useState<SortKey>("name");

  // Break lock dialog state
  const [breakLockFileId, setBreakLockFileId] = useState<string | null>(null);
  const [breakLockReason, setBreakLockReason] = useState("");
  const [breakLockOpen, setBreakLockOpen] = useState(false);

  // Delete confirmation dialog
  const [deleteFileId, setDeleteFileId] = useState<string | null>(null);
  const [deleteFileName, setDeleteFileName] = useState("");
  const [deleteFileFolder, setDeleteFileFolder] = useState("");
  const [deleteOpen, setDeleteOpen] = useState(false);

  // File history dialog state
  const [historyFileName, setHistoryFileName] = useState("");
  const [historyEntries, setHistoryEntries] = useState<LockHistoryEntry[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [historyError, setHistoryError] = useState<string | null>(null);

  // About dialog state
  const [aboutOpen, setAboutOpen] = useState(false);

  // Invite dialog state
  const [inviteOpen, setInviteOpen] = useState(false);
  const [inviteCode, setInviteCode] = useState("");
  const [inviteCopied, setInviteCopied] = useState(false);

  // Settings dialog state
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsDisplayName, setSettingsDisplayName] = useState("");
  const [settingsLockType, setSettingsLockType] = useState("timed");
  const [settingsTtlHours, setSettingsTtlHours] = useState(24);
  const [settingsWorkspaceDir, setSettingsWorkspaceDir] = useState("");
  const [settingsSaving, setSettingsSaving] = useState(false);

  const intervalRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  // Synchronous guard against double-clicks — ref is checked immediately,
  // before React re-renders with the disabled state from setBusyFileIds.
  const busyGuardRef = useRef<Set<string>>(new Set());
  // Flipped to true on component unmount; long-running polls (wait_for_unlock)
  // check it between iterations so they stop touching state and IPC after the
  // user has navigated away or disconnected.
  const unmountedRef = useRef(false);
  useEffect(() => {
    // Reset on (re)mount — without this, React Strict Mode's double-mount
    // and Vite HMR remounts leave the ref stuck at `true` from a previous
    // cycle's cleanup, and every guard downstream short-circuits silently.
    unmountedRef.current = false;
    return () => {
      unmountedRef.current = true;
    };
  }, []);

  function addBusy(fileId: string): boolean {
    if (busyGuardRef.current.has(fileId)) return false;
    busyGuardRef.current.add(fileId);
    setBusyFileIds((prev) => new Set(prev).add(fileId));
    return true;
  }
  function removeBusy(fileId: string) {
    busyGuardRef.current.delete(fileId);
    setBusyFileIds((prev) => {
      const next = new Set(prev);
      next.delete(fileId);
      return next;
    });
  }

  // Filtered + sorted files (folder → search → sort). All Files is every
  // file in every folder.
  const displayFiles = useMemo(() => {
    let result =
      currentFolder === ""
        ? files
        : files.filter((f) => f.folder === currentFolder);
    const q = searchQuery.trim().toLowerCase();
    if (q) {
      result = result.filter((f) => f.name.toLowerCase().includes(q));
    }
    return sortFiles(result, sortKey);
  }, [files, currentFolder, searchQuery, sortKey]);

  // Each refresh takes a number; only the latest one may write its result,
  // so a slow, older answer never overwrites a newer list.
  const refreshSeqRef = useRef(0);
  const refresh = useCallback(async () => {
    const seq = ++refreshSeqRef.current;
    const current = () => seq === refreshSeqRef.current;
    setIsSyncing(true);
    try {
      const [fileList, folderList] = await Promise.all([
        api.listFiles(),
        api.listFolders(),
      ]);
      if (!current()) return;
      setFiles(fileList);
      setPendingFolders((p) => p.filter((f) => !folderList.includes(f)));
      setFolders(folderList);
      setLastSyncedAt(new Date());
      setSyncFailed(false);
      setRollback(false);
      setSyncFailCount(0);
      setIsFirstLoad(false);
      isFirstLoadRef.current = false;

      // Batch check local modifications for files locked by you
      const lockedByYou = fileList
        .filter((f) => f.status === "LockedByYou")
        .map((f) => f.file_id);
      if (lockedByYou.length > 0) {
        try {
          const modifiedIds = await api.checkModifiedFiles(lockedByYou);
          if (current()) setModifiedFileIds(new Set(modifiedIds));
        } catch {
          // Keep the last known set: a failed check must not hide
          // "Modified" on a file that has unsaved edits.
        }
      } else {
        setModifiedFileIds(new Set());
      }
    } catch (e) {
      if (!current()) return;
      setSyncFailed(true);
      setSyncFailCount((c) => c + 1);
      const isRollback = String(e instanceof Error ? e.message : e).startsWith(
        "Manifest rollback:",
      );
      setRollback(isRollback);
      // First load failure should be visible; periodic refresh failures are
      // silent. A rollback has its own banner.
      if (isFirstLoadRef.current && !isRollback) {
        toast.error(friendlyError(e));
      }
    } finally {
      if (current()) setIsSyncing(false);
    }
  }, []);

  // The default lock type from Settings names the other choice in each
  // row's menu ("Edit (keep locked)" or "Edit (timed lock)").
  useEffect(() => {
    void api
      .getCurrentConfig()
      .then((c) => c && setDefaultLockType(c.default_lock_type))
      .catch(() => {});
  }, []);

  useEffect(() => {
    void refresh();
    intervalRef.current = setInterval(
      () => void refresh(),
      REFRESH_INTERVAL_MS,
    );
    return () => {
      if (intervalRef.current) clearInterval(intervalRef.current);
    };
  }, [refresh]);

  // Watchdog: every time the file list changes, check whether any of our
  // own Timed locks are about to expire and notify once per lock instance.
  useEffect(() => {
    void check_lock_ttls(files);
  }, [files]);

  // Refresh the system-tray menu with our currently locked-by-you files so
  // the user can fast-checkin without bringing the window forward.
  useEffect(() => {
    const locked = files
      .filter((f) => f.status === "LockedByYou")
      .map((f) => ({ file_id: f.file_id, name: f.name }));
    void api.updateTrayMenu(locked);
  }, [files]);
  // Leaving the browser (Disconnect, Forget, an error) clears the tray, so
  // no "Check in: <file name>" item stays visible on a shared computer.
  useEffect(() => () => void api.updateTrayMenu([]).catch(() => {}), []);

  // Tray menu "Check in: <file>" → run the same handler as the in-app button.
  // listen() is async; on a fast unmount the cleanup can run before the
  // promise resolves, leaving a dangling listener that fires into a dead
  // component. Track a `cancelled` flag and a settled-unlisten ref so the
  // listener is reliably released either way. handleCheckin is captured
  // through a ref that's updated each render so the listener never goes
  // stale even if the handler later closes over render-changing state.
  const handleCheckinRef = useRef<(fileId: string) => void>(() => {});
  handleCheckinRef.current = (fileId) => void handleCheckin(fileId);
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void listen<string>("tray_checkin", (e) => {
      if (cancelled) return;
      handleCheckinRef.current(e.payload);
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch((err) => {
        console.error("[kerveros] tray_checkin listen failed:", err);
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  // One-shot stale-lock sweep, deferred so it doesn't block the initial
  // render or the first refresh. Silent unless something was actually cleaned.
  useEffect(() => {
    const t = window.setTimeout(async () => {
      try {
        const count = await api.cleanupStaleLocks();
        if (count > 0) {
          toast.message(
            `Released ${count} stale lock${count === 1 ? "" : "s"}.`,
          );
          void refresh();
        }
      } catch {
        // Silent — surface manually via Settings → Release stale locks
      }
    }, 30_000);
    return () => window.clearTimeout(t);
  }, [refresh]);

  // Keyboard shortcuts. ⌘K focus search, ⌘R refresh, ⌘U upload, ⌘, settings,
  // ⌘? help (Ctrl elsewhere). Arrow keys, Home and End select a file and
  // move focus to the list; Enter there runs the file's main action. Enter
  // is handled by the list only, so it never fires from a button, a menu or
  // a dialog.
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selectedIndex = useMemo(() => {
    if (selectedId == null) return null;
    const i = displayFiles.findIndex((f) => f.file_id === selectedId);
    return i < 0 ? null : i;
  }, [displayFiles, selectedId]);
  const listRef = useRef<HTMLDivElement>(null);

  // Latest-handler refs so the keyboard listener (registered once and held
  // across renders) always invokes the freshest closure. Without this, ⌘U
  // could invoke a stale handleUpload that captured an older currentFolder.
  const keyboardHandlersRef = useRef({
    handleUpload,
    handleOpenSettings,
    refresh,
    displayFiles,
    selectedIndex,
    searchQuery,
    shortcutsOpen,
  });
  keyboardHandlersRef.current = {
    handleUpload,
    handleOpenSettings,
    refresh,
    displayFiles,
    selectedIndex,
    searchQuery,
    shortcutsOpen,
  };

  useEffect(() => {
    function isTypingTarget(t: EventTarget | null): boolean {
      if (!(t instanceof HTMLElement)) return false;
      const tag = t.tagName;
      return tag === "INPUT" || tag === "TEXTAREA" || t.isContentEditable;
    }
    // Dialogs, menus and tabs handle their own keys.
    function inWidget(t: EventTarget | null): boolean {
      return (
        t instanceof HTMLElement &&
        t.closest(
          "[role=dialog],[role=alertdialog],[role=menu],[role=tablist],[role=listbox]",
        ) !== null
      );
    }

    function handleKeyDown(e: KeyboardEvent) {
      if (e.defaultPrevented) return;
      const h = keyboardHandlersRef.current;
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === "k") {
        e.preventDefault();
        searchInputRef.current?.focus();
      } else if (mod && e.key.toLowerCase() === "r") {
        e.preventDefault();
        void h.refresh();
      } else if (mod && e.key.toLowerCase() === "u") {
        e.preventDefault();
        void h.handleUpload();
      } else if (mod && e.key === ",") {
        e.preventDefault();
        void h.handleOpenSettings();
      } else if (mod && (e.key === "?" || (e.shiftKey && e.key === "/"))) {
        e.preventDefault();
        setShortcutsOpen(true);
      } else if (
        !mod &&
        ["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)
      ) {
        if (isTypingTarget(e.target) || inWidget(e.target)) return;
        const n = h.displayFiles.length;
        if (n === 0) return;
        e.preventDefault();
        const cur = h.selectedIndex;
        let next: number;
        if (e.key === "Home") next = 0;
        else if (e.key === "End") next = n - 1;
        else if (cur == null) next = e.key === "ArrowDown" ? 0 : n - 1;
        else
          next = Math.min(
            n - 1,
            Math.max(0, cur + (e.key === "ArrowDown" ? 1 : -1)),
          );
        setSelectedId(h.displayFiles[next].file_id);
        listRef.current?.focus({ preventScroll: true });
      } else if (e.key === "Escape") {
        if (inWidget(e.target)) return;
        if (h.shortcutsOpen) {
          setShortcutsOpen(false);
        } else if (h.selectedIndex != null) {
          setSelectedId(null);
        } else if (h.searchQuery) {
          setSearchQuery("");
          searchInputRef.current?.blur();
        }
      }
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, []);

  // Enter on the focused file list runs the selected file's main action.
  function handleListKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    if (e.key !== "Enter" || e.target !== e.currentTarget) return;
    if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
    const f = selectedIndex == null ? null : displayFiles[selectedIndex];
    if (!f) return;
    e.preventDefault();
    if (f.status === "LockedByYou") void handleCheckin(f.file_id);
    else if (f.status === "LockedByOther") void handleDownloadCopy(f.file_id);
    else void handleCheckout(f.file_id);
  }

  // Drag-and-drop file upload via Tauri webview events
  useEffect(() => {
    const webview = getCurrentWebviewWindow();
    let cancelled = false;

    const setupListener = async () => {
      const unlisten = await webview.onDragDropEvent((event) => {
        if (cancelled) return;
        if (event.payload.type === "enter") {
          setIsDragOver(true);
        } else if (event.payload.type === "drop") {
          setIsDragOver(false);
          // Every drop goes through the batch path: it walks dropped
          // folders and reports each file.
          const paths = event.payload.paths;
          if (paths.length > 0) void handleBatchUpload(paths);
        } else if (event.payload.type === "leave") {
          setIsDragOver(false);
        }
      });

      return () => {
        cancelled = true;
        unlisten();
      };
    };

    const cleanupPromise = setupListener();
    return () => {
      void cleanupPromise.then((cleanup) => cleanup());
    };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // Tray "Refresh files" menu item.
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void listen("tray_refresh", () => {
      if (cancelled) return;
      void refresh();
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch((err) => {
        console.error("[kerveros] tray_refresh listen failed:", err);
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refresh]);

  // Batch uploads (drops, Upload Folder): the BatchProgress dialog shows
  // the progress and each file's outcome.
  const [batch, setBatch] = useState<{
    run: number;
    running: boolean;
    error: string | null;
  } | null>(null);
  const batchRunRef = useRef(0);
  // One batch at a time: the backend keeps one cancel handle, and the dialog
  // shows one batch. A ref, not state, so two quick drops see each other.
  const batchRunningRef = useRef(false);

  async function runBatch(work: () => Promise<unknown>) {
    if (batchRunningRef.current) {
      toast.error(
        "An upload is still running. Add these files again when it finishes.",
      );
      return;
    }
    batchRunningRef.current = true;
    const run = ++batchRunRef.current;
    setBatch({ run, running: true, error: null });
    let error: string | null = null;
    try {
      await work();
    } catch (e) {
      error = friendlyError(e);
    } finally {
      batchRunningRef.current = false;
    }
    setBatch((b) => (b && b.run === run ? { ...b, running: false, error } : b));
    void refresh();
  }

  function handleBatchUpload(paths: string[]) {
    const folder = currentFolderRef.current || undefined;
    return runBatch(() => api.uploadFilesBatch(paths, folder));
  }

  // --- Actions ---

  async function handleUpload() {
    const selected = await open({ multiple: false, directory: false });
    if (!selected) return;
    try {
      await api.uploadFile(selected, currentFolder || undefined);
      toast.success("File uploaded");
      void refresh();
    } catch (e) {
      toast.error(friendlyError(e));
    }
  }

  async function handleUploadFolder() {
    const selected = await open({
      directory: true,
      title: "Select folder to upload",
    });
    if (!selected) return;
    const folder = currentFolderRef.current || undefined;
    await runBatch(() => api.uploadFolder(selected, true, folder));
  }

  /**
   * A row whose file id is gone: a teammate saved a new version (a check-in
   * gives it a new id) or deleted the file. Refresh the list and say so in
   * plain words instead of showing the internal id. True when handled.
   */
  function handleStaleRow(e: unknown): boolean {
    if (!friendlyError(e).startsWith("File not found:")) return false;
    toast.error(
      "This file changed since the list was loaded. The list is up to date now: try again.",
    );
    void refresh();
    return true;
  }

  /** No lock type: the default from Settings applies (backend side). */
  async function handleCheckout(
    fileId: string,
    lockType?: "timed" | "indefinite",
  ) {
    if (unmountedRef.current) return;
    if (!addBusy(fileId)) return;
    try {
      const { path, kept_copy } = await api.checkoutFile(fileId, lockType);
      if (unmountedRef.current) return;
      if (kept_copy) {
        toast.warning(
          `A teammate saved a newer version. Your earlier edits are kept at ${kept_copy}. The current version is at ${path}.`,
          { duration: 15000 },
        );
      } else {
        toast.success(`File ready to edit at ${path}`);
      }
      void refresh();
      // Opening the folder window is a convenience: the toast already
      // names the path, so a failure here needs no second message.
      await api.revealFile(path).catch(() => {});
    } catch (e) {
      if (unmountedRef.current) return;
      if (handleStaleRow(e)) return;
      const msg = friendlyError(e);
      const lock_holder = parse_lock_holder(msg);
      if (lock_holder) {
        toast.error(`${lock_holder} has this file checked out`, {
          duration: 10000,
          action: {
            label: "Wait & retry",
            onClick: () => void wait_for_unlock(fileId, lockType),
          },
          cancel: {
            label: "Force unlock",
            onClick: () => {
              setBreakLockFileId(fileId);
              setBreakLockReason("");
              setBreakLockOpen(true);
            },
          },
        });
      } else {
        toast.error(msg);
      }
    } finally {
      removeBusy(fileId);
    }
  }

  async function wait_for_unlock(
    fileId: string,
    lockType?: "timed" | "indefinite",
  ) {
    const toast_id = toast.loading("Watching for the lock to release…");
    const start = Date.now();
    const TIMEOUT_MS = 10 * 60 * 1000;
    const POLL_MS = 5000;
    // A check-in gives the saved version a new id, so the wait follows the
    // file by its name and folder once the old id is gone.
    const watched = files.find((f) => f.file_id === fileId);
    let id = fileId;

    const poll = async (): Promise<"free" | "locked" | "gone"> => {
      try {
        const fresh = await api.listFiles();
        const f =
          fresh.find((x) => x.file_id === id) ??
          (watched
            ? fresh.find(
                (x) => x.name === watched.name && x.folder === watched.folder,
              )
            : undefined);
        if (!f) return "gone";
        id = f.file_id;
        return f.status === "LockedByOther" ? "locked" : "free";
      } catch {
        return "locked";
      }
    };

    while (Date.now() - start < TIMEOUT_MS) {
      await new Promise((r) => setTimeout(r, POLL_MS));
      // Bail out silently if the component unmounted while we were sleeping.
      // Without this the loop continues for up to 10 minutes after the user
      // disconnects, calling state setters and IPC against a dead instance.
      if (unmountedRef.current) {
        toast.dismiss(toast_id);
        return;
      }
      const state = await poll();
      if (unmountedRef.current) {
        toast.dismiss(toast_id);
        return;
      }
      if (state === "gone") {
        toast.dismiss(toast_id);
        toast.error(
          "Stopped waiting: the file is no longer in the workspace. A teammate deleted, moved or renamed it.",
        );
        void refresh();
        return;
      }
      if (state === "free") {
        toast.dismiss(toast_id);
        toast.success("The file is free now — checking it out.");
        await handleCheckout(id, lockType);
        return;
      }
    }
    if (unmountedRef.current) return;
    toast.dismiss(toast_id);
    toast.error(
      "Stopped waiting after 10 minutes. Try again whenever you're ready.",
    );
  }

  async function handleCheckin(fileId: string) {
    // Reachable from the OS tray's "Check in: <name>" menu items, which
    // can fire after the user has disconnected and the component has
    // unmounted. Guard at entry + post-await to avoid setState/IPC on a
    // dead instance.
    if (unmountedRef.current) return;
    if (!addBusy(fileId)) return;
    try {
      const { kept_edits } = await api.checkinFile(fileId);
      if (unmountedRef.current) return;
      if (kept_edits) {
        toast.warning(
          `Lock released. The file changed again while Kerveros saved it: the newer edits are kept at ${kept_edits}. Choose Edit to save them too.`,
          { duration: 15000 },
        );
      } else {
        toast.success("File saved and lock released");
      }
      void refresh();
    } catch (e) {
      if (unmountedRef.current) return;
      toast.error(friendlyError(e));
    } finally {
      if (!unmountedRef.current) removeBusy(fileId);
    }
  }

  async function handleCancelCheckout(fileId: string) {
    const file = files.find((f) => f.file_id === fileId);
    const modified = modifiedFileIds.has(fileId);
    const { ok } = await ask({
      title: "Discard your changes?",
      body: (
        <p>
          This releases your lock on <strong>{file?.name ?? fileId}</strong> and
          deletes your local copy
          {modified ? ", including the edits you have not saved" : ""}. The
          version in the workspace does not change. You cannot undo this.
        </p>
      ),
      confirm: "Discard changes",
      cancel: "Keep editing",
      destructive: true,
    });
    if (!ok) return;
    if (!addBusy(fileId)) return;
    try {
      const kept = await api.cancelCheckoutFile(fileId);
      if (kept) {
        toast.warning(
          `Lock released. The file at ${kept} was kept: it changed, and it may hold other edits.`,
          { duration: 15000 },
        );
      } else {
        toast.success("Lock released, changes discarded");
      }
      void refresh();
    } catch (e) {
      toast.error(friendlyError(e));
    } finally {
      removeBusy(fileId);
    }
  }

  function handleBreakLockRequest(fileId: string) {
    setBreakLockFileId(fileId);
    setBreakLockReason("");
    setBreakLockOpen(true);
  }

  async function handleBreakLockConfirm() {
    if (!breakLockFileId) return;
    const fid = breakLockFileId;
    const reason = breakLockReason;
    setBreakLockOpen(false);
    setBreakLockFileId(null);
    setBreakLockReason("");
    try {
      await api.forceUnlockFile(fid, reason);
      toast.success("Lock broken");
      void refresh();
    } catch (e) {
      toast.error(friendlyError(e));
    }
  }

  async function handleDownloadCopy(fileId: string) {
    if (!addBusy(fileId)) return;
    try {
      const path = await api.downloadCopyFile(fileId);
      toast.success(`Read-only copy saved to ${path}`);
      await api.revealFile(path).catch(() => {});
    } catch (e) {
      if (!handleStaleRow(e)) toast.error(friendlyError(e));
    } finally {
      removeBusy(fileId);
    }
  }

  function handleDeleteRequest(fileId: string) {
    const file = files.find((f) => f.file_id === fileId);
    setDeleteFileId(fileId);
    setDeleteFileName(file?.name ?? fileId);
    setDeleteFileFolder(file?.folder ?? "");
    setDeleteOpen(true);
  }

  async function handleDeleteConfirm() {
    // Pin the id once at entry: setDeleteFileId(null) below schedules a
    // re-render but the closure-captured `deleteFileId` would still hold the
    // value, so the cleanup branches were correct by accident. Make it
    // explicit and reset BOTH the id and name regardless of success/failure
    // so a failed delete doesn't leave the dialog state half-cleared.
    const fid = deleteFileId;
    if (!fid) return;
    if (!addBusy(fid)) return;
    setDeleteOpen(false);
    try {
      await api.deleteFile(fid);
      toast.success("File deleted");
      void refresh();
    } catch (e) {
      toast.error(friendlyError(e));
    } finally {
      removeBusy(fid);
      setDeleteFileId(null);
      setDeleteFileName("");
    }
  }

  async function handleBackupAll() {
    const selected = await open({ directory: true });
    if (!selected) return;
    try {
      const report = await api.backupAll(selected);
      // backup_all saves what it can and lists each file it could not save,
      // with the reason. A "complete" toast over a partial backup would
      // leave the user believing everything was exported.
      if (report.skipped.length > 0) {
        const names = report.skipped
          .slice(0, 3)
          .map((s) => `${s.name}: ${s.reason}`)
          .join("; ");
        const more =
          report.skipped.length > 3
            ? ` and ${report.skipped.length - 3} more`
            : "";
        toast.warning(
          `Backup finished with gaps: ${report.saved.length} file(s) saved, ${report.skipped.length} not saved (${names}${more})`,
          { duration: 15000 },
        );
      } else {
        toast.success(`Backup complete: ${report.saved.length} file(s) saved`);
      }
    } catch (e) {
      toast.error(friendlyError(e));
    }
  }

  // Each history request takes a number; a slow answer for a file whose
  // dialog was closed must not fill the next file's dialog.
  const historySeqRef = useRef(0);
  async function handleShowHistory(fileId: string) {
    const seq = ++historySeqRef.current;
    const current = () => seq === historySeqRef.current;
    const file = files.find((f) => f.file_id === fileId);
    setHistoryFileName(file?.name ?? fileId);
    setHistoryEntries([]);
    setHistoryError(null);
    setHistoryOpen(true);
    setHistoryLoading(true);
    try {
      const entries = await api.getFileHistory(fileId);
      if (!current()) return;
      entries.sort(
        (a, b) => new Date(b.at).getTime() - new Date(a.at).getTime(),
      );
      setHistoryEntries(entries);
    } catch (e) {
      if (current()) setHistoryError(friendlyError(e));
    } finally {
      if (current()) setHistoryLoading(false);
    }
  }

  function handleMoveRequest(fileId: string) {
    const file = files.find((f) => f.file_id === fileId);
    const srcFolder = file?.folder ?? "";
    setMoveFileId(fileId);
    setMoveFileName(file?.name ?? fileId);
    setMoveSourceFolder(srcFolder);
    setMoveTargetFolder(srcFolder);
    setMoveOpen(true);
  }

  async function handleMoveConfirm() {
    if (!moveFileId) return;
    const fid = moveFileId;
    const target = moveTargetFolder;
    setMoveOpen(false);
    setMoveFileId(null);
    try {
      await api.moveFile(fid, target);
      toast.success("File moved");
      void refresh();
    } catch (e) {
      if (!handleStaleRow(e)) toast.error(friendlyError(e));
    }
  }

  async function handleCreateFolder() {
    const name = newFolderName.trim();
    if (!name) return;
    if (name.includes("/") || name.includes("\\")) {
      toast.error("Folder name cannot contain slashes");
      return;
    }
    if (name.length > 100) {
      toast.error("Folder name is too long (max 100 characters)");
      return;
    }
    // eslint-disable-next-line no-control-regex
    if (/[\x00-\x1f]/.test(name)) {
      toast.error("Folder name contains invalid characters");
      return;
    }
    if (folders.includes(name)) {
      toast.error("Folder already exists");
      return;
    }
    setPendingFolders((prev) => [...prev, name]);
    setCurrentFolder(name);
    setNewFolderOpen(false);
    setNewFolderName("");
    toast.success(`Folder "${name}" created`);
  }

  function handleDeleteFolderRequest(folder: string) {
    setDeleteFolderName(folder);
    setDeleteFolderOpen(true);
  }

  async function handleDeleteFolderConfirm(action: "move" | "delete") {
    // One action per dialog: close it at once and ignore further clicks.
    if (folderBusyRef.current) return;
    folderBusyRef.current = true;
    const folderName = deleteFolderName;
    setDeleteFolderOpen(false);
    const folderFiles = files.filter((f) => f.folder === folderName);
    let succeeded = 0;

    if (action === "move") {
      for (const f of folderFiles) {
        try {
          await api.moveFile(f.file_id, "");
          succeeded++;
        } catch (e) {
          toast.error(`Failed to move ${f.name}: ${friendlyError(e)}`);
        }
      }
      if (succeeded > 0)
        toast.success(
          `Moved ${succeeded} of ${folderFiles.length} file(s) to root`,
        );
    } else {
      for (const f of folderFiles) {
        try {
          await api.deleteFile(f.file_id);
          succeeded++;
        } catch (e) {
          toast.error(`Failed to delete ${f.name}: ${friendlyError(e)}`);
        }
      }
      if (succeeded > 0)
        toast.success(`Deleted ${succeeded} of ${folderFiles.length} file(s)`);
    }

    // Only remove folder from UI if all operations succeeded
    if (succeeded === folderFiles.length) {
      removeFolderFromView(folderName);
    } else if (succeeded > 0) {
      // Partial success — stay on folder so user can see remaining files
      toast.error(
        `${folderFiles.length - succeeded} file(s) could not be processed. Check locked files.`,
      );
    }
    setDeleteFolderName("");
    folderBusyRef.current = false;
    void refresh();
  }

  function removeFolderFromView(folder: string) {
    setFolders((prev) => prev.filter((f) => f !== folder));
    setPendingFolders((prev) => prev.filter((f) => f !== folder));
    if (currentFolderRef.current === folder) setCurrentFolder("");
  }

  // --- Settings ---

  async function handleShareInvite() {
    try {
      const code = await api.exportInvite();
      setInviteCode(code);
      setInviteCopied(false);
      setInviteOpen(true);
    } catch (e) {
      toast.error(friendlyError(e));
    }
  }

  async function handleCopyInvite() {
    try {
      await navigator.clipboard.writeText(inviteCode);
      setInviteCopied(true);
      setTimeout(() => setInviteCopied(false), 2000);
    } catch {
      toast.error("Failed to copy to clipboard");
    }
  }

  async function handleOpenSettings() {
    try {
      const config = await api.getCurrentConfig();
      if (config) {
        setSettingsDisplayName(config.display_name);
        setSettingsLockType(config.default_lock_type);
        setSettingsTtlHours(config.default_ttl_hours);
        setSettingsWorkspaceDir(config.workspace_dir ?? "");
        settingsOriginalDir.current = config.workspace_dir ?? "";
      }
    } catch {
      // Fall back to empty fields
    }
    setSettingsOpen(true);
  }

  const settingsOriginalDir = useRef("");

  async function handleSaveSettings() {
    if (settingsLockType === "timed" && !ttlValid(settingsTtlHours)) {
      toast.error("The TTL must be a whole number of hours, from 1 to 168.");
      return;
    }

    // The folder is sent only when it changed; "" resets it to the default.
    const newDir = settingsWorkspaceDir.trim();
    const dirChanged = newDir !== settingsOriginalDir.current.trim();
    const checkedOut = files.filter((f) => f.status === "LockedByYou").length;
    if (dirChanged && checkedOut > 0) {
      const { ok } = await ask({
        title: "Change the workspace folder?",
        body: (
          <p>
            You have {checkedOut} file{checkedOut === 1 ? "" : "s"} checked out
            in the current folder. Kerveros will no longer find{" "}
            {checkedOut === 1 ? "it" : "them"} there: save or discard{" "}
            {checkedOut === 1 ? "it" : "them"} first, or move the files
            yourself.
          </p>
        ),
        confirm: "Change folder",
        cancel: "Keep the current folder",
      });
      if (!ok) return;
    }

    setSettingsSaving(true);
    try {
      await api.updateConfig({
        displayName: settingsDisplayName,
        defaultLockType: settingsLockType,
        // update_config takes a whole number from 1 to 168. With
        // Indefinite chosen, a TTL that is not valid stays unchanged.
        defaultTtlHours: ttlValid(settingsTtlHours)
          ? settingsTtlHours
          : undefined,
        workspaceDir: dirChanged ? newDir : undefined,
      });
      setDefaultLockType(settingsLockType);
      toast.success("Settings saved");
      setSettingsOpen(false);
    } catch (e) {
      toast.error(friendlyError(e));
    } finally {
      setSettingsSaving(false);
    }
  }

  async function handleBrowseWorkspaceDir() {
    const selected = await open({
      directory: true,
      title: "Select workspace directory",
    });
    if (selected) {
      setSettingsWorkspaceDir(selected);
    }
  }

  async function handleAcceptManifest() {
    const { ok } = await ask({
      title: "Accept the older file list?",
      body: (
        <p>
          Accept it only if your team put back an older copy of the bucket on
          purpose, for example from a backup. Files added after that copy do not
          show. If nobody did this, do not accept: someone else may have changed
          the bucket. Check with your team first.
        </p>
      ),
      confirm: "Accept the file list",
      cancel: "Do not accept",
      destructive: true,
    });
    if (!ok) return;
    setAccepting(true);
    try {
      await api.acceptCurrentManifest();
      toast.success("File list accepted");
    } catch (e) {
      toast.error(friendlyError(e));
    } finally {
      setAccepting(false);
    }
    await refresh();
  }

  async function handleDisconnect() {
    const lockedCount = files.filter((f) => f.status === "LockedByYou").length;
    const { ok, checked: forget } = await ask({
      title: "Disconnect from this workspace?",
      body: (
        <>
          {lockedCount > 0 && (
            <p className="mb-2">
              You have {lockedCount} file{lockedCount === 1 ? "" : "s"} checked
              out. Teammates cannot edit {lockedCount === 1 ? "it" : "them"}{" "}
              until you save, discard or the lock expires.
            </p>
          )}
          <p>
            On a shared computer, also forget the workspace: this removes the
            saved bucket keys and the passphrase from this computer. Checked-out
            files stay in the workspace folder.
          </p>
        </>
      ),
      confirm: "Disconnect",
      checkbox: "Forget on this computer",
    });
    if (!ok) return;
    try {
      await api.disconnect(forget);
    } catch (e) {
      toast.error(friendlyError(e));
      // A failed forget changes nothing: stay connected so the user can retry.
      if (forget) return;
    }
    onDisconnect();
  }

  // --- Who's Editing ---

  const activeEditors = files.filter(
    (f) =>
      f.status === "LockedByYou" ||
      f.status === "LockedByOther" ||
      f.status === "LockedExpired",
  );

  return (
    <main className="container mx-auto flex flex-col gap-4 p-4">
      {/* Drag-and-drop overlay */}
      {isDragOver && (
        <div
          role="status"
          aria-label="Drop files to upload"
          className="fixed inset-0 z-50 bg-primary/5 border-2 border-dashed border-primary/30 flex items-center justify-center"
        >
          <div className="flex flex-col items-center gap-2 text-primary/60">
            <FolderOpen className="size-12" />
            <p className="text-lg font-medium">Drop files to upload</p>
          </div>
        </div>
      )}

      {/* Header: wraps at the 800 px minimum window instead of overflowing */}
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="flex items-center gap-3">
          <button
            onClick={() => setAboutOpen(true)}
            data-tour="about"
            className="flex size-8 items-center justify-center rounded-lg bg-primary text-primary-foreground font-bold text-sm hover:opacity-90 transition-opacity"
            aria-label="About Kerveros"
          >
            K
          </button>
          <h1 className="text-2xl font-bold text-primary">Kerveros</h1>
          <SyncIndicator
            lastSyncedAt={lastSyncedAt}
            isSyncing={isSyncing}
            syncFailed={syncFailed}
          />
        </div>
        <div className="flex flex-wrap items-center justify-end gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => void refresh()}
            disabled={isSyncing}
          >
            Refresh
          </Button>
          <Button
            size="sm"
            data-tour="upload"
            onClick={() => void handleUpload()}
          >
            Upload File
          </Button>
          <Button
            size="sm"
            variant="outline"
            onClick={() => void handleUploadFolder()}
          >
            Upload Folder
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => void handleBackupAll()}
          >
            Backup All
          </Button>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => void handleShareInvite()}
            title="Invite teammate"
            aria-label="Invite teammate"
          >
            <Share2 className="size-4" />
          </Button>
          <Button
            variant="ghost"
            size="sm"
            onClick={() =>
              setTheme(
                theme === "light"
                  ? "dark"
                  : theme === "dark"
                    ? "system"
                    : "light",
              )
            }
            title={
              theme === "system"
                ? "Theme: follow system (click for light)"
                : theme === "light"
                  ? "Theme: light (click for dark)"
                  : "Theme: dark (click for system)"
            }
            aria-label="Cycle theme"
          >
            {theme === "system" ? (
              <Monitor className="size-4" />
            ) : (
              <>
                <Sun className="size-4 dark:hidden" />
                <Moon className="size-4 hidden dark:block" />
              </>
            )}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            data-tour="settings"
            onClick={() => void handleOpenSettings()}
            title="Settings"
            aria-label="Settings"
          >
            <Settings className="size-4" />
          </Button>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => void handleDisconnect()}
          >
            Disconnect
          </Button>
        </div>
      </div>

      {rollback && (
        <div
          role="alert"
          className="flex items-start justify-between gap-3 rounded-lg border border-red-300 bg-red-50 px-4 py-2 text-sm text-red-800 dark:border-red-800 dark:bg-red-950 dark:text-red-200"
        >
          <p>
            <span className="font-medium">
              The file list in the bucket is older than the one this computer
              saw last.
            </span>{" "}
            Someone may have put back an old copy of the bucket. Kerveros
            changes nothing until the newer list returns or you accept this one.
          </p>
          <Button
            size="sm"
            variant="outline"
            onClick={() => void handleAcceptManifest()}
            disabled={accepting}
          >
            {accepting ? "Accepting…" : "Accept this file list"}
          </Button>
        </div>
      )}

      {/* Offline banner — shown after 3+ consecutive sync failures */}
      {!rollback && syncFailCount >= 3 && (
        <div className="flex items-center justify-between rounded-lg border border-red-300 bg-red-50 px-4 py-2 text-sm text-red-800 dark:border-red-800 dark:bg-red-950 dark:text-red-200">
          <span>
            Connection lost — changes from other users won't appear until
            reconnected.
          </span>
          <Button
            size="sm"
            variant="outline"
            onClick={() => void refresh()}
            disabled={isSyncing}
          >
            {isSyncing ? "Retrying..." : "Retry now"}
          </Button>
        </div>
      )}

      {/* Folder bar */}
      <div className="flex items-center gap-1.5 overflow-x-auto">
        <button
          onClick={() => setCurrentFolder("")}
          className={`flex items-center gap-1.5 rounded-md px-3 py-1.5 text-sm font-medium transition-colors ${
            currentFolder === ""
              ? "bg-primary text-primary-foreground"
              : "bg-secondary text-secondary-foreground hover:bg-secondary/80"
          }`}
        >
          <FolderOpen className="size-3.5" />
          All Files
          <Badge variant="secondary" className="ml-1 px-1.5 text-xs">
            {files.length}
          </Badge>
        </button>
        {folders.map((folder) => (
          <div
            key={folder}
            className={`group flex shrink-0 items-center rounded-md text-sm font-medium transition-colors ${
              currentFolder === folder
                ? "bg-primary text-primary-foreground"
                : "bg-secondary text-secondary-foreground hover:bg-secondary/80"
            }`}
          >
            <button
              onClick={() => setCurrentFolder(folder)}
              className="flex items-center gap-1.5 py-1.5 pl-3 pr-1"
            >
              <FolderOpen className="size-3.5" />
              {folder}
              <Badge variant="secondary" className="ml-1 px-1.5 text-xs">
                {files.filter((f) => f.folder === folder).length}
              </Badge>
            </button>
            <button
              aria-label={`Delete folder ${folder}`}
              title={`Delete folder ${folder}`}
              onClick={() => handleDeleteFolderRequest(folder)}
              className="mr-1.5 rounded-full p-0.5 opacity-0 transition-opacity hover:bg-destructive/20 focus:opacity-100 group-hover:opacity-100"
            >
              <X className="size-3" />
            </button>
          </div>
        ))}
        <button
          onClick={() => {
            setNewFolderName("");
            setNewFolderOpen(true);
          }}
          className="flex items-center gap-1 rounded-md px-2.5 py-1.5 text-sm text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground"
          aria-label="Create new folder"
        >
          <FolderPlus className="size-3.5" />
          New
        </button>
      </div>

      {/* Tabs */}
      <Tabs defaultValue="files">
        <TabsList>
          <TabsTrigger value="files">
            Files
            {files.length > 0 && (
              <Badge variant="secondary" className="ml-1.5 px-1.5 text-xs">
                {files.length}
              </Badge>
            )}
          </TabsTrigger>
          <TabsTrigger value="editors">
            Who's Editing
            {activeEditors.length > 0 && (
              <Badge variant="secondary" className="ml-1.5 px-1.5 text-xs">
                {activeEditors.length}
              </Badge>
            )}
          </TabsTrigger>
        </TabsList>

        <TabsContent value="files">
          {isFirstLoad ? (
            // The rollback banner explains a first load that cannot finish.
            rollback ? null : (
              <div className="flex items-center justify-center py-12">
                <Loader2 className="size-6 animate-spin text-primary" />
              </div>
            )
          ) : (currentFolder === ""
              ? files.length
              : files.filter((f) => f.folder === currentFolder).length) === 0 &&
            !searchQuery ? (
            <div className="flex flex-col items-center justify-center gap-5 py-16 text-muted-foreground">
              <div className="flex size-16 items-center justify-center rounded-2xl bg-secondary">
                <FolderOpen className="size-8 text-muted-foreground/40" />
              </div>
              <div className="text-center max-w-md">
                <p className="text-lg font-medium text-foreground">
                  {currentFolder
                    ? `"${currentFolder}" is empty`
                    : files.length === 0
                      ? "Welcome to your vault"
                      : "Your vault is empty"}
                </p>
                <p className="text-sm mt-2">
                  {currentFolder
                    ? `Drag files here or click Upload to add files to "${currentFolder}".`
                    : files.length === 0
                      ? "Drag a folder or a flash drive onto this window to upload everything at once. Files are encrypted on this machine before leaving it. Re-uploading the same source is a safe no-op — duplicates are detected by content."
                      : "Upload files to start collaborating securely. Everything is encrypted before it leaves your machine."}
                </p>
              </div>
              <div className="flex flex-wrap gap-2 justify-center">
                <Button size="sm" onClick={() => void handleUpload()}>
                  Upload File
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() => void handleUploadFolder()}
                >
                  Upload Folder
                </Button>
                {files.length === 0 && (
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => void handleShareInvite()}
                  >
                    <Share2 className="size-3.5 mr-1.5" />
                    Invite a teammate
                  </Button>
                )}
              </div>
              {files.length === 0 && (
                <div className="text-xs text-muted-foreground/70 max-w-md text-center pt-2 border-t">
                  Tip: drop a folder. Kerveros encrypts the files in it and in
                  its subfolders, and reports the outcome of each file. Hidden
                  and system files are skipped. A second drop of the same folder
                  adds no duplicates.
                </div>
              )}
            </div>
          ) : (
            <div className="flex flex-col gap-3">
              {/* Search & Sort bar */}
              <div className="flex items-center gap-2">
                <div className="relative flex-1" data-tour="search">
                  <Search className="absolute left-2.5 top-2.5 size-4 text-muted-foreground" />
                  <Input
                    ref={searchInputRef}
                    placeholder={`Search file names... (${MOD_KEY}K)`}
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    className="pl-9"
                  />
                </div>
                <DropdownMenu>
                  <DropdownMenuTrigger
                    render={
                      <Button variant="outline" size="sm">
                        <ArrowUpDown className="size-4 mr-1.5" />
                        Sort
                      </Button>
                    }
                  />
                  <DropdownMenuContent align="end">
                    <DropdownMenuItem onClick={() => setSortKey("name")}>
                      Name {sortKey === "name" && "•"}
                    </DropdownMenuItem>
                    <DropdownMenuItem onClick={() => setSortKey("date")}>
                      Date {sortKey === "date" && "•"}
                    </DropdownMenuItem>
                    <DropdownMenuItem onClick={() => setSortKey("size")}>
                      Size {sortKey === "size" && "•"}
                    </DropdownMenuItem>
                    <DropdownMenuItem onClick={() => setSortKey("status")}>
                      Status {sortKey === "status" && "•"}
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>

              {displayFiles.length === 0 ? (
                <div className="flex items-center justify-center py-8 text-muted-foreground text-sm">
                  No files match "{searchQuery}"
                </div>
              ) : (
                <VirtualFileList
                  files={displayFiles}
                  busyFileIds={busyFileIds}
                  modifiedFileIds={modifiedFileIds}
                  focusedIndex={selectedIndex}
                  listRef={listRef}
                  onListKeyDown={handleListKeyDown}
                  showFolder={currentFolder === ""}
                  defaultLockType={defaultLockType}
                  searchQuery={searchQuery.trim() || undefined}
                  actions={{
                    onCheckout: (fid, lt) => void handleCheckout(fid, lt),
                    onCheckin: (fid) => void handleCheckin(fid),
                    onCancelCheckout: (fid) => void handleCancelCheckout(fid),
                    onForceUnlock: handleBreakLockRequest,
                    onDownloadCopy: (fid) => void handleDownloadCopy(fid),
                    onMove: handleMoveRequest,
                    onDelete: handleDeleteRequest,
                    onShowHistory: (fid) => void handleShowHistory(fid),
                  }}
                />
              )}
            </div>
          )}
        </TabsContent>

        <TabsContent value="editors">
          {activeEditors.length === 0 ? (
            <div className="flex flex-col items-center justify-center gap-3 py-16 text-muted-foreground">
              <FolderOpen className="size-12 text-muted-foreground/30" />
              <p>Nobody is editing any files right now.</p>
            </div>
          ) : (
            <div className="flex flex-col gap-2">
              {activeEditors.map((file) => {
                const editor =
                  file.status === "LockedByYou"
                    ? "You"
                    : (file.locked_by ?? "Someone");
                const statusText =
                  file.status === "LockedExpired"
                    ? "Lock expired"
                    : file.status === "LockedByYou" && file.expired
                      ? "Lock expired, Save still works"
                      : "Editing";

                return (
                  <div
                    key={file.file_id}
                    className="flex items-center justify-between gap-4 rounded-lg border bg-card px-4 py-3"
                  >
                    <div className="flex items-center gap-2.5 min-w-0">
                      {file.status === "LockedByYou" ? (
                        <span
                          className="flex size-5 shrink-0 items-center justify-center rounded-full bg-emerald-500 text-white"
                          style={{ fontSize: "9px", fontWeight: 700 }}
                        >
                          Y
                        </span>
                      ) : (
                        <span
                          className="flex size-5 shrink-0 items-center justify-center rounded-full bg-amber-500 text-white"
                          style={{ fontSize: "9px", fontWeight: 700 }}
                        >
                          {(file.locked_by?.trim() || "?")
                            .charAt(0)
                            .toUpperCase()}
                        </span>
                      )}
                      <div className="flex flex-col gap-0.5 min-w-0">
                        <span className="font-medium truncate">
                          {file.name}
                        </span>
                        <span className="text-sm text-muted-foreground">
                          {editor} &middot; {statusText}
                          {file.locked_at && (
                            <>
                              {" "}
                              &middot; since{" "}
                              {formatRelativeTime(file.locked_at)}
                            </>
                          )}
                        </span>
                      </div>
                    </div>
                    {file.status === "LockedByYou" && (
                      <Button
                        size="sm"
                        onClick={() => void handleCheckin(file.file_id)}
                        disabled={busyFileIds.has(file.file_id)}
                      >
                        Save & Release
                      </Button>
                    )}
                    {(file.status === "LockedByOther" ||
                      file.status === "LockedExpired") && (
                      <Button
                        size="sm"
                        variant="destructive"
                        onClick={() => handleBreakLockRequest(file.file_id)}
                      >
                        Break lock
                      </Button>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </TabsContent>
      </Tabs>

      {/* Break Lock Dialog */}
      <Dialog
        open={breakLockOpen}
        onOpenChange={(open) => {
          setBreakLockOpen(open);
          if (!open) {
            setBreakLockFileId(null);
            setBreakLockReason("");
          }
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Break Lock</DialogTitle>
            <DialogDescription>
              This will break someone else's edit lock. Please provide a reason.
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="breakLockReason">Reason</Label>
            <Input
              id="breakLockReason"
              value={breakLockReason}
              onChange={(e) => setBreakLockReason(e.target.value)}
              placeholder="e.g. Colleague is on vacation"
              maxLength={200}
            />
            <span className="text-xs text-muted-foreground text-right">
              {breakLockReason.length}/200
            </span>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setBreakLockOpen(false)}>
              Cancel
            </Button>
            <Button
              variant="destructive"
              onClick={() => void handleBreakLockConfirm()}
              disabled={!breakLockReason.trim()}
            >
              Break Lock
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Delete Confirmation Dialog */}
      <Dialog
        open={deleteOpen}
        onOpenChange={(open) => {
          setDeleteOpen(open);
          if (!open) {
            setDeleteFileId(null);
            setDeleteFileName("");
            setDeleteFileFolder("");
          }
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Delete File</DialogTitle>
            <DialogDescription>
              Are you sure you want to permanently delete{" "}
              <strong>{deleteFileName}</strong>
              {deleteFileFolder ? ` from "${deleteFileFolder}"` : ""}? This
              removes the encrypted file from the shared vault for all team
              members. This action cannot be undone.
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setDeleteOpen(false)}>
              Cancel
            </Button>
            <Button
              variant="destructive"
              onClick={() => void handleDeleteConfirm()}
            >
              Delete
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* File History Dialog */}
      <Dialog
        open={historyOpen}
        onOpenChange={(open) => {
          setHistoryOpen(open);
          if (!open) {
            setHistoryEntries([]);
            setHistoryFileName("");
            setHistoryLoading(false);
          }
        }}
      >
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>History: {historyFileName}</DialogTitle>
            <DialogDescription>
              Lock and edit history for this file.
            </DialogDescription>
          </DialogHeader>
          {historyLoading ? (
            <div className="flex items-center justify-center py-8">
              <Loader2 className="size-5 animate-spin text-primary" />
            </div>
          ) : historyError ? (
            <p className="py-4 text-sm text-destructive text-center">
              Could not load the history: {historyError}
            </p>
          ) : historyEntries.length === 0 ? (
            <p className="py-4 text-sm text-muted-foreground text-center">
              No history for this file.
            </p>
          ) : (
            <div className="max-h-80 overflow-y-auto">
              <ActivityLog
                entries={historyEntries}
                fileName={historyFileName}
              />
            </div>
          )}
        </DialogContent>
      </Dialog>

      {/* New Folder Dialog */}
      <Dialog
        open={newFolderOpen}
        onOpenChange={(open) => {
          setNewFolderOpen(open);
          if (!open) setNewFolderName("");
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New Folder</DialogTitle>
            <DialogDescription>
              Create a new folder to organize your files.
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="newFolderName">Folder name</Label>
            <Input
              id="newFolderName"
              value={newFolderName}
              onChange={(e) => setNewFolderName(e.target.value)}
              placeholder="e.g. Patient Records"
              onKeyDown={(e) => {
                if (e.key === "Enter") void handleCreateFolder();
              }}
            />
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setNewFolderOpen(false)}>
              Cancel
            </Button>
            <Button
              onClick={() => void handleCreateFolder()}
              disabled={!newFolderName.trim()}
            >
              Create
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Delete Folder Dialog */}
      <Dialog open={deleteFolderOpen} onOpenChange={setDeleteFolderOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Delete Folder</DialogTitle>
            <DialogDescription>
              {(() => {
                const count = files.filter(
                  (f) => f.folder === deleteFolderName,
                ).length;
                return count === 0
                  ? `Remove the folder "${deleteFolderName}"?`
                  : `"${deleteFolderName}" contains ${count} file(s). What would you like to do?`;
              })()}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setDeleteFolderOpen(false)}
            >
              Cancel
            </Button>
            {files.filter((f) => f.folder === deleteFolderName).length > 0 ? (
              <>
                <Button
                  variant="outline"
                  onClick={() => void handleDeleteFolderConfirm("move")}
                >
                  Move files to root
                </Button>
                <Button
                  variant="destructive"
                  onClick={() => void handleDeleteFolderConfirm("delete")}
                >
                  Delete all files
                </Button>
              </>
            ) : (
              <Button
                variant="destructive"
                onClick={() => {
                  removeFolderFromView(deleteFolderName);
                  setDeleteFolderOpen(false);
                  setDeleteFolderName("");
                }}
              >
                Remove
              </Button>
            )}
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Move File Dialog */}
      <Dialog
        open={moveOpen}
        onOpenChange={(open) => {
          setMoveOpen(open);
          if (!open) {
            setMoveFileId(null);
            setMoveFileName("");
            setMoveSourceFolder("");
            setMoveTargetFolder("");
          }
        }}
      >
        <DialogContent className="flex max-h-[calc(100dvh-2rem)] flex-col">
          <DialogHeader>
            <DialogTitle>Move &ldquo;{moveFileName}&rdquo;</DialogTitle>
            <DialogDescription>
              Select the destination folder.
            </DialogDescription>
          </DialogHeader>
          <div className="-mr-2 flex min-h-0 flex-col gap-2 overflow-y-auto pr-2">
            <button
              onClick={() => setMoveTargetFolder("")}
              className={`flex items-center gap-2 rounded-md px-3 py-2 text-sm transition-colors ${
                moveTargetFolder === ""
                  ? "bg-primary text-primary-foreground"
                  : "bg-secondary text-secondary-foreground hover:bg-secondary/80"
              }`}
            >
              <FolderOpen className="size-4" />
              All Files (root)
              {moveSourceFolder === "" && (
                <span className="text-xs opacity-60 ml-auto">(current)</span>
              )}
            </button>
            {folders.map((folder) => (
              <button
                key={folder}
                onClick={() => setMoveTargetFolder(folder)}
                className={`flex items-center gap-2 rounded-md px-3 py-2 text-sm transition-colors ${
                  moveTargetFolder === folder
                    ? "bg-primary text-primary-foreground"
                    : "bg-secondary text-secondary-foreground hover:bg-secondary/80"
                }`}
              >
                <FolderOpen className="size-4" />
                {folder}
                {moveSourceFolder === folder && (
                  <span className="text-xs opacity-60 ml-auto">(current)</span>
                )}
              </button>
            ))}
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setMoveOpen(false)}>
              Cancel
            </Button>
            <Button
              onClick={() => void handleMoveConfirm()}
              disabled={moveTargetFolder === moveSourceFolder}
            >
              <MoveRight className="size-4 mr-1.5" />
              Move
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Settings Dialog */}
      <Dialog open={settingsOpen} onOpenChange={setSettingsOpen}>
        <DialogContent className="flex max-h-[85vh] flex-col overflow-hidden">
          <DialogHeader>
            <DialogTitle>Settings</DialogTitle>
            <DialogDescription>
              Change your preferences without disconnecting.
            </DialogDescription>
          </DialogHeader>
          <div className="-mr-2 flex flex-1 flex-col gap-4 overflow-y-auto pr-2">
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="settingsDisplayName">Display name</Label>
              <Input
                id="settingsDisplayName"
                value={settingsDisplayName}
                onChange={(e) =>
                  setSettingsDisplayName(e.target.value.slice(0, 50))
                }
                placeholder="Your name"
                maxLength={50}
              />
            </div>
            <div className="flex flex-col gap-1.5">
              <Label>Default lock type</Label>
              <div className="flex gap-2">
                <button
                  onClick={() => setSettingsLockType("timed")}
                  className={`flex-1 rounded-md px-3 py-2 text-sm font-medium transition-colors ${
                    settingsLockType === "timed"
                      ? "bg-primary text-primary-foreground"
                      : "bg-secondary text-secondary-foreground hover:bg-secondary/80"
                  }`}
                >
                  Timed
                </button>
                <button
                  onClick={() => setSettingsLockType("indefinite")}
                  className={`flex-1 rounded-md px-3 py-2 text-sm font-medium transition-colors ${
                    settingsLockType === "indefinite"
                      ? "bg-primary text-primary-foreground"
                      : "bg-secondary text-secondary-foreground hover:bg-secondary/80"
                  }`}
                >
                  Indefinite
                </button>
              </div>
            </div>
            {settingsLockType === "timed" && (
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="settingsTtlHours">Default TTL (hours)</Label>
                <Input
                  id="settingsTtlHours"
                  type="number"
                  min={1}
                  max={168}
                  value={settingsTtlHours}
                  onChange={(e) => {
                    const v = Number(e.target.value);
                    setSettingsTtlHours(isNaN(v) ? 0 : v);
                  }}
                />
                {!ttlValid(settingsTtlHours) && (
                  <p className="text-xs text-destructive">
                    Use a whole number of hours, from 1 to 168 (1 week).
                  </p>
                )}
              </div>
            )}
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="settingsWorkspaceDir">Workspace directory</Label>
              <div className="flex gap-2">
                <Input
                  id="settingsWorkspaceDir"
                  value={settingsWorkspaceDir}
                  onChange={(e) => setSettingsWorkspaceDir(e.target.value)}
                  placeholder="Default: ~/Kerveros"
                  className="flex-1"
                />
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => void handleBrowseWorkspaceDir()}
                >
                  Browse
                </Button>
              </div>
            </div>
            <div className="flex flex-col gap-1.5 pt-2 border-t">
              <Label>Storage maintenance</Label>
              <div className="flex flex-wrap gap-2">
                <Button
                  variant="outline"
                  size="sm"
                  onClick={async () => {
                    try {
                      const count = await api.garbageCollect();
                      toast.success(
                        count > 0
                          ? `Cleaned up ${count} orphaned file(s)`
                          : "Storage is clean — nothing to remove",
                      );
                    } catch (e) {
                      toast.error(friendlyError(e));
                    }
                  }}
                >
                  Clean up orphaned blobs
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={async () => {
                    try {
                      const count = await api.cleanupStaleLocks();
                      toast.success(
                        count > 0
                          ? `Released ${count} stale lock${count === 1 ? "" : "s"}`
                          : "No stale locks — your team is in sync.",
                      );
                      void refresh();
                    } catch (e) {
                      toast.error(friendlyError(e));
                    }
                  }}
                >
                  Release stale locks
                </Button>
              </div>
              <p className="text-xs text-muted-foreground">
                Orphan-blob cleanup removes encrypted files no longer
                referenced. Stale-lock cleanup releases locks older than 30 days
                (Indefinite) or 24h past expiry (Timed).
              </p>
            </div>
            <SettingsExtras />
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setSettingsOpen(false)}>
              Cancel
            </Button>
            <Button
              onClick={() => void handleSaveSettings()}
              disabled={
                settingsSaving ||
                !settingsDisplayName.trim() ||
                (settingsLockType === "timed" && !ttlValid(settingsTtlHours))
              }
            >
              {settingsSaving ? (
                <Loader2 className="size-4 animate-spin mr-1.5" />
              ) : null}
              Save
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      {/* Invite dialog */}
      <Dialog
        open={inviteOpen}
        onOpenChange={(open) => {
          setInviteOpen(open);
          if (!open) setInviteCopied(false);
        }}
      >
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>Invite a teammate</DialogTitle>
            <DialogDescription>
              Share this invite code with your teammate. They&apos;ll paste it
              into Kerveros to connect to the same workspace. Share the
              encryption passphrase separately (in person or via a secure
              channel).
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-3">
            <div className="relative">
              <textarea
                readOnly
                value={inviteCode}
                rows={3}
                className="w-full rounded-lg border bg-secondary/50 px-3 py-2 text-xs font-mono break-all resize-none focus:outline-none"
              />
              <Button
                variant="outline"
                size="sm"
                className="absolute right-2 top-2"
                onClick={() => void handleCopyInvite()}
              >
                <Copy className="size-3.5 mr-1" />
                {inviteCopied ? "Copied!" : "Copy"}
              </Button>
            </div>
            <div className="rounded-lg bg-amber-500/10 border border-amber-500/30 px-3 py-2 text-xs text-amber-700 dark:text-amber-400">
              This code contains your bucket credentials. Only share it with
              trusted teammates. The encryption passphrase is NOT included —
              share it separately.
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setInviteOpen(false)}>
              Done
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* About dialog */}
      <AboutDialog open={aboutOpen} on_close={() => setAboutOpen(false)} />

      <ShortcutsDialog
        open={shortcutsOpen}
        on_close={() => setShortcutsOpen(false)}
      />
      <OnboardingTour ready={lastSyncedAt !== null} />
      <BatchProgress
        run={batch?.run ?? null}
        running={batch?.running ?? false}
        error={batch?.error ?? null}
        on_close={() => setBatch(null)}
      />
      {confirmElement}
    </main>
  );
}

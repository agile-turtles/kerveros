// SPDX-License-Identifier: GPL-3.0-or-later
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

export async function check_for_update(): Promise<Update | null> {
  try {
    const update = await check();
    return update ?? null;
  } catch (err) {
    console.warn("update check failed:", err);
    return null;
  }
}

export async function download_and_install(
  update: Update,
  on_progress: (fraction: number) => void,
): Promise<void> {
  let downloaded = 0;
  let total = 0;
  await update.downloadAndInstall((event) => {
    if (event.event === "Started") {
      total = event.data.contentLength ?? 0;
    } else if (event.event === "Progress") {
      downloaded += event.data.chunkLength;
      on_progress(total > 0 ? downloaded / total : 0);
    }
  });
}

export async function relaunch_app(): Promise<void> {
  await relaunch();
}

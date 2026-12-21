// SPDX-License-Identifier: GPL-3.0-or-later
/** The shortcut modifier as the user's keyboard shows it. */
export const MOD_KEY =
  typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent)
    ? "⌘"
    : "Ctrl+";

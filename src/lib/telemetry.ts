// SPDX-License-Identifier: GPL-3.0-or-later
import { invoke } from "@tauri-apps/api/core";
import * as Sentry from "@sentry/react";

const DSN =
  (import.meta.env.VITE_KERVEROS_SENTRY_DSN as string | undefined) ?? "";

export type ConsentState = "unset" | "on" | "off";

let initialized = false;

const OPENING = new Set(["'", '"', "\u2018", "\u201c"]);
const CLOSING: Record<string, string> = {
  "\u2018": "\u2019",
  "\u201c": "\u201d",
};
const AFTER_CLOSE = ".,;:)]}!?";

/** Remove what can name a user's files from an error text: text in quotes
 * (the app quotes file and folder names) and anything that looks like a
 * path. Mirrors `telemetry::scrub` in the Rust core. */
export function scrub(text: string): string {
  const chars = Array.from(text);
  let out = "";
  let i = 0;
  while (i < chars.length) {
    const c = chars[i];
    const prev = i > 0 ? chars[i - 1] : "";
    const opens =
      OPENING.has(c) && (i === 0 || /\s/.test(prev) || "([{".includes(prev));
    if (opens) {
      const close = CLOSING[c] ?? c;
      let end = -1;
      for (let j = i + 1; j < chars.length; j++) {
        const next = j + 1 < chars.length ? chars[j + 1] : "";
        if (
          chars[j] === close &&
          (next === "" || /\s/.test(next) || AFTER_CLOSE.includes(next))
        ) {
          end = j;
          break;
        }
      }
      if (end >= 0) {
        out += `${c}…${close}`;
        i = end + 1;
        continue;
      }
    }
    out += c;
    i++;
  }
  // A path can hold spaces ("Lab results.pdf"), so nothing shows where it
  // ends: everything from the first word that looks like a path to the end
  // of its line goes.
  const looks_like_path = (word: string) =>
    word.includes("/") || word.includes("\\") || /^[A-Za-z]:./.test(word);
  return out
    .split("\n")
    .map((line) => {
      const words = line.split(" ");
      const k = words.findIndex(looks_like_path);
      return k < 0 ? line : [...words.slice(0, k), "<path>"].join(" ");
    })
    .join("\n");
}

function scrub_event(event: Sentry.ErrorEvent): Sentry.ErrorEvent {
  delete event.user;
  delete event.breadcrumbs;
  delete event.request;
  if (typeof event.message === "string") event.message = scrub(event.message);
  for (const ex of event.exception?.values ?? []) {
    if (typeof ex.value === "string") ex.value = scrub(ex.value);
  }
  return event;
}

function ensure_init(): void {
  if (initialized || !DSN) return;
  Sentry.init({
    dsn: DSN,
    // Sentry v11 replaced `sendDefaultPii` with per-category
    // `dataCollection`, and leaving it unset now collects everything. Keep
    // the old `sendDefaultPii: false` contract (see privacy.html): no
    // user/IP inference, cookies, headers, bodies, query strings or locals.
    dataCollection: {
      userInfo: false,
      cookies: false,
      httpHeaders: false,
      httpBodies: [],
      urlQueryParams: false,
      stackFrameVariables: false,
    },
    // No breadcrumbs: DOM breadcrumbs carry file names from the page, and
    // fetch breadcrumbs carry the passphrase-check hash prefix.
    beforeBreadcrumb: () => null,
    // No session pings: the consent text promises a report only when the app
    // crashes. A release build sets SENTRY_RELEASE, and with it the default
    // session integration would report every start.
    integrations: (defaults) =>
      defaults.filter((i) => i.name !== "BrowserSession"),
    beforeSend: (event) => scrub_event(event),
  });
  initialized = true;
}

export async function load_consent(): Promise<ConsentState> {
  const raw = await invoke<string>("get_telemetry");
  if (raw === "on") {
    ensure_init();
    return "on";
  }
  if (raw === "off") return "off";
  return "unset";
}

export async function set_consent(value: "on" | "off"): Promise<void> {
  await invoke("set_telemetry", { value });
  if (value === "on") {
    ensure_init();
  } else if (initialized) {
    // "Turn off" stops sending now, not at the next launch.
    await Sentry.close();
    initialized = false;
  }
}

/** Test hook: the options passed to `Sentry.init`. */
export const __test__ = { scrub_event };

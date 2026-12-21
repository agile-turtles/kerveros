// SPDX-License-Identifier: GPL-3.0-or-later
// Frontend regression tests: each scenario reproduces a defect found by an
// audit (the 2026-12-20 audit's groups B, C and D, and F1) and asserts the
// correct behaviour.
//
//   node scripts/ui-mock/regress.mjs [--skip-build] [--shots] [scenario ...]
//   --shots saves a screenshot where a scenario calls shot() (in $TMPDIR/kerveros-regress/shots)
//
// Builds the production frontend twice (no Sentry DSN, and a DSN on a
// regional *.ingest.us.sentry.io host), serves each build with the CSP from
// src-tauri/tauri.conf.json, and drives it in headless Chromium with the
// mocked IPC from mock-ipc.js. Needs playwright-core (the playwright-cli
// install that shoot.sh uses) and a Playwright Chromium.
import http from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const HERE = path.dirname(new URL(import.meta.url).pathname);
const ROOT = path.resolve(HERE, "../..");
const MOCK = fs.readFileSync(path.join(HERE, "mock-ipc.js"), "utf8");
const CSP = JSON.parse(
  fs.readFileSync(path.join(ROOT, "src-tauri/tauri.conf.json"), "utf8"),
).app.security.csp;
const SENTRY_DSN = "https://k@o1.ingest.us.sentry.io/1";
const BUILD = path.join(os.tmpdir(), "kerveros-regress");

function load_playwright() {
  const bases = [ROOT];
  try {
    const g = execFileSync("npm", ["root", "-g"]).toString().trim();
    bases.push(path.join(g, "@playwright/cli"), path.join(g, "playwright"), g);
  } catch {}
  for (const base of bases) {
    try {
      return require(require.resolve("playwright-core", { paths: [base] }));
    } catch {}
  }
  throw new Error("playwright-core not found: npm i -g @playwright/cli");
}

async function launch(chromium) {
  if (process.env.KERVEROS_CHROMIUM)
    return chromium.launch({ executablePath: process.env.KERVEROS_CHROMIUM });
  try {
    return await chromium.launch();
  } catch (first) {
    for (const cache of [
      path.join(os.homedir(), "Library/Caches/ms-playwright"),
      path.join(os.homedir(), ".cache/ms-playwright"),
    ]) {
      if (!fs.existsSync(cache)) continue;
      for (const d of fs.readdirSync(cache).filter((d) => d.startsWith("chromium_headless_shell-")).sort().reverse()) {
        for (const sub of fs.readdirSync(path.join(cache, d))) {
          const exe = path.join(cache, d, sub, "chrome-headless-shell");
          if (fs.existsSync(exe)) return chromium.launch({ executablePath: exe });
        }
      }
    }
    throw first;
  }
}

function build() {
  for (const [dir, dsn] of [["plain", ""], ["sentry", SENTRY_DSN]]) {
    execFileSync("npx", ["vite", "build", "--emptyOutDir", "--outDir", path.join(BUILD, dir)], {
      cwd: ROOT,
      stdio: ["ignore", "ignore", "inherit"],
      env: { ...process.env, VITE_KERVEROS_SENTRY_DSN: dsn },
    });
  }
}

function serve(dir, port) {
  const types = { ".js": "text/javascript", ".css": "text/css", ".html": "text/html", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".png": "image/png" };
  return new Promise((res) => {
    const s = http.createServer((req, rsp) => {
      let p = path.join(dir, decodeURIComponent(new URL(req.url, "http://x").pathname));
      if (!fs.existsSync(p) || fs.statSync(p).isDirectory()) p = path.join(dir, "index.html");
      const headers = { "content-type": types[path.extname(p)] || "application/octet-stream" };
      if (p.endsWith(".html")) headers["content-security-policy"] = CSP;
      rsp.writeHead(200, headers);
      fs.createReadStream(p).pipe(rsp);
    });
    s.listen(port, "127.0.0.1", () => res(s));
  });
}

const args = process.argv.slice(2);
if (!args.includes("--skip-build")) build();
const want = args.filter((a) => !a.startsWith("--"));
const shot = async (page, name) => {
  if (!args.includes("--shots")) return;
  fs.mkdirSync(path.join(BUILD, "shots"), { recursive: true });
  await page.screenshot({ path: path.join(BUILD, "shots", `${name}.png`) });
};
const { chromium } = load_playwright();
const browser = await launch(chromium);
const plain = await serve(path.join(BUILD, "plain"), 4190);
const sentry = await serve(path.join(BUILD, "sentry"), 4191);

let last_page = null;

// `before(ctx)` runs before the page loads (for routes that must catch the first requests).
async function open({ scenario = "browser", extra = [], port = 4190, w = 1200, h = 800, ua, before } = {}) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, ...(ua ? { userAgent: ua } : {}) });
  if (before) await before(ctx);
  const page = await ctx.newPage();
  last_page = page;
  page.errors = [];
  page.on("pageerror", (e) => page.errors.push(e.message));
  await page.route("**/favicon.ico", (r) => r.fulfill({ status: 204 }));
  await page.addInitScript(MOCK);
  for (const s of extra) await page.addInitScript(s);
  await page.goto(`http://127.0.0.1:${port}/?scenario=${scenario}`);
  if (scenario === "browser") await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
  else await page.locator("body").waitFor();
  return { ctx, page };
}
const calls = (page, re) => page.evaluate((src) => window.__CALLS__.filter((c) => new RegExp(src).test(c.cmd)).map((c) => ({ cmd: c.cmd, args: c.args })), re.source);
const toasts = (page) => page.$$eval("[data-sonner-toast]", (els) => els.map((e) => e.innerText.replace(/\s+/g, " ").trim()));
const dialog_count = (page) => page.locator("[role=dialog]:visible, [role=alertdialog]:visible").count();
// Installs a mock handler written in this file (test code, not input) in the page.
const set_handler = (page, cmd, src) => page.evaluate(([c, s]) => { window.__H__[c] = eval(s); }, [cmd, src]);
const chip = (page, name) => page.getByRole("button", { name: new RegExp(`^${name}\\b`) }).first();
async function settle(page, ms = 400) { await page.waitForTimeout(ms); }

async function connect_setup(page) {
  await page.getByRole("button", { name: /Tigris/ }).click();
  await page.locator("#bucket").fill("acme-clinic");
  await page.locator("#accessKey").fill("tid_EXAMPLE");
  await page.locator("#secretKey").fill("tsec_EXAMPLE");
  await page.getByRole("button", { name: "Test Connection" }).click();
  await page.getByText("Connected successfully").waitFor();
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.locator("#passphrase").waitFor();
}

const S = {};

// B1: Enter belongs to the file list, not to every button, menu and dialog.
S.b1_enter_on_dialog_button = async (t) => {
  const { ctx, page } = await open();
  await chip(page, "Clinic").click();
  await page.keyboard.press("ArrowDown");
  await page.getByRole("button", { name: "About Kerveros" }).click();
  const close = page.getByRole("dialog").getByRole("button", { name: "Close", exact: true }).first();
  await close.focus();
  await page.keyboard.press("Enter");
  await settle(page, 500);
  t.eq((await calls(page, /^checkin_file$/)).length, 0, "Enter on the About dialog's Close button checked a file in");
  t.eq(await dialog_count(page), 0, "the About dialog stays open");
  await ctx.close();
};

S.b1_enter_in_menu = async (t) => {
  const { ctx, page } = await open();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await page.getByRole("button", { name: "Actions" }).nth(1).focus();
  await page.keyboard.press("Enter");
  await page.getByRole("menuitem", { name: "History" }).waitFor();
  await page.getByRole("menuitem", { name: "History" }).focus();
  await page.keyboard.press("Enter");
  await settle(page, 500);
  const cmds = (await calls(page, /checkout|checkin|history|download|cancel/)).map((c) => c.cmd);
  t.deepEq(cmds, ["get_file_history"], "Enter in the row menu ran other actions");
  await ctx.close();
};

S.b1_enter_on_delete_cancel = async (t) => {
  const { ctx, page } = await open();
  await chip(page, "Finance").click();
  await page.keyboard.press("ArrowDown");
  await page.getByRole("button", { name: "Actions" }).first().click();
  await page.getByRole("menuitem", { name: /Delete/ }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).focus();
  await page.keyboard.press("Enter");
  await settle(page, 500);
  t.eq((await calls(page, /checkout|checkin|delete_file|download/)).length, 0, "Enter on Cancel in the delete dialog ran a file action");
  t.eq(await dialog_count(page), 0, "the delete dialog stays open");
  await ctx.close();
};

S.b1_enter_runs_row_action = async (t) => {
  const { ctx, page } = await open();
  await chip(page, "Finance").click();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await settle(page, 500);
  const co = await calls(page, /^checkout_file$/);
  t.eq(co.length, 1, "ArrowDown + Enter after a folder click did not open the file");
  t.eq(co[0]?.args?.fileId, "a1", "Enter opened the wrong file");
  t.eq(co[0]?.args?.lockType, undefined, "Enter ignored the default lock type (sent a fixed one)");
  await ctx.close();
};

// B2: the batch dialog closes, and only opens for its own batch.
async function drop(page, paths) {
  await page.evaluate((p) => window.__emit("tauri://drag-drop", { paths: p, position: { x: 10, y: 10 } }), paths);
}
S.b2_batch_dialog_closes_after_error = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "upload_files_batch", `async () => {
    await new Promise((r) => setTimeout(r, 150));
    window.__emit("upload_batch_outcome", { kind: "uploaded", file_id: "n1", name: "a.pdf", size: 1 });
    window.__emit("upload_progress", { completed: 1, total: 2, current_file: "a.pdf", skipped: 0, failed: 0 });
    await new Promise((r) => setTimeout(r, 200));
    throw "Another user is updating the workspace. Please try again in a moment.";
  }`);
  await drop(page, ["/Users/maria/a.pdf", "/Users/maria/b.pdf"]);
  await page.getByRole("dialog").getByRole("button", { name: "Close", exact: true }).last().waitFor();
  await settle(page, 300);
  await page.locator("[data-slot=dialog-footer] button", { hasText: "Close" }).click();
  await settle(page);
  t.eq(await dialog_count(page), 0, "the batch dialog stays open after Close");
  let ok = true;
  try { await page.getByRole("button", { name: "Refresh", exact: true }).click({ timeout: 1500 }); } catch { ok = false; }
  t.ok(ok, "the app stays blocked behind the batch dialog");
  await ctx.close();
};

S.b2_batch_dialog_closes_after_success = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "upload_files_batch", `async () => {
    await new Promise((r) => setTimeout(r, 150));
    window.__emit("upload_batch_outcome", { kind: "uploaded", file_id: "n1", name: "a.pdf", size: 1 });
    window.__emit("upload_batch_outcome", { kind: "uploaded", file_id: "n2", name: "b.pdf", size: 1 });
    window.__emit("upload_progress", { completed: 2, total: 2, current_file: "b.pdf", skipped: 0, failed: 0 });
    return ["n1", "n2"];
  }`);
  await drop(page, ["/Users/maria/a.pdf", "/Users/maria/b.pdf"]);
  await page.getByText("Upload complete").waitFor();
  await page.locator("[data-slot=dialog-footer] button", { hasText: "Close" }).click();
  await settle(page);
  t.eq(await dialog_count(page), 0, "Close does not close a finished batch");
  await drop(page, ["/Users/maria/c.pdf", "/Users/maria/d.pdf"]);
  await page.getByText("Upload complete").waitFor();
  await page.keyboard.press("Escape");
  await settle(page);
  t.eq(await dialog_count(page), 0, "Escape does not close a finished batch");
  await ctx.close();
};

S.b2_upload_folder_reports_each_file = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "plugin:dialog|open", `() => "/Users/maria/Scans"`);
  await set_handler(page, "upload_folder", `async () => {
    await new Promise((r) => setTimeout(r, 150));
    window.__emit("upload_batch_outcome", { kind: "skipped_name_conflict", name: "index.html" });
    window.__emit("upload_batch_outcome", { kind: "uploaded", file_id: "n1", name: "x.pdf", size: 1 });
    window.__emit("upload_progress", { completed: 2, total: 3, current_file: "x.pdf", skipped: 1, failed: 0 });
    await new Promise((r) => setTimeout(r, 400));
    window.__emit("upload_batch_outcome", { kind: "failed", name: "y.pdf", reason: "upload failed: HTTP 503" });
    window.__emit("upload_progress", { completed: 3, total: 3, current_file: "y.pdf", skipped: 1, failed: 1 });
    return ["n1", "n2", "n3"];
  }`);
  await page.getByRole("button", { name: "Upload Folder" }).first().click();
  await page.getByText("Upload complete").waitFor();
  const text = (await page.getByRole("dialog").innerText()).replace(/\s+/g, " ");
  t.ok(/Uploaded 1\b/.test(text) && /Failed 1\b/.test(text) && /Name conflict 1\b/.test(text), `wrong folder summary: ${text.slice(0, 160)}`);
  t.ok(!(await toasts(page)).some((x) => /Uploaded 3/.test(x)), "a toast claims 3 uploads");
  await page.locator("[data-slot=dialog-footer] button", { hasText: "Close" }).click();
  await settle(page);
  t.eq(await dialog_count(page), 0, "the folder summary does not close");
  await ctx.close();
};

S.b2_stray_events_open_nothing = async (t) => {
  const { ctx, page } = await open();
  await page.evaluate(() => {
    window.__emit("upload_batch_outcome", { kind: "uploaded", file_id: "n1", name: "x.pdf", size: 1 });
    window.__emit("upload_progress", { completed: 1, total: 5, current_file: "x.pdf", skipped: 0, failed: 0 });
  });
  await settle(page);
  t.eq(await dialog_count(page), 0, "an upload event outside a batch opened the batch dialog");
  await ctx.close();
};

// B3: Discard asks first; a failed modified check keeps "Modified".
S.b3_discard_asks_first = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "check_modified_files", `() => ["a3"]`);
  await page.keyboard.press("Control+r");
  await chip(page, "Clinic").click();
  await page.getByText("Modified", { exact: true }).waitFor();
  await page.getByRole("button", { name: "Actions" }).first().click();
  await page.getByRole("menuitem", { name: /Discard/ }).click();
  await settle(page);
  t.eq(await dialog_count(page), 1, "Discard deletes edits without a question");
  await page.getByRole("dialog").getByRole("button", { name: "Keep editing" }).click();
  await settle(page);
  t.eq((await calls(page, /^cancel_checkout_file$/)).length, 0, "'Keep editing' still discarded the edits");
  await page.getByRole("button", { name: "Actions" }).first().click();
  await page.getByRole("menuitem", { name: /Discard/ }).click();
  await page.getByRole("dialog").getByRole("button", { name: /Discard/ }).click().catch(() => {});
  await settle(page);
  t.eq((await calls(page, /^cancel_checkout_file$/)).length, 1, "confirming Discard did not discard");
  await ctx.close();
};

S.b3_modified_survives_failed_check = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "check_modified_files", `() => ["a3"]`);
  await page.keyboard.press("Control+r");
  await chip(page, "Clinic").click();
  await page.getByText("Modified", { exact: true }).waitFor();
  await set_handler(page, "check_modified_files", `() => { throw "S3 error: Connection timed out"; }`);
  await page.keyboard.press("Control+r");
  await settle(page, 600);
  t.eq(await page.getByText("Modified", { exact: true }).count(), 1, "a failed check hides Modified");
  await ctx.close();
};

// B4 + B16: Disconnect asks in the app, and can forget this computer.
S.b4_disconnect_asks = async (t) => {
  const { ctx, page } = await open();
  page.on("dialog", (d) => d.dismiss());
  await page.getByRole("button", { name: "Disconnect" }).click();
  await settle(page);
  t.eq(await dialog_count(page), 1, "Disconnect does not ask");
  await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click().catch(() => {});
  await settle(page);
  t.eq((await calls(page, /^disconnect$/)).length, 0, "Cancel still disconnected");
  t.eq(await page.getByRole("button", { name: "Refresh", exact: true }).count(), 1, "Cancel left the file browser");
  await ctx.close();
};

S.b16_forget_this_computer = async (t) => {
  for (const forget of [false, true]) {
    const { ctx, page } = await open();
    await page.getByRole("button", { name: "Disconnect" }).click();
    const box = page.getByRole("checkbox", { name: /Forget/ });
    const has = (await box.count()) === 1;
    t.ok(has, "no 'Forget on this computer' option");
    if (has && forget) await box.check();
    await page.getByRole("dialog").getByRole("button", { name: "Disconnect" }).click().catch(() => {});
    await page.getByText("Connect your storage").waitFor({ timeout: 2000 }).catch(() => {});
    const d = await calls(page, /^disconnect$/);
    t.eq(d.length, 1, "Disconnect did not disconnect");
    t.eq(Boolean(d[0]?.args?.forget), forget, `forget=${forget} not passed`);
    await ctx.close();
  }
};

S.b16_failed_forget_stays_connected = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "disconnect", `({ forget }) => { if (forget) throw "Could not forget this computer: Keychain error: user canceled"; return null; }`);
  await page.getByRole("button", { name: "Disconnect" }).click();
  await page.getByRole("checkbox", { name: /Forget/ }).check();
  await page.getByRole("dialog").getByRole("button", { name: "Disconnect" }).click();
  await settle(page);
  t.eq(await page.getByRole("button", { name: "Refresh", exact: true }).count(), 1, "a failed forget left the file browser");
  t.ok((await toasts(page)).some((x) => /Could not forget/.test(x)), "a failed forget shows no error");
  await ctx.close();
};

// B5: one breach check, on Continue; the user is told it goes online.
S.b5_breach_check_once = async (t) => {
  const pass = "Clinic-Vault-2026";
  const h = crypto.createHash("sha1").update(pass).digest("hex").toUpperCase();
  const { ctx, page } = await open({ scenario: "setup" });
  const reqs = [];
  await ctx.route("https://api.pwnedpasswords.com/**", (route) => {
    reqs.push(route.request().url().slice(-5));
    return route.fulfill({ status: 200, body: `${h.slice(5)}:42\r\n0000000000000000000000000000000000A:1\r\n` });
  });
  await connect_setup(page);
  await page.locator("#passphrase").click();
  for (const ch of pass) { await page.keyboard.type(ch); await page.waitForTimeout(ch === "-" ? 800 : 60); }
  await settle(page, 800);
  t.eq(reqs.length, 0, `typing sent ${reqs.length} hash prefixes`);
  t.ok(/pwnedpasswords|Have I Been Pwned/i.test(await page.locator("body").innerText()), "the page does not say the check goes online");
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.getByText("Found in known data breaches").waitFor({ timeout: 3000 }).catch(() => {});
  t.eq(reqs.length, 1, `Continue sent ${reqs.length} requests`);
  t.eq(await page.getByText("Found in known data breaches").count(), 1, "a breached passphrase shows no warning");
  t.eq(await page.locator("#passphrase").count(), 1, "a breached passphrase advanced without a stop");
  await page.getByRole("button", { name: /Continue anyway/ }).click().catch(() => {});
  await page.locator("#displayName").waitFor({ timeout: 2000 }).catch(() => {});
  t.eq(await page.locator("#displayName").count(), 1, "'Continue anyway' does not advance");
  t.eq(reqs.length, 1, "'Continue anyway' checked again");
  await ctx.close();
};

// B6: drops go to the open folder, through the batch path.
S.b6_drop_into_open_folder = async (t) => {
  const { ctx, page } = await open();
  await chip(page, "Clinic").click();
  await drop(page, ["/Users/maria/Scans-2026"]);
  await settle(page);
  t.eq((await calls(page, /^upload_file$/)).length, 0, "a single drop went to upload_file (fails on folders)");
  const b = await calls(page, /^upload_files_batch$/);
  t.eq(b[0]?.args?.folder, "Clinic", "a dropped folder did not land in the open folder");
  t.deepEq(b[0]?.args?.filePaths, ["/Users/maria/Scans-2026"], "wrong drop paths");
  await ctx.close();
};

// B7: Settings use the lock type, reset the folder, and warn on a move.
S.b7_default_lock_type = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "update_config", `(a) => { Object.assign(window.__STATE__.config, { default_lock_type: a.defaultLockType ?? window.__STATE__.config.default_lock_type }); return null; }`);
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: "Indefinite", exact: true }).click();
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await settle(page);
  const u = await calls(page, /^update_config$/);
  t.eq(u[0]?.args?.defaultLockType, "indefinite", "the lock type was not saved");
  t.eq(u[0]?.args?.workspaceDir, undefined, "an unchanged folder was sent");
  await page.getByRole("button", { name: "Edit", exact: true }).first().click();
  await settle(page);
  const co = await calls(page, /^checkout_file$/);
  t.ok(co.length === 1 && (co[0].args.lockType === undefined || co[0].args.lockType === "indefinite"), `Edit used lock type ${co[0]?.args?.lockType}`);
  await ctx.close();
};

S.b7_clear_folder_resets = async (t) => {
  const { ctx, page } = await open();
  await page.evaluate(() => { window.__STATE__.config.workspace_dir = "/Volumes/USB/vault"; window.__STATE__.files = window.__STATE__.files.filter((f) => f.status !== "LockedByYou"); });
  await page.keyboard.press("Control+r");
  await page.getByText("Patient-intake-form.docx").waitFor({ state: "detached" });
  await page.getByRole("button", { name: "Settings" }).click();
  await page.locator("#settingsWorkspaceDir").fill("");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await settle(page);
  const u = await calls(page, /^update_config$/);
  t.eq(u[0]?.args?.workspaceDir, "", "clearing the folder did not reset it");
  await ctx.close();
};

S.b7_folder_change_asks = async (t) => {
  const { ctx, page } = await open();
  page.on("dialog", (d) => d.dismiss());
  await page.getByRole("button", { name: "Settings" }).click();
  await page.locator("#settingsWorkspaceDir").fill("/Volumes/USB/vault");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await settle(page);
  const asked = await page.getByText(/checked out/i).count();
  t.ok(asked > 0, "no warning about checked-out files on a folder change");
  await page.getByRole("button", { name: "Keep the current folder" }).click().catch(() => {});
  await settle(page);
  t.eq((await calls(page, /^update_config$/)).length, 0, "the folder changed without the user's go");
  await ctx.close();
};

// B8: a new empty folder survives a refresh.
S.b8_new_folder_survives_refresh = async (t) => {
  const { ctx, page } = await open();
  await page.getByRole("button", { name: "Create new folder" }).click();
  await page.locator("#newFolderName").fill("Invoices 2027");
  await page.getByRole("button", { name: "Create", exact: true }).click();
  await settle(page);
  await page.keyboard.press("Control+r");
  await settle(page, 600);
  t.eq(await chip(page, "Invoices 2027").count(), 1, "the new folder vanished on refresh");
  await ctx.close();
};

// B9: All Files shows every file, with its folder.
S.b9_all_files_shows_every_file = async (t) => {
  const { ctx, page } = await open();
  const main = (await page.locator("main").innerText()).replace(/\s+/g, " ");
  for (const n of ["Q3-payroll.xlsx", "Patient-intake-form.docx", "Brand-Logo-v3.svg"]) t.ok(main.includes(n), `All Files hides ${n}`);
  t.ok(/All Files 5\b/.test(main), "the All Files count is not the total");
  await page.evaluate(() => { window.__STATE__.files = window.__STATE__.files.filter((f) => f.folder !== ""); });
  await page.keyboard.press("Control+r");
  await settle(page, 600);
  const after = (await page.locator("main").innerText()).replace(/\s+/g, " ");
  t.ok(!/vault is empty|Welcome to your vault/.test(after), "files in folders show the empty state");
  await ctx.close();
};

// B10: dialogs and the header fit the 800x600 minimum window.
S.b10_minimum_window = async (t) => {
  const { ctx, page } = await open({ w: 800, h: 600 });
  const o = await page.evaluate(() => ({ s: document.documentElement.scrollWidth, c: document.documentElement.clientWidth }));
  t.ok(o.s <= o.c, `the page scrolls sideways (${o.s} > ${o.c})`);
  const disc = await page.getByRole("button", { name: "Disconnect" }).boundingBox();
  t.ok(disc && disc.x + disc.width <= 800, "Disconnect is cut off");
  await page.evaluate(() => { window.__STATE__.folders = Array.from({ length: 14 }, (_, i) => `Patient ${String(i + 1).padStart(2, "0")}`); });
  await page.keyboard.press("Control+r");
  await settle(page);
  await page.getByRole("button", { name: "Actions" }).first().click();
  await page.getByRole("menuitem", { name: /Move to/ }).click();
  const mv = page.getByRole("dialog").getByRole("button", { name: "Move", exact: true });
  await mv.waitFor();
  const d = await page.getByRole("dialog").boundingBox();
  t.ok(d && d.y >= 0 && d.y + d.height <= 600, `the Move dialog overflows (${Math.round(d?.y)}..${Math.round((d?.y ?? 0) + (d?.height ?? 0))})`);
  await ctx.close();
};

// B11: the folder-delete dialog acts once.
S.b11_folder_delete_acts_once = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "move_file", `async () => { await new Promise((r) => setTimeout(r, 800)); return null; }`);
  await page.getByRole("button", { name: "Delete folder Finance", exact: true }).click({ force: true });
  await page.getByRole("button", { name: "Move files to root" }).click();
  await page.getByRole("button", { name: "Delete all files" }).click({ timeout: 400 }).catch(() => {});
  await settle(page, 1200);
  const seq = (await calls(page, /^(move_file|delete_file)$/)).map((c) => `${c.cmd}(${c.args.fileId})`);
  t.deepEq(seq, ["move_file(a1)"], "the folder dialog acted twice");
  await ctx.close();
};

// B13: an older refresh never overwrites a newer one.
S.b13_refresh_race = async (t) => {
  const { ctx, page } = await open();
  await page.evaluate(() => {
    let n = 0;
    const s0 = window.__STATE__.files.map((f) => ({ ...f }));
    const s1 = s0.map((f) => (f.file_id === "a4" ? { ...f, status: "LockedByYou", locked_at: new Date().toISOString(), expires_at: null, lock_type: "Indefinite", expired: false } : f));
    window.__H__.list_files = async () => {
      n++;
      if (n === 1) { await new Promise((r) => setTimeout(r, 1500)); return s0; }
      return s1;
    };
  });
  await page.keyboard.press("Control+r");
  await settle(page, 100);
  await page.getByRole("button", { name: "Edit", exact: true }).first().click();
  await page.waitForTimeout(2200);
  t.eq(await page.getByText("You are editing").count(), 2, "a slow, older refresh overwrote the newer list");
  await ctx.close();
};

// B14: a failed auto-connect keeps the saved settings and offers Retry.
S.b14_autoconnect_failure = async (t) => {
  const raw = `S3 operation failed: Connection failed: DispatchFailure(ConnectorError { kind: Io, source: hyper_util::client::legacy::Error(Connect, ConnectError("dns error")) })`;
  const { ctx, page } = await open({ scenario: "browser-offline", extra: [`window.__FAILS__ = 1; window.__H__.setup_bucket = () => { if (window.__FAILS__-- > 0) throw ${JSON.stringify(raw)}; return null; };`] }).catch(async () => ({}));
  if (!page) return t.ok(false, "page did not load");
  await page.getByRole("button", { name: /Retry/ }).waitFor({ timeout: 3000 }).catch(() => {});
  const text = (await page.locator("body").innerText()).replace(/\s+/g, " ");
  t.ok(!/DispatchFailure|hyper_util/.test(text), "the raw connection error is shown");
  t.eq(await page.getByRole("button", { name: /Retry/ }).count(), 1, "no Retry button");
  const ep = await page.locator("#endpoint").inputValue().catch(() => "");
  t.eq(ep, "https://fly.storage.tigris.dev", "the wizard lost the saved endpoint");
  await page.getByRole("button", { name: /Retry/ }).click().catch(() => {});
  await page.getByRole("button", { name: "Refresh", exact: true }).waitFor({ timeout: 3000 }).catch(() => {});
  t.eq(await page.getByRole("button", { name: "Refresh", exact: true }).count(), 1, "Retry did not connect");
  await ctx.close();
};

// B15: history and audit export report their errors.
S.b15_history_error = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "get_file_history", `() => { throw "S3 error: HTTP 403 — Access denied."; }`);
  await page.getByRole("button", { name: "Actions" }).first().click();
  await page.getByRole("menuitem", { name: "History" }).click();
  await settle(page, 500);
  const d = (await page.getByRole("dialog").innerText()).replace(/\s+/g, " ");
  t.ok(!/No history/.test(d), "a failed history request says 'No history'");
  t.ok(/could not|couldn't|failed/i.test(d), "a failed history request shows no error");
  await ctx.close();
};

S.b15_audit_export_partial = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "plugin:dialog|save", `() => "/Users/maria/audit.csv"`);
  await set_handler(page, "get_file_history", `({ fileId }) => { if (fileId === "a3") throw "S3 error: Connection timed out"; return [{ file_id: fileId, action: "locked", by: "Μαρία", at: "2026-12-01T10:00:00Z", lock_type: "timed" }]; }`);
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: /Export audit log/ }).click();
  await settle(page, 900);
  const ts = await toasts(page);
  t.ok(!ts.some((x) => /^Audit log exported$/.test(x)), "a partial export reports plain success");
  t.ok(ts.some((x) => /1 file/.test(x)), `the partial export does not name the gap: ${JSON.stringify(ts)}`);
  const w = await calls(page, /write_text_file/);
  t.ok(w.length === 1 && String(w[0].args).startsWith("\uFEFF"), "the CSV has no BOM (Greek breaks in Excel)");
  await ctx.close();
};

// B18: small defects.
S.b18_reveal_failure = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "reveal_file", `() => { throw "No such file or directory (os error 2)"; }`);
  const n0 = (await calls(page, /^list_files$/)).length;
  await page.getByRole("button", { name: "Edit", exact: true }).first().click();
  await settle(page, 600);
  const ts = await toasts(page);
  t.ok(!ts.some((x) => /os error/.test(x)), `a raw reveal error is toasted: ${JSON.stringify(ts)}`);
  t.ok(ts.some((x) => /Kerveros\/a4/.test(x)), "the path of the checked-out file is not shown");
  t.ok((await calls(page, /^list_files$/)).length > n0, "the list does not refresh after a failed reveal");
  await ctx.close();
};

S.b18_wait_and_retry = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "checkout_file", `() => { throw "S3 error: File is locked by Nikos"; }`);
  await page.getByRole("button", { name: "Edit", exact: true }).first().click();
  await settle(page);
  t.eq(await page.getByRole("button", { name: "Wait & retry" }).count(), 1, "no 'Wait & retry' on a held lock");
  await ctx.close();
};

S.b18_tour_on_windows = async (t) => {
  const { ctx, page } = await open({ scenario: "tour", ua: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36" });
  let text = "";
  for (let i = 0; i < 4; i++) {
    await settle(page, 300);
    text += " " + (await page.locator("body").innerText());
    await page.getByRole("button", { name: "Next" }).click({ timeout: 800 }).catch(() => {});
  }
  t.ok(!text.includes("⌘"), "the tour shows ⌘ on Windows");
  t.ok(!/across the workspace|from anywhere/i.test(text), "the tour promises a search it does not do");
  await ctx.close();
};

S.b18_update_error_dismiss = async (t) => {
  const { ctx, page } = await open({ extra: [`window.__H__["plugin:updater|check"] = () => ({ rid: 7, currentVersion: "1.2.0", version: "2.0.0", date: "", body: "", rawJson: {} }); window.__H__["plugin:updater|download_and_install"] = () => { throw "signature mismatch"; };`] });
  await page.getByRole("button", { name: /Install now/ }).click();
  await page.getByText(/Update failed/).waitFor();
  const x = page.getByRole("button", { name: /Dismiss|Close/ });
  t.ok((await x.count()) > 0, "the update error has no dismiss");
  await x.first().click().catch(() => {});
  await settle(page);
  t.eq(await page.getByText(/Update failed/).count(), 0, "the update error stays");
  await ctx.close();
};

S.b18_consent_has_no_dead_close = async (t) => {
  const { ctx, page } = await open({ scenario: "consent" });
  await page.getByText("Help fix bugs?").waitFor();
  t.eq(await page.getByRole("dialog").getByRole("button", { name: "Close" }).count(), 0, "the consent dialog shows an X that does nothing");
  await ctx.close();
};

S.b18_error_screen_disconnects = async (t) => {
  const { ctx, page } = await open({ scenario: "browser-crash", extra: [`window.__STATE__.files.push({ file_id: "zz", name: null, folder: "", size: 1, uploaded_by: "x", uploaded_at: "", version: 1, status: "Available" });`] }).catch(async () => ({}));
  const p = page ?? null;
  if (!p) return t.ok(false, "page did not load");
  await p.getByText("Something went wrong").waitFor();
  await p.getByRole("button", { name: /Disconnect/ }).click();
  await settle(p);
  t.eq((await calls(p, /^disconnect$/)).length, 1, "the error screen's Disconnect does not disconnect");
  await ctx.close();
};

S.b18_accessibility = async (t) => {
  const { ctx, page } = await open();
  const nested = await page.evaluate(() => document.querySelectorAll("button button, button [role=button], button [role=link], [role=button] button, button a, a button").length);
  t.eq(nested, 0, "nested interactive elements");
  const del = page.getByRole("button", { name: "Delete folder Finance", exact: true });
  await del.focus().catch(() => {});
  await settle(page, 400); // opacity has a transition
  const op = await del.evaluate((el) => getComputedStyle(el).opacity).catch(() => "0");
  t.eq(op, "1", "the folder delete control stays invisible when focused");
  await ctx.close();
  const s = await open({ scenario: "setup" });
  const nestedSetup = await s.page.evaluate(() => document.querySelectorAll("button button, button [role=button], button [role=link]").length);
  t.eq(nestedSetup, 0, "nested interactive elements on the setup screen");
  await s.page.getByRole("button", { name: /Tigris/ }).click();
  t.eq(await s.page.getByRole("button", { name: /Show secret key|Hide secret key/ }).count(), 1, "the secret key eye button has no label");
  await s.ctx.close();
};

S.b18_view_copy_toast = async (t) => {
  const { ctx, page } = await open();
  await page.getByRole("button", { name: "Actions" }).first().click();
  await page.getByRole("menuitem", { name: /View/ }).click();
  await settle(page);
  t.ok((await toasts(page)).some((x) => /read-only/i.test(x)), "the view copy is not called read-only");
  await ctx.close();
};

// B19: no false claims.
S.b19_true_text = async (t) => {
  const s = await open({ scenario: "setup" });
  await connect_setup(s.page);
  const setup = (await s.page.locator("body").innerText()).replace(/\s+/g, " ");
  t.ok(!/only encrypted blobs reach the bucket/i.test(setup), "claims only encrypted blobs reach the bucket");
  t.ok(!/never leave your machine/i.test(setup), "claims credentials never leave the machine");
  await s.ctx.close();
  const { ctx, page } = await open();
  await page.getByRole("button", { name: "Settings" }).click();
  const st = (await page.getByRole("dialog").innerText()).replace(/\s+/g, " ");
  t.ok(!/every check-in/i.test(st), "claims the audit log holds every event");
  await ctx.close();
};

// C: crash reports carry no file names, no hash prefixes, and stop at once.
// F1: a rolled-back file list shows a banner, not "Connection lost"; Accept
// asks first and only then calls the backend.
S.f1_rollback_banner = async (t) => {
  const { ctx, page } = await open();
  await page.evaluate(() => {
    const list = window.__H__.list_files;
    window.__H__.list_files = (a) => {
      if (!window.__STATE__.accepted) {
        throw "Manifest rollback: the bucket's file list is at revision 3, but this computer already saw revision 5. Kerveros changes nothing until this is resolved.";
      }
      return list(a);
    };
    window.__H__.accept_current_manifest = () => {
      window.__STATE__.accepted = true;
      return null;
    };
  });
  for (let i = 0; i < 3; i++) {
    await page.keyboard.press("Control+r");
    await settle(page, 300);
  }
  const banner = page.getByRole("alert").filter({ hasText: "older than the one this computer saw" });
  t.eq(await banner.count(), 1, "no rollback banner");
  await shot(page, "f1-banner");
  t.ok(!/Connection lost/.test(await page.locator("body").innerText()), "a rollback reads as a lost connection");
  await banner.getByRole("button", { name: "Accept this file list" }).click();
  await page.getByRole("button", { name: "Do not accept" }).click();
  t.eq((await calls(page, /^accept_current_manifest$/)).length, 0, "Do not accept still accepted");
  await banner.getByRole("button", { name: "Accept this file list" }).click();
  await settle(page, 300);
  await shot(page, "f1-confirm");
  await page.getByRole("button", { name: "Accept the file list" }).click();
  await settle(page, 500);
  t.eq((await calls(page, /^accept_current_manifest$/)).length, 1, "Accept did not call the backend");
  t.eq(await banner.count(), 0, "the banner stays after Accept");
  await ctx.close();
};

// F1: a rollback on the very first load shows the banner, with no spinner
// under it and no error toast.
S.f1_rollback_first_load = async (t) => {
  const msg = "Manifest rollback: the bucket's file list is at revision 3, but this computer already saw revision 5. Kerveros changes nothing until this is resolved.";
  const { ctx, page } = await open({ extra: [`window.__H__.list_files = () => { throw ${JSON.stringify(msg)}; };`] });
  await settle(page, 800);
  await shot(page, "f1-first-load");
  const banner = page.getByRole("alert").filter({ hasText: "older than the one this computer saw" });
  t.eq(await banner.count(), 1, "no rollback banner on the first load");
  t.eq(await page.locator(".animate-spin").count(), 0, "a spinner stays under the banner");
  t.eq(await page.locator("[data-sonner-toast]").count(), 0, "an error toast repeats the banner");
  await ctx.close();
};

// D9: About names the license and links the source; Settings links the
// license, not the old EULA. D8: each link is one the shell scope allows.
S.d9_license_links = async (t) => {
  const { ctx, page } = await open();
  const allowed = new RegExp(`^${JSON.parse(fs.readFileSync(path.join(ROOT, "src-tauri/tauri.conf.json"), "utf8")).plugins.shell.open}$`);
  await page.getByRole("button", { name: "About Kerveros" }).click();
  const about = page.getByRole("dialog");
  t.ok((await about.innerText()).includes("GPL-3.0-or-later"), "About does not name the license");
  await about.getByRole("button", { name: /Source code/ }).click();
  await about.getByRole("button", { name: /License/ }).click();
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Settings" }).click();
  const st = page.getByRole("dialog");
  t.eq(await st.getByRole("button", { name: /EULA/ }).count(), 0, "Settings still links the EULA");
  await st.getByRole("button", { name: /License/ }).click();
  await st.getByRole("button", { name: /Privacy/ }).click();
  const opened = (await calls(page, /^plugin:shell\|open$/)).map((c) => c.args.path);
  t.eq(
    JSON.stringify(opened),
    JSON.stringify([
      "https://github.com/agile-turtles/kerveros",
      "https://github.com/agile-turtles/kerveros/blob/main/LICENSE",
      "https://github.com/agile-turtles/kerveros/blob/main/LICENSE",
      "https://kerveros.agileturtles.gr/privacy.html",
    ]),
    "links open the wrong pages",
  );
  for (const url of opened) t.ok(allowed.test(url), `the shell scope refuses ${url}`);
  await ctx.close();
};

S.c_crash_reports = async (t) => {
  const envelopes = [];
  const { ctx, page } = await open({
    scenario: "setup",
    port: 4191,
    extra: [`window.__STATE__.telemetry = "on"; window.__STATE__.files.push({ file_id: "a6", name: "Lab-results-Papadopoulos.pdf", folder: "Clinic", size: 1, uploaded_by: "Nikos", uploaded_at: new Date().toISOString(), version: 1, status: "Available" });`],
  });
  await ctx.route("https://o1.ingest.us.sentry.io/**", async (route) => { envelopes.push(route.request().postData() || ""); await route.fulfill({ status: 200, body: "{}" }); });
  await ctx.route("https://api.pwnedpasswords.com/**", (route) => route.fulfill({ status: 200, body: "0018A45C4D1DEF81644B54AB7F969B88D65:1\r\n" }));
  await connect_setup(page);
  await page.locator("#passphrase").fill("Clinic-Vault-2026");
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.locator("#displayName").fill("Maria");
  await page.getByRole("button", { name: /^Connect/ }).click();
  await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
  await chip(page, "Clinic").click();
  await page.getByText("Lab-results-Papadopoulos.pdf").first().click();
  await page.evaluate(() => { window.__H__.update_tray_menu = () => { throw new Error("tray not initialized (1) 'Lab-results-Papadopoulos.pdf' /Users/maria/Kerveros/x"); }; });
  await page.keyboard.press("Control+r");
  for (let i = 0; i < 30 && !envelopes.some((e) => e.includes("(1)")); i++) await page.waitForTimeout(200);
  t.ok(envelopes.some((e) => e.includes("(1)")), "no crash report reached the regional Sentry host (CSP or SDK)");
  const all = envelopes.join("\n");
  t.ok(!all.includes("Papadopoulos"), "a file name reached Sentry");
  t.ok(!all.includes("/Users/maria"), "a local path reached Sentry");
  t.ok(!all.includes("pwnedpasswords.com/range"), "a passphrase hash prefix reached Sentry");
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: "Turn off" }).click();
  await page.getByText(/Off — nothing is sent/).waitFor();
  await page.keyboard.press("Escape");
  await page.evaluate(() => { window.__H__.update_tray_menu = () => { throw new Error("tray not initialized (2)"); }; });
  await page.keyboard.press("Control+r");
  await page.waitForTimeout(2500);
  t.ok(!envelopes.join("\n").includes("(2)"), "a crash report was sent after Turn off");
  await ctx.close();
};

// ---------------------------------------------------------------------------
// Audit 2 (2026-12-21): frontend and Tauri boundary. Each scenario asserts
// the correct behaviour and fails on the code it was written against.
// ---------------------------------------------------------------------------

const row = (page, name) => page.locator("div.absolute.left-0.w-full", { hasText: name });

// U1: "Wait & retry" follows the file after the teammate saves it. A check-in
// gives the new version a new id (F2), so a wait keyed on the old id never ends.
S.audit2_wait_retry_follows_new_version = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "checkout_file", `({ fileId }) => {
    if (fileId === "a4") throw "Lock error: File is locked by Nikos since 2026-12-21T09:00:00+00:00";
    return { path: "/Users/maria/Kerveros/" + fileId + ".svg", kept_copy: null };
  }`);
  await row(page, "Brand-Logo-v3.svg").getByRole("button", { name: "Edit", exact: true }).click();
  await page.getByRole("button", { name: "Wait & retry" }).click();
  // Nikos saves: the new version replaces a4 under a new id, unlocked.
  await page.evaluate(() => {
    const f = window.__STATE__.files.find((x) => x.file_id === "a4");
    Object.assign(f, { file_id: "c9d8e7f6a5b4", version: 4, uploaded_by: "Nikos", status: "Available" });
  });
  await page.waitForTimeout(6500); // one 5 s poll
  const co = (await calls(page, /^checkout_file$/)).map((c) => c.args.fileId);
  t.ok(co.includes("c9d8e7f6a5b4"), `the wait did not check out the saved version (checkouts: ${JSON.stringify(co)})`);
  await ctx.close();
};

// U2: a drop while a batch runs starts a second, overlapping batch. The
// dialog then reports the wrong batch and Cancel no longer reaches the first.
S.audit2_drop_during_running_batch = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "upload_files_batch", `async ({ filePaths }) => {
    if (filePaths[0].endsWith("Scans-2026")) {
      window.__emit("upload_progress", { completed: 0, total: 40, current_file: "", skipped: 0, failed: 0 });
      await new Promise((r) => setTimeout(r, 1500));
      window.__emit("upload_batch_outcome", { kind: "failed", name: "scan-017.pdf", reason: "HTTP 503" });
      window.__emit("upload_progress", { completed: 40, total: 40, current_file: "scan-017.pdf", skipped: 0, failed: 1 });
      return [];
    }
    window.__emit("upload_batch_outcome", { kind: "uploaded", file_id: "n9", name: "note.pdf", size: 1 });
    window.__emit("upload_progress", { completed: 1, total: 1, current_file: "note.pdf", skipped: 0, failed: 0 });
    return ["n9"];
  }`);
  await drop(page, ["/Users/maria/Scans-2026"]);
  await settle(page, 300);
  await drop(page, ["/Users/maria/note.pdf"]);
  await settle(page, 400);
  const started = (await calls(page, /^upload_files_batch$/)).length;
  const title = (await page.getByRole("dialog").innerText()).replace(/\s+/g, " ");
  t.eq(started, 1, "a drop during a running batch started a second batch at once");
  t.ok(!/Upload complete/.test(title), `the dialog says "Upload complete" while the first batch still runs: ${title.slice(0, 80)}`);
  await settle(page, 1500);
  await ctx.close();
};

// Y9: a check-in that kept the local copy (it changed again during the
// upload) says where the newer edits are, instead of a plain "saved".
S.audit2_checkin_reports_kept_edits = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "checkin_file", `({ fileId }) => ({ file_id: "f00d" + fileId.slice(4), kept_edits: "/Users/maria/Kerveros/Patient-intake-form.docx" })`);
  await row(page, "Patient-intake-form.docx").getByRole("button", { name: "Save & Release" }).click();
  await settle(page, 400);
  const ts = await toasts(page);
  t.ok(ts.some((x) => /newer edits are kept at \/Users\/maria\/Kerveros\/Patient-intake-form\.docx/.test(x)), `no kept-edits warning: ${JSON.stringify(ts)}`);
  t.ok(!ts.some((x) => /^File saved and lock released$/.test(x)), "a plain 'saved' toast hides the kept edits");
  await ctx.close();
};

// Y3 (dialog): Cancel during "Preparing…" ends the batch with nothing
// uploaded; the dialog must say it was cancelled, not "Upload complete".
S.audit2_cancel_while_preparing_says_cancelled = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "cancel_upload", `() => { window.__CANCELLED__ = true; return null; }`);
  await set_handler(page, "upload_files_batch", `async () => {
    for (let i = 0; i < 40 && !window.__CANCELLED__; i++) await new Promise((r) => setTimeout(r, 50));
    return [];
  }`);
  await drop(page, ["/Volumes/USB/Scans"]);
  await page.getByRole("button", { name: "Cancel batch" }).click();
  await settle(page, 600);
  const d = (await page.getByRole("dialog").innerText()).replace(/\s+/g, " ");
  t.ok(/Upload cancelled/.test(d), `the dialog does not say the upload was cancelled: ${d.slice(0, 90)}`);
  t.ok(!/Upload complete|Preparing/.test(d), `the dialog reads as a finished or running upload: ${d.slice(0, 90)}`);
  await ctx.close();
};

// U3: Disconnect, and "Forget on this computer" too, leave the tray menu
// listing the checked-out file names ("Check in: <name>").
S.audit2_tray_cleared_on_disconnect = async (t) => {
  const { ctx, page } = await open();
  await settle(page, 300);
  const before = await calls(page, /^update_tray_menu$/);
  t.eq(before.at(-1)?.args?.items?.length, 1, "setup: the tray does not list the checked-out file");
  await page.getByRole("button", { name: "Disconnect" }).click();
  await page.getByRole("checkbox", { name: /Forget/ }).check();
  await page.getByRole("dialog").getByRole("button", { name: "Disconnect" }).click();
  await page.getByText("Connect your storage").waitFor();
  await settle(page, 300);
  const after = await calls(page, /^update_tray_menu$/);
  t.deepEq(after.at(-1)?.args?.items, [], "after Forget on this computer the tray still lists the file names");
  await ctx.close();
};

// U4: a slow history answer for one file fills the dialog of another file.
S.audit2_history_shows_its_own_file = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "get_file_history", `async ({ fileId }) => {
    if (fileId === "a2") {
      await new Promise((r) => setTimeout(r, 1200));
      return [{ file_id: "a2", action: "force_unlocked", by: "Eleni", at: "2026-12-01T10:00:00Z", reason: "LEASE-ONLY-ENTRY" }];
    }
    return [{ file_id: fileId, action: "locked", by: "Maria", at: "2026-12-02T10:00:00Z", lock_type: "timed" }];
  }`);
  await row(page, "Lease-agreement-2026.pdf").getByRole("button", { name: "Actions" }).click();
  await page.getByRole("menuitem", { name: "History" }).click();
  await settle(page, 200);
  await page.keyboard.press("Escape");
  await settle(page, 300);
  await row(page, "Q3-payroll.xlsx").getByRole("button", { name: "Actions" }).click();
  await page.getByRole("menuitem", { name: "History" }).click();
  await settle(page, 1500);
  const d = (await page.getByRole("dialog").innerText()).replace(/\s+/g, " ");
  t.ok(/History: Q3-payroll\.xlsx/.test(d), `setup: wrong dialog: ${d.slice(0, 80)}`);
  t.ok(!/LEASE-ONLY-ENTRY/.test(d), "the Q3-payroll.xlsx history shows the entries of Lease-agreement-2026.pdf");
  await ctx.close();
};

// U5: with crash reports on, the app sends to Sentry on every start, with no
// crash. The consent text promises a report "when it crashes". A release
// build runs @sentry/vite-plugin (release.yml sets SENTRY_AUTH_TOKEN), which
// injects `SENTRY_RELEASE = { id }` into the bundle; the SDK's default
// browserSessionIntegration then sends a session on each start. The init
// script below sets the same global.
S.audit2_no_sentry_traffic_without_crash = async (t) => {
  const envelopes = [];
  const before = (ctx) => ctx.route("https://o1.ingest.us.sentry.io/**", async (route) => {
    envelopes.push(route.request().postData() || "");
    await route.fulfill({ status: 200, body: "{}" });
  });
  const { ctx, page } = await open({ port: 4191, before, extra: [`window.__STATE__.telemetry = "on"; window.SENTRY_RELEASE = { id: "kerveros@2.0.0" };`] });
  await settle(page, 3000);
  t.eq(page.errors.length, 0, `setup: page errors ${JSON.stringify(page.errors)}`);
  t.eq(envelopes.length, 0, `Sentry got ${envelopes.length} request(s) with no crash: ${envelopes.map((e) => e.split("\n").slice(1).join(" ")).join(" | ").slice(0, 400)}`);
  await ctx.close();
};

// U6: a teammate's save changes the file's id (F2). Until the 60 s refresh,
// actions on the old row fail with the raw id and the list stays stale.
S.audit2_stale_row_after_teammate_save = async (t) => {
  const { ctx, page } = await open();
  await set_handler(page, "checkout_file", `({ fileId }) => { throw "File not found: " + fileId; }`);
  const n0 = (await calls(page, /^list_files$/)).length;
  await row(page, "Brand-Logo-v3.svg").getByRole("button", { name: "Edit", exact: true }).click();
  await settle(page, 600);
  const ts = await toasts(page);
  t.ok((await calls(page, /^list_files$/)).length > n0, "the list does not refresh after a file vanished from the workspace");
  t.ok(!ts.some((x) => /File not found: a4/.test(x)), `the toast shows the internal id: ${JSON.stringify(ts)}`);
  await ctx.close();
};

// U7: long names within the app's limits (display name <= 50, folder <= 100
// characters) wrap the row past its fixed 68 px slot and overlap the next row.
S.audit2_long_names_keep_rows_apart = async (t) => {
  const { ctx, page } = await open();
  await page.evaluate(() => {
    const who = "Δρ. Κωνσταντίνος Παπαδόπουλος-Αλεξανδρόπουλος"; // 45 characters
    const folder = "Ασθενείς " + "Καρδιολογικό ".repeat(6).trim(); // 86 characters
    const now = new Date().toISOString();
    window.__STATE__.folders = [folder];
    window.__STATE__.files = [
      { file_id: "b1", name: "Εξετάσεις-Παπαδοπούλου-Δεκέμβριος-2026.pdf", folder, size: 12_345_678, uploaded_by: who, uploaded_at: now, version: 12, status: "LockedByOther", locked_by: who, locked_at: now, expires_at: null, lock_type: "indefinite" },
      { file_id: "b2", name: "Ω-next-row.pdf", folder: "", size: 1, uploaded_by: "Eleni", uploaded_at: now, version: 1, status: "Available" },
    ];
  });
  await page.keyboard.press("Control+r");
  await page.getByText("Ω-next-row.pdf").waitFor();
  await settle(page, 300);
  await shot(page, "audit2-long-names");
  const rows = await page.$$eval("div.absolute.left-0.w-full", (els) =>
    els.map((e) => ({ slot: e.getBoundingClientRect().height, content: e.firstElementChild.getBoundingClientRect().height, text: e.innerText.slice(0, 20) })));
  for (const r of rows) t.ok(r.content <= r.slot, `row "${r.text}" is ${r.content}px tall in a ${r.slot}px slot`);
  await ctx.close();
};

// U8: Back during the breach check, then the check's answer moves the wizard
// from Storage to Profile.
S.audit2_back_during_breach_check = async (t) => {
  const { ctx, page } = await open({ scenario: "setup" });
  await ctx.route("https://api.pwnedpasswords.com/**", async (route) => {
    await new Promise((r) => setTimeout(r, 1000));
    await route.fulfill({ status: 200, body: "0000000000000000000000000000000000A:1\r\n" });
  });
  await connect_setup(page);
  await page.locator("#passphrase").fill("Clinic-Vault-2026");
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.getByRole("button", { name: "Back" }).click();
  await settle(page, 1500);
  t.eq(await page.locator("#displayName").count(), 0, "Back during the breach check ends on the Profile step");
  t.eq(await page.locator("#endpoint").count(), 1, "Back during the breach check leaves the Storage step");
  await ctx.close();
};

// U9: a slow Test Connection answer marks credentials as tested that the user
// changed while it ran.
S.audit2_stale_connection_test = async (t) => {
  const { ctx, page } = await open({ scenario: "setup" });
  await set_handler(page, "test_connection", `async () => { await new Promise((r) => setTimeout(r, 800)); return null; }`);
  await page.getByRole("button", { name: /Tigris/ }).click();
  await page.locator("#bucket").fill("acme-clinic");
  await page.locator("#accessKey").fill("tid_EXAMPLE");
  await page.locator("#secretKey").fill("tsec_EXAMPLE");
  await page.getByRole("button", { name: "Test Connection" }).click();
  await page.locator("#bucket").fill("acme-clinic-typo");
  await settle(page, 1200);
  const tested = await calls(page, /^test_connection$/);
  t.eq(tested.at(-1)?.args?.params?.bucket, "acme-clinic", "setup: wrong bucket tested");
  t.eq(await page.getByText("Connected successfully").count(), 0, "the wizard says 'Connected successfully' for a bucket it never tested");
  await ctx.close();
};

// U10: Test Connection shows the raw Rust error when nothing listens on the
// endpoint (for example the MinIO preset with no server running).
S.audit2_test_connection_refused_is_friendly = async (t) => {
  const refused = `S3 operation failed: Connection failed: DispatchFailure(DispatchFailure { source: ConnectorError { kind: Io, source: hyper_util::client::legacy::Error(Connect, ConnectError("tcp connect error", 127.0.0.1:9000, Os { code: 61, kind: ConnectionRefused, message: "Connection refused" })), connection: Unknown } })`;
  // s3.rs friendly_status_hint(403): none of the words friendly_test_error looks for.
  const denied = "S3 operation failed: HTTP 403 — Access denied. Check that your access key and secret key are correct.";
  for (const raw of [refused, denied]) {
    const { ctx, page } = await open({ scenario: "setup" });
    await set_handler(page, "test_connection", `() => { throw ${JSON.stringify(raw)}; }`);
    await page.getByRole("button", { name: /MinIO/ }).click();
    await page.locator("#bucket").fill("clinic");
    await page.locator("#accessKey").fill("minio");
    await page.locator("#secretKey").fill("minio123");
    await page.getByRole("button", { name: "Test Connection" }).click();
    await settle(page, 400);
    const text = (await page.locator("body").innerText()).replace(/\s+/g, " ");
    t.ok(!/DispatchFailure|hyper_util|ConnectorError|S3 operation failed:/.test(text), `Test Connection shows the raw error: ${raw.slice(0, 50)}`);
    await ctx.close();
  }
};

// U11: Settings sends a lock TTL the backend cannot take: a fraction (the
// i64 argument fails to deserialize) or, with Indefinite chosen, a hidden
// invalid value. Both end in an error toast.
S.audit2_settings_ttl_sent_is_valid = async (t) => {
  for (const mode of ["fraction", "hidden"]) {
    const { ctx, page } = await open();
    await page.getByRole("button", { name: "Settings" }).click();
    if (mode === "fraction") {
      await page.locator("#settingsTtlHours").fill("1.5");
    } else {
      await page.locator("#settingsTtlHours").fill("");
      await page.getByRole("button", { name: "Indefinite", exact: true }).click();
    }
    await page.getByRole("button", { name: "Save", exact: true }).click({ timeout: 1000 }).catch(() => {});
    await settle(page);
    const u = await calls(page, /^update_config$/);
    const ttl = u[0]?.args?.defaultTtlHours;
    t.ok(u.length === 0 || ttl === undefined || (Number.isInteger(ttl) && ttl >= 1 && ttl <= 168), `${mode}: update_config sent defaultTtlHours=${ttl}, which update_config rejects`);
    await ctx.close();
  }
};

// U12: a search with a space before or after the words finds nothing; the
// "is there a query" check trims, the filter does not.
S.audit2_search_ignores_outer_spaces = async (t) => {
  const { ctx, page } = await open();
  await page.locator("input[placeholder^='Search file names']").fill("payroll ");
  await settle(page, 300);
  t.eq(await page.getByText(/No files match/).count(), 0, "'payroll ' (trailing space, e.g. pasted) finds nothing");
  await ctx.close();
};

// U13: a failed audit export shows the raw backend error.
S.audit2_audit_export_error_is_friendly = async (t) => {
  const raw = `S3 error: S3 operation failed: Connection failed: DispatchFailure(ConnectorError { kind: Io, source: hyper_util::client::legacy::Error(Connect, ConnectError("dns error")) })`;
  const { ctx, page } = await open();
  await set_handler(page, "plugin:dialog|save", `() => "/Users/maria/audit.csv"`);
  await page.getByRole("button", { name: "Settings" }).click();
  await set_handler(page, "list_files", `() => { throw ${JSON.stringify(raw)}; }`);
  await page.getByRole("button", { name: /Export audit log/ }).click();
  await settle(page, 600);
  const ts = await toasts(page);
  t.ok(ts.some((x) => /Audit export failed/.test(x)), `setup: no failure toast ${JSON.stringify(ts)}`);
  t.ok(!ts.some((x) => /DispatchFailure|hyper_util/.test(x)), "the audit export failure shows the raw backend error");
  await ctx.close();
};

// U14: a saved connection whose passphrase is missing from the keychain
// opens an empty wizard; the endpoint, bucket and keys must be typed again.
S.audit2_missing_passphrase_keeps_settings = async (t) => {
  const { ctx, page } = await open({ scenario: "browser-nopass", extra: [`window.__H__.load_saved_passphrase = () => null;`] });
  await page.locator("#endpoint").waitFor();
  t.eq(await page.locator("#endpoint").inputValue(), "https://fly.storage.tigris.dev", "the wizard lost the saved endpoint");
  t.eq(await page.locator("#bucket").inputValue(), "acme-legal", "the wizard lost the saved bucket");
  await ctx.close();
};

// U15: connecting through the prefilled wizard (after a failed auto-connect)
// resets the default lock type and TTL from Settings to "timed" / 2 hours.
S.audit2_wizard_keeps_lock_defaults = async (t) => {
  const { ctx, page } = await open({
    scenario: "browser-offline",
    extra: [`Object.assign(window.__STATE__.config, { default_lock_type: "indefinite", default_ttl_hours: 8 });
      window.__FAILS__ = 1; window.__H__.setup_bucket = () => { if (window.__FAILS__-- > 0) throw "S3 operation failed: Connection timed out. Check your network and endpoint URL."; return null; };`],
  });
  await page.getByRole("button", { name: "Test Connection" }).click();
  await page.getByText("Connected successfully").waitFor();
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.locator("#passphrase").fill("Clinic-Vault-2026");
  await ctx.route("https://api.pwnedpasswords.com/**", (route) => route.fulfill({ status: 200, body: "" }));
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.locator("#displayName").waitFor();
  await page.getByRole("button", { name: /^Connect/ }).click();
  await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
  const s = (await calls(page, /^setup_bucket$/)).at(-1)?.args?.params;
  t.eq(s?.default_lock_type, "indefinite", "the wizard reset the default lock type");
  t.eq(s?.default_ttl_hours, 8, "the wizard reset the default lock TTL");
  await ctx.close();
};

// U15 (second path): Disconnect without "Forget", then connect again through
// the wizard. The wizard sends no workspace folder, so setup_bucket
// (commands.rs:127-143) switches to ~/Kerveros. The checkout records stay in
// the old folder, and Save & Release fails with "This computer has no record
// of checking out this file" (sync.rs:1811-1820).
S.audit2_reconnect_keeps_workspace_folder = async (t) => {
  const { ctx, page } = await open({ extra: [`window.__STATE__.config.workspace_dir = "/Volumes/USB/vault";`] });
  await ctx.route("https://api.pwnedpasswords.com/**", (route) => route.fulfill({ status: 200, body: "" }));
  await page.getByRole("button", { name: "Disconnect" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Disconnect" }).click();
  await page.getByText("Connect your storage").waitFor();
  // The same workspace as before: the saved endpoint and bucket.
  await page.getByRole("button", { name: /Tigris/ }).click();
  await page.locator("#bucket").fill("acme-legal");
  await page.locator("#accessKey").fill("tid_EXAMPLE");
  await page.locator("#secretKey").fill("tsec_EXAMPLE");
  await page.getByRole("button", { name: "Test Connection" }).click();
  await page.getByText("Connected successfully").waitFor();
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.locator("#passphrase").fill("Clinic-Vault-2026");
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.locator("#displayName").fill("Maria");
  await page.getByRole("button", { name: /^Connect/ }).click();
  await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
  const s = (await calls(page, /^setup_bucket$/)).at(-1)?.args?.params;
  t.ok(s?.bucket === "acme-legal" && s?.endpoint === "https://fly.storage.tigris.dev", "setup: not the same workspace");
  t.eq(s?.workspace_dir, "/Volumes/USB/vault", "reconnecting moved the workspace folder away from the checked-out files");
  await ctx.close();
};

// U19: the breach check has no time limit. Where the network drops packets
// to api.pwnedpasswords.com (egress filtering), Continue shows "Checking…"
// until the OS gives up on the connection; only an edit of the passphrase
// stops the wait.
S.audit2_breach_check_times_out = async (t) => {
  const { ctx, page } = await open({ scenario: "setup" });
  await ctx.route("https://api.pwnedpasswords.com/**", () => new Promise(() => {})); // never answers
  await connect_setup(page);
  await page.locator("#passphrase").fill("Clinic-Vault-2026");
  await page.getByRole("button", { name: /Continue/ }).click();
  await page.locator("#displayName").waitFor({ timeout: 12000 }).catch(() => {});
  t.eq(await page.locator("#displayName").count(), 1, "Continue still waits for the breach check after 12 s");
  await ctx.close();
};

function tracker(name) {
  const fails = [];
  return {
    fails,
    ok: (c, msg) => { if (!c) fails.push(msg); },
    eq: (a, b, msg) => { if (a !== b) fails.push(`${msg} (got ${JSON.stringify(a)}, want ${JSON.stringify(b)})`); },
    deepEq: (a, b, msg) => { if (JSON.stringify(a) !== JSON.stringify(b)) fails.push(`${msg} (got ${JSON.stringify(a)})`); },
    name,
  };
}

let failed = 0;
for (const [name, fn] of Object.entries(S)) {
  if (want.length && !want.some((w) => name.startsWith(w))) continue;
  const t = tracker(name);
  try { await fn(t); } catch (e) {
    fs.mkdirSync(path.join(BUILD, "shots"), { recursive: true });
    await last_page?.screenshot({ path: path.join(BUILD, "shots", `${name}.png`) }).catch(() => {}); t.fails.push("ERROR " + String(e).split("\n").filter((l) => /Error|waiting for/.test(l)).slice(0, 2).join(" | ").slice(0, 400)); }
  if (t.fails.length) failed++;
  console.log(`${t.fails.length ? "FAIL" : "ok  "} ${name}${t.fails.map((f) => `\n       - ${f}`).join("")}`);
}
await browser.close();
plain.close();
sentry.close();
console.log(failed ? `\n${failed} scenario(s) failed` : "\nall scenarios passed");
process.exit(failed ? 1 : 0);

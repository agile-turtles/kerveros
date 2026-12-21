// SPDX-License-Identifier: GPL-3.0-or-later
// playwright-cli run-code function; shoot.sh fills in __MOCK__ / __OUT__.
// Returns the console errors seen (expect "[]").
async page => {
  const MOCK = __MOCK__;
  const OUT = "__OUT__";
  const BASE = "http://127.0.0.1:4173/";
  await page.setViewportSize({ width: 1200, height: 800 });
  await page.addInitScript(MOCK);
  // Chromium asks for /favicon.ico on its own; the Tauri app never does.
  await page.route("**/favicon.ico", (route) => route.fulfill({ status: 204 }));
  const errors = [];
  page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });
  page.on("pageerror", (e) => errors.push("pageerror: " + e.message));
  const settle = () => page.waitForTimeout(900);
  const shot = async (name) => { await settle(); await page.screenshot({ path: `${OUT}/${name}.png` }); };
  const go = async (scenario, scheme = "light") => {
    await page.emulateMedia({ colorScheme: scheme });
    await page.goto(`${BASE}?scenario=${scenario}`);
    await page.waitForLoadState("networkidle");
  };

  await go("setup"); await shot("01-setup");
  await go("consent"); await shot("02-telemetry-consent");
  await go("tour"); await shot("03-onboarding-tour");
  await page.getByRole("button", { name: "Next" }).click();
  await page.getByRole("button", { name: "Next" }).click(); await shot("03b-onboarding-tour-settings");
  await go("browser"); await shot("04-file-browser");
  await page.getByRole("button", { name: "Settings" }).first().click(); await shot("05-settings");
  await page.getByText("Legal", { exact: true }).scrollIntoViewIfNeeded(); await shot("05b-settings-bottom");
  await page.keyboard.press("Escape"); await settle();
  await page.getByText("Brand-Logo-v3.svg").first().click({ button: "right" }); await shot("06-context-menu");
  await page.getByRole("menuitem", { name: /history/i }).first().click(); await shot("07-file-history");
  await page.keyboard.press("Escape"); await settle();
  await page.getByRole("button", { name: "About Kerveros" }).first().click(); await shot("08-about");
  await page.keyboard.press("Escape");
  await go("browser", "dark"); await shot("09-file-browser-dark");
  await page.emulateMedia({ colorScheme: "light" });
  await page.setViewportSize({ width: 800, height: 600 });
  await go("browser"); await shot("10-file-browser-min-window");
  await go("setup"); await shot("11-setup-min-window");
  return JSON.stringify({ errors: [...new Set(errors)].slice(0, 20) });
}

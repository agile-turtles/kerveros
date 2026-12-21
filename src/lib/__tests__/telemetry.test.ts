// SPDX-License-Identifier: GPL-3.0-or-later
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => "on") }));
vi.mock("@sentry/react", () => ({
  init: vi.fn(),
  close: vi.fn(async () => true),
}));

describe("telemetry", () => {
  beforeEach(() => {
    vi.resetModules();
    vi.stubEnv(
      "VITE_KERVEROS_SENTRY_DSN",
      "https://key@o1.ingest.us.sentry.io/1",
    );
  });

  it("scrubs quoted names and paths from error texts", async () => {
    const { scrub } = await import("../telemetry");
    expect(
      scrub("A file named 'Patient X.pdf' already exists in folder 'Clinic'."),
    ).toBe("A file named '…' already exists in folder '…'.");
    expect(scrub("Your edits are kept at /Users/maria/Kerveros/x.txt.")).toBe(
      "Your edits are kept at <path>",
    );
    expect(scrub("A teammate's change removed the upload")).toBe(
      "A teammate's change removed the upload",
    );
  });

  it("drops breadcrumbs and scrubs events", async () => {
    const Sentry = await import("@sentry/react");
    const { load_consent } = await import("../telemetry");
    await load_consent();
    const calls = vi.mocked(Sentry.init).mock.calls;
    const opts = calls[calls.length - 1]?.[0];
    expect(opts?.beforeBreadcrumb?.({ message: "x" }, undefined)).toBeNull();
    const event = opts?.beforeSend?.(
      {
        type: undefined,
        message: "could not open 'secret.docx'",
        breadcrumbs: [{ message: "click on secret.docx" }],
        exception: { values: [{ value: "kept at /home/maria/x" }] },
      },
      {},
    ) as {
      message?: string;
      breadcrumbs?: unknown;
      exception?: { values: { value?: string }[] };
    };
    expect(event.message).toBe("could not open '…'");
    expect(event.breadcrumbs).toBeUndefined();
    expect(event.exception?.values[0].value).toBe("kept at <path>");
  });

  it("sends no session ping on start (U5)", async () => {
    const Sentry = await import("@sentry/react");
    const { load_consent } = await import("../telemetry");
    await load_consent();
    const calls = vi.mocked(Sentry.init).mock.calls;
    const integrations = calls[calls.length - 1]?.[0]?.integrations;
    expect(typeof integrations).toBe("function");
    type Named = { name: string };
    const filter = integrations as unknown as (d: Named[]) => Named[];
    const kept = filter([
      { name: "BrowserSession" },
      { name: "GlobalHandlers" },
      { name: "Dedupe" },
    ]).map((i) => i.name);
    expect(kept).toEqual(["GlobalHandlers", "Dedupe"]);
  });

  it("closes the client when the user turns reports off", async () => {
    const Sentry = await import("@sentry/react");
    const { load_consent, set_consent } = await import("../telemetry");
    await load_consent();
    await set_consent("off");
    expect(Sentry.close).toHaveBeenCalled();
  });
});

// The status page with the operator's incident notes (docs/STATUS.md): served beside status.json on the status
// host, so the tests answer both addresses themselves; a 404 for incidents.json means no notes.
import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test } from "@playwright/test";
import { expectGuarded, guardContext } from "./aria-guard";
import { DEFAULT_INCIDENTS_URL } from "../src/incidents";
import { DEFAULT_STATUS_URL } from "../src/status";

test.use({ baseURL: process.env.LTR_SITE_URL });
test.beforeEach(({ context }) => guardContext(context));

const CORS = { "access-control-allow-origin": "*", "content-type": "application/json" };

async function accessible(page: Page) {
  await expectGuarded(page);
  // The page's h1 first: a screen still being drawn after a navigation would be checked without it (axe's
  // page-has-heading-one). The rule stays as it is: a page that never shows an h1 fails here instead.
  await expect(page.getByRole("heading", { level: 1 }).first(), "the page shows its h1 before axe checks it").toBeAttached();
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`)).toEqual([]);
}

async function fitsWidth(page: Page) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
}

/** Answers the status host: a status file of two services, and the notes (a body, or 404 for none). */
async function statusHost(page: Page, notes: unknown | null) {
  const now = Math.floor(Date.now() / 1000);
  await page.route(DEFAULT_STATUS_URL, (route) =>
    route.fulfill({
      status: 200,
      headers: CORS,
      body: JSON.stringify({
        schema: 1,
        generated_at: now,
        overall: "degraded",
        services: [
          { name: "Node", kind: "latarisd", status: "up", checked_at: now, latency_ms: 4, message: "ok", details: { blocks: 10, peers: 3 } },
          { name: "Explorer", kind: "explorer", status: "degraded", checked_at: now, latency_ms: 12, message: "indexing late", details: { height: 8 } },
        ],
      }),
    }),
  );
  await page.route(DEFAULT_INCIDENTS_URL, (route) =>
    notes === null
      ? route.fulfill({ status: 404, headers: { "access-control-allow-origin": "*" }, body: "Not found" })
      : route.fulfill({ status: 200, headers: CORS, body: JSON.stringify(notes) }),
  );
}

function notes() {
  const now = Math.floor(Date.now() / 1000);
  return {
    schema: 1,
    updated_at: now - 60,
    notes: [
      { id: "explorer-slow", title: "Explorer is slow", body: "Blocks are indexed late.\nWe are looking at it. <b>not bold</b>", state: "identified", started: now - 7200, updated: now - 600, resolved: null, affects: ["Explorer"] },
      { id: "faucet-paused", title: "Faucet paused", body: "It pays out again.", state: "resolved", started: now - 3 * 86400, updated: now - 2 * 86400, resolved: now - 2 * 86400, affects: ["Faucet"] },
      { id: "old-note", title: "Seed restarted long ago", body: "", state: "resolved", started: now - 30 * 86400, updated: now - 30 * 86400, resolved: now - 30 * 86400, affects: [] },
    ],
  };
}

test("Status: the operator's notes, open ones above the services, resolved ones below, newest first", async ({ page }) => {
  await statusHost(page, notes());
  await page.goto("/status");
  const main = page.getByRole("main");
  const open = main.locator("section#incidents");
  await expect(open.getByRole("heading", { level: 3, name: "Explorer is slow" })).toBeVisible();
  await expect(open).toContainText("Identified");
  await expect(open).toContainText("Affects Explorer");
  await expect(open.locator("time").first()).toHaveAttribute("datetime", /^\d{4}-\d\d-\d\dT/);
  // The text is data: the markup in the body is shown as characters.
  await expect(open).toContainText("<b>not bold</b>");
  await expect(open.locator("b")).toHaveCount(0);
  const resolved = main.locator("section#resolved");
  await expect(resolved.getByRole("heading", { level: 3, name: "Faucet paused" })).toBeVisible();
  await expect(resolved).toContainText("Resolved");
  await expect(resolved).toContainText("Affects Faucet");
  await expect(main.getByText("Seed restarted long ago")).toHaveCount(0);
  // Their places on the page.
  await expect(main.locator("section#services")).toBeVisible();
  const y = async (sel: string) => (await main.locator(sel).boundingBox())?.y ?? NaN;
  const [yOpen, yServices, yResolved, yChecks] = [await y("#incidents"), await y("#services"), await y("#resolved"), await y("#checks")];
  expect(yOpen).toBeLessThan(yServices);
  expect(yServices).toBeLessThan(yResolved);
  expect(yResolved).toBeLessThan(yChecks);
  await expect(page.getByRole("heading", { level: 1 })).toHaveCount(1);
  await accessible(page);
  for (const width of [320, 390, 768, 1440]) {
    await page.setViewportSize({ width, height: 900 });
    await fitsWidth(page);
  }
});

test("Status: a 404 for the notes is no notes, not an error, and the services are shown as always", async ({ page }) => {
  await statusHost(page, null);
  await page.goto("/status");
  const main = page.getByRole("main");
  await expect(main.getByRole("table", { name: /Services at the last check/ })).toBeVisible();
  await expect(main.locator("section#incidents, section#resolved")).toHaveCount(0);
  await expect(main.getByText(/error|could not|unavailable/i)).toHaveCount(0);
  await accessible(page);
});

test("Status: a notes file of another schema is no notes", async ({ page }) => {
  await statusHost(page, { schema: 2, updated_at: 1, notes: [] });
  await page.goto("/status");
  await expect(page.getByRole("main").getByRole("table", { name: /Services at the last check/ })).toBeVisible();
  await expect(page.getByRole("main").locator("section#incidents, section#resolved")).toHaveCount(0);
});

test("Status: screenshots of the notes for review", async ({ page }, info) => {
  const dir = process.env.LTR_SHOTS_DIR;
  test.skip(!dir || info.project.name !== "desktop", "set LTR_SHOTS_DIR to write them");
  await statusHost(page, notes());
  for (const scheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    for (const width of [390, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      await page.goto("/status");
      await expect(page.locator("section#incidents")).toBeVisible();
      await page.screenshot({ path: `${dir}/status-notes-${width}-${scheme}.png`, fullPage: true });
    }
  }
});

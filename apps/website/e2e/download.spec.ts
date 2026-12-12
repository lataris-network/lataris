import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test } from "@playwright/test";
import { expectGuarded, guardContext } from "./aria-guard";
import { FILES, downloadUrl, SHA256SUMS_URL, VERSION } from "../src/release";
import { WEB_WALLET_URL } from "../src/links";
import { VISITORS, type Visitor, visitAs } from "./visitor";

test.use({ baseURL: process.env.LTR_SITE_URL });
test.beforeEach(({ context }) => guardContext(context));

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
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow).toBeLessThanOrEqual(1);
}

/** The `data-os` of the element that stands first on the screen (highest, then leftmost), whatever its place in
 * the document: the stylesheet moves the visitor's own system first. */
async function firstShown(page: Page, selector: string): Promise<string | null> {
  return page.evaluate((sel) => {
    const els = [...document.querySelectorAll<HTMLElement>(sel)].map((el) => ({ el, r: el.getBoundingClientRect() }));
    els.sort((a, b) => a.r.top - b.r.top || a.r.left - b.r.left);
    return els[0]?.el.getAttribute("data-os") ?? null;
  }, selector);
}

const DOORS = { windows: "windows", mac: "macos", linux: "linux" } as const;
const FIRST_FILE = { windows: "windowsInstaller", mac: "macArm", linux: "linuxDeb" } as const;

for (const os of ["windows", "mac", "linux"] as const) {
  test(`Download: a ${os} visitor's door is marked, its first file is the one key tag, its steps come first`, async ({ page }) => {
    await visitAs(page, VISITORS[os]);
    await page.goto("/download");
    const main = page.getByRole("main");
    const door = main.locator(`section#${DOORS[os]}`);
    await expect(door).toHaveClass(/locker-here/);
    await expect(door.getByText("This computer", { exact: true })).toBeVisible();
    await expect(main.locator(".locker-here")).toHaveCount(1);
    // On its door and over its first-run steps, nowhere else.
    await expect(main.getByText("This computer", { exact: true })).toHaveCount(2);
    // The one key tag is the visitor's first file.
    const keyTag = main.locator(".button-primary");
    await expect(keyTag).toHaveCount(1);
    await expect(keyTag).toHaveAttribute("href", downloadUrl(FIRST_FILE[os]));
    await expect(door.locator(".button-primary")).toHaveCount(1);
    // Its check command and its first-run steps come before the other systems'.
    expect(await firstShown(page, "#check .cmd")).toBe(os);
    expect(await firstShown(page, "#first-run .firstrun-os")).toBe(os);
    // On a phone-sized screen its door also comes first.
    await page.setViewportSize({ width: 390, height: 844 });
    expect(await firstShown(page, ".lockers > section")).toBe(os);
  });
}

test("Download: every link is a direct file of the release, SHA256SUMS included", async ({ page }) => {
  await visitAs(page, VISITORS.linux);
  await page.goto("/download");
  const hrefs = await page.getByRole("main").locator("a[href*='/releases/download/']").evaluateAll((as) => as.map((a) => (a as HTMLAnchorElement).href));
  expect(new Set(hrefs)).toEqual(new Set([...FILES.map((f) => downloadUrl(f.id)), SHA256SUMS_URL]));
  for (const h of hrefs) {
    expect(h).toMatch(
      new RegExp(`^https://github\\.com/lataris-network/lataris/releases/download/v${VERSION.replaceAll(".", "\\.")}/(Lataris_|lataris-|SHA256SUMS)`),
    );
  }
  await expect(page.getByRole("main").getByRole("link", { name: "How to check the maintainers’ signatures" })).toHaveAttribute(
    "href",
    /\/blob\/[^/]+\/docs\/RELEASE\.md$/,
  );
});

test("Download: a phone is pointed to the web wallet, and no door is marked or offered a key tag", async ({ page }) => {
  await visitAs(page, VISITORS.android);
  await page.goto("/download");
  const main = page.getByRole("main");
  const offer = main.locator(".phone-offer");
  await expect(offer).toBeVisible();
  await expect(offer).toContainText("On a phone, use the wallet in your browser.");
  await expect(offer.getByRole("link", { name: "Open the web wallet" })).toHaveAttribute("href", WEB_WALLET_URL);
  await expect(main.locator(".locker-here")).toHaveCount(0);
  await expect(main.locator(".button-primary")).toHaveCount(1);
  await expect(main.getByText(/android/i)).toHaveCount(0);
  await accessible(page);
  await fitsWidth(page);
});

test("Download: a computer with no app marks nothing and offers the doors alike", async ({ page }) => {
  await visitAs(page, VISITORS.chromeos);
  await page.goto("/download");
  const main = page.getByRole("main");
  await expect(main.locator(".locker-here, .phone-offer")).toHaveCount(0);
  await expect(main.locator(".button-primary")).toHaveCount(0);
  expect(await firstShown(page, ".lockers > section")).toBe("windows");
});

test("Download: says no hedge, prints no hash, gives the faucet's 1 LTR, and fits 320 px", async ({ page }) => {
  await visitAs(page, VISITORS.mac);
  await page.goto("/download");
  const main = page.getByRole("main");
  await expect(main).toContainText("Get test coins sends you 1 LTR");
  await expect(main).toContainText("Open Anyway");
  await expect(main).toContainText("Privacy & Security");
  await expect(main.getByText(/coming soon|roadmap|not yet|planned|beta|at your own risk/i)).toHaveCount(0);
  expect(await main.innerText()).not.toMatch(/\b[0-9a-f]{40,}\b/i);
  await accessible(page);
  for (const width of [320, 390, 768, 1440]) {
    await page.setViewportSize({ width, height: 900 });
    await fitsWidth(page);
  }
});

// Screenshots for review, written where LTR_SHOTS_DIR says (not part of the checks): 390, 768 and 1440 px,
// light and dark, for each kind of visitor.
test("Download: screenshots for review", async ({ page }, info) => {
  const dir = process.env.LTR_SHOTS_DIR;
  test.skip(!dir || info.project.name !== "desktop", "set LTR_SHOTS_DIR to write them");
  const kinds: [string, Visitor][] = [
    ["windows", VISITORS.windows],
    ["mac", VISITORS.mac],
    ["linux", VISITORS.linux],
    ["phone", VISITORS.android],
  ];
  for (const [name, visitor] of kinds) {
    await visitAs(page, visitor);
    for (const scheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      for (const width of [390, 768, 1440]) {
        if (name !== "linux" && width !== 390 && name !== "windows") continue;
        await page.setViewportSize({ width, height: 900 });
        await page.goto("/download");
        await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
        await page.screenshot({ path: `${dir}/download-${name}-${width}-${scheme}.png`, fullPage: true });
      }
    }
  }
  // The shared download block on Run a node.
  await visitAs(page, VISITORS.linux);
  for (const scheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    for (const width of [390, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      await page.goto("/run-a-node");
      await page.locator("section#desktop").screenshot({ path: `${dir}/run-a-node-block-${width}-${scheme}.png` });
    }
  }
});

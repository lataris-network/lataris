import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test } from "@playwright/test";
import { expectGuarded, guardContext } from "./aria-guard";
import { documentTitle, NOT_FOUND, ROUTES } from "../src/routes";
import { capacity, eraRows, p2pqhPayment } from "../src/economics";
import { DESKTOP_REQUIREMENTS, HASH_RATES, MAIN_GENESIS, TESTNET, WORST_CASE } from "../src/facts";
import { formatCoins, formatDate, formatNumber } from "@ltr/ui-kit";
import { MAIN, totalSupply } from "../src/monetary";
import { net } from "../src/networks";
import { COMMUNITY_URL, TESTNET_SERVICES, WEB_WALLET_URL } from "../src/links";
import { downloadUrl } from "../src/release";
import { VISITORS, visitAs } from "./visitor";

test.use({ baseURL: process.env.LTR_SITE_URL });
test.beforeEach(({ context }) => guardContext(context));

/** No WCAG 2.2 A/AA violations that axe can detect. */
async function accessible(page: Page) {
  await expectGuarded(page);
  // The page's h1 first: a screen still being drawn after a navigation would be checked without it (axe's
  // page-has-heading-one). The rule stays as it is: a page that never shows an h1 fails here instead.
  await expect(page.getByRole("heading", { level: 1 }).first(), "the page shows its h1 before axe checks it").toBeAttached();
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(
    results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`),
  ).toEqual([]);
}

/** Nothing wider than the viewport, and nothing spilling out of its box. */
async function fitsWidth(page: Page) {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow).toBeLessThanOrEqual(1);
  const spilled = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>("main *")]
      .filter((el) => {
        const style = getComputedStyle(el);
        if (style.overflowX !== "visible" || el.closest(".visually-hidden")) return false;
        const r = el.getBoundingClientRect();
        return r.width > 0 && (r.right > window.innerWidth + 1 || r.left < -1);
      })
      .map((el) => `${el.tagName.toLowerCase()}.${el.className}: ${el.textContent?.slice(0, 50)}`),
  );
  expect(spilled).toEqual([]);
}

/** `title` is the whole document title. A page the build wrote is taken over as it stands: no error in the console. */
async function shows(page: Page, path: string, h1: string, title: string) {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => {
    if (m.type() === "error" && /React|hydrat/i.test(m.text())) errors.push(m.text());
  });
  await page.goto(path);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(h1);
  await expect(page.getByRole("heading", { level: 1 })).toHaveCount(1);
  await noBanner(page);
  await expect(page).toHaveTitle(title);
  expect(errors).toEqual([]);
}

/** No page carries a banner or pre-launch wording (owner, 2026-12-09). */
async function noBanner(page: Page) {
  await expect(page.getByTestId("status-banner")).toHaveCount(0);
  await expect(page.locator("header .site-notice")).toHaveCount(0);
  await expect(page.getByText(/pre-launch|hold real value/i)).toHaveCount(0);
}

for (const r of ROUTES) {
  test(`${r.label} (${r.path}): its h1 and title, no banner, accessible, fits 320 px`, async ({ page }) => {
    // The static file for the route exists: a fresh load of the address, not a client-side navigation.
    const res = await page.request.get(r.path);
    expect(res.status()).toBe(200);
    const html = await res.text();
    expect(html).toContain(`<title>${r.seoTitle.replace(/&/g, "&amp;")}</title>`);
    // The page's text is in its file, for readers and crawlers that run no JavaScript.
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toMatch(/<main[ >]/);
    // The live site's policy (style-src 'self') refuses style attributes in a file: they are in a stylesheet.
    expect(html).not.toMatch(/<[a-z][^<>]* style="/);
    if (html.includes("data-style=")) expect(html).toMatch(/<link rel="stylesheet" href="[^"]*\/pages-[0-9a-f]{8}\.css"/);

    await shows(page, r.path, r.h1, r.seoTitle);
    await expect(page.getByRole("main")).toBeVisible();
    await expect(page.getByRole("banner")).toBeVisible();
    await expect(page.getByRole("contentinfo")).toBeVisible();
    await accessible(page);
    await fitsWidth(page);

    await page.setViewportSize({ width: 320, height: 760 });
    await fitsWidth(page);
    // The menu, open, still fits.
    await page.getByRole("button", { name: "Menu" }).click();
    await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link").first()).toBeVisible();
    await fitsWidth(page);
  });
}

test("every internal link leads to a page of the site, and every fragment to an element", async ({ page }) => {
  // The sitemap is a file beside the pages.
  const known = new Set([...ROUTES.map((r) => r.path), "/sitemap.xml"]);
  const targets = new Map<string, string>();
  for (const r of ROUTES) {
    await page.goto(r.path);
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    const hrefs = await page.$$eval("a[href]", (as) => as.map((a) => (a as HTMLAnchorElement).href));
    for (const href of hrefs) {
      const u = new URL(href);
      if (u.origin !== new URL(page.url()).origin) continue;
      expect(known.has(u.pathname), `${r.path} links to ${u.pathname}`).toBe(true);
      if (u.hash) targets.set(`${u.pathname}${u.hash}`, r.path);
    }
  }
  expect(targets.size).toBeGreaterThan(0);
  for (const [target, from] of targets) {
    const [p, hash] = target.split("#");
    await page.goto(p ?? "/");
    await expect(page.locator(`[id="${decodeURIComponent(hash ?? "")}"]`), `${target} (linked from ${from})`).toHaveCount(1);
  }
});

test("documentation links all start with the one configured base", async ({ page }) => {
  const bases = new Set<string>();
  for (const r of ROUTES) {
    await page.goto(r.path);
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    // Every page carries the footer's documentation link.
    await expect(page.getByRole("contentinfo").locator("a.doc-link")).toHaveCount(1);
    const hrefs = await page.$$eval("a.doc-link", (as) => as.map((a) => (a as HTMLAnchorElement).href));
    for (const h of hrefs) {
      // A directory is under /tree/, a file under /blob/, of the same base.
      const base = h.replace("/tree/", "/blob/");
      bases.add(base.replace(/(docs|CONTRIBUTING\.md|SECURITY\.md|README\.md)(\/.*)?$/, ""));
    }
  }
  expect([...bases]).toHaveLength(1);
});

test("the footer: the page groups, then the project's links", async ({ page }) => {
  await page.goto("/why");
  const footer = page.getByRole("contentinfo");
  const pages = footer.getByRole("navigation", { name: "Pages" });
  for (const g of ["Learn", "Use", "Build"]) await expect(pages.getByRole("heading", { name: g })).toBeVisible();
  const project = footer.getByRole("navigation", { name: "Project" });
  await expect(project.getByRole("link")).toHaveText(["GitHub", "Releases", "Documentation", "Report a vulnerability", "Testnet", "Status", "FAQ", "Sitemap"]);
  await expect(project.getByRole("link", { name: "Sitemap" })).toHaveAttribute("href", "/sitemap.xml");
  await expect(project.getByRole("link", { name: "GitHub" })).toHaveAttribute("href", "https://github.com/lataris-network/lataris");
  await expect(project.getByRole("link", { name: "Releases" })).toHaveAttribute("href", "https://github.com/lataris-network/lataris/releases");
  await expect(project.getByRole("link", { name: "Documentation" })).toHaveAttribute(
    "href",
    "https://github.com/lataris-network/lataris/tree/main/docs",
  );
  await expect(project.getByRole("link", { name: "Report a vulnerability" })).toHaveAttribute(
    "href",
    "https://github.com/lataris-network/lataris/security/advisories/new",
  );
  await expect(footer.getByText(/financial advice|not an offer/i)).toHaveCount(0);
});

test("the pages cut from the site are gone: their addresses get the not-found page", async ({ page }) => {
  for (const path of ["/roadmap", "/research", "/lips", "/brand", "/verify", "/economics"]) {
    const res = await page.request.get(path);
    expect(res.status(), path).toBe(404);
  }
  await page.goto("/");
  await expect(page.locator('a[href="/roadmap"], a[href="/verify"], a[href="/economics"], a[href="/brand"]')).toHaveCount(0);
});

/** The navigation's choices, as a reader finds them: every group opened in turn on a wide screen, the Menu's
 * sheet on a phone. */
async function navChoices(page: Page, isMobile: boolean) {
  const nav = page.getByRole("navigation", { name: "Main" });
  await expect(nav).toHaveCount(1);
  if (isMobile) {
    await nav.getByRole("button", { name: "Menu" }).click();
    return { groups: [] as string[], links: await nav.getByRole("link").allInnerTexts() };
  }
  const groups = (await nav.getByRole("button").allInnerTexts()).map((t) => t.trim());
  const links: string[] = [];
  for (const g of groups) {
    await nav.getByRole("button", { name: g }).click();
    links.push(...(await nav.getByRole("link").allInnerTexts()));
    await nav.getByRole("button", { name: g }).click();
  }
  return { groups, links: links.map((t) => t.split("\n")[0]?.trim() ?? "") };
}

test("the home page and the inner pages offer the same navigation", async ({ page, isMobile }) => {
  await page.goto("/");
  const home = await navChoices(page, isMobile);
  const explorer = await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Explorer" }).getAttribute("href");
  await page.goto("/why");
  const inner = await navChoices(page, isMobile);
  if (!isMobile) expect(home.groups).toEqual(["Learn", "Use", "Build"]);
  expect(home).toEqual(inner);
  expect(home.links).toContain("Explorer");
  expect(home.links).toContain("Wallets");
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Explorer" })).toHaveAttribute(
    "href",
    explorer ?? "",
  );
});

test("client-side navigation moves focus to the new page and updates the title", async ({ page, isMobile }) => {
  // The same navigation is on every page, the home page's rail included.
  await page.goto("/why");
  // On a phone the Menu sheet holds every group; on a wide screen each group opens its own panel.
  if (isMobile) await page.getByRole("button", { name: "Menu" }).click();
  else await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: "Learn" }).click();
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Monetary policy" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Monetary policy");
  await expect(page).toHaveTitle(ROUTES.find((r) => r.path === "/monetary-policy")?.seoTitle ?? "?");
  await expect(page.getByRole("main")).toBeFocused();
  // The menu closed itself (its button is hidden on wide screens, so found by class).
  await expect(page.locator(".menu-button")).toHaveAttribute("aria-expanded", "false");
});

test("the skip link is the first stop and lands on the content", async ({ page, isMobile }) => {
  test.skip(isMobile, "keyboard test");
  await page.goto("/why");
  await page.keyboard.press("Tab");
  const skip = page.getByRole("link", { name: "Skip to content" });
  await expect(skip).toBeFocused();
  await expect(skip).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/#main$/);
  await page.keyboard.press("Tab");
  // The next stop is inside the main content, not back in the header.
  expect(await page.evaluate(() => document.activeElement?.closest("main") !== null)).toBe(true);
});

test("the menu opens and closes from the keyboard on a small screen", async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 760 });
  await page.goto("/why");
  const menu = page.getByRole("button", { name: "Menu" });
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Wallets" })).toBeHidden();
  await menu.focus();
  await page.keyboard.press("Enter");
  await expect(menu).toHaveAttribute("aria-expanded", "true");
  const wallets = page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Wallets" });
  await expect(wallets).toBeVisible();
  await page.keyboard.press("Tab");
  await page.keyboard.press("Escape");
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(menu).toBeFocused();
});

test("robots.txt and sitemap.xml list every page; each page names its canonical address and its card", async ({ page }) => {
  const robots = await page.request.get("/robots.txt");
  expect(robots.status()).toBe(200);
  expect(await robots.text()).toContain("Sitemap: https://lataris.com/sitemap.xml");
  // sitemap.xml is the index: the site's pages, and the pages of the apps on its subdomains.
  const listed = async (path: string) => {
    const res = await page.request.get(path);
    expect(res.status(), path).toBe(200);
    return [...(await res.text()).matchAll(/<loc>([^<]+)<\/loc>/g)].map((m) => m[1]);
  };
  expect(await listed("/sitemap.xml")).toEqual(["https://lataris.com/sitemap-pages.xml", "https://lataris.com/sitemap-apps.xml"]);
  expect(await listed("/sitemap-apps.xml")).toContain("https://explorer.lataris.com/");
  const locs = await listed("/sitemap-pages.xml");
  const address = (path: string) => (path === "/" ? "https://lataris.com/" : `https://lataris.com${path}`);
  // Every page in every language (the English first of each page), the English ones as the site always listed them.
  expect(locs.filter((l) => !/^https:\/\/lataris\.com\/(es|pt-BR|fr|de|zh-CN|ja|it|tr|ko|ru|ar|sq)(\/|$)/.test(l ?? ""))).toEqual(ROUTES.map((r) => address(r.path)));
  expect(locs).toHaveLength(ROUTES.length * 13);
  for (const r of ROUTES) {
    const html = await (await page.request.get(r.path)).text();
    expect(html, r.path).toContain(`<link rel="canonical" href="${address(r.path)}" />`);
    expect(html, r.path).toContain(`<meta property="og:url" content="${address(r.path)}" />`);
    expect(html, r.path).toContain('<meta property="og:image" content="https://lataris.com/og-card.png" />');
    expect(html, r.path).toContain('<meta name="twitter:card" content="summary_large_image" />');
    expect(html.match(/rel="canonical"/g), r.path).toHaveLength(1);
  }
  const card = await page.request.get("/og-card.png");
  expect(card.status()).toBe(200);
  expect(card.headers()["content-type"]).toBe("image/png");
  const missing = await (await page.request.get("/no-such-page")).text();
  expect(missing).toContain('<meta name="robots" content="noindex" />');
  expect(missing).not.toContain('rel="canonical"');
});

test("the build serves .well-known/security.txt, pointing at private reporting on GitHub", async ({ page }) => {
  const res = await page.request.get("/.well-known/security.txt");
  expect(res.status()).toBe(200);
  expect(res.headers()["content-type"]).toContain("text/plain");
  expect(await res.text()).toContain("Contact: https://github.com/lataris-network/lataris/security/advisories/new");
});

test("an unknown address gets the not-found page, with no banner", async ({ page }) => {
  const res = await page.request.get("/no-such-page");
  expect(res.status()).toBe(404);
  await page.goto("/no-such-page");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(NOT_FOUND.h1);
  await expect(page).toHaveTitle(documentTitle(NOT_FOUND.title));
  await noBanner(page);
  await accessible(page);
});

test("the monetary figures on the page are the exact ones", async ({ page }) => {
  await page.goto("/monetary-policy");
  const main = page.getByRole("main");
  // Every figure as the kit groups it (GROUP_SEPARATOR), never typed here.
  await expect(main).toContainText(formatNumber(totalSupply()));
  await expect(main).toContainText(`at most ${formatCoins(totalSupply())} LTR`);
  await expect(main).toContainText(`every ${formatNumber(MAIN.halvingInterval)} blocks`);
  await expect(main).toContainText(`Blocks 1 to ${formatNumber(MAIN.launchFreeBlocks)}`);
  await expect(main).toContainText(`${formatCoins(MAIN.launchFreeBlocks * MAIN.initialSubsidy)} LTR lower`);
  // The genesis block pays nothing, and the era table starts at height 1.
  await expect(main).toContainText("height 0 is the genesis block, which pays nothing");
  await expect(main).toContainText(`1 – ${formatNumber(MAIN.halvingInterval - 1n)}`);
});

test("Monetary policy: the era table folded away, and what a payment weighs and pays", async ({ page }) => {
  await page.goto("/monetary-policy");
  const main = page.getByRole("main");
  const pay = p2pqhPayment();
  await expect(main).toContainText(`weighs ${formatNumber(pay.weight)} weight units`);
  await expect(main).toContainText(`${capacity().paymentsPerBlock}, as the node builds it`);
  // The era table is folded away until asked for.
  const eras = eraRows();
  const eraTable = main.getByRole("table", { name: "The subsidy, era by era (main)" });
  await expect(eraTable).toBeHidden();
  await main.getByText(`All ${eras.length} eras with a subsidy`).click();
  await expect(eraTable.getByRole("row")).toHaveCount(eras.length + 1);
});

test("the testnet page: the warning first, the public services, the parameters as a table, readable at 320 px", async ({ page }) => {
  await page.goto("/testnet");
  const main = page.getByRole("main");
  // The page is the test network's alone: it says its coins have no value, and the warning comes before any
  // instruction.
  const warning = main.getByText("can be reset at any time");
  await expect(warning).toBeVisible();
  await expect(main.getByText("Testnet coins are for testing and have no value.")).toBeVisible();
  await expect(main.getByText(/worthless/i)).toHaveCount(0);
  const join = main.getByRole("heading", { level: 2, name: "Join" });
  const warnBox = await warning.boundingBox();
  const joinBox = await join.boundingBox();
  expect(warnBox && joinBox && warnBox.y < joinBox.y).toBe(true);
  // The public services: the seeds, the explorer and the wallet of the testnet (hosts of their own), the faucet and,
  // while one runs (TESTNET_POOL_RUNS in src/links.ts), the pool.
  const services = main.locator('dl[aria-label="The testnet’s public services"]');
  for (const s of ["seed1.lataris.com", "testnet-explorer.lataris.com", "testnet-wallet.lataris.com", "faucet.lataris.com"]) {
    await expect(services).toContainText(s);
  }
  if (TESTNET_SERVICES.pool) await expect(services).toContainText(TESTNET_SERVICES.pool.host);
  else await expect(main).not.toContainText("pool.lataris.com");
  await expect(services.getByRole("link", { name: "testnet-explorer.lataris.com" })).toHaveAttribute("href", "https://testnet-explorer.lataris.com/");
  await expect(services.getByRole("link", { name: "testnet-wallet.lataris.com" })).toHaveAttribute("href", "https://testnet-wallet.lataris.com");
  await expect(services.getByRole("link", { name: "faucet.lataris.com" })).toHaveAttribute("href", "https://faucet.lataris.com/");
  // The parameters, from the same values the unit tests check against docs/TESTNET.md.
  const params = main.getByRole("table", { name: "The testnet’s parameters" });
  await expect(params.getByRole("row")).toHaveCount(6);
  await expect(params).toContainText(`P2P ${net("devnet").p2pPort}`);
  await expect(params).toContainText(TESTNET.genesis);
  // No progress register.
  await expect(main.locator(".status-list")).toHaveCount(0);
  // The 64-digit genesis hash wraps instead of widening the page.
  await page.setViewportSize({ width: 320, height: 760 });
  await expect(params).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
  await accessible(page);
});

test("the measured figures render as tables on Mining and Cryptography", async ({ page }) => {
  await page.goto("/mining");
  const rates = page.getByRole("main").getByRole("table", { name: /ltr-miner hash rates on one laptop/ });
  await expect(rates.getByRole("row")).toHaveCount(HASH_RATES.length + 1);
  for (const r of HASH_RATES) await expect(rates).toContainText(r.rate);

  await page.goto("/cryptography");
  const bench = page.getByRole("main").getByRole("table", { name: /Connecting a full block of one kind of spend/ });
  await expect(bench.getByRole("row")).toHaveCount(WORST_CASE.length + 1);
  for (const w of WORST_CASE) await expect(bench).toContainText(w.label);
});

test("the desktop download: the same block on Run a node and Wallets, every system, the visitor's own first file the key tag", async ({ page }) => {
  await visitAs(page, VISITORS.linux);
  for (const path of ["/run-a-node#desktop", "/wallets#desktop"]) {
    await page.goto(path);
    const section = page.locator("section#desktop");
    await expect(section).toBeVisible();
    await expect(section).toContainText("joins the main network by default");
    for (const [name, id] of [
      ["Download for Windows", "windowsInstaller"],
      ["Apple silicon", "macArm"],
      ["Intel", "macIntel"],
      ["Download the .deb", "linuxDeb"],
      ["Download the AppImage", "linuxAppImage"],
    ] as const) {
      await expect(section.getByRole("link", { name }), name).toHaveAttribute("href", downloadUrl(id));
    }
    // One key tag, the visitor's own system's first file: here a Linux computer's .deb.
    await expect(page.getByRole("main").locator(".button-primary")).toHaveCount(1);
    await expect(section.getByRole("link", { name: "Download the .deb" })).toHaveClass(/button-primary/);
    await expect(section).toContainText(DESKTOP_REQUIREMENTS);
    await expect(section).not.toContainText("versions follow");
    await expect(section.getByRole("link", { name: "All downloads, and how to check them" })).toHaveAttribute("href", "/download");
    await expect(section.getByRole("link", { name: /verify a release/ })).toHaveAttribute("href", /\/blob\/[^/]+\/docs\/RELEASE\.md$/);
    await expect(page.locator(".status-list")).toHaveCount(0);
    await expect(page.getByText(/Not released yet|None has been built/)).toHaveCount(0);
    await page.setViewportSize({ width: 390, height: 844 });
    await fitsWidth(page);
    await page.setViewportSize({ width: 1280, height: 800 });
  }
  await accessible(page);
});

test("the home page leads with the main network: its wallet, its explorer, the app; Testnet apart", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("link", { name: "Open your wallet" })).toHaveAttribute("href", WEB_WALLET_URL);
  await expect(page.getByRole("link", { name: "Download it" })).toHaveAttribute("href", "/download");
  await expect(page.getByRole("link", { name: "Open the explorer" })).toHaveAttribute("href", /^https:\/\/explorer\.lataris\.com\/$/);
  const close = page.locator("#join");
  // Until the launch ceremony the start time is not known (facts.ts MAIN_GENESIS.provisional): the page then
  // promises none, and gives the genesis block's time once the ceremony has set it.
  const starts = formatDate(net("main").genesisTime);
  if (MAIN_GENESIS.provisional) {
    await expect(close).toContainText("The main network starts at its genesis, published at launch.");
    await expect(close).not.toContainText(starts);
  } else {
    await expect(close).toContainText(`The main network started at ${starts}, from a genesis block fixed in the code.`);
  }
  await expect(close.getByRole("link", { name: "Download the app" })).toHaveAttribute("href", "/download");
  await expect(close.getByRole("link", { name: "Testnet", exact: true })).toHaveAttribute("href", "/testnet");
  await expect(page.getByRole("heading", { name: "Join the testnet" })).toHaveCount(0);
  await expect(page.getByText(/runs a node and the wallet together on Linux/i)).toHaveCount(0);
});

test("the FAQ answers the troubleshooting questions, what the services keep, and the daily update check", async ({ page }) => {
  await page.goto("/faq");
  const main = page.getByRole("main");
  // The genesis block's time, message and hash are the launch ceremony's: the FAQ has that answer only once it
  // has run (facts.ts MAIN_GENESIS.provisional).
  const genesis = "What is the main network’s genesis block?";
  await expect(main.locator(".faq-q").getByText("When did the main network start?", { exact: true })).toBeVisible();
  await expect(main.locator(".faq-q").getByText(genesis, { exact: true })).toHaveCount(MAIN_GENESIS.provisional ? 0 : 1);
  for (const q of [
    "Where do I get LTR?",
    "When did the main network start?",
    ...(MAIN_GENESIS.provisional ? [] : [genesis]),
    "What is the difference between the main network and Testnet?",
    "The app shows no peers. What now?",
    "Why is syncing slow?",
    "I forgot my wallet password.",
    "What happens when the testnet is reset?",
    "What do the services keep about me?",
    "Does the desktop app check for updates?",
  ]) {
    await expect(main.locator(".faq-q").getByText(q, { exact: true }), q).toBeVisible();
  }
  const keeps = main.locator("#keeps");
  await expect(keeps).toContainText("no cookies and has no analytics");
  await expect(keeps).toContainText("IP Geolocation by DB-IP (CC BY 4.0)");
  await expect(keeps.getByRole("link", { name: "IP Geolocation by DB-IP", exact: true })).toHaveAttribute("href", "https://db-ip.com");
  await expect(main.locator("#password")).toContainText("24 recovery words");
  await expect(main.locator("#updates")).toContainText("Switch the check off");
  await accessible(page);
});

test("the footer links the Community page, which links the community's discussions", async ({ page }) => {
  await page.goto("/why");
  const project = page.getByRole("contentinfo").getByRole("navigation", { name: "Project" });
  await expect(project.getByRole("link", { name: "Community" })).toHaveCount(0);
  const use = page.getByRole("contentinfo").getByRole("navigation", { name: "Pages" });
  await expect(use.getByRole("link", { name: "Community" })).toHaveAttribute("href", "/community");
  await use.getByRole("link", { name: "Community" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Community");
  await expect(page.getByRole("main").getByRole("link", { name: "Discussions on GitHub: questions and ideas" })).toHaveAttribute("href", COMMUNITY_URL);
  await expect(use.getByRole("link", { name: "Download" })).toHaveAttribute("href", "/download");
});

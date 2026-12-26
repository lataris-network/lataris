// The Community page: the project's channels by their exact addresses and no other, the warning before
// anything else, every link out of the site marked, and nothing loaded from another site. In every language.
import { describe, expect, it } from "vitest";
import { LOCALES } from "./i18n/paths";
import { REPORT_VULNERABILITY_URL } from "./links";
import { CHANNEL_LIST } from "./pages/Community";
import { htmlText, pageHtml, pageText, siteHtml } from "./render.test-helpers";
import { docUrl } from "./sources";

/** The project's channels, written out: the page's links are compared with this list, not with the constants
 * the page itself reads. */
const OFFICIAL = [
  "https://x.com/latarisnetwork",
  "https://discord.gg/2T7rsguzX",
  "https://t.me/addlist/OprPWhfrIlFmMWQ0",
  "https://t.me/lataris_network",
  "https://t.me/lataris_chat",
  "https://github.com/lataris-network/lataris",
  "https://github.com/lataris-network/lataris/discussions",
  "https://github.com/lataris-network/lataris/issues",
] as const;

interface Anchor {
  href: string;
  rel: string | null;
  text: string;
}

function anchors(html: string): Anchor[] {
  return [...html.matchAll(/<a\b([^>]*)>([\s\S]*?)<\/a>/g)].map((m) => {
    const attrs = m[1] ?? "";
    return {
      href: (/\bhref="([^"]*)"/.exec(attrs)?.[1] ?? "").replace(/&amp;/g, "&"),
      rel: /\brel="([^"]*)"/.exec(attrs)?.[1] ?? null,
      text: htmlText(m[2] ?? ""),
    };
  });
}

/** The markup of one section of the page, by its id. */
function section(html: string, id: string): string {
  const from = html.indexOf(`<section class="section" aria-labelledby="${id}-h" id="${id}"`);
  expect(from, `the section ${id}`).toBeGreaterThanOrEqual(0);
  const to = html.indexOf("</section>", from);
  return html.slice(from, to);
}

const outside = (a: Anchor) => /^https:\/\//.test(a.href);

describe("the Community page", () => {
  const html = pageHtml("/community");

  it("lists the project's channels by their exact addresses, in the page's order, and no other", () => {
    expect(CHANNEL_LIST.flatMap((c) => c.links.map((l) => l.href))).toEqual([...OFFICIAL]);
    expect(anchors(section(html, "channels")).map((a) => a.href)).toEqual([...OFFICIAL]);
  });

  it("has a plate for each service under its own name, with what it is for", () => {
    expect([...section(html, "channels").matchAll(/<h3\b[^>]*>([^<]*)<\/h3>/g)].map((m) => m[1])).toEqual(["X", "Discord", "Telegram", "GitHub"]);
    expect([...html.matchAll(/<h2\b[^>]*>([^<]*)<\/h2>/g)].map((m) => m[1])).toEqual(["Channels", "Security reports", "Get involved"]);
    expect(html.match(/<h1\b/g)).toHaveLength(1);
    for (const c of CHANNEL_LIST) expect(c.purpose).toMatch(/^community\.[a-z]+\.purpose$/);
  });

  it("writes each address out beside its link, for a reader to compare", () => {
    const text = htmlText(section(html, "channels"));
    for (const href of OFFICIAL) expect(text).toContain(href.replace("https://", ""));
  });

  it("names every link by where it leads: no two links share their words, and none is a bare address", () => {
    const words = anchors(html).map((a) => a.text);
    expect(new Set(words).size).toBe(words.length);
    for (const w of words) {
      expect(w.length, w).toBeGreaterThan(3);
      expect(w).not.toMatch(/^https?:|^here$|^click/i);
    }
  });

  it("puts the warning before the channels: admins never write first and never ask for recovery words, keys or funds", () => {
    const note = html.indexOf('role="note"');
    expect(note).toBeGreaterThan(0);
    expect(note).toBeLessThan(html.indexOf('id="channels"'));
    const text = pageText("/community");
    expect(text).toContain("Admins never message you first, and never ask for your recovery words (seed phrase), keys or funds.");
    expect(text).toContain("If it is not on this page, it is not official.");
  });

  it("sends a vulnerability report to the private form and the security policy, never to a chat", () => {
    const links = anchors(section(html, "security")).map((a) => a.href);
    expect(links).toEqual([REPORT_VULNERABILITY_URL, "/security#report", docUrl("security")]);
    expect(htmlText(section(html, "security"))).toMatch(/Never post one in a public chat, issue or discussion\./);
  });

  it("points to mining, a node on Testnet, the contributing guide and the proposal process", () => {
    expect(anchors(section(html, "get-involved")).map((a) => a.href)).toEqual(["/mining", "/testnet#join", docUrl("contributing"), "/developers#proposals"]);
    for (const id of ["join"]) expect(pageHtml("/testnet")).toContain(`id="${id}"`);
    expect(pageHtml("/developers")).toContain('id="proposals"');
    expect(pageHtml("/security")).toContain('id="report"');
  });

  it("says nothing of price, investment or plans", () => {
    expect(pageText("/community")).not.toMatch(/\b(price|pric(ed|ing)|invest\w*|profit\w*|returns?|earn\w*|roadmap|soon|upcoming|planned)\b/i);
  });

  it.each(LOCALES)("%s: the same links in the same order, every one that leaves the site marked noopener noreferrer", (l) => {
    const page = anchors(pageHtml("/community", l));
    expect(page.filter(outside).map((a) => a.href)).toEqual(anchors(html).filter(outside).map((a) => a.href));
    expect(page.filter(outside).length).toBe(OFFICIAL.length + 3);
    for (const a of page.filter(outside)) expect(a.rel, `${l}: ${a.href}`).toBe("noopener noreferrer");
    for (const a of page.filter((a) => !outside(a))) expect(a.rel, `${l}: ${a.href}`).toBeNull();
  });

  it.each(LOCALES)("%s: loads nothing from another site (no script, frame, picture, font or embed)", (l) => {
    expect(pageHtml("/community", l)).not.toMatch(/<(script|iframe|img|picture|video|audio|embed|object|link|style)\b/i);
  });

  it("is reached from the menu and the footer of every page, and the channels are linked from no other page", () => {
    const frame = siteHtml("/why");
    expect(anchors(frame).filter((a) => a.href === "/community").length).toBe(2);
    for (const href of OFFICIAL.slice(0, 5)) expect(frame).not.toContain(href);
  });
});

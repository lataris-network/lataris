// The honesty and voice rules for every user-facing word, checked over the site's sources and the pages as
// rendered.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { PAGES } from "./App";
import { allPageTexts, allSiteTexts, htmlText, pageHtml } from "./render.test-helpers";
import { siteSources } from "./repo.test-helpers";

// The sources, and every page as rendered inside the site's frame (the footer included): the words a reader
// sees, whatever code built them.
const texts = [
  // The other languages' catalogues are checked by languages.test.ts, with each language's own words.
  ...siteSources().filter((s) => !/\/i18n\/(es|pt-BR|fr|de|zh-CN|ja|it|tr|ko|ru|ar|sq)\.ts$/.test(s.file)),
  { file: "index.html", text: readFileSync(new URL("../index.html", import.meta.url), "utf8") },
  { file: "offline.html", text: readFileSync(new URL("../offline.html", import.meta.url), "utf8") },
  ...allSiteTexts().map((p) => ({ file: `rendered ${p.path}`, text: p.text })),
];

/** What a reader is shown: index.html and the rendered pages. */
const shown = texts.filter((t) => t.file.endsWith(".html") || t.file.startsWith("rendered "));

/** The names of other cryptocurrencies the site never uses, stored encoded (base64 of each pattern), so the
 * plain names appear nowhere in the site's own source either. */
const OTHER_COINS: readonly RegExp[] = [
  "Yml0Y29pbg==",
  "c2F0b3NoaQ==",
  "bmFrYW1vdG8=",
  "ZXRoZXJldW0=",
  "bGl0ZWNvaW4=",
  "bW9uZXJv",
  "emNhc2g=",
  "ZG9nZWNvaW4=",
  "XGJCVENcYg==",
  "XGJFVEhcYg==",
].map((b64) => new RegExp(Buffer.from(b64, "base64").toString("utf8"), "i"));

/** Legal hedges, roadmap tone and dead addresses: never on a rendered page. */
const NEVER_SHOWN: readonly RegExp[] = [
  /financial advice/i,
  /not an offer/i,
  /open decisions/i,
  /\bin progress\b/i,
  /not released yet/i,
  /source\.lataris\.invalid/i,
  /docs\.lataris\.com/i,
  /makes no (prediction|forecast)/i,
  /gives no price/i,
  /it is not a plan/i,
  /a draft is not a rule/i,
  /\bundecided\b/i,
];

const BANNED: RegExp[] = [
  /quantum[- ]?(proof|secure|safe)/i,
  /unhackable/i,
  /\bguaranteed\b/i,
  /market ?cap/i,
  /\bto the moon\b/i,
  /\brevolutionary\b/i,
  /\b(our )?(users|customers) (trust|love)\b/i,
  /\bpartnered\b|\bpartnership\b/i,
  // Security rests on unproven hardness assumptions (Module-LWE/SIS); nothing about it is proven.
  /proven by math/i,
  /\bprovabl[ey] (secure|safe|unbreakable)\b/i,
  /\bmathematically (proven|guaranteed|secure)\b/i,
  /\b(bank|military)[- ]grade\b/i,
  /\bfuture[- ]proof\b/i,
  /\bASIC[- ]resistant\b/i,
  // Testnet coins are given away for testing.
  /testnet coins? (is|are) (worth|valuable)/i,
];

describe("honest words", () => {
  it.each(BANNED.map((r) => [r.source, r] as const))("never says %s", (_name, re) => {
    expect(texts.filter((t) => re.test(t.text)).map((t) => t.file)).toEqual([]);
  });

  it('says "final" only to deny it, or as the name of a LIP status', () => {
    const bad: string[] = [];
    for (const t of texts) {
      for (const m of t.text.matchAll(/\bfinal\b/gi)) {
        const before = t.text.slice(Math.max(0, (m.index ?? 0) - 40), m.index).toLowerCase();
        const after = t.text.slice(m.index ?? 0, (m.index ?? 0) + 20);
        if (before.includes("never") || before.includes("no number of")) continue;
        bad.push(`${t.file}: …${before}${after}…`);
      }
    }
    expect(bad).toEqual([]);
  });

  it("never says that SHA-256 ASICs or their pools can mine Lataris (ADR 0017)", () => {
    const bad: string[] = [];
    for (const t of texts) {
      for (const m of t.text.matchAll(/\b(ASICs?|pools?|Stratum)\b[^.]{0,40}?\bcan (mine|join)\b/gi)) {
        const before = t.text.slice(Math.max(0, (m.index ?? 0) - 60), (m.index ?? 0) + m[0].length);
        if (/\b(no|not|cannot|neither|nor|never)\b/i.test(before)) continue;
        bad.push(`${t.file}: …${before}…`);
      }
    }
    expect(bad).toEqual([]);
  });

  it("gives measured figures with the machine they were measured on", () => {
    const rendered = allPageTexts();
    const mining = rendered.find((p) => p.path === "/mining")?.text ?? "";
    expect(mining).toContain("Measured on one machine");
    expect(mining).toContain("not as figures for any other");
    const crypto = rendered.find((p) => p.path === "/cryptography")?.text ?? "";
    expect(crypto).toContain("Measured on one machine");
  });

  it("uses the approved phrasing for what ML-DSA does", () => {
    const all = texts.map((t) => t.text).join("\n");
    expect(all).toContain("post-quantum signatures (NIST ML-DSA)");
    expect(all).toContain("designed to resist known quantum attacks on signatures");
  });

  it("carries no banner, and no pre-launch, demo or no-value wording, on any page", () => {
    const layout = texts.find((t) => t.file.endsWith("/layout.tsx"))?.text ?? "";
    expect(layout).not.toContain("status-banner");
    expect(layout).not.toMatch(/Reviewed|Pre-launch|Not audited/i);
    const bad = shown.flatMap((t) =>
      [
        /pre-launch/i,
        /\bnot audited\b|\bunaudited\b/i,
        /hold real value/i,
        /(coins?|it) (has|have) no value/i,
        /worthless/i,
        /\bplaceholder\b/i,
        /tried by hand/i,
        /\bdemo\b/i,
      ]
        .filter((re) => re.test(t.text))
        .map((re) => `${t.file}: ${re.source}`),
    );
    expect(bad).toEqual([]);
  });

  it("carries no legal hedge, roadmap tone or dead address on any page", () => {
    const bad = shown.flatMap((t) => NEVER_SHOWN.filter((re) => re.test(t.text)).map((re) => `${t.file}: ${re.source}`));
    expect(bad).toEqual([]);
  });

  it("states the audit once, plainly, on Security and in the FAQ only", () => {
    const sentence = "The main network launches after an independent security audit";
    const rendered = allPageTexts();
    expect(rendered.filter((p) => p.text.includes(sentence)).map((p) => p.path).sort()).toEqual(["/faq", "/security"]);
    for (const p of rendered) {
      if (p.path === "/faq" || p.path === "/security") continue;
      expect(p.text, p.path).not.toMatch(/\b(no|not had an|before an?|after an?) independent (security )?audit\b|\baudit (is|has) not\b/i);
    }
  });

  it("calls the public test network Testnet in its words (devnet is only an identifier in commands and paths)", () => {
    for (const path of Object.keys(PAGES)) {
      const words = htmlText(pageHtml(path).replace(/<pre\b[\s\S]*?<\/pre>|<code\b[\s\S]*?<\/code>/gi, " "));
      expect(words, path).not.toMatch(/\bdevnet\b/i);
    }
  });

  it("never shows the security mailbox, which is not open", () => {
    for (const t of texts) expect(t.text, t.file).not.toMatch(/security@lataris\.com/);
  });

  it("speaks of Lataris only: no other cryptocurrency is named, in the pages or in the site's source", () => {
    expect(OTHER_COINS.length).toBeGreaterThanOrEqual(10);
    const bad = texts.filter((t) => OTHER_COINS.some((re) => re.test(t.text))).map((t) => t.file);
    expect(bad).toEqual([]);
    // The check itself works.
    expect(OTHER_COINS.some((re) => re.test(Buffer.from("Yml0Y29pbg==", "base64").toString("utf8")))).toBe(true);
  });
});

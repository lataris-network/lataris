// The pages take every protocol figure from monetary.ts and networks.ts, which the unit tests check against
// params.rs, network.rs and the SPEC. These tests fail when a page types one of those figures in by hand
// (it would not follow a change of the parameters), and when the prose assumes a parameter that changed.
import { describe, expect, it } from "vitest";
import {
  FULL_BLOCK_ESTIMATE,
  formatInt,
  formatLtr,
  hoursFor,
  MAIN,
  type MonetaryParams,
  totalSupply,
  yearsFor,
} from "./monetary";
import { NETS } from "./networks";
import { siteSources } from "./repo.test-helpers";

/** The files that define the figures. */
const DEFINITIONS = /\/src\/(monetary|networks)\.ts$/;

/** Figures a page may type in, with the reason. Each is checked against its own source below. */
const ALLOWED: { file: RegExp; figure: string; why: string }[] = [
  // facts.ts keeps the documents' own sentences as quotes, which facts.test finds in those documents.
  { file: /\/src\/facts\.ts$/, figure: formatInt(MAIN.launchFreeBlocks), why: "docs/LAUNCH.md quoted verbatim (STATUS.launchPeriod)" },
  { file: /\/src\/facts\.ts$/, figure: formatInt(MAIN.launchUntil), why: "docs/LAUNCH.md quoted verbatim (STATUS.launchPeriod)" },
];

function escape(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** `figure` as a whole number or word: not part of a longer number. */
function figureRe(figure: string): RegExp {
  return new RegExp(`(?<![\\w.,])${escape(figure)}(?![\\d,]|\\.\\d)`);
}

/** Every figure the pages show that comes from the parameters, in the form a page would type it. */
function figures(): string[] {
  const out = new Set<string>([
    formatLtr(totalSupply()),
    formatInt(totalSupply()),
    formatInt(MAIN.halvingInterval),
    formatInt(MAIN.launchFreeBlocks),
    formatInt(MAIN.launchUntil),
    formatInt(MAIN.launchHalfLife),
    formatInt(MAIN.asertHalfLife),
    formatInt(MAIN.maxBlockWeight),
    hoursFor(MAIN.coinbaseMaturity).toFixed(1),
    `about ${FULL_BLOCK_ESTIMATE.payments}`,
    `${FULL_BLOCK_ESTIMATE.gbPerYear} GB`,
  ]);
  for (const n of NETS) {
    const p = n.params;
    out.add(`${formatLtr(p.initialSubsidy)} LTR`);
    out.add(formatInt(p.halvingInterval));
    out.add(`${formatInt(p.coinbaseMaturity)} blocks`);
    out.add(`${formatInt(p.coinbaseMaturity + 1)} blocks`);
    out.add(`${p.targetSpacing} s`);
    out.add(`${p.targetSpacing}-second`);
    out.add(String(n.p2pPort));
    out.add(String(n.rpcPort));
    out.add(`${n.hrp}1`);
  }
  // The same whole numbers ungrouped, as a page would pass them to the kit's formatNumber(2100000):
  // grouping is the kit's job now, so a typed-in figure shows up in this form too.
  for (const f of [...out]) if (/^\d{1,3}(,\d{3})+$/.test(f)) out.add(f.replace(/,/g, ""));
  return [...out];
}

describe("no page types in a protocol figure", () => {
  const pages = siteSources().filter((s) => !DEFINITIONS.test(s.file));

  it("finds the pages", () => {
    expect(pages.length).toBeGreaterThan(15);
  });

  it.each(figures().map((f) => [f]))("%s", (figure) => {
    const re = figureRe(figure);
    const typed = pages
      .filter((p) => re.test(p.text))
      .filter((p) => !ALLOWED.some((a) => a.file.test(p.file) && a.figure === figure))
      .map((p) => p.file.replace(/.*\/src\//, ""));
    expect(typed, `"${figure}" typed into a page: take it from monetary.ts or networks.ts`).toEqual([]);
  });

  it("allows a typed figure only where its file still carries it", () => {
    for (const a of ALLOWED) {
      const page = pages.find((p) => a.file.test(p.file));
      expect(page && figureRe(a.figure).test(page.text), a.why).toBe(true);
    }
  });

  it("catches a typed-in figure (the check itself works)", () => {
    expect(figureRe("4,320").test("The first 4,320 blocks")).toBe(true);
    expect(figureRe("5 LTR").test("pays 12.5 LTR")).toBe(false);
    expect(figureRe("2,100,000").test("12,100,000")).toBe(false);
    expect(figureRe("lt1").test("<code>tlt1…</code>")).toBe(false);
  });
});

/** Words the pages use that hold only for some parameter values, and the condition under which they hold. */
const PROSE: { words: RegExp; holds: (p: MonetaryParams) => boolean }[] = [
  {
    words: /one-minute|\b1 minute\b|\bten confirmations\b|\bsixty\b|ten times the halving/i,
    holds: (p) => p.targetSpacing === 60,
  },
  { words: /every (four|4) years/i, holds: (p) => Math.round(yearsFor(p.halvingInterval, p)) === 4 },
  { words: /half-life is one hour|one-hour/i, holds: (p) => p.launchHalfLife === 3_600 },
  { words: /\btwo days\b/i, holds: (p) => p.asertHalfLife === 172_800 },
];

/** The pages whose words assume a parameter value that `p` does not have. */
function stale(p: MonetaryParams): string[] {
  const out: string[] = [];
  for (const s of siteSources()) {
    for (const rule of PROSE) {
      if (rule.words.test(s.text) && !rule.holds(p)) out.push(`${s.file.replace(/.*\/src\//, "")}: ${rule.words.source}`);
    }
  }
  return out;
}

describe("the prose matches the parameters", () => {
  it("holds for main's parameters today", () => {
    expect(stale(MAIN)).toEqual([]);
  });

  it("would flag the pages if ADR 0011's fallback (2.5-minute blocks) were adopted", () => {
    // ADR 0011's fallback: T = 150 s, 12.5 LTR, halving every 840,000 blocks, weight 4,000,000.
    const fallback: MonetaryParams = {
      ...MAIN,
      targetSpacing: 150,
      initialSubsidy: 1_250_000_000n,
      halvingInterval: 840_000n,
      maxBlockWeight: 4_000_000,
    };
    const flagged = stale(fallback);
    expect(flagged.some((f) => f.startsWith("pages/HowItWorks.tsx"))).toBe(true);
    expect(flagged.some((f) => f.startsWith("pages/RunANode.tsx"))).toBe(true);
    expect(flagged.some((f) => f.startsWith("pages/Home.tsx"))).toBe(true);
  });
});

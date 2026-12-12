// Claims the pages make about the repository, checked against the repository, on the text a reader sees.
import { existsSync, readdirSync } from "node:fs";
import { amountParts, formatCoins, formatNumber } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { formatLtr, MAIN, totalSupply } from "./monetary";
import { allPageTexts, htmlText, pageText, siteHtml } from "./render.test-helpers";
import { REPO, repoText } from "./repo.test-helpers";

const pages = allPageTexts();

describe("the supply", () => {
  it("names the schedule's sum only as a ceiling", () => {
    // The sum as the pages print it: the site's own formatter, or the kit's (whose digit grouping the
    // owner has not settled yet: GROUP_SEPARATOR), never typed here.
    const sums = [...new Set([formatLtr(totalSupply()), formatCoins(totalSupply())].map(htmlText))];
    const bad: string[] = [];
    let seen = 0;
    for (const p of pages) {
      for (const sum of sums) {
        for (let i = p.text.indexOf(sum); i >= 0; i = p.text.indexOf(sum, i + 1)) {
          seen++;
          if (!/at most $/i.test(p.text.slice(Math.max(0, i - 8), i))) bad.push(`${p.path}: …${p.text.slice(i - 60, i + 20)}…`);
        }
      }
    }
    expect(seen).toBeGreaterThanOrEqual(3);
    expect(bad).toEqual([]);
  });

  it("gives the most that can be issued, and the era table starts after genesis", () => {
    const text = pageText("/monetary-policy");
    // The kit's large figure (DESIGN.md, Typography: Display) shows all 8 decimals, its digits grouped by spacing, so its text
    // carries no separator; the ticker follows for screen readers.
    const parts = amountParts(totalSupply(), { decimals: "ledger" });
    const shown = htmlText(`The total supply, at most ${parts.plain} LTR`);
    expect(text).toContain(shown);
    expect(text).toContain("height 0 is the genesis block, which pays nothing");
    expect(text).toContain(htmlText(`1 – ${formatNumber(MAIN.halvingInterval - 1n)}`));
    expect(text).not.toContain(htmlText(`0 – ${formatNumber(MAIN.halvingInterval - 1n)}`));
    expect(text).not.toMatch(/to the unit/);
  });
});

describe("test vectors", () => {
  const spec = repoText("docs/SPEC.md");
  const ids = (text: string) => new Set([...text.matchAll(/\*\*\[([A-Z0-9]+-\d+)\]\*\*/g)].map((m) => m[1] ?? ""));
  const all = ids(spec);
  const s3to6 = ids(spec.slice(spec.indexOf("## §3 "), spec.indexOf("## §7 ")));

  /** For each rule, the verdicts of testdata/consensus/rules.json that cover it. */
  const verdicts = new Map<string, Set<"valid" | "invalid">>();
  const rules = JSON.parse(repoText("testdata/consensus/rules.json")) as {
    addresses: { covers?: string[]; valid: boolean }[];
    scenarios: { steps: { covers?: string[]; expect?: string }[] }[];
  };
  const add = (ids: string[] | undefined, v: "valid" | "invalid") => {
    for (const id of ids ?? []) verdicts.set(id, (verdicts.get(id) ?? new Set()).add(v));
  };
  for (const a of rules.addresses) add(a.covers, a.valid ? "valid" : "invalid");
  for (const s of rules.scenarios) for (const st of s.steps) add(st.covers, st.expect === "invalid" ? "invalid" : "valid");
  const both = [...all].filter((id) => verdicts.get(id)?.size === 2);

  it("does not claim a valid and an invalid vector for every rule, which is not so", () => {
    expect(both.length).toBeLessThan(all.size);
    expect(pageText("/developers")).not.toMatch(/each rule has[^.]*valid and one invalid/i);
  });

  it("claims what rules.json covers: every rule of §3–§6, most with both verdicts", () => {
    const text = pageText("/developers");
    expect(text).toContain("Every rule of sections 3–6 also has test vectors, most of them both a valid and an invalid case.");
    expect(s3to6.size).toBeGreaterThan(30);
    expect([...s3to6].filter((id) => !verdicts.has(id))).toEqual([]);
    expect([...s3to6].filter((id) => verdicts.get(id)?.size === 2).length * 2).toBeGreaterThan(s3to6.size);
  });
});

describe("the code", () => {
  it("claims unsafe code only for the two small crates: the workspace forbids it in every other member", () => {
    const text = pageText("/developers");
    expect(text).not.toMatch(/unsafe code in any crate/);
    expect(text).toContain(
      "Every Rust crate of the node, the wallet, the tools and the Rust SDK forbids unsafe code, except two small crates: one Windows-only crate that calls the operating system, and one that calls the RandomX reference implementation, which is written in C++.",
    );
    const root = repoText("Cargo.toml");
    expect(root).toMatch(/\[workspace\.lints\.rust\][^[]*unsafe_code = "forbid"/);
    // The members are read from the workspace table itself, so a crate added later is covered by the loop below.
    const members = workspaceMembers(root);
    expect(members.length).toBeGreaterThan(10);
    const windows = "crates/ltr-windows";
    const randomx = "crates/ltr-randomx";
    expect(members).toContain(windows);
    expect(members).toContain(randomx);
    // Every other member inherits the workspace's lints, and with them unsafe_code = "forbid".
    for (const m of members.filter((m) => m !== windows && m !== randomx)) {
      expect(repoText(`${m}/Cargo.toml`), m).toMatch(/\[lints\]\s*\nworkspace = true/);
    }
    // The Windows one is built on Windows only.
    expect(repoText(`${windows}/src/lib.rs`)).toMatch(/^#!\[cfg\(windows\)\]$/m);
    // The exceptions: small, and with the workspace's lints except that they deny unsafe code (their modules allow
    // it by name) and add the lints about unsafe code. The RandomX crate's unsafe code is in its module `sys` only.
    expect(repoText(`${randomx}/src/lib.rs`)).toMatch(/^#\[allow\(unsafe_code\)\]\nmod sys;$/m);
    for (const crate of [windows, randomx]) {
      const lines = readdirSync(new URL(`${crate}/src/`, REPO))
        .filter((f) => f.endsWith(".rs"))
        .reduce((n, f) => n + repoText(`${crate}/src/${f}`).split("\n").length, 0);
      expect(lines, crate).toBeLessThan(1500);
      const own = repoText(`${crate}/Cargo.toml`);
      expect(own).not.toMatch(/\[lints\]\s*\nworkspace = true/);
      expect(tableLines(own, "[lints.rust]")).toContain('unsafe_code = "deny"');
      const aboutUnsafe = /^(unsafe_code|unsafe_op_in_unsafe_fn|undocumented_unsafe_blocks) = /;
      for (const t of ["rust", "clippy"]) {
        expect(tableLines(own, `[lints.${t}]`).filter((l) => !aboutUnsafe.test(l)), `${crate} [lints.${t}]`).toEqual(
          tableLines(root, `[workspace.lints.${t}]`).filter((l) => !aboutUnsafe.test(l)),
        );
      }
    }
  });
});

describe("the wallets", () => {
  it("offers the desktop app the repository builds, with its download, and names no other kind of wallet as existing", () => {
    const text = pageText("/wallets");
    expect(existsSync(new URL("apps/desktop/", REPO))).toBe(true);
    expect(text).not.toMatch(/no desktop app/i);
    expect(text).toContain("The Lataris desktop app runs a node and a wallet on your computer.");
    expect(text).not.toMatch(/mobile app|hardware wallet/i);
    // A release holds the installers and SHA256SUMS with one signature per maintainer (docs/RELEASE.md).
    expect(repoText("docs/RELEASE.md")).toContain("| `SHA256SUMS` | SHA-256 of every file above |");
    expect(repoText("docs/DESKTOP.md")).toContain("The installers are part of every release");
  });
});

/** The entries of the TOML table `header` in `text`, up to the next table: trimmed, without blank lines or
 * comments. */
function tableLines(text: string, header: string): string[] {
  const start = text.indexOf(`\n${header}\n`);
  if (start < 0) throw new Error(`no table ${header}`);
  const rest = text.slice(start + header.length + 2);
  const end = rest.search(/^\[/m);
  return (end < 0 ? rest : rest.slice(0, end))
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l !== "" && !l.startsWith("#"));
}

// The directories of the root manifest's `[workspace] members`, with a trailing `/*` expanded to the
// directories under it that hold a Cargo.toml (what cargo does), minus `exclude`.
function workspaceMembers(root: string): string[] {
  const list = (key: string): string[] => {
    const m = root.match(new RegExp(`^${key}\\s*=\\s*\\[([^\\]]*)\\]`, "m"));
    const body = m?.[1];
    return body === undefined ? [] : [...body.matchAll(/"([^"]+)"/g)].flatMap((x) => (x[1] === undefined ? [] : [x[1]]));
  };
  const excluded = new Set(list("exclude"));
  const dirs = list("members").flatMap((entry) => {
    if (!entry.endsWith("/*")) return [entry];
    const base = entry.slice(0, -1);
    return readdirSync(new URL(base, REPO))
      .filter((n) => existsSync(new URL(`${base}${n}/Cargo.toml`, REPO)))
      .map((n) => `${base}${n}`);
  });
  return dirs.filter((d) => !excluded.has(d));
}

describe("the FAQ's account of what the services keep", () => {
  it("credits DB-IP as its licence asks, linking db-ip.com", () => {
    const html = siteHtml("/faq");
    expect(html).toMatch(/<a\b[^>]*\bhref="https:\/\/db-ip\.com"[^>]*>IP Geolocation by DB-IP<\/a> \(CC BY 4\.0\)/);
    expect(pageText("/faq")).not.toMatch(/IP to country data/);
  });

  it("says the wallet service keeps no logs, the faucet keeps claim counts, and the site has no cookies or analytics", () => {
    const t = pageText("/faq");
    expect(t).toContain("This website sets no cookies and has no analytics.");
    expect(t).toContain("It keeps no logs of those requests.");
    expect(t).toContain("keeps a count of claims for each address and each client network");
  });
});

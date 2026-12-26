// The site's language layer: addresses, the markup of catalogue texts, the thirteen catalogues (complete,
// the same placeholders, the same link targets, the names untouched), the language offer's address
// handling, and what the build writes for each language (seo.ts).
import { checkCatalogues, LOCALES, type Locale } from "@ltr/ui-kit";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { describe, expect, it } from "vitest";
import { CATALOGUES } from "./i18n/catalogues";
import { en } from "./i18n/en";
import { addressIn } from "./i18n/Offer";
import { alternatesFor } from "./i18n/paths";
import { linkKind, linkTargets, NAMED_URLS, plainText, renderRich } from "./i18n/rich";
import { localePath, PREFIXED, splitLocale, stripBase } from "./i18n/paths";
import { DOCS } from "./sources";
import { ROUTES, routeText } from "./routes";
import { repoText, siteSources } from "./repo.test-helpers";

const ENGLISH = en as Readonly<Record<string, string>>;

describe("addresses", () => {
  it("puts English at the root and every other language under its code", () => {
    expect(localePath("en", "/why")).toBe("/why");
    expect(localePath("en", "/")).toBe("/");
    expect(localePath("es", "/why")).toBe("/es/why");
    expect(localePath("pt-BR", "/")).toBe("/pt-BR");
    expect(localePath("ar", "/monetary-policy")).toBe("/ar/monetary-policy");
  });

  it("splits an address back into its language and page, for every language and page", () => {
    for (const l of LOCALES) {
      for (const r of ROUTES) expect(splitLocale(localePath(l, r.path)), `${l} ${r.path}`).toEqual({ locale: l, path: r.path });
    }
    expect(splitLocale("/")).toEqual({ locale: "en", path: "/" });
    expect(splitLocale("/zz/why")).toEqual({ locale: "en", path: "/zz/why" });
    expect(splitLocale("/es")).toEqual({ locale: "es", path: "/" });
    expect(splitLocale("/espanol")).toEqual({ locale: "en", path: "/espanol" });
    expect(PREFIXED).toHaveLength(12);
  });

  it("removes the site's base path", () => {
    expect(stripBase("/site/es/why", "/site/")).toBe("/es/why");
    expect(stripBase("/site", "/site/")).toBe("/");
    expect(stripBase("/es/why", "/")).toBe("/es/why");
  });

  it("opens the page the reader is on in another language, its section and query kept", () => {
    expect(addressIn("de", "/", "/why", "", "#limits")).toBe("/de/why#limits");
    expect(addressIn("en", "/", "/es/why", "?a=1", "#x")).toBe("/why?a=1#x");
    expect(addressIn("ar", "/", "/", "", "")).toBe("/ar");
    expect(addressIn("fr", "/", "/ja", "", "")).toBe("/fr");
    expect(addressIn("pt-BR", "/site/", "/site/de/faq", "", "")).toBe("/site/pt-BR/faq");
    expect(addressIn("en", "/site/", "/site/de", "", "")).toBe("/site/");
    // No address can lead the language menu to another host: "//host" would be one.
    for (const at of ["/es//evil.example", "/es///evil.example/x", "//evil.example", "/es/\\evil.example", "/es//\\evil.example"]) {
      for (const to of ["en", "de"] as const) {
        const url = new URL(addressIn(to, "/", at, "", ""), "https://lataris.com/");
        expect(url.origin, `${at} in ${to}`).toBe("https://lataris.com");
      }
    }
  });

  it("lists the same page in every language as its alternates", () => {
    const alt = alternatesFor("/why");
    expect(alt.map((a) => a.hreflang)).toEqual([...LOCALES, "x-default"]);
    expect(alt.at(-1)?.path).toBe("/why");
  });
});

describe("the markup of a text", () => {
  const ctx = { to: (p: string) => localePath("es", p), rtl: false };
  const html = (src: string, rtl = false) =>
    renderToStaticMarkup(createElement(MemoryRouter, null, createElement("p", null, renderRich(src, { ...ctx, rtl })))).replace(/ data-discover="true"/g, "");

  it("draws bold, emphasis and code", () => {
    expect(html("a **b** *c* `d`")).toBe("<p>a <strong>b</strong> <em>c</em> <code>d</code></p>");
  });
  it("keeps code left to right inside right-to-left text", () => {
    expect(html("`x`", true)).toBe('<p><code dir="ltr">x</code></p>');
  });
  it("draws a link to a page in the language of the page, with its section", () => {
    expect(html("[words](/why#fees)")).toBe('<p><a href="/es/why#fees">words</a></p>');
  });
  it("draws a link to a document and a named address", () => {
    expect(html("[the spec](doc:spec)")).toContain('class="doc-link" data-doc="spec" href="https://github.com/lataris-network/lataris/blob/main/docs/SPEC.md"');
    expect(html("[repo](url:repo)")).toContain('href="https://github.com/lataris-network/lataris"');
  });
  it("nests, and treats what is not closed as plain text", () => {
    expect(html("[**a**](/faq)")).toBe('<p><a href="/es/faq"><strong>a</strong></a></p>');
    expect(html("2 * 3 and [x] and `y")).toBe("<p>2 * 3 and [x] and `y</p>");
  });
  it("refuses a link to nothing known", () => {
    expect(() => html("[x](nowhere)")).toThrow();
    expect(() => html("[x](doc:nope)")).toThrow();
    expect(linkKind("url:repo")).toBe("url");
    expect(linkKind("http://insecure.example")).toBeNull();
  });
  it("gives the text a reader sees without its markup", () => {
    expect(plainText("a **b** [c](/x) `d` *e*")).toBe("a b c d e");
  });
});

describe("the catalogues", () => {
  it("are complete in all thirteen languages: keys, placeholders, brand names, plurals", () => {
    const allowSame = ["wallets.swaps.title", "footer.github", "nav.apis", "nav.sdks", "crypto.assurance.col.protection", "crypto.assurance.pow.asset", "crypto.assurance.pow.assumption", "crypto.primitives.randomx.use", "crypto.assurance.tx.asset", "crypto.bench.col.block", "crypto.bench.col.signatures", "crypto.primitives.argon.sizes", "crypto.primitives.col.name", "crypto.slh.block.hybrid", "dd.mac.arm", "dd.mac.intel", "dd.version", "developers.apis.title", "developers.sdks.title", "doc.benchmarks", "doc.docs", "download.check.col.file", "download.check.linux", "download.check.windows", "download.file.macArm", "download.file.macIntel", "draw.bytes", "route.community.h1", "route.community.title", "route.community.label", "footer.releases", "group.Use", "home.built.explorer", "home.built.miner", "home.built.node", "home.built.pos", "home.built.wallet", "home.rules.pow", "home.rules.signatures", "home.rules.signatures.value", "home.wall.key.value", "home.wall.signature.value", "how.confs.col.n", "how.versions.col.name", "how.versions.col.program", "how.versions.col.version", "how.versions.reserved.program", "mining.cli.solo", "mining.pool.title", "mining.rates.col.rate", "monetary.eras.col.era", "nav.explorer", "nav.home", "nav.menu", "nav.pages", "node.build.macos", "node.networks.regtest", "note.note", "route.download.label", "route.download.title", "route.faq.label", "route.faq.title", "route.home.label", "route.mining.h1", "route.mining.label", "route.mining.title", "route.status.label", "route.status.title", "route.wallets.h1", "route.wallets.label", "route.wallets.title", "status.col.details", "status.col.service", "status.detail.peers", "status.detail.workers", "status.latency", "status.services.title", "testnet.params.parameter", "testnet.params.ports", "testnet.services.explorer", "testnet.services.faucet", "testnet.services.status", "wallets.confirmations.title", "why.sides.break.2"];
    expect(checkCatalogues(CATALOGUES, { allowSame })).toEqual([]);
  });

  it("send every link of every text to the same place in every language", () => {
    const bad: string[] = [];
    for (const [k, text] of Object.entries(ENGLISH)) {
      for (const l of PREFIXED) {
        const t = CATALOGUES[l][k] ?? CATALOGUES[l][k.replace(/\.(one|other)$/, ".other")];
        if (t !== undefined && JSON.stringify(linkTargets(t)) !== JSON.stringify(linkTargets(text))) bad.push(`${l} ${k}`);
      }
    }
    expect(bad).toEqual([]);
  });

  it("use only targets that exist: a page of the site, a document, a named address, or https", () => {
    const bad: string[] = [];
    const known = new Set(ROUTES.map((r) => r.path));
    for (const l of LOCALES) {
      for (const [k, text] of Object.entries(CATALOGUES[l])) {
        for (const target of linkTargets(text)) {
          if (target.includes("{")) continue; // an address the page fills in
          const kind = linkKind(target);
          if (kind === null) bad.push(`${l} ${k}: ${target}`);
          else if (kind === "page" && !known.has(target.split("#")[0] ?? "")) bad.push(`${l} ${k}: ${target} is no page`);
        }
      }
    }
    expect(bad).toEqual([]);
    expect(Object.keys(NAMED_URLS)).toEqual(["repo", "releases", "community", "wallet", "testnetwallet", "report", "network"]);
  });

  it("name every document the pages link to, and every page's heading, title, label and description", () => {
    for (const l of LOCALES) {
      const c = CATALOGUES[l];
      for (const key of Object.keys(DOCS)) expect(c[`doc.${key}`], `${l} doc.${key}`).toBeTruthy();
      for (const r of ROUTES) {
        const words = routeText(r.path, c);
        for (const [k, v] of Object.entries(words)) expect(v, `${l} ${r.path} ${k}`).not.toBe("");
        expect(words.description.length, `${l} ${r.path} description`).toBeGreaterThan(l === "zh-CN" || l === "ja" || l === "ko" ? 10 : 20);
      }
    }
  });

  it("have no key that nothing uses, in English", () => {
    // A key is used when its name stands in a source file between quotes, or when a template literal's
    // prefix (`doc.${key}`) can build it.
    const text = siteSources()
      .filter((s) => !/\/i18n\/(en|en\/[a-z]+|[a-zA-Z-]+)\.ts$/.test(s.file))
      .map((s) => s.text)
      .join("\n");
    const prefixes = [...text.matchAll(/`([A-Za-z0-9_.-]+)\$\{/g)].map((m) => m[1] ?? "");
    const usedByTheBuild = ["card.alt"]; // vite.config.ts writes it into each page
    const unused = Object.keys(ENGLISH).filter((k) => {
      if (usedByTheBuild.includes(k)) return false;
      const base = k.replace(/\.(zero|one|two|few|many|other)$/, "");
      return !new RegExp(`["'\`]${base.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}["'\`]`).test(text) && !prefixes.some((p) => base.startsWith(p));
    });
    expect(unused).toEqual([]);
  });

  it("keep the Linux requirement sentence's numbers where the English puts them", () => {
    for (const l of LOCALES) {
      const t = CATALOGUES[l]["dd.linux.caption"] ?? "";
      for (const name of ["glibc", "ubuntu", "debian"]) expect(t, `${l} ${name}`).toContain(`{${name}}`);
    }
  });
});

describe("what the build writes for each language", () => {
  it("has a page head for every language: its own canonical address, every alternate, its locale", async () => {
    const { pageHead } = await import("./seo");
    for (const l of LOCALES) {
      const words = routeText("/why", CATALOGUES[l]);
      const head = pageHead("https://lataris.com/", { path: "/why", ...words }, l);
      expect(head).toContain(`<link rel="canonical" href="https://lataris.com${localePath(l, "/why")}" />`);
      expect(head.match(/<link rel="alternate" hreflang=/g)).toHaveLength(LOCALES.length + 1);
      expect(head).toContain('<link rel="alternate" hreflang="x-default" href="https://lataris.com/why" />');
      expect(head).toContain(`<meta property="og:url" content="https://lataris.com${localePath(l, "/why")}" />`);
      expect(head).toMatch(/<meta property="og:locale" content="[a-z]{2}_[A-Z]{2}" \/>/);
      expect(head.match(/og:locale:alternate/g)).toHaveLength(LOCALES.length - 1);
    }
  });
});

describe("the languages of the site", () => {
  it("are the thirteen of the kit", () => {
    const locales: Locale[] = [...LOCALES];
    expect(locales).toEqual(["en", "es", "pt-BR", "fr", "de", "zh-CN", "ja", "it", "tr", "ko", "ru", "ar", "sq"]);
  });
});

describe("names of the wallet's own controls", () => {
  /** The wallet's text for `key`, from its catalogue's source: a site test must not load the wallet's code. */
  function walletText(locale: Locale, key: string): string {
    const files = locale === "en" ? ["en", "en-browser"] : [locale];
    const source = files.map((f) => repoText(`apps/wallet-web/src/i18n/${f}.ts`)).join("\n");
    const literal = source.match(new RegExp(`"${key.replaceAll(".", "\\.")}":\\s*("(?:[^"\\\\]|\\\\.)*")`))?.[1];
    if (!literal) throw new Error(`${key} is not in the wallet's ${locale} catalogue`);
    return JSON.parse(literal) as string;
  }

  it("are quoted as the wallet shows them, in every language", () => {
    for (const l of LOCALES) {
      const site = CATALOGUES[l] as Readonly<Record<string, string>>;
      expect(site["faq.password.a"], l).toContain(walletText(l, "vaultunlock.restore_with_your_recovery_words"));
      expect(site["wallets.backup.sheets"], l).toContain(walletText(l, "sheets.split_the_backup_into_sheets"));
    }
  });
});

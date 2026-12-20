import { readFileSync } from "node:fs";
import { checkCatalogues, LOCALE_INFO, LOCALES } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { ALL_ENDPOINTS, GENERAL, GROUPS, WALLET_ERRORS, WALLET_LIMITS } from "../apidocs";
import { formatDuration, formatRate, ordinal } from "../insight";
import { summarise } from "../strip";
import { CATALOGUES } from "./index";
import { textsFor } from "./text";

const en = CATALOGUES.en as Record<string, string>;

describe("the explorer's catalogues", () => {
  it("are complete in all thirteen languages: keys, placeholders, brand names, plurals", () => {
    expect(
      checkCatalogues(CATALOGUES, {
              // Words the languages share with English (cognates and loanwords: mempool, coinbase, hash, block, offline…).
      allowSame: ["api.general", "api.general.0.name", "api.limit.3.name", "api.limits", "api.text.code", "api.text.limit", "block.header", "block.merkle", "block.next", "block.prev", "block.signatures", "block.title", "block.title_n", "block.version", "block.witness", "col.block", "col.hashrate", "col.output", "col.transaction", "col.transactions", "confirmations", "hashes", "home.supply", "live.offline", "nav.mempool", "outputs.bar_text", "outputs.type", "shell.app", "shell.title", "signatures", "strip.block", "supply.era", "tx.block", "tx.coinbase", "tx.confirmation", "tx.inputs", "tx.mempool", "tx.outputs", "tx.wid", "txs", "txs_full", "work.behind", "api.text.title", "nav.api", "col.hash", "block.bits", "block.nonce", "type.p2pqh", "type.p2pqms", "type.p2slh", "unit.s", "unit.min", "unit.h", "unit.d", "span.join", "ord.1", "ord.2", "ord.3", "ord.n", "csv.progress", "mining.latest_days", "strip.tip", "verify.choose", "verify.name"],
      }),
    ).toEqual([]);
  });

  it("has the no-JavaScript line of index.html in the catalogue's words", () => {
    const html = readFileSync(new URL("../../index.html", import.meta.url), "utf8");
    for (const l of LOCALES) expect(html, l).toContain(`<p lang="${l}" dir="${LOCALE_INFO[l].dir}">${CATALOGUES[l]?.["shell.noscript"]}</p>`);
  });

  it("has a sentence for every entry of the API page, in the words of the source data", () => {
    expect(en["api.text.title"]).toBe("API");
    for (const e of ALL_ENDPOINTS) {
      expect(en[`api.ep.${e.id}.summary`], e.id).toBe(e.summary);
      for (const f of e.query ?? []) expect(en[`api.ep.${e.id}.q.${f.name}`]).toBe(f.text);
      for (const f of e.body ?? []) expect(en[`api.ep.${e.id}.b.${f.name}`]).toBe(f.text);
      (e.notes ?? []).forEach((n, i) => expect(en[`api.ep.${e.id}.note.${i}`]).toBe(n));
    }
    GENERAL.forEach((g, i) => expect(en[`api.general.${i}.text`]).toBe(g.text));
    for (const g of GROUPS) expect(en[`api.group.${g.id}.title`]).toBe(g.title);
    for (const e of WALLET_ERRORS) expect(en[`api.error.${e.name}`]).toBe(e.text);
    WALLET_LIMITS.forEach((l, i) => expect(en[`api.limit.${i}.text`]).toBe(l.text));
  });

  it("says of the node counts that the known ones are unchecked and the tried ones a lower bound, in every language", () => {
    expect(en["network.known_text"]).toBe("Addresses this explorer’s node has heard of from other nodes. They are not verified, and some may be out of date.");
    expect(en["network.tried_text"]).toBe("Nodes it has itself connected to. This is a lower bound on the nodes that can be reached, not a census.");
    for (const l of LOCALES) {
      const c = CATALOGUES[l] as Record<string, string>;
      // The sentence that called both counts a lower bound is gone, and nothing in the pages says "how many nodes".
      expect(c["network.nodes_text"], l).toBeUndefined();
      expect(c["network.known_text"], l).toBeTruthy();
      expect(c["network.tried_text"], l).toBeTruthy();
      // Said once for every way the counts can be missing, the operator's hiding them among them.
      expect(c["network.nodes_unavailable"], l).toBeTruthy();
      expect(c["api.ep.network.note.2"], l).toContain("hidden");
    }
    expect(en["network.nodes_unavailable"]).toBe("This explorer has no address counts to show.");
  });

  it("keeps API error codes and routes out of the translated sentences' way: each language keeps the status number first", () => {
    for (const l of LOCALES) for (const e of WALLET_ERRORS) expect(CATALOGUES[l]?.[`api.error.${e.name}`], `${l} ${e.name}`).toMatch(/^\d{3}\. /);
  });

  it("keeps the brand and the ticker in the sentences that carry them", () => {
    for (const l of LOCALES) {
      expect(CATALOGUES[l]?.["error.not_address"], l).toContain("Lataris");
      expect(CATALOGUES[l]?.["shell.title"], l).toContain("Lataris");
      expect(CATALOGUES[l]?.["col.reward"], l).toContain("LTR");
    }
  });

  it("writes numbers, units and plurals in each language", () => {
    expect(textsFor("en").n("blocks", 1)).toBe("1 block");
    expect(textsFor("en").n("blocks", 2)).toBe("2 blocks");
    expect(textsFor("ru").n("blocks", 3)).toContain("3");
    expect(textsFor("ar").n("blocks", 2)).not.toBe(textsFor("ar").n("blocks", 3));
    expect(formatDuration(1800, textsFor("de"))).toContain("30");
    expect(formatRate("2500000.000", textsFor("de"))).toContain("2,50");
    expect(ordinal(1, textsFor("en"))).toBe("1st");
    expect(textsFor("fr").num(1.5)).toMatch(/1[,.]5/);
  });

  it("composes the strip's sentences in every language", () => {
    const blocks = [10, 11, 12, 13].map((h, i) => ({ height: h, hash: String(h), time: 1000 + i * 100, weight: 1000 * (i + 1), tx_count: i + 1 }));
    for (const l of LOCALES) {
      const text = summarise(blocks, 60, textsFor(l));
      expect(text, l).not.toMatch(/\{\w+\}|strip\./);
    }
  });
});

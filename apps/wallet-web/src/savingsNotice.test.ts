// The notice about a savings key that is not yet protected (src/savingsNotice.tsx): both kinds in words, above the
// button that signs, nothing from a service that sends none, and the texts in every language.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { Decoded } from "./api";
import { en, type MessageKey } from "./i18n/en";
import { catalogues, LANGUAGE_CODES, loadLanguage, t } from "./i18n/t";
import { SignerReview } from "./pages/Signer";
import { SavingsNotices, savingsNoticeTexts } from "./savingsNotice";

type Item = NonNullable<Decoded["notice_items"]>[number];

const item = (output: number, known: boolean, from: number | null = 105): Item => ({ kind: "savings_not_active", output, from, known });

function decoded(notice_items?: Item[]): Decoded {
  return {
    network_matches: true,
    txid: "11".repeat(32),
    complete: false,
    inputs: [],
    outputs: [],
    fee: "0.00010000",
    fee_units: 10_000,
    warnings: [],
    refusal: null,
    ...(notice_items ? { notice_items } : {}),
  };
}

const KEYS: MessageKey[] = [
  "signer.savings_open",
  "signer.savings_open_later",
  "signer.savings_open_unchecked",
  "signer.savings_open_unchecked_later",
];

describe("the notice about a savings key that is not protected yet", () => {
  it("says for a wallet that follows the chain that the height is not reached, numbering outputs from 1", () => {
    expect(savingsNoticeTexts(decoded([item(0, true)]))).toEqual([t("signer.savings_open", { n: 1, height: 105 })]);
    expect(savingsNoticeTexts(decoded([item(0, true)]))[0]).toContain("Output 1 ");
    expect(savingsNoticeTexts(decoded([item(0, true)]))[0]).toContain("height 105");
  });

  it("says for a signer that follows no chain that it cannot tell", () => {
    const [text] = savingsNoticeTexts(decoded([item(1, false)]));
    expect(text).toBe(t("signer.savings_open_unchecked", { n: 2, height: 105 }));
    expect(text).toContain("follows no chain");
  });

  it("says a later height in words where none is set, and keeps the service's order", () => {
    const texts = savingsNoticeTexts(decoded([item(2, true, null), item(0, false, null)]));
    expect(texts).toEqual([t("signer.savings_open_later", { n: 3 }), t("signer.savings_open_unchecked_later", { n: 1 })]);
    for (const text of texts) expect(text).toContain("a later height");
  });

  it("is a warning on the screen that comes before signing", () => {
    const html = renderToStaticMarkup(createElement(SignerReview, { decoded: decoded([item(0, true)]), network: null }));
    expect(html).toContain('<p class="notice notice-warn" role="alert">Output 1 pays a savings key');
  });

  it("shows nothing for a service that sends no notice_items, for none, and for a kind it does not know", () => {
    for (const d of [decoded(), decoded([]), decoded([{ ...item(0, true), kind: "other" as Item["kind"] }])]) {
      expect(savingsNoticeTexts(d)).toEqual([]);
      expect(renderToStaticMarkup(createElement(SavingsNotices, { decoded: d }))).toBe("");
    }
  });

  it("has its texts, with their placeholders, in every language", async () => {
    const gaps = (text: string) => (text.match(/\{\w+\}/g) ?? []).sort();
    expect(LANGUAGE_CODES).toHaveLength(13);
    for (const code of LANGUAGE_CODES) {
      await loadLanguage(code);
      for (const key of KEYS) {
        const text = (catalogues[code] as Readonly<Record<string, string>>)[key] ?? "";
        expect(text, `${code} ${key}`).not.toBe("");
        expect(gaps(text), `${code} ${key}`).toEqual(gaps(en[key]));
        if (code !== "en") expect(text, `${code} ${key}`).not.toBe(en[key]);
      }
    }
  });
});

import { describe, expect, it } from "vitest";
import { checkCatalogues } from "./completeness";
import { createTranslator, interpolate, placeholders } from "./t";

const en = {
  "send.title": "Send {amount} LTR",
  "conf.one": "{count} confirmation",
  "conf.other": "{count} confirmations",
  "only.en": "Only English",
} as const;
const ru = { "send.title": "Отправить {amount} LTR", "conf.one": "{count} подтверждение", "conf.few": "{count} подтверждения", "conf.many": "{count} подтверждений", "conf.other": "{count} подтверждения" };
const ja = { "send.title": "{amount} LTR を送る", "conf.other": "{count} 件の承認" };

describe("t()", () => {
  const cats = { en, ru, ja } as never;
  it("fills placeholders like the wallet's helper", () => {
    expect(interpolate("a {x} b {y}", { x: 1 })).toBe("a 1 b {y}");
    expect(createTranslator(cats, "en")("send.title", { amount: "1.5" })).toBe("Send 1.5 LTR");
    expect(placeholders("{b} {a} {b}")).toEqual(["a", "b"]);
  });
  it("picks the plural variant of the language", () => {
    const t = createTranslator(cats, "ru") as (k: string, v?: Record<string, unknown>) => string;
    expect(t("conf", { count: 1 })).toBe("1 подтверждение");
    expect(t("conf", { count: 3 })).toBe("3 подтверждения");
    expect(t("conf", { count: 5 })).toBe("5 подтверждений");
    expect(t("conf", { count: 21 })).toBe("21 подтверждение");
    const j = createTranslator(cats, "ja") as (k: string, v?: Record<string, unknown>) => string;
    expect(j("conf", { count: 1 })).toBe("1 件の承認");
    const e = createTranslator(cats, "en") as (k: string, v?: Record<string, unknown>) => string;
    expect(e("conf", { count: 1 })).toBe("1 confirmation");
    expect(e("conf", { count: 0 })).toBe("0 confirmations");
  });
  it("falls back to English, then to the key", () => {
    const t = createTranslator(cats, "ja") as (k: string, v?: Record<string, unknown>) => string;
    expect(t("only.en")).toBe("Only English");
    expect(t("nothing.here")).toBe("nothing.here");
  });
});

describe("checkCatalogues", () => {
  it("passes a complete catalogue", () => {
    const ok = { en: { a: "Hello {n}", "c.one": "{count} item", "c.other": "{count} items" }, ja: { a: "こんにちは {n}", "c.other": "{count} 件" } } as never;
    expect(checkCatalogues(ok, { locales: ["en", "ja"] })).toEqual([]);
  });
  it("finds a missing key, a changed placeholder, an empty text, a lost brand, an untranslated text", () => {
    const bad = {
      en: { "a.b": "Send {amount} LTR to Lataris", "c.d": "Unlock your wallet" },
      ru: { "a.b": "Отправить {sum} монет на Lataris", "c.d": "" },
      ja: { "a.b": "ラタリスに {amount} LTR を送る", "c.d": "Unlock your wallet" },
    } as never;
    const problems = checkCatalogues(bad, { locales: ["en", "ru", "ja"] });
    expect(problems).toContain("ru: a.b placeholders {sum} differ from English {amount}");
    expect(problems).toContain("ru: a.b lost the name LTR");
    expect(problems).toContain("ru: c.d is empty");
    expect(problems).toContain("ja: a.b lost the name Lataris");
    expect(problems).toContain("ja: c.d is still the English text");
    expect(problems).toContain("ja: c.d has no ja script in it");
  });
  it("finds a declined brand name", () => {
    const bad = { en: { x: "Open Lataris" }, tr: { x: "Lataris’i aç" } } as never;
    expect(checkCatalogues(bad, { locales: ["en", "tr"] })).toContain("tr: x changes the name Lataris (ending or joined word)");
  });
  it("requires the plural categories of the language", () => {
    const bad = { en: { "c.one": "{count} item", "c.other": "{count} items" }, ru: { "c.one": "{count} шт.", "c.other": "{count} шт." } } as never;
    const problems = checkCatalogues(bad, { locales: ["en", "ru"] });
    expect(problems).toContain("ru: missing key c.few");
    expect(problems).toContain("ru: missing key c.many");
  });
  it("requires every category the plural rules can return, also `many` (millions) in Spanish, French, Italian and Portuguese", () => {
    for (const locale of ["es", "fr", "it", "pt-BR"] as const) {
      const text = { "c.one": "{count} x", "c.other": "{count} y" };
      const problems = checkCatalogues({ en: { "c.one": "{count} item", "c.other": "{count} items" }, [locale]: text } as never, { locales: ["en", locale] });
      expect(problems, locale).toContain(`${locale}: missing key c.many`);
      expect(checkCatalogues({ en: { "c.one": "{count} item", "c.other": "{count} items" }, [locale]: { ...text, "c.many": "{count} de z" } } as never, { locales: ["en", locale] }), locale).toEqual([]);
    }
  });
});

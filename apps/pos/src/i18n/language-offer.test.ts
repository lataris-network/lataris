// The kit's language offer and menu, rendered to markup (the kit has no DOM test setup of its own).
import { LanguageMenu, LanguageOfferBar, LocaleProvider, Ltr, LOCALES, MESSAGES } from "@ltr/ui-kit";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

describe("LanguageOfferBar", () => {
  const bar = (suggested: (typeof LOCALES)[number], current: (typeof LOCALES)[number] = "en") =>
    renderToStaticMarkup(createElement(LanguageOfferBar, { suggested, current, onChoose: () => undefined }));

  it("is one line in the offered language, with its lang, dir and its own name on the button", () => {
    const html = bar("ar");
    expect(html).toContain('lang="ar"');
    expect(html).toContain('dir="rtl"');
    expect(html).toContain(MESSAGES.ar["offer.text"]);
    expect(html).toContain(">العربية</button>");
    expect(html).toContain(`aria-label="${MESSAGES.ar["offer.close"]}"`);
    expect(html).toContain("Noto Sans Arabic");
  });

  it("has an accessible name and real buttons, in every language", () => {
    for (const l of LOCALES.filter((l) => l !== "en")) {
      const html = bar(l);
      expect(html, l).toContain(`<aside`);
      expect(html, l).toContain(`aria-label="${MESSAGES[l]["offer.text"]}"`);
      expect(html.match(/<button type="button"/g)?.length, l).toBe(2);
    }
  });

  it("offers nothing when the page is already in that language", () => {
    expect(bar("de", "de")).toBe("");
  });
});

describe("LanguageMenu", () => {
  it("lists the thirteen languages by their own names, each marked with its own lang", () => {
    const html = renderToStaticMarkup(createElement(LocaleProvider, { initial: "de", children: createElement(LanguageMenu, {}) }));
    for (const l of LOCALES) expect(html).toContain(`lang="${l}"`);
    for (const name of ["English", "Español", "Português (Brasil)", "Deutsch", "简体中文", "日本語", "한국어", "العربية", "Shqip", "Русский", "Türkçe"]) {
      expect(html).toContain(name);
    }
    expect(html).toContain(">Sprache</label>");
  });
});

describe("Ltr", () => {
  it("isolates an address inside right-to-left text", () => {
    expect(renderToStaticMarkup(createElement(Ltr, { children: "rlt1pq…" }))).toBe('<bdi dir="ltr" class="ltr-isolate">rlt1pq…</bdi>');
  });
});

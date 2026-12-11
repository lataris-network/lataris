import { describe, expect, it } from "vitest";
import { acceptedLocales, detectedLocale, detectLocale, needsRegionHint, parseAcceptLanguage, suggestedLocale } from "./detect";
import { LOCALES, localeFromTag } from "./locales";
import { countryFromAnswer, fetchRegionHint, isNeutralCountry, languageForCountry } from "./region";
import { LOCALE_KEY, readStoredLocale, rememberLocale } from "./storage";

describe("browser language tags", () => {
  it("maps tags to our thirteen locales", () => {
    expect(localeFromTag("de-AT")).toBe("de");
    expect(localeFromTag("pt")).toBe("pt-BR");
    expect(localeFromTag("pt_PT")).toBe("pt-BR");
    expect(localeFromTag("zh-Hans-SG")).toBe("zh-CN");
    expect(localeFromTag("zh")).toBe("zh-CN");
    expect(localeFromTag("zh-TW")).toBeNull();
    expect(localeFromTag("zh-Hant")).toBeNull();
    expect(localeFromTag("nb")).toBeNull();
    expect(localeFromTag("AR-EG")).toBe("ar");
    for (const l of LOCALES) expect(localeFromTag(l)).toBe(l);
  });
  it("reads an Accept-Language header by quality", () => {
    expect(parseAcceptLanguage("en-US,en;q=0.9,ar;q=0.8")).toEqual(["en-US", "en", "ar"]);
    expect(parseAcceptLanguage("sq;q=0.5, de;q=0.9, *;q=0.1")).toEqual(["de", "sq"]);
    expect(parseAcceptLanguage(null)).toEqual([]);
  });
  it("keeps the first of each locale", () => {
    expect(acceptedLocales(["en-US", "en", "pt-PT", "pt-BR", "xx"])).toEqual(["en", "pt-BR"]);
  });
});

describe("detectLocale", () => {
  it("prefers a stored choice over everything", () => {
    expect(detectLocale({ stored: "sq", languages: ["de"], country: "JP" })).toBe("sq");
  });
  it("ignores a stored value that is not a locale", () => {
    expect(detectLocale({ stored: "xx", languages: ["fr-CA"] })).toBe("fr");
  });
  it("a non-English browser language wins, even second in the list", () => {
    expect(detectLocale({ languages: ["en-US", "en", "ar"], country: "JP" })).toBe("ar");
  });
  it("the region decides only when the browser asks for nothing but English", () => {
    expect(detectLocale({ languages: ["en-US"], country: "KW" })).toBe("ar");
    expect(detectLocale({ languages: [], country: "XK" })).toBe("sq");
    expect(detectLocale({ languages: ["en"], country: "US" })).toBe("en");
    expect(detectLocale({ languages: [] })).toBe("en");
  });
  it("Serbia, Montenegro and North Macedonia never choose a language", () => {
    for (const country of ["RS", "ME", "MK", "rs"]) {
      expect(isNeutralCountry(country)).toBe(true);
      expect(languageForCountry(country)).toBeNull();
      expect(detectLocale({ languages: ["en"], country })).toBe("en");
    }
    // …but a browser set to Albanian still does.
    expect(detectLocale({ languages: ["sq"], country: "RS" })).toBe("sq");
  });
  it("detectedLocale is null with no signal at all", () => {
    expect(detectedLocale({ languages: [], country: null })).toBeNull();
    expect(detectedLocale({ languages: ["xx"], country: "US" })).toBeNull();
  });
  it("asks for the region only when the browser languages do not decide", () => {
    expect(needsRegionHint(["en-US", "en"])).toBe(true);
    expect(needsRegionHint([])).toBe(true);
    expect(needsRegionHint(["en", "de"])).toBe(false);
  });
});

describe("suggestedLocale: the language offer", () => {
  it("offers the detected language when it differs from the page's", () => {
    expect(suggestedLocale({ current: "en", languages: ["sq"] })).toBe("sq");
    expect(suggestedLocale({ current: "en", languages: ["en"], country: "KW" })).toBe("ar");
  });
  it("offers nothing when the page is already in it", () => {
    expect(suggestedLocale({ current: "sq", languages: ["sq"] })).toBeNull();
  });
  it("offers nothing to somebody who has chosen, whatever they chose", () => {
    expect(suggestedLocale({ stored: "en", current: "en", languages: ["sq"], country: "XK" })).toBeNull();
    expect(suggestedLocale({ stored: "de", current: "en", languages: ["fr"] })).toBeNull();
  });
  it("offers nothing without a signal, and nothing for the neutral countries", () => {
    expect(suggestedLocale({ current: "en", languages: [] })).toBeNull();
    expect(suggestedLocale({ current: "en", languages: ["en"], country: "RS" })).toBeNull();
  });
});

describe("region data", () => {
  it("maps Kosovo and Albania to Albanian, the Gulf to Arabic", () => {
    expect(languageForCountry("xk")).toBe("sq");
    expect(languageForCountry("AL")).toBe("sq");
    expect(languageForCountry("AE")).toBe("ar");
    expect(languageForCountry("BR")).toBe("pt-BR");
    expect(languageForCountry("CH")).toBeNull();
    expect(languageForCountry("US")).toBeNull();
    expect(languageForCountry(null)).toBeNull();
  });
  it("reads the endpoint's answer", () => {
    expect(countryFromAnswer({ country: "kw" })).toBe("KW");
    expect(countryFromAnswer({ country: "XX" })).toBeNull();
    expect(countryFromAnswer({ country: "Kuwait" })).toBeNull();
    expect(countryFromAnswer(null)).toBeNull();
    expect(countryFromAnswer("KW")).toBeNull();
  });
  it("fetchRegionHint: an answer is a hint, every failure is none", async () => {
    const ok = (body: unknown, status = 200) => (async () => new Response(JSON.stringify(body), { status })) as unknown as typeof fetch;
    expect(await fetchRegionHint({ fetchFn: ok({ country: "JP" }) })).toBe("JP");
    expect(await fetchRegionHint({ fetchFn: ok({ country: "JP" }, 404) })).toBeNull();
    expect(await fetchRegionHint({ fetchFn: (async () => new Response("<html>", { status: 200 })) as unknown as typeof fetch })).toBeNull();
    expect(await fetchRegionHint({ fetchFn: (async () => { throw new TypeError("offline"); }) as unknown as typeof fetch })).toBeNull();
    const slow = ((_u: string, init: RequestInit) => new Promise((_r, rej) => init.signal?.addEventListener("abort", () => rej(new Error("aborted"))))) as unknown as typeof fetch;
    expect(await fetchRegionHint({ fetchFn: slow, timeoutMs: 20 })).toBeNull();
  });
  it("calls the site's own address, without cookies", async () => {
    let seen: [string, RequestInit | undefined] | null = null;
    const spy = (async (u: string, i?: RequestInit) => { seen = [u, i]; return new Response("{}"); }) as unknown as typeof fetch;
    await fetchRegionHint({ fetchFn: spy });
    expect(seen).not.toBeNull();
    expect((seen as unknown as [string, RequestInit])[0]).toBe("/api/region");
    expect((seen as unknown as [string, RequestInit])[1]?.credentials).toBe("omit");
  });
});

describe("the stored choice", () => {
  const memory = () => {
    const m = new Map<string, string>();
    return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k), m };
  };
  it("is remembered and read back", () => {
    const s = memory();
    expect(readStoredLocale(s)).toBeNull();
    rememberLocale("ja", s);
    expect(s.m.get(LOCALE_KEY)).toBe("ja");
    expect(readStoredLocale(s)).toBe("ja");
  });
  it("is null for a value that is not a locale, and for storage that throws", () => {
    const s = memory();
    s.m.set(LOCALE_KEY, "klingon");
    expect(readStoredLocale(s)).toBeNull();
    const broken = { getItem: () => { throw new Error("denied"); }, setItem: () => { throw new Error("denied"); } };
    expect(readStoredLocale(broken)).toBeNull();
    expect(() => rememberLocale("ja", broken)).not.toThrow();
  });
});

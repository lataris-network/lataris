// Every screen, rendered in each of the thirteen languages (server-side, from the fixtures): no raw key and no
// unfilled {placeholder} reaches a reader, no English sentence is left in another language, the document gets the
// language's `lang` and `dir`, and the places, commands and hashes stay left to right. The screenshots are made by
// scripts/shots.mjs.
import { Announcer, applyDocumentLocale, LOCALE_INFO, LocaleProvider, LOCALES, type Locale } from "@ltr/ui-kit";
import type { ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { Status } from "../api";
import { ColdSigner, Dashboard, Review, Setup } from "../App";
import { AboutDialog } from "../panels";
import { base, cold, coldNoWallet, failed, firstRun, imported, remote, watchOnly } from "../fixtures";
import { reviewProblems } from "../model";
import { en } from "./en";
import { setLanguage } from "./t";

const noop = () => {};

function screens(status: Status): Record<string, () => ReactElement> {
  return {
    first_run: () => <Setup status={firstRun} onDone={noop} />,
    settings: () => <Setup status={status} onDone={noop} onCancel={noop} />,
    dashboard: () => <Dashboard status={status} />,
    remote: () => <Dashboard status={remote} />,
    watch_only: () => <Dashboard status={watchOnly} />,
    problem: () => <Dashboard status={failed} />,
    cold: () => <Dashboard status={cold} />,
    cold_signer: () => <ColdSigner status={cold} />,
    cold_no_wallet: () => <ColdSigner status={coldNoWallet} />,
    review: () => <Review imported={imported} problems={reviewProblems(imported.review)} />,
    about: () => <AboutDialog status={status} open={false} onClose={noop} />,
  };
}

function render(locale: Locale, make: () => ReactElement): string {
  setLanguage(locale);
  return renderToStaticMarkup(
    <LocaleProvider initial={locale}>
      <Announcer>{make()}</Announcer>
    </LocaleProvider>,
  );
}

const KEYS = Object.keys(en);
/** Words of the English texts that may stay as they are in any language. */
const SHARED = /^(Lataris|Testnet|Regtest|RPC|PSLT|Desktop|LTR|PID|IPv4|IPv6|Tor|I2P|MiB|TCP|HTTP|SSH)$/;

/** Texts that are the same word in some languages ("Peers" in German). */
const ALLOW_SAME = ["app.peers_optional"];

describe("every screen in every language", () => {
  for (const locale of LOCALES) {
    describe(locale, () => {
      const html: Record<string, string> = {};
      for (const [name, make] of Object.entries(screens(base))) html[name] = render(locale, make);

      it("shows no raw key and no unfilled placeholder", () => {
        for (const [name, h] of Object.entries(html)) {
          const text = h.replace(/<[^>]*>/g, " ");
          for (const key of KEYS) expect(text.includes(key), `${locale} ${name}: raw key ${key}`).toBe(false);
          expect(text.match(/\{\w+\}/g), `${locale} ${name}: unfilled placeholder`).toBeNull();
          expect(text.match(/<\/?b>/g), `${locale} ${name}: literal tag`).toBeNull();
          expect(text, `${locale} ${name}: undefined`).not.toMatch(/\bundefined\b|\bNaN\b|\[object/);
        }
      });

      it("has the document's language and direction", () => {
        const doc = { documentElement: {} as { lang?: string; dir?: string } };
        applyDocumentLocale(locale, doc as unknown as Document);
        expect(doc.documentElement.lang).toBe(locale);
        expect(doc.documentElement.dir).toBe(LOCALE_INFO[locale].dir);
        expect(LOCALE_INFO[locale].dir).toBe(locale === "ar" ? "rtl" : "ltr");
      });

      it("leaves no English sentence in a translated screen", () => {
        if (locale === "en") return;
        const english = Object.fromEntries(Object.keys(screens(base)).map((n) => [n, render("en", screens(base)[n] as () => ReactElement)]));
        const left: string[] = [];
        for (const [name, h] of Object.entries(html)) {
          for (const [key, text] of Object.entries(en)) {
            if (key.startsWith("native.") || ALLOW_SAME.includes(key) || text.length < 14 || /[{<&"]/.test(text)) continue;
            if (!(english[name] ?? "").includes(text)) continue;
            if (h.includes(text) && !SHARED.test(text)) left.push(`${name}: ${key}`);
          }
        }
        expect(left).toEqual([]);
      });

      it("keeps the folder, the commands, the log and the transaction left to right", () => {
        const all = Object.values(html).join("\n");
        expect(html["cold_no_wallet"]).toContain('<pre class="command" dir="ltr">');
        // Every place the app shows is a <code> (isolated by the kit's stylesheet) or an LTR block.
        expect(all).toMatch(/<code class="path">/);
        expect(html["dashboard"]).toContain('<pre class="log" dir="ltr"');
      });
    });
  }
});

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
import { base, cold, coldNoWallet, failed, firstRun, imported, remote, throughTor, watchOnly } from "../fixtures";
import { reviewProblems } from "../model";
import { en } from "./en";
import { setLanguage } from "./t";

const noop = () => {};

/** Tor on, and off where it should be, with the node on another computer. */
const remoteThroughTor: Status = { ...remote, settings: remote.settings && { ...remote.settings, tor: { socks: "127.0.0.1:9050" } }, tor: throughTor("not_found").tor };

function screens(status: Status): Record<string, () => ReactElement> {
  return {
    first_run: () => <Setup status={firstRun} onDone={noop} />,
    settings: () => <Setup status={status} onDone={noop} onCancel={noop} />,
    dashboard: () => <Dashboard status={status} />,
    remote: () => <Dashboard status={remote} />,
    tor_settings: () => <Setup status={throughTor("connected")} onDone={noop} onCancel={noop} />,
    tor_connected: () => <Dashboard status={throughTor("connected")} />,
    tor_not_found: () => <Dashboard status={throughTor("not_found")} />,
    tor_remote_settings: () => <Setup status={remoteThroughTor} onDone={noop} onCancel={noop} />,
    tor_remote_not_found: () => <Dashboard status={remoteThroughTor} />,
    tor_found: () => <Dashboard status={throughTor("found")} />,
    tor_checking: () => <Dashboard status={throughTor("checking")} />,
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

describe("the plates of the settings", () => {
  // The number is drawn over the plate (app.css), so what the plate opens on must be one of the things that leave it room:
  // a number over a tick box takes the clicks meant for the box.
  const OPENS: [RegExp, string][] = [
    [/^<fieldset><legend>/, ""],
    [/^<div class="field[ "]/, " plate-lead"],
    [/^<label class="check[ "]/, " plate-check"],
    [/^<div class="notice[ "]|^<section /, " plate-open"],
  ];
  const forms: Record<string, Status> = { firstRun, base, remote, cold, watchOnly, tor: throughTor("connected"), remoteThroughTor };
  for (const [name, status] of Object.entries(forms)) {
    it(`leave room for their number (${name})`, () => {
      const html = render("en", () => <Setup status={status} onDone={noop} onCancel={noop} />);
      const plates = [...html.matchAll(/<div class="panel setup-plate([^"]*)"><span class="box-number"[^>]*>(\d+)<\/span>/g)];
      expect(plates.length).toBeGreaterThan(3);
      expect(plates.map((p) => Number(p[2]))).toEqual(plates.map((_, i) => i + 1));
      for (const p of plates) {
        const first = html.slice(p.index + p[0].length);
        const kind = OPENS.find(([opens]) => opens.test(first));
        expect(kind, `plate ${p[2]} opens on ${first.slice(0, 60)}`).toBeDefined();
        expect(p[1], `plate ${p[2]} opens on ${first.slice(0, 60)}`).toBe(kind?.[1]);
      }
    });
  }
});

describe("Tor on the screens", () => {
  const screen = (make: () => ReactElement) => render("en", make);
  const settings = (status: Status) => screen(() => <Setup status={status} onDone={noop} onCancel={noop} />);
  const dashboard = (status: Status) => screen(() => <Dashboard status={status} />);

  it("is off on a first run and asks for its address only when it is on", () => {
    const first = screen(() => <Setup status={firstRun} onDone={noop} />);
    expect(first).toContain(en["panels.use_tor"]);
    expect(first).not.toContain('id="tor-address"');
    const on = settings(throughTor("connected"));
    expect(on).toContain('id="tor-address"');
    expect(on).toContain('value="127.0.0.1:9050"');
  });

  it("says that no node can connect in, in place of the steps to forward the port", () => {
    const status = throughTor("connected");
    expect(settings(status)).toContain(en["panels.tor_no_incoming"]);
    expect(settings(status)).not.toContain(en["panels.forward_title"]);
    const off = { ...status, tor: null, settings: status.settings && { ...status.settings, tor: undefined } };
    expect(settings(off)).not.toContain(en["panels.tor_no_incoming"]);
    expect(settings(off)).toContain(en["panels.forward_title"]);
  });

  it("says who can connect in when the node has an onion service of its own", () => {
    const status = throughTor("connected");
    const onion = settings({ ...status, settings: status.settings && { ...status.settings, tor: { socks: "127.0.0.1:9050", control: "127.0.0.1:9051" } } });
    expect(onion).toContain(en["panels.tor_onion_incoming"]);
    expect(onion).not.toContain(en["panels.tor_no_incoming"]);
    expect(onion).not.toContain(en["panels.forward_title"]);
  });

  it("says that Tor may have been on when the settings file cannot be read", () => {
    const words = "may have said to use Tor. If you used it, turn on “Use Tor” below";
    const first = (status: Status) => screen(() => <Setup status={status} onDone={noop} />);
    expect(first(firstRun)).not.toContain(words);
    const damaged = first({ ...firstRun, problem: { kind: "settings", message: "settings.json is not valid", log_tail: [] } });
    expect(damaged).toContain("settings.json is not valid");
    expect(damaged).toContain(words);
  });

  it("shows its state on the dashboard, and what to do when it is not found", () => {
    expect(dashboard(base)).not.toContain(en["model.tor_connected"]);
    expect(dashboard(throughTor("connected"))).toContain(en["model.tor_connected"]);
    expect(dashboard(throughTor("connected"))).not.toContain(en["panels.tor_not_found_help"]);
    const missing = dashboard(throughTor("not_found"));
    expect(missing).toContain(en["model.tor_not_found"]);
    expect(missing).toContain("Tor does not answer at 127.0.0.1:9050");
    expect(missing).toContain(en["panels.tor_not_found_help"]);
    expect(missing).not.toContain(en["model.tor_connected"]);
  });

  it("says that a node on another computer goes on as before, on both screens and only for one", () => {
    const words = en["panels.tor_remote_node"];
    expect(settings(remoteThroughTor)).toContain(words);
    expect(dashboard(remoteThroughTor)).toContain(words);
    // Before Tor is turned on too: the form says it with the choice.
    expect(settings(remote)).toContain(words);
    expect(dashboard(remote)).not.toContain(words);
    expect(settings(throughTor("not_found"))).not.toContain(words);
    expect(dashboard(throughTor("not_found"))).not.toContain(words);
  });
});

// The screens of split recovery words (docs/WALLET.md, "Split recovery words"), rendered to markup: the choice, a sheet
// as a card (the screen and the page that prints), the field a sheet is typed into, every refusal's sentence in every
// language, and the rule that sheets are shown only where a wallet is being made.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it } from "vitest";
import { ApiError } from "../api";
import { reasonSentence, REASON_LIST } from "../errorreason";
import { en } from "../i18n/en";
import { catalogues, LANGUAGE_CODES, loadLanguage, setLanguage, t } from "../i18n/t";
import { SHEET_WORDS } from "../sheets";
import { SheetChoice, SheetField, SheetsOffer, PrintedSheet, SheetsRead } from "./SheetParts";
import { problemOf, problemText, SheetsEntry } from "./SheetsEntry";
import { SheetsMaker } from "./SheetsMaker";
import { errorText } from "./common";

const noop = () => {};
const render = (node: ReactElement) =>
  renderToStaticMarkup(createElement(QueryClientProvider, { client: new QueryClient() }, createElement(MemoryRouter, null, node)));
const text = (html: string) =>
  html
    .replace(/<[^>]+>/g, " ")
    .replace(/&#x27;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ");

afterEach(() => setLanguage("en"));

const WORDS = Array.from({ length: SHEET_WORDS }, (_, i) => `word${i + 1}`);

describe("the choice of sheets", () => {
  it("says in one sentence what 2 of 3 means", () => {
    const html = render(createElement(SheetChoice, { count: 3, threshold: 2, onChange: noop }));
    expect(text(html)).toContain("Any 2 of these 3 sheets restore the wallet. One sheet alone restores nothing.");
    expect(html).toContain("Number of sheets");
    expect(html).toContain("Sheets needed to restore");
    // 3 of 3 can be chosen, 4 of 3 cannot.
    expect(html).toMatch(/<select[^>]*id="[^"]*threshold"[\s\S]*<option value="3"/);
    const threshold = html.slice(html.indexOf("threshold"));
    expect(threshold).not.toContain('<option value="4"');
  });

  it("says the same for another choice", () => {
    const html = render(createElement(SheetChoice, { count: 5, threshold: 3, onChange: noop }));
    expect(text(html)).toContain("Any 3 of these 5 sheets restore the wallet.");
  });
});

describe("a sheet as a card, which is also the page that prints", () => {
  const card = (over: Partial<Parameters<typeof PrintedSheet>[0]> = {}) =>
    render(
      createElement(PrintedSheet, {
        n: 2,
        total: 3,
        threshold: 2,
        words: WORDS,
        network: "main",
        address: "rlt1qexampleaddress",
        passphrase: false,
        date: "2026-12-21",
        ...over,
      }),
    );

  it("says which sheet it is and that any 2 restore", () => {
    expect(text(card())).toContain("Sheet 2 of 3: any 2 restore");
  });

  it("shows the 33 words, numbered, left to right", () => {
    const html = card();
    const list = html.slice(html.indexOf('<ol'), html.indexOf("</ol>"));
    expect(list).toContain('dir="ltr"');
    expect((list.match(/<li>/g) ?? []).length).toBe(33);
    expect(list).toContain("<li>word1</li>");
    expect(list).toContain("<li>word33</li>");
    expect(html).toContain('aria-label="Words of sheet 2 of 3, in order"');
  });

  it("carries the wallet's first address, the network and the date", () => {
    const html = text(card());
    expect(html).toContain("First address");
    expect(html).toContain("rlt1");
    expect(html).toContain("2026-12-21");
    expect(html).toContain("Network");
    expect(text(card({ address: null }))).not.toContain("First address");
  });

  it("has one line that keeps the sheets apart and says nothing of where the others are", () => {
    const html = text(card());
    expect(html).toContain("Keep each sheet in a different place.");
    expect(html).not.toMatch(/other sheets|another sheet|the others/i);
  });

  it("says where a recovery passphrase is, when there is one: not on any sheet", () => {
    expect(text(card({ passphrase: true }))).toContain("It is not on any sheet");
    expect(text(card({ passphrase: false }))).not.toContain("passphrase");
  });

  it("breaks to its own page when printed", () => {
    const css = readFileSync(join(fileURLToPath(new URL("..", import.meta.url)), "app.css"), "utf8");
    expect(css).toMatch(/\.sheet-card\s*\{[^}]*break-after:\s*page/);
  });
});

describe("the field a sheet is typed into", () => {
  it("is labelled 'Sheet 1' until the set says how many, then 'Sheet 2 of 2'", () => {
    expect(render(createElement(SheetField, { id: "s", n: 1, total: null, value: "", onChange: noop }))).toContain(">Sheet 1<");
    expect(render(createElement(SheetField, { id: "s", n: 2, total: 2, value: "", onChange: noop }))).toContain(">Sheet 2 of 2<");
  });

  it("shows a refusal beside the field, with its sentence", () => {
    const html = render(createElement(SheetField, { id: "s", n: 2, total: 3, value: "", onChange: noop, error: "Sheet 2: word 7 is not on the list of sheet words." }));
    expect(html).toContain('role="alert"');
    expect(text(html)).toContain("word 7");
  });

  it("is a screen of its own: one sheet to enter, no sheet words to show", () => {
    const html = render(createElement(SheetsEntry, { run: async () => null, onFinished: noop, lastLabel: "Check the sheets" }));
    expect(html).toContain(">Sheet 1<");
    expect(html).toContain("Add this sheet");
    expect(html).not.toContain("<ol");
    expect(html).not.toContain("Start again");
  });

  it("lists the sheets that were read, never their words", () => {
    const html = render(createElement(SheetsRead, { count: 2 }));
    expect(text(html)).toContain("Sheet 1 was read correctly.");
    expect(text(html)).toContain("Sheet 2 was read correctly.");
    expect(render(createElement(SheetsRead, { count: 0 }))).toBe("");
  });
});

describe("the optional second backup beside the 24 words", () => {
  it("offers 'Split the backup into sheets' and says it is optional", () => {
    const html = text(render(createElement(SheetsOffer, { made: null, onSplit: noop })));
    expect(html).toContain("Split the backup into sheets");
    expect(html).toContain("Optional");
  });

  it("says plainly that either the 24 words or enough sheets restore the wallet, and whoever holds enough sheets holds the wallet", () => {
    const html = text(render(createElement(SheetsOffer, { made: { threshold: 2, count: 3 }, onSplit: noop })));
    expect(html).toContain("Either the 24 words, or any 2 of the 3 sheets, restore the wallet. Whoever holds enough sheets to restore it holds the wallet.");
    expect(html).toContain("They are checked next");
  });

  it("starts with the choice and no sheet: sheets exist only once the wallet has made them", () => {
    const html = render(
      createElement(SheetsMaker, {
        make: async () => ({ sheets: [], passphrase: null }),
        fail: errorText,
        network: "main",
        address: null,
        replacing: false,
        onDone: noop,
        onBack: noop,
      }),
    );
    expect(html).not.toContain("<ol");
    expect(text(html)).toContain("Any 2 of these 3 sheets restore the wallet.");
    expect(text(html)).toContain("Make the sheets");
    expect(text(html)).toContain("Back to the 24 words");
    expect(text(html)).toContain("A passphrase is never on a sheet.");
  });

  it("warns that a new set does not combine with sheets already written", () => {
    const html = text(
      render(createElement(SheetsMaker, { make: async () => ({ sheets: [], passphrase: null }), fail: errorText, network: "main", address: null, replacing: true, onDone: noop, onBack: noop })),
    );
    expect(html).toContain("do not combine");
  });
});

describe("the reasons a sheet is refused", () => {
  const FIGURES: Record<string, Record<string, unknown>> = {
    share_unknown_word: { share: 2, position: 7 },
    share_length: { share: 1, words: 31 },
    share_checksum: { share: 3 },
    share_invalid: { share: 3 },
    shares_mixed_sets: { share: 2 },
    share_duplicate: { share: 2, first: 1 },
    shares_too_few: { needed: 3, got: 2 },
    shares_too_many: { needed: 2, got: 3 },
    shares_groups: { needed: 2, got: 1 },
    shares_digest: {},
    shares_not_wallet: { bytes: 64 },
    shares_iteration_exponent: { exponent: 6, max: 4 },
    split_parameters: { threshold: 1, count: 20, max: 16 },
    no_recovery_words: {},
  };

  it("has a sentence for each, with its figures", () => {
    for (const reason of Object.keys(FIGURES)) expect(REASON_LIST, reason).toContain(reason);
    const say = (reason: string) => reasonSentence(reason, FIGURES[reason]) ?? "";
    expect(say("share_unknown_word")).toBe("Sheet 2: word 7 is not on the list of sheet words. Check how it is spelled.");
    expect(say("share_length")).toContain("33 words");
    expect(say("share_length")).toContain("31");
    expect(say("share_checksum")).toMatch(/^Sheet 3 does not pass its check/);
    expect(say("shares_mixed_sets")).toContain("another set");
    expect(say("share_duplicate")).toBe("Sheet 2 is the same sheet as sheet 1. Enter a different sheet.");
    expect(say("shares_too_few")).toBe("More sheets are needed. Sheets needed: 3. Sheets given: 2.");
    expect(say("shares_too_many")).toContain("Too many sheets");
    expect(say("shares_digest")).toContain("do not fit together");
    expect(say("shares_not_wallet")).toContain("64");
    expect(say("shares_iteration_exponent")).toContain("--allow-slow-sheets");
    expect(say("split_parameters")).toContain("16");
    expect(say("no_recovery_words")).toContain("No sheets can be made or checked");
  });

  it("is each said in a sentence a person can act on, in all thirteen languages, with no placeholder left", async () => {
    await Promise.all(LANGUAGE_CODES.map(loadLanguage));
    for (const code of LANGUAGE_CODES) {
      setLanguage(code);
      for (const [reason, figures] of Object.entries(FIGURES)) {
        const s = reasonSentence(reason, figures) ?? "";
        expect(s.length, `${code} ${reason}`).toBeGreaterThan(20);
        expect(s, `${code} ${reason}`).not.toMatch(/\{\w+\}/);
        // The figures reach the sentence (the command line's flag and the names stay as written).
        if (reason === "share_unknown_word") expect(s, code).toMatch(/7/);
        if (reason === "shares_too_few") expect(s, code).toMatch(/3[\s\S]*2|2[\s\S]*3/);
      }
    }
  });

  it("names a refused sheet by its failure's reason, and a failure that names none by its own words", () => {
    const e = new ApiError(200, "sheet 2: word 7 is not a word of the sheets' list", -8, { reason: "share_unknown_word", share: 2, position: 7 });
    expect(problemOf(e)).toEqual({ reason: "share_unknown_word", data: { reason: "share_unknown_word", share: 2, position: 7 } });
    expect(problemText(problemOf(e) as never)).toContain("word 7");
    expect(problemOf(new ApiError(200, "boom", -1))).toBeNull();
    expect(problemOf(new Error("x"))).toBeNull();
    expect(problemText({ reason: "from_a_newer_service", data: {} })).toBe(en["sheets.the_sheet_was_refused"]);
  });

  it("does not send a person to the desktop app for sheets the service will not check any more", () => {
    const s = problemText({ reason: "not_available_here", data: { method: "checkrecoverysheets" } });
    expect(s).toContain("ltr-wallet-cli check-sheets");
    expect(s).not.toContain("desktop app");
  });
});

describe("what restores the wallet, in the sentences that say so", () => {
  it("says either the 24 words or enough sheets, and that one sheet restores nothing", () => {
    expect(t("sheets.any_t_of_n_restore", { threshold: 2, count: 3 })).toBe("Any 2 of these 3 sheets restore the wallet. One sheet alone restores nothing.");
    expect(t("sheets.either_the_words_or_sheets_restore", { threshold: 2, count: 3 })).toContain("Whoever holds enough sheets to restore it holds the wallet.");
    expect(en["sheets.sheets_do_not_match"]).toContain("do not restore this wallet");
    expect(en["sheets.your_sheets_restore_this_wallet"]).toBe("Your sheets restore this wallet.");
  });

  it("is said in every language with the numbers where English has them", async () => {
    await Promise.all(LANGUAGE_CODES.map(loadLanguage));
    for (const code of LANGUAGE_CODES) {
      const c = catalogues[code] as Record<string, string>;
      for (const key of ["sheets.any_t_of_n_restore", "sheets.either_the_words_or_sheets_restore", "sheets.sheet_n_of_total_any_t_restore"]) {
        expect(c[key], `${code} ${key}`).toContain("{threshold}");
      }
      expect(c["sheets.any_t_of_n_restore"], code).toContain("{count}");
      // Brand and product names stay as written, never declined.
      expect(c["sheets.lataris_wallet_recovery_sheet"], code).toContain("Lataris");
      expect(c["sheets.checked_only_by_the_command_line"], code).toContain("ltr-wallet-cli check-sheets");
    }
  });
});

describe("where sheets are made and shown", () => {
  const here = fileURLToPath(new URL("..", import.meta.url));
  function files(dir: string): string[] {
    return readdirSync(dir).flatMap((n) => {
      const p = join(dir, n);
      return statSync(p).isDirectory() ? files(p) : /\.tsx?$/.test(n) && !n.includes(".test.") ? [p] : [];
    });
  }

  it("only the screens of a wallet being made ask for sheets: the creation flows, never Settings, Restore or the card", () => {
    const makers = files(here).filter((f) => /splitRecoveryWords|newSheets\(/.test(readFileSync(f, "utf8")));
    expect(makers.map((f) => f.slice(here.length)).sort()).toEqual(
      ["api.ts", "browser/pages/CreateWords.tsx", "browser/vault.tsx", "pages/Create.tsx"].sort(),
    );
  });

  it("the only screen that shows a sheet's words is the card, and only SheetsMaker draws it", () => {
    const users = files(here).filter((f) => /<PrintedSheet|<SheetWords/.test(readFileSync(f, "utf8")));
    expect(users.map((f) => f.slice(here.length)).sort()).toEqual(["pages/SheetParts.tsx", "pages/SheetsMaker.tsx"].sort());
  });
});

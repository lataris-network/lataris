// Every field that takes recovery words, a recovery passphrase or a password carries the kit's attributes
// (`secretInput`, `passwordInput`: apps/ui-kit/src/secret-input.ts), so that a phone's keyboard does not correct,
// capitalise, suggest or learn what is typed, and no browser or password manager stores or fills secret text.
//
// Two ways of finding the fields, so that a new one cannot be added without the attributes:
// - the screens are rendered to markup and every field on them is read (the recovery-word screens, where every text
//   field is secret text, and the screens that ask for a password);
// - the sources of the web wallet and the desktop app are read, and every `<input type="password">` in them must
//   spread one of the two helpers (this reaches the screens that cannot be rendered without a wallet behind them).
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it } from "vitest";
import { PasswordStep, QuizWords, RevealStep } from "./pages/Create";
import { ConnectPage } from "./pages/Connect";
import { KeysForm } from "./pages/SharedCreate";
import { KeyFilePage } from "./pages/SharedKeyFile";
import { AddKeys } from "./pages/SharedSettings";
import { RestorePage } from "./pages/Restore";
import { SheetField } from "./pages/SheetParts";
import { SheetsEntry } from "./pages/SheetsEntry";
import { ChangePassword, PaperCopyWords } from "./pages/Settings";
import { ModeChange } from "./pages/Signer";
import { SessionProvider } from "./session";

type Control = { tag: "input" | "textarea"; attrs: Record<string, string> };

/** The `<input>` and `<textarea>` elements of `html`, with their attributes (names in lower case). */
function controls(html: string): Control[] {
  const out: Control[] = [];
  for (const m of html.matchAll(/<(input|textarea)\b([^>]*)>/g)) {
    const attrs: Record<string, string> = {};
    for (const a of (m[2] ?? "").matchAll(/([a-zA-Z_:][-\w:.]*)(?:="([^"]*)")?/g)) {
      attrs[(a[1] ?? "").toLowerCase()] = a[2] ?? "";
    }
    out.push({ tag: m[1] as Control["tag"], attrs });
  }
  return out;
}

/** What a field that takes text of any kind must say, whatever else it says (the keyboard's help off). */
const KEYBOARD = { autocapitalize: "none", autocorrect: "off", spellcheck: "false" } as const;
/** What secret text (recovery words, a passphrase, a login link) must say besides: no autofill, no managers. */
const SECRET = { ...KEYBOARD, autocomplete: "off", "data-1p-ignore": "true", "data-lpignore": "true" } as const;
/** A wallet's password keeps the `autocomplete` of its job, so that a chosen password manager can still offer it. */
const PASSWORD_JOBS = ["current-password", "new-password"];

const kinds = (c: Control) => (c.attrs.type ?? "text").toLowerCase();
/** Not a field of text: a box to tick, a file to pick, a button. */
const NOT_TEXT = new Set(["checkbox", "radio", "file", "hidden", "submit", "button", "reset", "image", "range", "color"]);
const isText = (c: Control) => c.tag === "textarea" || !NOT_TEXT.has(kinds(c));
const label = (c: Control) => `<${c.tag} id="${c.attrs.id ?? ""}" type="${c.attrs.type ?? ""}">`;

function expectAll(c: Control, want: Record<string, string>) {
  for (const [name, value] of Object.entries(want)) {
    expect(c.attrs[name], `${label(c)} ${name}`).toBe(value);
  }
}

const holder = globalThis as { __LATARIS_SIGNER__?: unknown };
afterEach(() => {
  delete holder.__LATARIS_SIGNER__;
});

/** `node` as a page renders it before anything has loaded (no effect runs, no request is made). */
function render(node: ReactElement): string {
  return renderToStaticMarkup(
    createElement(
      QueryClientProvider,
      { client: new QueryClient() },
      createElement(MemoryRouter, null, createElement(SessionProvider, null, node)),
    ),
  );
}

const noop = () => {};

/** The screens that take recovery words or a passphrase: every field of text on them is secret text, but for the
 * wallet's own password, which is a password. */
const WORD_SCREENS: Record<string, () => ReactElement> = {
  "Restore": () => createElement(RestorePage),
  "Create, the quiz of three words": () =>
    createElement(QuizWords, { positions: [2, 9, 17], given: ["", "", ""], wrong: null, onGiven: noop }),
  "Settings, the check of the paper copy": () =>
    createElement(PaperCopyWords, { id: "check", positions: [4, 11, 20], answers: ["", "", ""], onAnswer: noop }),
  "Create, the passphrase": () => createElement(PasswordStep, { onCreated: noop }),
  "Sheets, the field one sheet is typed into": () => createElement(SheetField, { id: "sheet", n: 1, total: null, value: "", onChange: noop }),
  "Sheets, a check or a restore": () => createElement(SheetsEntry, { run: async () => null, onFinished: noop, lastLabel: "Check" }),
  "the sign-in page (a pasted login link)": () => createElement(ConnectPage),
};

/** The screens that ask for the wallet's password and nothing secret besides. */
const PASSWORD_SCREENS: Record<string, () => ReactElement> = {
  "Create, the password": () => createElement(PasswordStep, { onCreated: noop }),
  "Create, the wallet password to show the words again": () => createElement(RevealStep, { onRevealed: noop }),
  "Settings, the change of password": () => createElement(ChangePassword),
  "Shared wallet, the password of the new keys": () => createElement(KeysForm, { n: 3, pending: null, unchecked: false, onMade: noop, onBack: noop }),
  "Shared wallet, the password of keys made earlier": () => createElement(KeysForm, { n: 3, pending: 1000, unchecked: false, onMade: noop, onBack: noop }),
  "Shared wallet, save the key file again": () => createElement(KeyFilePage),
  "Shared wallet, add more keys": () =>
    createElement(AddKeys, {
      setup: { threshold: 2, cosigners: 3, own_slot: 0, setup_id: "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4", keys: { receive: 10, change: 10 }, cosigner_keys: [], first_address: null },
    }),
  "the offline signer's change of mode": () => {
    holder.__LATARIS_SIGNER__ = { status: () => Promise.resolve({}), choose: () => Promise.resolve({}) };
    return createElement(ModeChange, { to: "online", needsPassword: true });
  },
};

describe("the screens that take recovery words", () => {
  for (const [name, screen] of Object.entries(WORD_SCREENS)) {
    it(`${name}: every text field is secret text`, () => {
      const fields = controls(render(screen())).filter(isText);
      expect(fields.length, "the screen has text fields").toBeGreaterThan(0);
      for (const c of fields) {
        if (kinds(c) === "password" && PASSWORD_JOBS.includes(c.attrs.autocomplete ?? "")) {
          // The wallet's own password, set beside the words (Restore): keyboard help off, the job's autocomplete.
          expectAll(c, KEYBOARD);
        } else {
          expectAll(c, SECRET);
        }
      }
    });
  }

  it("a field of several words is text, never a password (the words are typed and checked as a list)", () => {
    const fields = controls(render(createElement(RestorePage)));
    const words = fields.find((c) => c.attrs.id === "words");
    expect(words?.tag).toBe("textarea");
    expectAll(words as Control, SECRET);
    for (const c of controls(render(createElement(QuizWords, { positions: [1], given: [""], wrong: null, onGiven: noop })))) {
      expect(kinds(c)).toBe("text");
    }
  });

  it("the recovery passphrase is secret text, not a password manager's field", () => {
    for (const screen of [createElement(RestorePage), createElement(PasswordStep, { onCreated: noop })]) {
      const phrases = controls(render(screen)).filter((c) => (c.attrs.id ?? "").includes("passphrase"));
      expect(phrases.length).toBeGreaterThan(0);
      for (const c of phrases) expectAll(c, SECRET);
    }
  });
});

describe("the screens that ask for a password", () => {
  for (const [name, screen] of Object.entries(PASSWORD_SCREENS)) {
    it(`${name}: every password field has the keyboard's help off and its job's autocomplete`, () => {
      const passwords = controls(render(screen())).filter((c) => kinds(c) === "password");
      expect(passwords.length, "the screen has password fields").toBeGreaterThan(0);
      for (const c of passwords) {
        expectAll(c, KEYBOARD);
        // The passphrase fields of Create are on this screen too: `off`, like the words.
        const off = (c.attrs.id ?? "").includes("passphrase");
        if (off) expectAll(c, SECRET);
        else expect(PASSWORD_JOBS, `${label(c)} autocomplete`).toContain(c.attrs.autocomplete);
      }
    });
  }
});

/** The source files under `dir` that hold JSX. */
function sources(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) out.push(...sources(path));
    else if (name.endsWith(".tsx")) out.push(path);
  }
  return out;
}

/** The opening tags `<tag ...>` in `source`: from `<tag` to its closing `>`, skipping the `>` of an arrow function or
 * of a string inside braces. */
function openingTags(source: string, tag: string): string[] {
  const out: string[] = [];
  let at = source.indexOf(`<${tag}`);
  while (at >= 0) {
    const next = source[at + tag.length + 1] ?? "";
    if (/[\s/>]/.test(next)) {
      let depth = 0;
      let quote = "";
      let i = at + tag.length + 1;
      for (; i < source.length; i++) {
        const ch = source[i] as string;
        if (quote) {
          if (ch === quote && source[i - 1] !== "\\") quote = "";
        } else if (ch === '"' || ch === "'" || ch === "`") quote = ch;
        else if (ch === "{") depth++;
        else if (ch === "}") depth--;
        else if (ch === ">" && depth === 0) break;
      }
      out.push(source.slice(at, i + 1));
    }
    at = source.indexOf(`<${tag}`, at + 1);
  }
  return out;
}

describe("every password field in the sources", () => {
  const here = fileURLToPath(new URL(".", import.meta.url));
  const files = [...sources(here), ...sources(join(here, "../../desktop/src"))];

  it("the scan finds the files and the fields it is meant to", () => {
    expect(files.length).toBeGreaterThan(30);
    expect(files.some((f) => f.endsWith("pages/Restore.tsx"))).toBe(true);
    expect(files.some((f) => f.endsWith("desktop/src/App.tsx"))).toBe(true);
    const all = files.flatMap((f) => openingTags(readFileSync(f, "utf8"), "input").filter((t) => /type="password"/.test(t)));
    expect(all.length).toBeGreaterThanOrEqual(20);
  });

  it("each one spreads secretInput or passwordInput(...) and sets no autocomplete of its own", () => {
    const bad: string[] = [];
    for (const f of files) {
      for (const tag of openingTags(readFileSync(f, "utf8"), "input")) {
        if (!/type=("password"|\{"password"\})/.test(tag)) continue;
        const helper = /\{\.\.\.(secretInput|passwordInput\("(current-password|new-password)"\))\}/.test(tag);
        const own = /autoComplete=|autoCorrect=|autoCapitalize=|spellCheck=/.test(tag);
        if (!helper || own) bad.push(`${f.slice(f.indexOf("/apps/") + 1)}: ${tag.replace(/\s+/g, " ").slice(0, 110)}`);
      }
    }
    expect(bad, "password fields without the shared attributes").toEqual([]);
  });

  it("no field of text keeps a copy of the helper's attributes beside a spread of it", () => {
    // `{...secretInput}` and `autoCorrect="off"` side by side: the copy would drift from the helper.
    const bad: string[] = [];
    for (const f of files) {
      for (const tag of [...openingTags(readFileSync(f, "utf8"), "input"), ...openingTags(readFileSync(f, "utf8"), "textarea")]) {
        if (/\{\.\.\.(secretInput|passwordInput\()/.test(tag) && /autoComplete=|autoCorrect=|autoCapitalize=|spellCheck=/.test(tag)) {
          bad.push(`${f}: ${tag.replace(/\s+/g, " ").slice(0, 110)}`);
        }
      }
    }
    expect(bad).toEqual([]);
  });
});

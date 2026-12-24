// Every user-visible string of the screens comes from the catalogue (en.ts): a JSX text node, or a
// visible attribute or text prop given as a string literal, fails this test. Text without any
// letter (punctuation, symbols, digits) may stay in the markup. Outside the markup, in any .ts or
// .tsx file, a string or template literal that reads as words (two words, or a template with a
// word next to a gap) fails it too: a message passed to a function, an object's label, a value
// returned. See "Translations" in the docs.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { checkCatalogues, LOCALES, pluralCategories, type Locale } from "@ltr/ui-kit";
import { parseAst } from "vite";
import { describe, expect, it } from "vitest";
import { en } from "./en";
import { catalogues, LANGUAGE_CODES, loadLanguage, setLanguage, t } from "./t";

const SRC = fileURLToPath(new URL("..", import.meta.url));
const LETTER = /\p{L}/u;
/** Attributes a reader or screen reader sees, and the text props of this app's components. */
const VISIBLE = new Set([
  "aria-label",
  "title",
  "placeholder",
  "alt",
  "label",
  "hint",
  "caption",
  "empty",
  "submitText",
  "detail",
  "what",
]);

/** The parts of an ESTree node this test reads. */
interface Node {
  type: string;
  start: number;
  end: number;
  value?: unknown;
  name?: Node | string;
  expression?: Node;
  quasis?: { value: { cooked: string } }[];
  callee?: Node;
  arguments?: Node[];
  properties?: { key?: Node; type: string }[];
  [key: string]: unknown;
}

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    if (e.isDirectory()) return sources(p);
    return /\.tsx?$/.test(e.name) && !e.name.includes(".test.") && !e.name.endsWith(".d.ts") ? [p] : [];
  });
}

function walk(n: unknown, f: (n: Node) => void): void {
  if (n === null || typeof n !== "object") return;
  if (Array.isArray(n)) {
    for (const c of n) walk(c, f);
    return;
  }
  const node = n as Node;
  if (typeof node.type === "string") f(node);
  for (const v of Object.values(node)) if (v !== null && typeof v === "object") walk(v, f);
}

function parse(file: string): { src: string; ast: unknown } {
  const src = readFileSync(file, "utf8");
  return { src, ast: parseAst(src, { lang: file.endsWith(".tsx") ? "tsx" : "ts" }) };
}

const line = (src: string, at: number) => src.slice(0, at).split("\n").length;

/** Raw text in the markup of `src` (the file `name`), as "name:line text". */
function rawText(src: string, name: string): string[] {
  const ast: unknown = parseAst(src, { lang: name.endsWith(".tsx") ? "tsx" : "ts" });
  const where = (n: Node, what: string) => `${name}:${line(src, n.start)} ${what}`;
  const literal = (e: Node | undefined): string | null => {
    if (!e) return null;
    if (e.type === "Literal" && typeof e.value === "string") return e.value;
    if (e.type === "TemplateLiteral") return (e.quasis ?? []).map((q) => q.value.cooked).join("");
    return null;
  };
  const found: string[] = [];
  walk(ast, (n) => {
    if (n.type === "JSXText" && typeof n.value === "string" && LETTER.test(n.value)) {
      const lead = n.value.length - n.value.trimStart().length;
      found.push(`${name}:${line(src, n.start + lead)} ${JSON.stringify(n.value.trim())}`);
    }
    if (n.type === "JSXAttribute" && typeof n.name === "object" && n.name.type === "JSXIdentifier") {
      const attr = String(n.name.name);
      const v = n.value as Node | null;
      if (!VISIBLE.has(attr) || !v) return;
      const text = v.type === "JSXExpressionContainer" ? literal(v.expression) : literal(v);
      if (text !== null && LETTER.test(text)) found.push(where(n, `${attr}=${JSON.stringify(text)}`));
    }
  });
  return found;
}

/** Words that are not English and stay as they are in every language: units. */
const UNITS = /\b(?:LTR|vB)\b/g;
/** Two words of letters in a row. */
const WORDS = /\p{L}{2,}\s+\p{L}{2,}/u;
/** A word next to a gap of a template (`about ${n} seconds`, `, version ${v}`). */
const WORD_BY_GAP = /(?:^|\s)\p{L}{2,}[,.:;!?]?\s|\s\p{L}{2,}[,.:;!?]?$/u;
/** Literals that read as words and are never shown to a user. */
const NOT_SHOWN = new Set([
  // A programming error (a component outside its provider), thrown before anything renders.
  "useSession outside SessionProvider",
]);

/**
 * String and template literals of `src` (the file `name`) outside the markup that read as words, as
 * "name:line text". Not: import paths, the key given to t() or tr(), className values.
 */
function rawStrings(src: string, name: string): string[] {
  const ast: unknown = parseAst(src, { lang: name.endsWith(".tsx") ? "tsx" : "ts" });
  const found: string[] = [];
  const skip = new Set<unknown>();
  const visit = (n: unknown): void => {
    if (n === null || typeof n !== "object") return;
    if (Array.isArray(n)) {
      for (const c of n) visit(c);
      return;
    }
    const node = n as Node;
    if (node.source) skip.add(node.source);
    const callee = node.callee;
    if (node.type === "CallExpression" && callee?.type === "Identifier" && (callee.name === "t" || callee.name === "tr")) {
      skip.add(node.arguments?.[0]);
    }
    if (node.type === "JSXAttribute" && typeof node.name === "object" && node.name.name === "className") {
      const v = node.value as Node | null;
      skip.add(v);
      skip.add(v?.expression);
    }
    if (!skip.has(node)) {
      let text: string | null = null;
      let gaps = false;
      if (node.type === "Literal" && typeof node.value === "string") text = node.value;
      if (node.type === "TemplateLiteral") {
        const parts = (node.quasis ?? []).map((q) => q.value.cooked.replace(UNITS, ""));
        text = parts.join(" ");
        gaps = parts.some((q) => WORD_BY_GAP.test(q));
      }
      if (text !== null && !NOT_SHOWN.has(text) && (WORDS.test(text.replace(UNITS, "")) || gaps)) {
        found.push(`${name}:${line(src, node.start)} ${JSON.stringify(text)}`);
      }
    }
    if (node.type === "TemplateLiteral") return;
    for (const v of Object.values(node)) if (v !== null && typeof v === "object") visit(v);
  };
  visit(ast);
  return found;
}

/** Every t("key", vars) call: the key, and the names of the vars given (null: not a literal object). */
function calls(file: string): { at: string; key: string; vars: string[] | null }[] {
  const { src, ast } = parse(file);
  const out: { at: string; key: string; vars: string[] | null }[] = [];
  walk(ast, (n) => {
    const callee = n.callee;
    if (n.type !== "CallExpression" || callee?.type !== "Identifier") return;
    if (callee.name !== "t" && callee.name !== "tr") return;
    const [key, vars] = n.arguments ?? [];
    if (key?.type !== "Literal" || typeof key.value !== "string") return;
    out.push({
      at: `${relative(SRC, file)}:${line(src, n.start)}`,
      key: key.value,
      vars:
        vars === undefined
          ? []
          : vars.type === "ObjectExpression"
            ? (vars.properties ?? []).map((p) => {
                const k = p.key;
                return k?.type === "Identifier" ? String(k.name) : String(k?.value);
              })
            : null,
    });
  });
  return out;
}

const placeholders = (text: string) => [...new Set([...text.matchAll(/\{(\w+)\}/g)].map((m) => m[1] ?? ""))].sort();

/** A counted text is one key per plural category (`confirmations.one`, `.other`, ...); `t("confirmations", { count })` picks it. */
const VARIANT = /\.(zero|one|two|few|many|other)$/;
const baseOf = (key: string) => key.replace(VARIANT, "");
const isCounted = (base: string) => Object.keys(en).some((k) => VARIANT.test(k) && baseOf(k) === base);
/** The keys a language must have: every plain key, and for a counted text every category its plural rules can return. */
function keysFor(code: string): string[] {
  const bases = [...new Set(Object.keys(en).map(baseOf))];
  const categories = pluralCategories(code as Locale);
  return bases.flatMap((b) => (isCounted(b) ? categories.map((c) => `${b}.${c}`) : [b]));
}
// Tests that load all thirteen catalogues: on a cold CI runner the catalogue modules' transform alone can
// take longer than vitest's default 5 s, which is not what these tests check.
const LOADS_EVERY_LANGUAGE = 30_000;

describe("the English catalogue", () => {
  const files = sources(SRC);

  it("holds every user-visible string of the markup", () => {
    expect(files.filter((f) => f.endsWith(".tsx")).length).toBeGreaterThan(0);
    expect(files.flatMap((f) => rawText(readFileSync(f, "utf8"), relative(SRC, f)))).toEqual([]);
  });

  it("holds every user-visible string outside the markup", () => {
    const outside = files.filter((f) => !relative(SRC, f).startsWith("i18n"));
    expect(outside.some((f) => f.endsWith(".ts"))).toBe(true);
    expect(outside.flatMap((f) => rawStrings(readFileSync(f, "utf8"), relative(SRC, f)))).toEqual([]);
  });

  it("finds raw strings outside the markup where there are some (the check itself works)", () => {
    const sample = [
      'import { x } from "./some module";',
      'const fail = (e: string) => t("uri.this_payment_link_cannot_be_used", { error: e });',
      'export const a = fail("it is too long.");',
      "export const b = (n: number) => `about ${n} seconds`;",
      "export const c = (v: number) => ({ label: \"Key path\", value: `Hybrid, version ${v}` });",
      "export const d = (n: number) => `${n} vB`;",
      'export const e = ["en-US", "signed-out", "/api/rpc", `/tx/${a}`, "LTR"];',
      'export const f = () => <p className="button button-quiet" title={t("k")}>{`${b(1)} more, ${c(2).label}`}</p>;',
    ].join("\n");
    expect(rawStrings(sample, "sample.tsx")).toEqual([
      'sample.tsx:3 "it is too long."',
      'sample.tsx:4 "about   seconds"',
      'sample.tsx:5 "Key path"',
      'sample.tsx:5 "Hybrid, version  "',
      'sample.tsx:8 "  more,  "',
    ]);
  });

  it("finds raw text where there is some (the check itself works)", () => {
    const sample = [
      "export const A = (p: { n: number }) => (",
      '  <p title="Hello" aria-label={`Count ${p.n}`} className="x">',
      "    Some words {p.n} · {t(\"k\")}",
      '    <Field label={"Amount"} hint="5 – 10" placeholder={t("k")} />',
      "  </p>",
      ");",
    ].join("\n");
    expect(rawText(sample, "sample.tsx")).toEqual([
      'sample.tsx:2 title="Hello"',
      'sample.tsx:2 aria-label="Count "',
      'sample.tsx:3 "Some words"',
      'sample.tsx:4 label="Amount"',
    ]);
  });

  it("has a text for every key the code asks for, and the code passes every placeholder", () => {
    const problems: string[] = [];
    const used = new Set<string>();
    for (const c of files.flatMap(calls)) {
      used.add(c.key);
      const counted = isCounted(c.key);
      const text = (en as Record<string, string>)[counted ? `${c.key}.other` : c.key];
      if (text === undefined) {
        problems.push(`${c.at} unknown key ${c.key}`);
        continue;
      }
      if (counted && !c.vars?.includes("count")) problems.push(`${c.at} ${c.key}: a counted text needs a count`);
      // The count only chooses the variant; whether its sentence writes the number is the sentence's own matter.
      const given = (c.vars ?? []).filter((v) => !counted || v !== "count");
      const wanted = placeholders(text).filter((p) => !counted || p !== "count");
      if (c.vars !== null && wanted.join() !== [...given].sort().join()) {
        problems.push(`${c.at} ${c.key}: placeholders ${wanted.join()} but given ${given.join()}`);
      }
    }
    // The failures' sentences are asked for by their reason, never by a literal key (src/errorreason.ts, tested there).
    for (const key of Object.keys(en)) if (!used.has(key) && !used.has(baseOf(key)) && !key.startsWith("err.")) problems.push(`unused key ${key}`);
    expect(problems).toEqual([]);
  });

  it("is matched by every other language, key for key and placeholder for placeholder", async () => {
    await Promise.all(LANGUAGE_CODES.map(loadLanguage));
    expect(Object.keys(catalogues).sort()).toEqual([...LANGUAGE_CODES].sort());
    // Every problem is collected and compared once at the end: some 18,000 texts, so one assertion per text
    // made the test slow enough to time out on a CI runner.
    const problems: string[] = [];
    for (const [code, c] of Object.entries(catalogues)) {
      expect(Object.keys(c).sort(), code).toEqual(keysFor(code).sort());
      for (const [key, text] of Object.entries(c as Record<string, string>)) {
        // A form for one, zero or two may write the number as a word, so it may leave {count} out; no form may add a placeholder.
        const source = (en as Record<string, string>)[key] ?? (en as Record<string, string>)[`${baseOf(key)}.other`] ?? "";
        const category = VARIANT.exec(key)?.[1];
        const inSource = placeholders(source);
        const want = inSource.filter((p) => !(p === "count" && (category === "zero" || category === "one" || category === "two")));
        const got = placeholders(text);
        // A form may write the number ({count}) where English writes "a minute"; it may not add any other placeholder.
        for (const p of got.filter((p) => p !== "count" && !inSource.includes(p))) problems.push(`${code} ${key} adds {${p}}`);
        for (const p of want.filter((p) => !got.includes(p))) problems.push(`${code} ${key} drops {${p}}`);
      }
    }
    expect(problems).toEqual([]);
  }, LOADS_EVERY_LANGUAGE);

  it("has, for every counted text, every plural category of every language", async () => {
    await Promise.all(LANGUAGE_CODES.map(loadLanguage));
    const counted = [...new Set(Object.keys(en).filter((k) => VARIANT.test(k)).map(baseOf))];
    expect(counted.length).toBeGreaterThan(30);
    expect(LOCALES.length).toBe(13);
    for (const code of ["en", ...LANGUAGE_CODES.filter((c) => c !== "en")]) {
      const c = catalogues[code] as Record<string, string>;
      for (const base of counted) {
        for (const category of pluralCategories(code as Locale)) {
          expect(c[`${base}.${category}`], `${code} ${base}.${category}`).toBeTruthy();
        }
      }
    }
  }, LOADS_EVERY_LANGUAGE);

  it("passes the kit's plural completeness check for every counted text, the swap texts included", async () => {
    await Promise.all(LANGUAGE_CODES.map(loadLanguage));
    const counted = (c: Record<string, string>) => Object.fromEntries(Object.entries(c).filter(([k]) => VARIANT.test(k)));
    const subset = Object.fromEntries(Object.entries(catalogues).map(([code, c]) => [code, counted(c as Record<string, string>)]));
    expect(Object.keys(subset.en ?? {}).some((k) => k.startsWith("swap."))).toBe(true);
    // Only the plural rules are asked of the kit here: the wallet's own test above holds the placeholders and the rest.
    const problems = checkCatalogues(subset as never, { allowSame: Object.keys(subset.en ?? {}) }).filter((p) => /missing key|extra key|is empty/.test(p));
    expect(problems).toEqual([]);
  }, LOADS_EVERY_LANGUAGE);

  it("picks the variant of the language for the count", async () => {
    await Promise.all(["ru", "ar", "ja"].map(loadLanguage));
    try {
      setLanguage("ru");
      expect(t("common.n_blocks", { count: 1 })).toMatch(/^1 /);
      const forms = new Set([1, 2, 5, 21, 22, 25].map((n) => t("common.n_blocks", { count: n }).replace(/^\d+\s*/, "")));
      expect(forms.size).toBe(3);
      setLanguage("ar");
      const arabic = new Set([0, 1, 2, 3, 11, 100].map((n) => t("common.n_blocks", { count: n }).replace(/[\d\u2066\u2069\s]+/g, "")));
      // Arabic's six categories share some words (3 to 10 and 0 are both plural, 11 and above and fractions both singular), but never fewer than three.
      expect(arabic.size).toBeGreaterThanOrEqual(3);
      expect(t("common.n_blocks", { count: 2 })).not.toBe(t("common.n_blocks", { count: 1 }));
      setLanguage("ja");
      expect(new Set([0, 1, 2, 50].map((n) => t("common.n_blocks", { count: n }).replace(/[\d\u2066\u2069\s]+/g, ""))).size).toBe(1);
    } finally {
      setLanguage("en");
    }
    expect(t("common.n_blocks", { count: 1 })).toBe("1 block");
    expect(t("common.n_blocks", { count: 2 })).toBe("2 blocks");
    expect(t("common.n_blocks", { count: 1234 })).toBe("1\u00a0234 blocks");
  });

  it("fills placeholders and leaves the English text as it was", () => {
    const key = (Object.keys(en) as (keyof typeof en)[]).find((k) => !VARIANT.test(k) && placeholders(en[k]).length > 0);
    expect(key).toBeDefined();
    if (key === undefined) return;
    const vars = Object.fromEntries(placeholders(en[key]).map((p) => [p, `<${p}>`]));
    expect(t(key, vars)).toBe(en[key].replace(/\{(\w+)\}/g, "<$1>"));
    const plain = (Object.keys(en) as (keyof typeof en)[]).find((k) => !VARIANT.test(k) && placeholders(en[k]).length === 0);
    if (plain !== undefined) expect(t(plain)).toBe(en[plain]);
  });
  it("keeps an amount, a figure and an address one left-to-right unit inside Arabic text, and adds nothing in English", async () => {
    await loadLanguage("ar");
    setLanguage("ar");
    try {
      const amount = t("send.amount_ltr", { amount: "2 551.499 942 64" });
      expect(amount).toBe("\u20662 551.499 942 64 LTR\u2069");
      const hint = t("send.n_recipients_x_ltr_in_all", { count: 2, amount: "5.000 000 00" });
      expect(hint).toContain("\u20662\u2069");
      expect(hint).toContain("\u20665.000 000 00 LTR\u2069");
    } finally {
      setLanguage("en");
    }
    expect(t("send.amount_ltr", { amount: "2 551.499 942 64" })).toBe("2 551.499 942 64 LTR");
  });
});

describe("Korean", () => {
  it("keeps the spaces between its words", async () => {
    await loadLanguage("ko");
    // The longest single word of this wallet has nine syllables: a longer run is words run together.
    const joined = Object.entries(catalogues.ko as Record<string, string>).filter(([, text]) => /[가-힣]{10,}/.test(text));
    expect(joined).toEqual([]);
  });
});

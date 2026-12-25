// Every user-visible string of the screens comes from the catalogue (en.ts): a JSX text node, or a
// visible attribute or text prop given as a string literal, fails this test. Text without any
// letter (punctuation, symbols, digits) may stay in the markup. See "Translations" in the docs.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { parseAst } from "vite";
import { describe, expect, it } from "vitest";
import { checkCatalogues, LOCALES } from "@ltr/ui-kit";
import { en } from "./en";
import { CATALOGUES } from "./index";
import { setLanguage, t } from "./t";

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

/** Every t("key", vars) call: the key, and the names of the vars given (null: not a literal object). */
function calls(file: string): { at: string; key: string; vars: string[] | null }[] {
  const { src, ast } = parse(file);
  const out: { at: string; key: string; vars: string[] | null }[] = [];
  walk(ast, (n) => {
    const callee = n.callee;
    if (n.type !== "CallExpression" || callee?.type !== "Identifier") return;
    if (callee.name !== "t" && callee.name !== "tr" && callee.name !== "rich") return;
    const [key, vars, more] = n.arguments ?? [];
    if (key?.type !== "Literal" || typeof key.value !== "string") return;
    // rich(key, nodes, vars): the names of both objects fill the placeholders.
    const names = (o: Node | undefined) => (o?.type === "ObjectExpression" ? (o.properties ?? []).map((p) => (p.key?.type === "Identifier" ? String(p.key.name) : String(p.key?.value))) : []);
    if (callee.name === "rich") {
      out.push({ at: `${relative(SRC, file)}:${line(src, n.start)}`, key: key.value, vars: [...names(vars), ...names(more)] });
      return;
    }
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

const SUFFIX = /\.(zero|one|two|few|many|other)$/;
/** The English text a call site asks for: the key, or the `other` form of a plural. */
const source = (key: string): string | undefined => (en as Record<string, string>)[key] ?? (en as Record<string, string>)[`${key}.other`];
const tags = (text: string) => (text.match(/<\/?b>/g) ?? []).join("");

describe("the English catalogue", () => {
  const files = sources(SRC);

  it("holds every user-visible string of the markup", () => {
    expect(files.filter((f) => f.endsWith(".tsx")).length).toBeGreaterThan(0);
    expect(files.flatMap((f) => rawText(readFileSync(f, "utf8"), relative(SRC, f)))).toEqual([]);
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
      const text = source(c.key);
      if (text === undefined) {
        problems.push(`${c.at} unknown key ${c.key}`);
        continue;
      }
      if (c.vars !== null && placeholders(text).join() !== [...c.vars].sort().join()) {
        // A plural also takes `count`, which its `one` form may leave out.
        const need = placeholders(text);
        const given = [...c.vars].sort();
        if (!(need.join() === given.filter((v) => v !== "count" || need.includes("count")).join()))
          problems.push(`${c.at} ${c.key}: placeholders ${need.join()} but given ${given.join()}`);
      }
    }
    for (const key of Object.keys(en)) if (!used.has(key) && !used.has(key.replace(SUFFIX, ""))) problems.push(`unused key ${key}`);
    expect(problems).toEqual([]);
  });

  it("fills placeholders and leaves the English text as it was", () => {
    setLanguage("en");
    const key = (Object.keys(en) as (keyof typeof en)[]).find((k) => placeholders(en[k]).length > 0 && !SUFFIX.test(k));
    expect(key).toBeDefined();
    if (key === undefined) return;
    const vars = Object.fromEntries(placeholders(en[key]).map((p) => [p, `<${p}>`]));
    expect(t(key as never, vars)).toBe(en[key].replace(/\{(\w+)\}/g, "<$1>"));
    const plain = (Object.keys(en) as (keyof typeof en)[]).find((k) => placeholders(en[k]).length === 0 && !SUFFIX.test(k));
    if (plain !== undefined) expect(t(plain as never)).toBe(en[plain]);
  });
});

describe("the thirteen catalogues", () => {
  it("are complete: keys, placeholders, brand names, plural forms", () => {
    expect(
      checkCatalogues(CATALOGUES, {
        // Texts that are the same word in several languages: a product word, a unit, a tray label.
        allowSame: ["app.desktop", "app.lataris", "model.ping_ms", "model.peer_ipv4", "model.peer_ipv6", "model.peer_i2p", "panels.log_miner", "native.tray_tooltip", "native.notify_title", "native.wallet_window", "panels.mining_share_option", "model.regtest", "app.http", "model.folder_placeholder", "model.peer_onion", "app.pid_v0", "panels.peer_ping", "panels.version", "panels.updates", "panels.system", "panels.node_version", "native.dialog_text_files", "model.source_miner", "model.source_app", "model.payment_confirmations", "app.wallet", "app.transaction", "app.peers_optional", "app.peers", "app.outputs", "app.node", "duration.range", "panels.mining_found_block"],
      }),
    ).toEqual([]);
  });

  it("keep the markup of a text: <b> where the English has it", () => {
    const bad: string[] = [];
    for (const l of LOCALES)
      for (const [key, text] of Object.entries(CATALOGUES[l] ?? {})) if (tags(text) !== tags(source(key) ?? "")) bad.push(`${l} ${key}`);
    expect(bad).toEqual([]);
  });

  it("keep the product and ticker names, the commands and the technical words written as in English", () => {
    const bad: string[] = [];
    for (const l of LOCALES)
      for (const [key, text] of Object.entries(en)) {
        const mine = CATALOGUES[l]?.[key];
        if (mine === undefined) continue;
        for (const word of ["PSLT", "LTR", "Lataris", "RPC", "TCP", "SSH", "HTTP", "IPv4", "IPv6", "Tor", "I2P", "MiB", "ltr-miner"])
          if (new RegExp(`(?<![\\p{L}])${word}(?![\\p{L}])`, "u").test(text) && !mine.includes(word)) bad.push(`${l} ${key} lost ${word}`);
      }
    expect(bad).toEqual([]);
  });

  it("never give Tor's name an ending, a suffix or a word joined to it", () => {
    const bad = LOCALES.flatMap((l) => Object.entries(CATALOGUES[l] ?? {}).filter(([, v]) => /(?<!\p{L})Tor(?:['’-]|\p{L})/u.test(v)).map(([k, v]) => `${l} ${k}: ${v}`));
    expect(bad).toEqual([]);
  });

  it("never call a payment final", () => {
    const bad = LOCALES.flatMap((l) => Object.entries(CATALOGUES[l] ?? {}).filter(([k, v]) => /\b(final|irreversible)\b/i.test(v) && !/final/i.test(en[k as keyof typeof en] ?? "")).map(([k]) => `${l} ${k}`));
    expect(bad).toEqual([]);
  });
});

// The design system's promises, read from styles.css itself (var() chains resolved), so a token or rule
// change that breaks one fails here, before axe sees a page:
// - every text colour meets WCAG 2.2 AA (4.5:1) on every surface it can sit on, in both schemes; outlines,
//   focus rings and meaningful edges meet 3:1 (non-text contrast); controls are at least 44 px;
// - the fonts are self-hosted WOFF2 with font-display: swap, and exactly the two families of the identity;
// - the Deposit Room's own rules: the red belongs to the primary action alone, no gradient but the rail's
//   grain (and the screws and the key tag's punched hole), no radius above 2 px, inputs boxed, no drop
//   shadow but the popover lift, engraving on headings and labels only, the mark drawn from its
//   generated geometry.
import { readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { LOCKUP, MARK } from "./marks";

const raw = readFileSync(new URL("./styles.css", import.meta.url), "utf8");
const css = raw.replace(/\/\*[\s\S]*?\*\//g, "");

type Tokens = Record<string, string>;

/** The custom properties declared in `source`, as written. */
function declarations(source: string): Tokens {
  const out: Tokens = {};
  for (const m of source.matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)) {
    const [, name, value] = m;
    if (name !== undefined && value !== undefined) out[name] = value.trim();
  }
  return out;
}

/** The body of the first block whose header is exactly `header` (braces matched). */
function block(header: string): string {
  const at = css.indexOf(`${header} {`);
  if (at < 0) throw new Error(`no block ${header}`);
  const open = css.indexOf("{", at);
  let depth = 0;
  for (let j = open; j < css.length; j++) {
    if (css[j] === "{") depth++;
    else if (css[j] === "}" && --depth === 0) return css.slice(open + 1, j);
  }
  throw new Error(`unclosed block ${header}`);
}

interface Rule {
  sel: string;
  body: string;
}

/** Every rule of `text`, with the rules inside @media and @supports flattened. */
function rules(text: string): Rule[] {
  const out: Rule[] = [];
  let i = 0;
  while (i < text.length) {
    const open = text.indexOf("{", i);
    if (open < 0) break;
    const sel = text.slice(i, open).trim();
    let depth = 1;
    let j = open + 1;
    for (; j < text.length && depth > 0; j++) {
      if (text[j] === "{") depth++;
      else if (text[j] === "}") depth--;
    }
    const body = text.slice(open + 1, j - 1);
    if (sel.startsWith("@media") || sel.startsWith("@supports")) out.push(...rules(body));
    else out.push({ sel, body });
    i = j;
  }
  return out;
}

const RULES = rules(css);

/** The declarations of a rule body as [property, value] pairs. */
function decls(body: string): [string, string][] {
  return body
    .split(";")
    .map((d) => d.trim())
    .filter(Boolean)
    .map((d) => {
      const at = d.indexOf(":");
      return [d.slice(0, at).trim(), d.slice(at + 1).trim()] as [string, string];
    });
}

/** The body of the rule whose selector list is exactly `selector`. */
function ruleBody(selector: string): string {
  const r = RULES.find((x) => x.sel === selector);
  if (!r) throw new Error(`no rule for ${selector}`);
  return r.body;
}

const PRIMITIVES = declarations(block(":root"));
const LIGHT = declarations(block(":root,\n.scheme-light"));
const DARK_MEDIA = declarations(block("@media (prefers-color-scheme: dark)"));
const DARK_SCOPE = declarations(block(".scheme-dark"));
const DERIVED = declarations(block(":root,\n.scheme-light,\n.scheme-dark"));

const lightDecl: Tokens = { ...PRIMITIVES, ...LIGHT, ...DERIVED };
const darkDecl: Tokens = { ...lightDecl, ...DARK_MEDIA };
const darkScopeDecl: Tokens = { ...lightDecl, ...DARK_SCOPE };

/** A token's value with every var() replaced, as the browser computes it where the token is declared. */
function resolve(t: Tokens, name: string, seen: string[] = []): string {
  if (seen.includes(name)) throw new Error(`token cycle: ${[...seen, name].join(" → ")}`);
  const value = t[name];
  if (value === undefined) throw new Error(`token --${name} is missing`);
  return value.replace(/var\(--([a-z0-9-]+)(?:,[^)]*)?\)/g, (_, inner: string) => resolve(t, inner, [...seen, name])).toLowerCase();
}

function hex(t: Tokens, name: string): string {
  const v = resolve(t, name);
  if (!/^#[0-9a-f]{6}$/.test(v)) throw new Error(`--${name} is not a colour: ${v}`);
  return v;
}

function channel(h: string, at: number): number {
  const c = parseInt(h.slice(at, at + 2), 16) / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

function luminance(h: string): number {
  return 0.2126 * channel(h, 1) + 0.7152 * channel(h, 3) + 0.0722 * channel(h, 5);
}

function contrast(a: string, b: string): number {
  const la = luminance(a);
  const lb = luminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

const SCHEMES = [
  ["light", lightDecl],
  ["dark", darkDecl],
  ["dark scope (.scheme-dark)", darkScopeDecl],
] as const;

// Every surface text or a control can sit on: the wall, the raised plate (and under the pointer), the name
// plate, the recessed sheet, the header rail.
const SURFACES = ["c-ground", "c-plate", "c-plate-hover", "c-plate-hi", "c-sheet", "c-rail"];
// Every semantic and component token used as a text colour.
const TEXT = ["c-text", "c-text-2", "c-ok", "c-warn", "c-danger", "c-disabled-text", "link", "btn-fg", "btn-danger", "figure-minor"];
// Every token drawn as a control's outline, a focus ring or an edge that carries meaning: 3:1.
const NON_TEXT = ["c-outline", "c-focus", "field-rule", "field-rule-focus", "btn-outline", "btn-danger-rule"];

describe.each(SCHEMES)("%s: contrast", (_name, t) => {
  it.each(TEXT.flatMap((fg) => SURFACES.map((bg): [string, string] => [fg, bg])))("%s on %s is at least 4.5:1", (fg, bg) => {
    expect(contrast(hex(t, fg), hex(t, bg))).toBeGreaterThanOrEqual(4.5);
  });

  it.each(NON_TEXT.flatMap((k) => SURFACES.map((bg): [string, string] => [k, bg])))("%s on %s is at least 3:1", (k, bg) => {
    expect(contrast(hex(t, k), hex(t, bg))).toBeGreaterThanOrEqual(3);
  });

  // The strong rule (an edge that carries meaning, drawn as --rule): its colour is at least 3:1 too.
  it.each(SURFACES)("the --rule line on %s is at least 3:1", (bg) => {
    const colour = /#[0-9a-f]{6}/.exec(resolve(t, "rule"))?.[0] ?? "";
    expect(contrast(colour, hex(t, bg))).toBeGreaterThanOrEqual(3);
  });

  it.each([
    ["key-fg", "key-bg"],
    ["key-fg", "key-hover-bg"],
    ["key-fg", "key-active-bg"],
    ["btn-fg", "btn-bg"],
    ["btn-fg", "btn-hover-bg"],
    ["btn-fg", "btn-active-bg"],
    ["c-text", "c-select"],
    ["c-ground", "c-text"], // the skip link: the ground's colour on ink
  ])("button and selection text %s on %s is at least 4.5:1", (fg, bg) => {
    expect(contrast(hex(t, fg), hex(t, bg))).toBeGreaterThanOrEqual(4.5);
  });

  it.each(["c-ground", "c-plate", "c-sheet"])("the key tag stands out from %s (3:1)", (bg) => {
    expect(contrast(hex(t, "key-bg"), hex(t, bg))).toBeGreaterThanOrEqual(3);
  });

  it("seams stay quiet (under 3:1) but visible (over 1.2:1) on the wall and the plate", () => {
    for (const bg of ["c-ground", "c-plate"]) {
      const r = contrast(hex(t, "c-seam"), hex(t, bg));
      expect(r, bg).toBeLessThan(3);
      expect(r, bg).toBeGreaterThan(1.2);
    }
  });

  it("danger is never the key-tag red", () => {
    expect(hex(t, "c-danger")).not.toBe(hex(t, "c-red"));
    expect(contrast(hex(t, "c-danger"), hex(t, "c-red"))).toBeGreaterThan(1.3);
  });

  it("the select's disclosure glyph is drawn in the scheme's text colour", () => {
    const stroke = /stroke='%23([0-9a-f]{6})'/.exec(t["field-disclosure"] ?? "")?.[1];
    expect(`#${stroke}`).toBe(hex(t, "c-text"));
  });
});

describe("the dark scheme and its scope", () => {
  it("the .scheme-dark scope declares exactly the tokens the system's dark scheme does, with the same values", () => {
    expect(DARK_SCOPE).toEqual(DARK_MEDIA);
  });
  it("every semantic token of the light scheme has a dark value", () => {
    for (const k of Object.keys(LIGHT)) expect(DARK_MEDIA[k], k).toBeDefined();
  });
  it("the scopes come after the system's scheme, so they win inside a section", () => {
    expect(css.indexOf(".scheme-dark {")).toBeGreaterThan(css.indexOf("@media (prefers-color-scheme: dark)"));
  });
});

// OKLCH hue in degrees (Björn Ottosson's OKLab): hue distances there follow what the eye sees.
function oklchHue(h: string): number {
  const [r, g, b] = [channel(h, 1), channel(h, 3), channel(h, 5)];
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const B = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return ((Math.atan2(B, A) * 180) / Math.PI + 360) % 360;
}

describe.each(SCHEMES)("%s: status hues", (_name, t) => {
  it("a warning does not read as an error: warn is at least 20° of hue from danger", () => {
    const d = Math.abs(oklchHue(hex(t, "c-warn")) - oklchHue(hex(t, "c-danger"))) % 360;
    expect(Math.min(d, 360 - d)).toBeGreaterThanOrEqual(20);
  });
});

describe("the red belongs to the primary action alone", () => {
  const KEY_TAG = /button:not\(\[class\]\)|\.button:not\(\[class\*="button-"\]\)|\.button-primary|\.key-tag/;
  it("--c-red is drawn only through the key tag's tokens", () => {
    for (const r of RULES) {
      for (const [prop, value] of decls(r.body)) {
        if (!value.includes("var(--c-red")) continue;
        expect(["--key-bg", "--key-hover-bg", "--key-active-bg"], `${r.sel} ${prop}`).toContain(prop);
      }
    }
  });
  it("the key tag's tokens are used only by the key tag's rules", () => {
    for (const r of RULES) {
      for (const [prop, value] of decls(r.body)) {
        if (!value.includes("var(--key-") || prop.startsWith("--key-")) continue;
        expect(r.sel, `${r.sel} ${prop}`).toMatch(KEY_TAG);
      }
    }
  });
  it.each(SCHEMES)("%s: no other token resolves to the red", (_n, t) => {
    const red = hex(t, "c-red");
    for (const k of Object.keys(t)) {
      if (/^(red-|c-red|key-)/.test(k)) continue;
      expect(resolve(t, k), k).not.toContain(red);
    }
  });
  it("the network tag is never red", () => {
    const body = ruleBody(".net-mark");
    expect(body).not.toMatch(/--c-red|--key-|--red-/);
    expect(hex(lightDecl, "c-text")).not.toBe(hex(lightDecl, "c-red"));
  });
  it("the danger button never draws the red", () => {
    for (const s of [".button-danger", ".button-danger:hover", ".button-danger:active", ".button-danger::before"]) {
      expect(ruleBody(s), s).not.toMatch(/--c-red|--key-|--red-/);
    }
  });
  it("the key tag is a six-point polygon with a punched hole, its box left whole for the focus ring", () => {
    const tag = RULES.find((r) => r.sel.includes(".button-primary::before"));
    expect(tag).toBeDefined();
    const points = /clip-path:\s*polygon\(([^;]+)\);/.exec(tag?.body ?? "")?.[1]?.split(",") ?? [];
    expect(points.length).toBeGreaterThanOrEqual(3);
    expect(points.length).toBeLessThanOrEqual(6);
    expect(tag?.body).toMatch(/\bmask:\s*radial-gradient\(circle/);
    const box = RULES.find((r) => r.sel.includes(".button-primary,") && !r.sel.includes("::before"));
    expect(box?.body).not.toMatch(/clip-path|mask/);
  });
});

describe("no gradient but the rail's grain, the screws and the punched hole", () => {
  it("linear gradients only in --rail-grain, and the grain only on the header rail", () => {
    for (const r of RULES) {
      for (const [prop, value] of decls(r.body)) {
        if (value.includes("linear-gradient(")) expect(prop, r.sel).toBe("--rail-grain");
        if (value.includes("var(--rail-grain)")) expect(r.sel).toBe(".topbar");
      }
    }
  });
  it("the grain's lines are 2–4 % alpha", () => {
    for (const t of [LIGHT, DARK_MEDIA]) {
      for (const k of ["grain-dark", "grain-light"]) {
        const alpha = Number(/\/\s*([\d.]+)%\)/.exec(t[k] ?? "")?.[1]);
        expect(alpha, k).toBeGreaterThanOrEqual(2);
        expect(alpha, k).toBeLessThanOrEqual(4);
      }
    }
  });
  it("radial gradients only for the screw heads and the key tag's hole", () => {
    for (const r of RULES) {
      for (const [prop, value] of decls(r.body)) {
        if (!value.includes("radial-gradient(")) continue;
        if (prop === "--screw") continue;
        expect(["mask", "-webkit-mask"], `${r.sel} ${prop}`).toContain(prop);
        expect(r.sel).toContain(".button-primary::before");
      }
    }
  });
  it("the screws are only on the name plate", () => {
    for (const r of RULES) {
      if (r.body.includes("var(--screw)")) expect(r.sel).toBe(".nameplate,\n.figure-plate");
    }
  });
});

describe("plates, seams and slots", () => {
  it("radius is 0 or 2 px everywhere (circles only for the lamp)", () => {
    expect(resolve(lightDecl, "r-0")).toBe("0");
    expect(resolve(lightDecl, "r-1")).toBe("2px");
    for (const r of RULES) {
      for (const [prop, value] of decls(r.body)) {
        if (prop !== "border-radius") continue;
        for (const part of value.split(/\s+/)) {
          if (part === "50%") {
            expect(r.sel, "a circle").toBe(".live-dot");
            continue;
          }
          expect(["0", "2px", "var(--r-0)", "var(--r-1)"], r.sel).toContain(part);
        }
      }
    }
  });
  it.each(SCHEMES)("%s: no drop shadow but the popover lift", (_n, t) => {
    for (const r of RULES) {
      for (const [prop, value] of decls(r.body)) {
        if (prop !== "box-shadow" || value === "var(--lift)" || value === "none") continue;
        const resolved = value.replace(/var\(--([a-z0-9-]+)\)/g, (_, k: string) => resolve(t, k));
        for (const part of resolved.split(/,(?![^(]*\))/)) {
          expect(part.trim(), `${r.sel}: ${part}`).toMatch(/^inset\b/);
        }
      }
    }
  });
  it("inputs, selects and textareas are boxed slots: the sheet's fill, an inner shadow, a 3:1 outline, 2 px, 44 px", () => {
    const input = RULES.find((r) => r.sel.startsWith('input[type="search"],') && !r.sel.includes(":focus"));
    for (const [name, body] of [
      ["input", input?.body ?? ""],
      ["select", ruleBody("select")],
      ["textarea", ruleBody("textarea")],
    ] as const) {
      expect(body, name).toMatch(/border:\s*1px solid var\(--field-rule\)/);
      expect(body, name).toMatch(/border-radius:\s*var\(--r-1\)/);
      expect(body, name).toMatch(/background:\s*var\(--field-bg\)/);
      expect(body, name).toMatch(/box-shadow:\s*var\(--recess\)/);
      expect(body, name).toMatch(/min-height:\s*2\.75rem/);
      expect(body, name).not.toMatch(/border-bottom:/);
    }
    expect(ruleBody("select")).toMatch(/var\(--field-disclosure\)/);
    expect(resolve(lightDecl, "field-bg")).toBe(hex(lightDecl, "c-sheet"));
  });
  it("engraving is for headings and labels: never on body copy or data", () => {
    for (const sel of ["body", "p", ".table th,\n.table td", ".ledger-row dd", ".figure-value", "code,\nkbd,\nsamp,\n.mono", ".figure-heading"]) {
      expect(ruleBody(sel), sel).not.toMatch(/text-shadow:\s*var\(--engrave\)/);
    }
    for (const sel of ["h1,\nh2,\nh3", ".label", ".figure-label", ".field > label,\n.field-label,\nlegend", ".box-number"]) {
      expect(ruleBody(sel), sel).toMatch(/text-shadow:\s*var\(--engrave\)/);
    }
    for (const r of RULES) {
      for (const [prop, value] of decls(r.body)) {
        if (prop === "text-shadow") expect(["var(--engrave)", "none"], r.sel).toContain(value);
      }
    }
  });
});

describe("controls are at least 44 px", () => {
  it("buttons, inputs, nav links, copy buttons, pager and card actions", () => {
    expect(resolve(lightDecl, "btn-height")).toBe("2.75rem");
    expect(ruleBody(".button,\nbutton")).toMatch(/min-height:\s*var\(--btn-height\)/);
    expect(ruleBody(".copy,\n.copy:hover,\n.copy:active")).toMatch(/min-width:\s*2\.75rem[\s\S]*min-height:\s*2\.75rem/);
    expect(ruleBody(".button-quiet")).toMatch(/min-width:\s*2\.75rem/);
    for (const sel of [".nav a", ".pager a", ".card-actions > a,\n.card-actions > button,\n.card-actions > .button", ".brand"]) {
      expect(ruleBody(sel), sel).toMatch(/min-height:\s*2\.75rem/);
    }
  });
});

describe("status hues colour words and glyphs only", () => {
  it("a signed amount is ink: no status hue on .amount-in or .amount-out", () => {
    expect(ruleBody(".amount-in,\n.amount-out")).toMatch(/color:\s*inherit/);
  });
  it("the danger button has no fill in any state, and is outlined in ink", () => {
    for (const s of [".button-danger", ".button-danger:hover", ".button-danger:active"]) {
      expect(ruleBody(s), s).toMatch(/background:\s*transparent/);
      expect(ruleBody(s), s).toMatch(/border-color:\s*var\(--btn-danger-rule\)/);
    }
    expect(resolve(lightDecl, "btn-danger-rule")).toBe(hex(lightDecl, "c-text"));
  });
});

describe("fonts", () => {
  const faces = [...css.matchAll(/@font-face\s*{([^}]*)}/g)].map((m) => m[1] ?? "");
  it("exactly two families: Archivo and Martian Mono (and their metric fallbacks)", () => {
    const families = new Set(faces.map((f) => /font-family:\s*"([^"]+)"/.exec(f)?.[1]));
    expect([...families].sort()).toEqual(["Archivo", "Archivo fallback", "Martian Mono", "Martian Mono fallback"]);
    expect(lightDecl["font-sans"]).toMatch(/^"Archivo", "Archivo fallback",/);
    expect(lightDecl["font-mono"]).toMatch(/^"Martian Mono", "Martian Mono fallback",/);
  });
  it("names the families only in @font-face and the two --font-* tokens; rules use the tokens", () => {
    const outside = css.replace(/@font-face\s*{[^}]*}/g, "");
    expect([...outside.matchAll(/"(Archivo|Martian Mono)"/g)].length).toBe(2);
    expect(outside).not.toMatch(/font-family:\s*"/);
    expect(outside).not.toMatch(/font:[^;]*"/);
  });
  it("carries nothing of the retired faces", () => {
    const source = readFileSync(new URL("./components.tsx", import.meta.url), "utf8");
    for (const text of [raw, source]) expect(text).not.toMatch(/Fraunces|Schibsted|IBM Plex|Lataris (Display|Text|Mono)/);
  });
  it("swaps, ships WOFF2 from our own origin, and calls no font service", () => {
    expect(css).not.toMatch(/fonts\.googleapis|fonts\.gstatic|@import/);
    for (const block of faces) {
      if (block.includes("url(")) {
        expect(block).toMatch(/font-display:\s*swap/);
        expect(block).toMatch(/url\("\.\/fonts\/[A-Za-z-]+\.woff2"\)/);
      } else {
        expect(block).toMatch(/size-adjust/);
        expect(block).toMatch(/src:\s*local\(/);
      }
    }
  });
  it("the fonts folder holds exactly the shipped files, each with its licence", () => {
    const files = readdirSync(new URL("./fonts/", import.meta.url)).sort();
    expect(files).toEqual([
      "Archivo-var-ext.woff2",
      "Archivo-var.woff2",
      "MartianMono-var-ext.woff2",
      "MartianMono-var.woff2",
      "OFL-Archivo.txt",
      "OFL-MartianMono.txt",
      "SUBSETS.txt",
    ]);
    for (const m of css.matchAll(/url\("\.\/fonts\/([^"]+)"\)/g)) expect(files).toContain(m[1]);
  });
  it("Archivo carries the width axis the wordmark and box numbers use", () => {
    for (const f of faces.filter((x) => x.includes('"Archivo"') && x.includes("url("))) expect(f).toMatch(/font-stretch:\s*100% 125%/);
    expect(ruleBody(".box-number")).toMatch(/font-stretch:\s*var\(--wide\)/);
    expect(resolve(lightDecl, "wide")).toBe("125%");
  });
});

describe("the mark: the box door", () => {
  const source = readFileSync(new URL("./components.tsx", import.meta.url), "utf8");
  const logo = source.slice(source.indexOf("export function Logo("), source.indexOf("export function Icon("));
  it("<Logo> draws the generated geometry, never a copy of it", () => {
    expect(logo).toContain("d={MARK.d}");
    expect(logo).toContain("d={LOCKUP.word}");
    expect(logo).not.toMatch(/d="M/);
  });
  it("the generated files carry the same geometry as the kit", () => {
    const brand = (name: string) => readFileSync(new URL(`../../../brand/logo/${name}`, import.meta.url), "utf8");
    for (const name of ["lataris-mark.svg", "lataris-mark-reversed.svg", "lataris-mark-red.svg", "favicon.svg"]) {
      expect(brand(name), name).toContain(`d="${MARK.d}"`);
    }
    for (const name of ["lataris-lockup.svg", "lataris-lockup-reversed.svg"]) {
      expect(brand(name), name).toContain(`d="${LOCKUP.word}"`);
      expect(brand(name), name).toContain(`viewBox="${LOCKUP.viewBox}"`);
    }
  });
  it("is a plate with a keyhole cut through it (one even-odd path: the plate and one keyhole contour)", () => {
    expect(MARK.d.match(/M/g)?.length).toBe(2);
    expect(MARK.d).toMatch(/A[\d.]+ [\d.]+ 0 1 1 /);
  });
});

describe("the rules and inks the apps draw with", () => {
  it.each(["font-sans", "font-mono", "t-state", "ease-out", "rule", "rule-hair", "ledger-total-rule", "figure-minor"])(
    "--%s resolves in both schemes",
    (k) => {
      expect(resolve(lightDecl, k)).toBeTruthy();
      expect(resolve(darkDecl, k)).toBeTruthy();
      expect(resolve(darkScopeDecl, k)).toBeTruthy();
    },
  );
});

describe("nothing of the retired identity", () => {
  it.each([
    "font-display",
    "font-text",
    "fvs-display",
    "fvs-heading",
    "fvs-small",
    "tracking-label",
    "ease-settle",
    "t-settle",
    "ink-100",
    "c-rule",
    "c-rule-strong",
    "rule-double",
    "net-hatch",
  ])("--%s is neither declared nor used", (k) => {
    expect(css).not.toMatch(new RegExp(`--${k}(?![a-z0-9-])`));
  });
  it("no rule names a retired class", () => {
    expect(css).not.toMatch(/\.(button-gold|surface-navy|lattice|groove|stats?)\b/);
  });
});

describe("a scheme chosen by hand (theme.ts)", () => {
  it("the system's dark scheme steps aside for a page marked light", () => {
    expect(css).toMatch(/@media \(prefers-color-scheme: dark\) \{\s*:root:not\(\.scheme-light\) \{/);
  });
  it("the light scope declares every semantic token the system's dark scheme overrides", () => {
    for (const k of Object.keys(DARK_MEDIA)) expect(LIGHT[k], k).toBeDefined();
  });
});

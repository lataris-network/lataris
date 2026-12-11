// A safe amount parser. A person types "1,5" meaning one and a half, or "1.500" meaning one thousand
// five hundred; the same text means something else elsewhere. This parser never guesses between the two:
// where a text can be read two ways it refuses, and says why.
//
// Rules (the platform language decides which mark is the decimal point):
//  - digits of any script (Latin, Arabic-Indic, Persian, full-width) and the matching marks are normalised;
//  - spaces of every kind, and the apostrophe, between digits are grouping;
//  - one mark of one kind that is the language's decimal point is the decimal point, unless exactly three
//    digits follow a one-to-three digit non-zero integer part ("1.500", "12,345"): that is "1.5" in one
//    country and "1500" in another, so it is refused;
//  - one mark that is not the language's decimal point is refused ("1,5" in English is not "15");
//  - the same mark twice or more is grouping and must be in threes ("1,234,567");
//  - both marks: the last is the decimal point, the other is grouping and must be in threes;
//  - no sign, no exponent, no letters, at most eight decimals, at most `maxUnits`.

import { COIN_DECIMALS, UNITS_PER_COIN } from "../format";
import { LOCALE_INFO, type Locale } from "./locales";

export type AmountError = "empty" | "invalid" | "ambiguous" | "too_many_decimals" | "too_large";

export type ParsedAmount = { ok: true; units: bigint; canonical: string } | { ok: false; error: AmountError };

/** The most the kit accepts unless told otherwise: 999 999 999 coins, the till's nine digits. */
export const DEFAULT_MAX_UNITS = 1_000_000_000n * UNITS_PER_COIN - 1n;

const DIGIT_ZEROS = [0x0660, 0x06f0, 0x0966, 0xff10]; // Arabic-Indic, Persian, Devanagari, full-width
const GROUP_SPACES = /[    -   　'’٬]/g;

function normalise(text: string, decimalMark: "." | ","): string {
  let out = "";
  for (const ch of text.normalize("NFKC")) {
    const code = ch.codePointAt(0) ?? 0;
    const zero = DIGIT_ZEROS.find((z) => code >= z && code <= z + 9);
    if (zero !== undefined) out += String(code - zero);
    else if (ch === "٫") out += decimalMark; // the Arabic decimal separator is a decimal mark in any language
    else if (ch === "，" || ch === "､") out += ","; // full-width comma
    else if (ch === "．") out += ".";
    else out += ch;
  }
  return out;
}

/** Groups of three after a first group of one to three digits: `"1,234,567"` split on `,` is valid. */
function groupedInThrees(parts: string[]): boolean {
  const [first = "", ...rest] = parts;
  return /^\d{1,3}$/.test(first) && rest.every((p) => /^\d{3}$/.test(p));
}

export function parseAmount(input: string, locale: Locale, { maxUnits = DEFAULT_MAX_UNITS }: { maxUnits?: bigint } = {}): ParsedAmount {
  const decimalMark = LOCALE_INFO[locale].decimal;
  const raw = normalise(input, decimalMark).trim();
  if (raw === "") return { ok: false, error: "empty" };
  // Spaces count only between digits: "1 234" is grouping, "1 ,5" or "1 2" are not amounts.
  const text = raw.replace(new RegExp(`(?<=\\d)${GROUP_SPACES.source}+(?=\\d)`, "g"), "\u0000");
  if (/[^\d.,\u0000]/.test(text)) return { ok: false, error: "invalid" };
  const spaced = text.split("\u0000");
  // Space groups: every part after the first is three digits, and the last may carry the decimal part.
  let body = text;
  let spaceGrouped = false;
  if (spaced.length > 1) {
    spaceGrouped = true;
    const last = spaced[spaced.length - 1] ?? "";
    const lastWhole = last.split(/[.,]/)[0] ?? "";
    const wholes = [...spaced.slice(0, -1), lastWhole];
    if (spaced.slice(0, -1).some((p) => /[.,]/.test(p)) || !groupedInThrees(wholes)) return { ok: false, error: "invalid" };
    body = spaced.join("");
  }

  const dots = (body.match(/\./g) ?? []).length;
  const commas = (body.match(/,/g) ?? []).length;
  if (body === "" || !/\d/.test(body)) return { ok: false, error: "invalid" };

  let whole: string;
  let fraction = "";

  const split = (mark: string, groupMark: string | null): boolean => {
    // `mark` is the decimal point: only its last occurrence, once; `groupMark` (if any) groups the whole part.
    const at = body.lastIndexOf(mark);
    const left = body.slice(0, at);
    fraction = body.slice(at + 1);
    if (!/^\d+$/.test(fraction) && !(fraction === "" && false)) return false;
    if (groupMark !== null && left.includes(groupMark)) {
      const parts = left.split(groupMark);
      if (spaceGrouped || !groupedInThrees(parts)) return false;
      whole = parts.join("");
    } else whole = left;
    return /^\d*$/.test(whole);
  };

  if (dots > 0 && commas > 0) {
    const decimal = body.lastIndexOf(".") > body.lastIndexOf(",") ? "." : ",";
    const group = decimal === "." ? "," : ".";
    if ((decimal === "." ? dots : commas) !== 1 || !body.includes(group)) return { ok: false, error: "invalid" };
    // The group mark must all stand before the decimal point.
    if (body.lastIndexOf(group) > body.lastIndexOf(decimal)) return { ok: false, error: "invalid" };
    whole = "";
    if (!split(decimal, group) || whole === "") return { ok: false, error: "invalid" };
  } else if (dots + commas === 0) {
    whole = body;
  } else {
    const mark = dots > 0 ? "." : ",";
    const count = dots > 0 ? dots : commas;
    if (count > 1) {
      // Repeated: grouping, in threes, and nothing after it that is a decimal.
      const parts = body.split(mark);
      if (spaceGrouped || !groupedInThrees(parts)) return { ok: false, error: "invalid" };
      whole = parts.join("");
    } else {
      const [left = "", right = ""] = body.split(mark);
      if (!/^\d*$/.test(left) || !/^\d+$/.test(right)) return { ok: false, error: "invalid" };
      // One separator before exactly three digits after a 1–3 digit, non-zero whole part reads two ways.
      const asGroup = /^[1-9]\d{0,2}$/.test(left) && right.length === 3 && !spaceGrouped;
      if (asGroup) return { ok: false, error: "ambiguous" };
      // Not the language's decimal point: its group mark misused, never "15" for "1,5".
      if (mark !== decimalMark) return { ok: false, error: "ambiguous" };
      whole = left;
      fraction = right;
    }
  }

  whole = whole.replace(/^0+(?=\d)/, "");
  if (whole === "") whole = "0";
  if (fraction.length > COIN_DECIMALS) return { ok: false, error: "too_many_decimals" };
  const units = BigInt(whole) * UNITS_PER_COIN + BigInt(fraction.padEnd(COIN_DECIMALS, "0") || "0");
  if (units > maxUnits) return { ok: false, error: "too_large" };
  const trimmed = fraction.replace(/0+$/, "");
  return { ok: true, units, canonical: trimmed === "" ? whole : `${whole}.${trimmed}` };
}

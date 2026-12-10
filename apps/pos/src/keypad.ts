// The amount keypad: what a key press does to the text being typed. The text is always a prefix of
// a valid decimal of LTR (at most 9 integer digits and 8 decimals, the services' own syntax), so
// it never needs fixing up and is parsed exactly by the SDK, never through a floating-point number.

import { DUST_LIMIT, MAX_MONEY, parseLtr } from "@ltr/sdk";
import { digitGroups, formatCoins, fractionGroups } from "@ltr/ui-kit";

export type Key = "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "." | "back" | "clear";

export const DIGITS = ["1", "2", "3", "4", "5", "6", "7", "8", "9"] as const;

const MAX_INTEGER_DIGITS = 9;
const MAX_DECIMALS = 8;

/** The text after pressing `key`. A press that would make it invalid leaves it as it was. */
export function press(text: string, key: Key): string {
  if (key === "clear") return "";
  if (key === "back") return text.slice(0, -1);
  if (key === ".") {
    if (text.includes(".")) return text;
    return text === "" ? "0." : `${text}.`;
  }
  const dot = text.indexOf(".");
  if (dot >= 0) return text.length - dot - 1 >= MAX_DECIMALS ? text : text + key;
  if (text === "0") return key; // no leading zeros
  if (text.length >= MAX_INTEGER_DIGITS) return text;
  return text + key;
}

/** The key a keyboard key stands for, if any (`,` is a decimal point too). */
export function keyFor(event: { key: string; ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean }): Key | null {
  if (event.ctrlKey || event.metaKey || event.altKey) return null;
  if (/^[0-9]$/.test(event.key)) return event.key as Key;
  if (event.key === "." || event.key === ",") return ".";
  if (event.key === "Backspace") return "back";
  if (event.key === "Escape" || event.key === "Delete") return "clear";
  return null;
}

/** What the typed text asks for: units when it can be charged, else why not. */
export function chargeable(text: string): { ok: true; units: bigint } | { ok: false; why: string | null } {
  if (text === "" || /^0\.?0*$/.test(text)) return { ok: false, why: null };
  let units: bigint;
  try {
    // "5." is a prefix still being typed: charge it as "5".
    units = parseLtr(text.endsWith(".") ? text.slice(0, -1) : text);
  } catch {
    // The keys only ever make a valid decimal of at most 9 digits and 8 decimals, so the one refusal left
    // is an amount over the supply limit. Said with the kit's grouping, not the SDK's message.
    return { ok: false, why: `At most ${formatCoins(MAX_MONEY)} LTR` };
  }
  if (units < DUST_LIMIT) return { ok: false, why: `At least ${formatCoins(DUST_LIMIT)} LTR` };
  return { ok: true, units };
}

/** The typed text taken apart for the large figure, grouped by the kit (`digitGroups`,
 * `fractionGroups`): `"12345.5"` → whole `["12", "345"]`, a point, fraction `["5"]`. The figure draws the
 * gaps as spacing, so the page text stays the typed number. Empty text shows `0`. */
export function typedParts(text: string): { whole: string[]; point: boolean; fraction: string[] } {
  if (text === "") return { whole: ["0"], point: false, fraction: [] };
  const [whole = "", frac] = text.split(".");
  return { whole: digitGroups(whole === "" ? "0" : whole), point: frac !== undefined, fraction: frac ? fractionGroups(frac) : [] };
}

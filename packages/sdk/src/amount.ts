// Exact amounts. An amount is a bigint number of base units (10^8 per LTR) or a decimal string of
// LTR; nothing here passes through a floating-point number. The decimal syntax is the services'
// own (`Amount::from_str` in crates/ltr-primitives/src/amount.rs): 1 to 9 integer digits, then
// optionally a point and 1 to 8 decimals; no sign, exponent, grouping or spaces.

import { AmountError } from "./errors.js";

/** Base units in one LTR. */
export const UNITS_PER_LTR = 100_000_000n;
/** The most that can ever exist: 21,000,000 LTR, in units. */
export const MAX_MONEY = 21_000_000n * UNITS_PER_LTR;
/** The smallest output relayed ([POL-3]), and the smallest amount an invoice may ask for. */
export const DUST_LIMIT = 5_000n;

const DECIMAL = /^([0-9]{1,9})(?:\.([0-9]{1,8}))?$/;

/**
 * `"1.5"` → `150000000n`. Throws `AmountError` for anything the wallet service would refuse:
 * more than 8 decimals, more than 21,000,000 LTR, a sign, an exponent, a bare point (`".5"`,
 * `"5."`), separators or spaces. Zero is a valid amount here (`parseLtr("0") === 0n`); payment
 * links and invoices refuse it separately.
 */
export function parseLtr(text: string): bigint {
  if (typeof text !== "string") {
    throw new AmountError("type", "an amount of LTR must be a decimal string, for example \"1.5\"");
  }
  const m = DECIMAL.exec(text);
  if (!m) {
    if (/^[0-9]{1,9}\.[0-9]{9,}$/.test(text)) {
      throw new AmountError("precision", `${JSON.stringify(text)} has more than 8 decimals`);
    }
    throw new AmountError(
      "syntax",
      `${JSON.stringify(text)} is not a decimal number of LTR (digits, then optionally a point and up to 8 decimals)`,
    );
  }
  const whole = BigInt(m[1] ?? "0");
  const frac = BigInt((m[2] ?? "").padEnd(8, "0"));
  const units = whole * UNITS_PER_LTR + frac;
  if (units > MAX_MONEY) throw new AmountError("range", `${text} LTR is more than 21,000,000 LTR`);
  return units;
}

function checkUnits(units: bigint): bigint {
  if (typeof units !== "bigint") {
    throw new AmountError("type", "units must be a bigint (a number can lose precision)");
  }
  if (units < 0n) throw new AmountError("range", "an amount cannot be negative");
  return units;
}

/**
 * Units as the shortest decimal of LTR: `150000000n` → `"1.5"`, `1n` → `"0.00000001"`,
 * `0n` → `"0"`. The form payment links and the wallet API's parameters use.
 */
export function formatLtr(units: bigint): string {
  const u = checkUnits(units);
  const whole = u / UNITS_PER_LTR;
  const frac = (u % UNITS_PER_LTR).toString().padStart(8, "0").replace(/0+$/, "");
  return frac ? `${whole}.${frac}` : whole.toString();
}

/** Units with all 8 decimals, as the services' results show them: `150000000n` → `"1.50000000"`. */
export function formatLtrFixed(units: bigint): string {
  const u = checkUnits(units);
  return `${u / UNITS_PER_LTR}.${(u % UNITS_PER_LTR).toString().padStart(8, "0")}`;
}

/** An amount given either as bigint units or as a decimal string of LTR. */
export type AmountInput = bigint | string;

/**
 * Units from bigint units or a decimal string of LTR, checked to be between 0 and 21,000,000 LTR.
 * A JavaScript `number` is refused: `0.1 + 0.2` is not `0.3`.
 */
export function toUnits(amount: AmountInput): bigint {
  if (typeof amount === "string") return parseLtr(amount);
  const u = checkUnits(amount);
  if (u > MAX_MONEY) throw new AmountError("range", "more than 21,000,000 LTR");
  return u;
}

/** Like `toUnits`, and more than zero. */
export function toPositiveUnits(amount: AmountInput): bigint {
  const u = toUnits(amount);
  if (u === 0n) throw new AmountError("zero", "the amount must be more than zero");
  return u;
}

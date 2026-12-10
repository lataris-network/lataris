import { t } from "./i18n/t";
// Coin amounts typed by people, parsed exactly (bigint base units, never floats).

export const UNITS_PER_COIN = 100_000_000n;
export const MAX_MONEY = 21_000_000n * UNITS_PER_COIN;

export type Parsed = { ok: true; units: bigint; text: string } | { ok: false; error: string };

/** `"1.5"` → 150000000 units. Accepts up to 8 decimals; no signs, exponents or grouping. */
export function parseCoins(input: string): Parsed {
  const text = input.trim();
  if (text === "") return { ok: false, error: t("amount.enter_an_amount") };
  const m = /^(\d+)(?:\.(\d*))?$/.exec(text) ?? /^()\.(\d+)$/.exec(text);
  if (!m) return { ok: false, error: t("amount.use_digits_and_one_decimal_point") };
  const whole = m[1] || "0";
  const frac = m[2] ?? "";
  if (frac.length > 8) return { ok: false, error: t("amount.at_most_8_decimal_places") };
  const units = BigInt(whole) * UNITS_PER_COIN + BigInt(frac.padEnd(8, "0") || "0");
  if (units === 0n) return { ok: false, error: t("amount.the_amount_must_be_more_than") };
  if (units > MAX_MONEY) return { ok: false, error: t("amount.that_is_more_than_can_ever") };
  return { ok: true, units, text: unitsToCoins(units) };
}

/** 150000000n → `"1.5"` (no trailing zeros), the form the wallet API takes. */
export function unitsToCoins(units: bigint): string {
  const whole = units / UNITS_PER_COIN;
  const frac = (units % UNITS_PER_COIN).toString().padStart(8, "0").replace(/0+$/, "");
  return frac ? `${whole}.${frac}` : whole.toString();
}

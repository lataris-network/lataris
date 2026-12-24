// Readers for the services' JSON results. Every field is checked against what the API documents,
// so a changed or broken service gives a `ResponseError` naming the field, never a wrong number.
// Amounts come twice (`"amount": "1.50000000"` and `"amount_units": 150000000`); both are read
// and must agree, and the result is exact bigint units.

import { parseLtr } from "./amount.js";
import { ResponseError } from "./errors.js";

/** A JSON object as the services return it. */
export type JsonObject = Readonly<Record<string, unknown>>;

/** `value` as an object, or `ResponseError`. */
export function obj(value: unknown, what: string): JsonObject {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new ResponseError(`${what}: expected an object`);
  }
  return value as JsonObject;
}

/** `value` as an array, or `ResponseError`. */
export function arr(value: unknown, what: string): readonly unknown[] {
  if (!Array.isArray(value)) throw new ResponseError(`${what}: expected a list`);
  return value;
}

export function str(o: JsonObject, key: string, what: string): string {
  const v = o[key];
  if (typeof v !== "string") throw new ResponseError(`${what}: ${key} is not text`);
  return v;
}

/** A string, or `null` when the field is `null` or missing. */
export function optStr(o: JsonObject, key: string, what: string): string | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  if (typeof v !== "string") throw new ResponseError(`${what}: ${key} is not text`);
  return v;
}

export function bool(o: JsonObject, key: string, what: string): boolean {
  const v = o[key];
  if (typeof v !== "boolean") throw new ResponseError(`${what}: ${key} is not true or false`);
  return v;
}

/** True or false, or `null` when the field is `null` or missing. */
export function optBool(o: JsonObject, key: string, what: string): boolean | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  return bool(o, key, what);
}

/** A non-negative safe integer (heights, counts, ids, Unix seconds). */
export function int(o: JsonObject, key: string, what: string): number {
  const v = o[key];
  if (typeof v !== "number" || !Number.isSafeInteger(v) || v < 0) {
    throw new ResponseError(`${what}: ${key} is not a whole number`);
  }
  return v;
}

/** A non-negative safe integer, or `null` when the field is `null` or missing. */
export function optInt(o: JsonObject, key: string, what: string): number | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  return int(o, key, what);
}

/**
 * The amount `key` in units: `<key>_units` (an integer) and `<key>` (a decimal string of LTR), which
 * must agree. A units number beyond 2^53 cannot be read exactly from JSON; the decimal string then
 * disagrees with it and the answer is refused rather than rounded.
 */
export function units(o: JsonObject, key: string, what: string): bigint {
  const n = o[`${key}_units`];
  if (typeof n !== "number" || !Number.isSafeInteger(n) || n < 0) {
    throw new ResponseError(`${what}: ${key}_units is not a whole number of units`);
  }
  const fromUnits = BigInt(n);
  const text = o[key];
  if (text === undefined) return fromUnits;
  if (typeof text !== "string") throw new ResponseError(`${what}: ${key} is not a decimal string`);
  let fromText: bigint;
  try {
    fromText = parseLtr(text);
  } catch (cause) {
    throw new ResponseError(`${what}: ${key} ${JSON.stringify(text)} is not a decimal of LTR`, { cause });
  }
  if (fromText !== fromUnits) {
    throw new ResponseError(`${what}: ${key} (${text}) and ${key}_units (${n}) disagree`);
  }
  return fromUnits;
}

/** An amount, or `null` when neither field is there. */
export function optUnits(o: JsonObject, key: string, what: string): bigint | null {
  if (o[`${key}_units`] === undefined && o[key] === undefined) return null;
  return units(o, key, what);
}

/** A list of strings. */
export function strings(o: JsonObject, key: string, what: string): string[] {
  return arr(o[key], `${what}: ${key}`).map((v, i) => {
    if (typeof v !== "string") throw new ResponseError(`${what}: ${key}[${i}] is not text`);
    return v;
  });
}

/** A 64-hex-digit hash or transaction id. */
export function hash(value: unknown, what: string): string {
  if (typeof value !== "string" || !/^[0-9a-f]{64}$/.test(value)) {
    throw new ResponseError(`${what}: not a 64-digit hex hash`);
  }
  return value;
}

import { GROUP_SEPARATOR as G, NBSP } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { niceCeil } from "./chart";
import { textsFor } from "./i18n/text";
import {
  formatDuration,
  formatHashes,
  formatRate,
  formatSeconds,
  formatTick,
  depthRange,
  formatDay,
  intervalRange,
  ordinal,
  outputTypeName,
  sharePercent,
  trimDecimal,
} from "./insight";

describe("insight formatting", () => {
  it("keeps big hash counts exact", () => {
    expect(formatHashes("1")).toBe("1 hash");
    expect(formatHashes("204")).toBe("204 hashes");
    // Above 2^53: no rounding.
    expect(formatHashes("123456789012345678901234567")).toBe(["123", "456", "789", "012", "345", "678", "901", "234", "567"].join(G) + " hashes");
    expect(formatHashes("not a number")).toBe("0 hashes");
  });

  it("writes a three-place share as an exact per cent, trailing zero dropped", () => {
    expect(sharePercent("0.453")).toBe("45.3");
    expect(sharePercent("0.500")).toBe("50");
    expect(sharePercent("1.000")).toBe("100");
    expect(sharePercent("0.000")).toBe("0");
    expect(sharePercent("0.001")).toBe("0.1");
    expect(sharePercent("0.045")).toBe("4.5");
    expect(sharePercent("0.333")).toBe("33.3");
    expect(sharePercent("0.333", textsFor("de"))).toBe("33,3");
    // Not a share: no number is made up.
    expect(sharePercent("")).toBe("—");
    expect(sharePercent("0.45")).toBe("—");
    expect(sharePercent("abc")).toBe("—");
  });

  it("trims three-place decimals", () => {
    expect(trimDecimal("12.500")).toBe("12.5");
    expect(trimDecimal("3.000")).toBe("3");
    expect(trimDecimal("1234.010")).toBe(`1${G}234.01`);
  });

  it("shows small rates exactly and large ones with prefixes", () => {
    expect(formatRate("0.003")).toBe(`0.003${NBSP}H/s`);
    expect(formatRate("999.500")).toBe(`999.5${NBSP}H/s`);
    expect(formatRate("2500000.000")).toBe(`2.50${NBSP}MH/s`);
  });

  it("formats durations rounded down", () => {
    expect(formatDuration(45)).toBe(`45${NBSP}s`);
    expect(formatDuration(1800)).toBe(`30${NBSP}min`);
    expect(formatDuration(61_800)).toBe(`17.1${NBSP}h`);
    expect(formatDuration(3 * 86400 + 9000)).toBe(`3.1${NBSP}d`);
    expect(formatDuration(-5)).toBe(`0${NBSP}s`);
  });

  it("formats signed intervals and their ranges", () => {
    expect(formatSeconds(-100)).toBe(`−100${NBSP}s`);
    expect(formatSeconds(1140)).toBe(`1${G}140${NBSP}s`);
    expect(intervalRange(null, 0)).toBe(`0${NBSP}s or less`);
    expect(intervalRange(1, 15)).toBe(`1–15${NBSP}s`);
    expect(intervalRange(241, null)).toBe(`over 240${NBSP}s`);
  });

  it("labels axis ticks so close ones differ", () => {
    expect(formatTick(0.0005)).toBe("0.0005");
    expect(formatTick(0.001)).toBe("0.001");
    expect(formatTick(1.5)).toBe("1.5");
    expect(formatTick(2500)).toBe(`2${G}500`);
    expect(formatTick(0)).toBe("0");
  });

  it("names output types", () => {
    expect(outputTypeName("p2pqh", 1)).toBe("P2PQH (one key)");
    expect(outputTypeName("reserved", 5)).toBe("Reserved version 0x05");
    // Versions 0x03 and 0x04 where ADR 0016 is active, and reserved where it is not.
    expect(outputTypeName("p2slh", 3)).toBe("P2SLH (one SLH-DSA key)");
    expect(outputTypeName("p2hyb", 4)).toBe("Hybrid (ML-DSA-65 and SLH-DSA keys)");
    expect(outputTypeName("reserved", 3)).toBe("Reserved version 0x03");
    expect(outputTypeName("data", 0)).toBe("Data carrier");
  });

  it("rounds axis tops to 1, 2 or 5 × 10^k", () => {
    expect(niceCeil(0)).toBe(1);
    expect(niceCeil(98)).toBe(100);
    expect(niceCeil(101)).toBe(200);
    expect(niceCeil(0.003)).toBe(0.005);
    expect(niceCeil(4)).toBe(5);
  });

  it("names reorganisation depth ranges", () => {
    expect(depthRange(1, 1)).toBe("1 block");
    expect(depthRange(3, 3)).toBe("3 blocks");
    expect(depthRange(4, 6)).toBe("4–6 blocks");
    expect(depthRange(101, null)).toBe("101 or more blocks");
    expect(depthRange(1000, 2000)).toBe(`1${G}000–2${G}000 blocks`);
  });

  it("writes ordinals", () => {
    expect([1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 33, 111].map((n) => ordinal(n))).toEqual([
      "1st",
      "2nd",
      "3rd",
      "4th",
      "11th",
      "12th",
      "13th",
      "21st",
      "22nd",
      "23rd",
      "33rd",
      "111th",
    ]);
  });

  it("gives an estimated date as a day, in UTC", () => {
    expect(formatDay(0)).toBe("1970-01-01");
    expect(formatDay(86_399)).toBe("1970-01-01");
    expect(formatDay(1_900_000_000)).toBe("2030-03-17");
  });
});

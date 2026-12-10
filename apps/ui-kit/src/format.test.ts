import { describe, expect, it } from "vitest";
import {
  amountParts,
  digitGroups,
  elideHash,
  formatAge,
  formatAmount,
  formatBytes,
  formatCoins,
  formatConfirmedBy,
  formatDate,
  formatDelta,
  formatFeeRate,
  formatHashrate,
  formatInterval,
  formatNumber,
  formatRange,
  formatTime,
  formatWhen,
  formatWork,
  fractionGroups,
  groupDigits,
  hashGroups,
  NBSP,
  networkLabel,
  networkName,
  withNetworkNames,
  shortHash,
  superscript,
  WORD_JOINER,
  workExponent,
} from "./format";

/** Write expectations with ordinary spaces where the output has no-break spaces; `_` marks a space that
 * stays an ordinary one. */
const nb = (s: string) => s.replaceAll(" ", NBSP).replaceAll("_", " ");

describe("amounts are exact", () => {
  it("formats whole and fractional coins, grouping the whole coins with no-break spaces", () => {
    expect(formatCoins(0)).toBe("0");
    expect(formatCoins(1)).toBe("0.00000001");
    expect(formatCoins(150_000_000)).toBe("1.5");
    expect(formatCoins(5_000_000_000)).toBe("50");
    expect(formatCoins(5_000_000_000, 2)).toBe("50.00");
    expect(formatCoins(2_100_000_000_000_000n)).toBe(nb("21 000 000"));
    expect(formatCoins(2_099_999_999_999_999)).toBe(nb("20 999 999.99999999"));
    expect(formatCoins(495_000_015_711)).toBe(nb("4 950.00015711"));
  });
  it("never rounds", () => {
    // 0.1 + 0.2 in floating point is 0.30000000000000004; in units it is exact.
    expect(formatCoins(10_000_000 + 20_000_000)).toBe("0.3");
    expect(formatCoins(Number.MAX_SAFE_INTEGER)).toBe(nb("90 071 992.54740991"));
  });
  it("refuses fractional units", () => {
    expect(() => formatCoins(1.5)).toThrow(RangeError);
  });
  it("signs and tickers, the ticker joined by a no-break space", () => {
    expect(formatAmount(150_000_000)).toBe(nb("1.5 LTR"));
    expect(formatDelta(150_000_000)).toBe("+1.5");
    expect(formatDelta(-25_000_000)).toBe("−0.25");
    expect(formatDelta(0)).toBe("0");
    expect(formatNumber(-1234567)).toBe(nb("−1 234 567"));
    expect(formatNumber(999)).toBe("999");
  });
});

describe("digit groups (ISO 80000)", () => {
  it("groups in threes on both sides of the point", () => {
    expect(digitGroups("4950")).toEqual(["4", "950"]);
    expect(digitGroups("123")).toEqual(["123"]);
    expect(digitGroups("1234567")).toEqual(["1", "234", "567"]);
    expect(fractionGroups("00015711")).toEqual(["000", "157", "11"]);
    expect(fractionGroups("")).toEqual([]);
    expect(groupDigits("1234567", ",")).toBe("1,234,567");
  });
  it("takes an amount apart for <Amount>, ledger and prose", () => {
    expect(amountParts(495_000_015_711, { decimals: "ledger" })).toEqual({
      sign: "",
      whole: ["4", "950"],
      fraction: ["000", "157", "11"],
      plain: "4950.00015711",
    });
    expect(amountParts(1_250_000_000)).toEqual({ sign: "", whole: ["12"], fraction: ["5"], plain: "12.5" });
    expect(amountParts(1_250_000_000, { decimals: "ledger" }).fraction).toEqual(["500", "000", "00"]);
    expect(amountParts(-50_000_000, { signed: true })).toEqual({ sign: "−", whole: ["0"], fraction: ["5"], plain: "-0.5" });
    expect(amountParts(50_000_000, { signed: true }).sign).toBe("+");
    expect(amountParts(0, { signed: true }).sign).toBe("");
    expect(amountParts(5_000_000_000, { minDecimals: 2 }).fraction).toEqual(["00"]);
  });
});

describe("other formats", () => {
  it("fee rates from thousandths", () => {
    expect(formatFeeRate(12_345)).toBe(nb("12.345 unit/vB"));
    expect(formatFeeRate(1_000)).toBe(nb("1 unit/vB"));
    expect(formatFeeRate(1_500_000)).toBe(nb("1 500 unit/vB"));
  });
  it("hash rates with three significant figures", () => {
    expect(formatHashrate(950)).toBe(nb("950 H/s"));
    expect(formatHashrate(11)).toBe(nb("11.0 H/s"));
    expect(formatHashrate(0.5)).toBe(nb("0.500 H/s"));
    expect(formatHashrate(0)).toBe(nb("0 H/s"));
    expect(formatHashrate(18_550_000)).toBe(nb("18.6 MH/s"));
    expect(formatHashrate(1_234_567)).toBe(nb("1.23 MH/s"));
    expect(formatHashrate(204e12)).toBe(nb("204 TH/s"));
    // 999 950 rounds to 1 000 k: it carries to the next prefix.
    expect(formatHashrate(999_950)).toBe(nb("1.00 MH/s"));
  });
  it("bytes stay whole below a kilobyte", () => {
    expect(formatBytes(812)).toBe(nb("812 B"));
    expect(formatBytes(1250)).toBe(nb("1.25 kB"));
  });
  it("times: exact, a date, relative under a day", () => {
    expect(formatTime(1_796_428_800)).toBe("2026-12-05 00:00:00 UTC");
    expect(formatDate(1_796_661_720)).toBe(nb("7 Dec 2026,_16:42 UTC"));
    expect(formatAge(100, 102)).toBe("just now");
    expect(formatAge(100, 142)).toBe(nb("42 s_ago"));
    expect(formatAge(0, 180)).toBe(nb("3 min_ago"));
    expect(formatAge(0, 3 * 3600 + 5)).toBe(nb("3 h_ago"));
    expect(formatAge(0, 2 * 86400)).toBe(nb("2 d_ago"));
    expect(formatWhen(1_796_661_720 - 180, 1_796_661_720)).toBe(nb("3 min_ago"));
    expect(formatWhen(1_796_661_720, 1_796_661_720 + 2 * 86400)).toBe(nb("7 Dec 2026,_16:42 UTC"));
    expect(formatInterval(61.27)).toBe(nb("61.3 s"));
    expect(formatInterval(-4)).toBe(nb("−4.0 s"));
  });
  it("confirmations in network work, never 'final'", () => {
    expect(formatConfirmedBy(840)).toBe(nb("Confirmed_by_14 min_of_network_work"));
    expect(formatConfirmedBy(45)).toBe(nb("Confirmed_by_45 s_of_network_work"));
    expect(formatConfirmedBy(3 * 3600)).toBe(nb("Confirmed_by_3 h_of_network_work"));
  });
  it("difficulty as work per block", () => {
    expect(workExponent(16_777_216)).toBe(24);
    expect(workExponent(18_000_000)).toBe(24.1);
    expect(workExponent("18446744073709551616")).toBe(64);
    expect(workExponent(2n ** 80n * 3n)).toBe(81.6);
    expect(workExponent(0)).toBe(0);
    expect(superscript(24.1)).toBe("²⁴·¹");
    expect(superscript(24)).toBe("²⁴");
    expect(formatWork(18_000_000)).toBe(nb("≈ 2²⁴·¹_hashes_per_block"));
    expect(formatWork(18_000_000, 1)).toBe(nb("≈ 2²⁴·¹_hashes_per_block_(× 1.00_since_genesis)"));
  });
  it("hashes", () => {
    const h = "0000000a11fa95f3541f7b48566f64954b4a5ccfa77d9f45d8245bd68e02a6c7";
    expect(shortHash(h)).toBe("0000000a…8e02a6c7");
    expect(shortHash("abc")).toBe("abc");
    expect(elideHash(h)).toBe(nb("0000000a … 8e02a6c7"));
    expect(elideHash("abcdef")).toBe("abcdef");
    expect(hashGroups(h)).toHaveLength(8);
    expect(hashGroups("ltr1qabcdefgh", 4)).toEqual(["ltr1", "qabc", "defg", "h"]);
  });
});

describe("ranges stay on one line (D4 K7)", () => {
  it("joins the en dash to both ends with word joiners, and the unit with a no-break space", () => {
    expect(formatRange(1, 5)).toBe(`1${WORD_JOINER}\u2013${WORD_JOINER}5`);
    expect(formatRange(35, 59, "min")).toBe(`35${WORD_JOINER}\u2013${WORD_JOINER}59${NBSP}min`);
    expect(formatRange("1", "5").replaceAll(WORD_JOINER, "")).toBe("1\u20135");
  });
  it("groups numbers as formatNumber does", () => {
    expect(formatRange(1000, 21_000_000n)).toBe(`1${NBSP}000${WORD_JOINER}\u2013${WORD_JOINER}21${NBSP}000${NBSP}000`);
  });
  it("has no ordinary space or hyphen a line could break at", () => {
    expect(formatRange(12, 18, "blocks")).not.toMatch(/[ -]/);
  });
});

describe("network names", () => {
  it("shows the public test network (identifier devnet) as Testnet, and every other by its name", () => {
    expect(networkLabel("devnet")).toBe("Testnet");
    expect(networkLabel("testnet")).toBe("Testnet");
    expect(networkLabel("regtest")).toBe("Regtest");
    expect(networkLabel("main")).toBe("Main");
    expect(networkLabel("signet")).toBe("Signet");
  });
  it("writes the same names in lower case in a sentence", () => {
    expect(networkName("devnet")).toBe("testnet");
    expect(networkName("regtest")).toBe("regtest");
    expect(networkName("main")).toBe("main");
  });
  it("writes the test network's name in a service's message, and leaves other words alone", () => {
    expect(withNetworkNames("address is for main, expected devnet")).toBe("address is for main, expected testnet");
    expect(withNetworkNames("not a devnet address")).toBe("not a testnet address");
    expect(withNetworkNames("devnets and mydevnet stay")).toBe("devnets and mydevnet stay");
  });
});

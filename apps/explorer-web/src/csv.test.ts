import { describe, expect, it } from "vitest";
import { csvField, csvFileName, type HistoryRow, historyCsv, isoUtc, plainCoins } from "./csv";

const row = (over: Partial<HistoryRow> = {}): HistoryRow => ({
  txid: "ab".repeat(32),
  height: 12,
  time: 1_781_170_200,
  received: 150_000_000,
  sent: 0,
  ...over,
});

describe("plainCoins", () => {
  it("always has 8 fraction digits, a plain point and no grouping", () => {
    expect(plainCoins(0)).toBe("0.00000000");
    expect(plainCoins(1)).toBe("0.00000001");
    expect(plainCoins(150_000_000)).toBe("1.50000000");
    expect(plainCoins(123_456_789_012_345n)).toBe("1234567.89012345");
  });
  it("keeps the sign of a negative amount", () => {
    expect(plainCoins(-1)).toBe("-0.00000001");
    expect(plainCoins(-250_000_000)).toBe("-2.50000000");
  });
});

describe("isoUtc", () => {
  it("is ISO 8601 in UTC with no fractions", () => {
    expect(isoUtc(Date.UTC(2026, 11, 11, 9, 30, 0) / 1000)).toBe("2026-12-11T09:30:00Z");
    expect(isoUtc(0)).toBe("1970-01-01T00:00:00Z");
  });
  it("is empty for a time that is not a date", () => {
    expect(isoUtc(Number.NaN)).toBe("");
  });
});

describe("csvField", () => {
  it("leaves plain text alone", () => {
    expect(csvField("abc123")).toBe("abc123");
  });
  it("quotes a field with a comma, a quote or a line break, doubling quotes", () => {
    expect(csvField("a,b")).toBe('"a,b"');
    expect(csvField('say "hi"')).toBe('"say ""hi"""');
    expect(csvField("a\nb")).toBe('"a\nb"');
    expect(csvField("a\rb")).toBe('"a\rb"');
  });
  it("puts a single quote before text a spreadsheet would read as a formula", () => {
    expect(csvField("=1+1")).toBe("'=1+1");
    expect(csvField("+cmd")).toBe("'+cmd");
    expect(csvField("-cmd")).toBe("'-cmd");
    expect(csvField("@sum")).toBe("'@sum");
    expect(csvField("\tx")).toBe("'\tx");
  });
  it("guards before it quotes", () => {
    expect(csvField('=HYPERLINK("x","y")')).toBe('"\'=HYPERLINK(""x"",""y"")"');
  });
  it("leaves numbers alone, a negative one too", () => {
    expect(csvField("-1.50000000")).toBe("-1.50000000");
    expect(csvField("0.00000001")).toBe("0.00000001");
    expect(csvField("-5")).toBe("-5");
  });
});

describe("historyCsv", () => {
  it("starts with the header row and ends every line with CRLF", () => {
    const text = historyCsv([row()]);
    expect(text.startsWith("txid,block_height,time_utc,received,sent,net\r\n")).toBe(true);
    expect(text.endsWith("\r\n")).toBe(true);
    expect(text.replaceAll("\r\n", "").includes("\n")).toBe(false);
    expect(text.split("\r\n")).toHaveLength(3);
  });
  it("has only the header for no rows", () => {
    expect(historyCsv([])).toBe("txid,block_height,time_utc,received,sent,net\r\n");
  });
  it("writes a received transaction: ISO time, decimal amounts, net", () => {
    const [, line] = historyCsv([row({ time: Date.UTC(2026, 11, 11, 9, 30, 0) / 1000 })]).split("\r\n");
    expect(line).toBe(`${"ab".repeat(32)},12,2026-12-11T09:30:00Z,1.50000000,0.00000000,1.50000000`);
  });
  it("writes a negative net as a plain number, with no quote in front", () => {
    const [, line] = historyCsv([row({ received: 100_000_000, sent: 350_000_000 })]).split("\r\n");
    expect(line?.endsWith(",1.00000000,3.50000000,-2.50000000")).toBe(true);
  });
  it("keeps the rows in the order given", () => {
    const rows = [row({ height: 30, txid: "c".repeat(64) }), row({ height: 20, txid: "b".repeat(64) }), row({ height: 10, txid: "a".repeat(64) })];
    const lines = historyCsv(rows).split("\r\n").slice(1, 4);
    expect(lines.map((l) => l.split(",")[1])).toEqual(["30", "20", "10"]);
  });
  it("guards a txid that is not a plain number and quotes one with a comma", () => {
    const text = historyCsv([row({ txid: "=evil" }), row({ txid: "a,b" })]);
    const lines = text.split("\r\n");
    expect(lines[1]?.startsWith("'=evil,")).toBe(true);
    expect(lines[2]?.startsWith('"a,b",')).toBe(true);
  });
  it("never lets the locale into a number", () => {
    const text = historyCsv([row({ received: 123_456_789_012 })]);
    expect(text).toContain(",1234.56789012,");
  });
});

describe("csvFileName", () => {
  it("is lataris-<address>.csv", () => {
    expect(csvFileName("lt1qabc")).toBe("lataris-lt1qabc.csv");
  });
  it("drops anything that is not part of an address", () => {
    expect(csvFileName("lt1/../x y")).toBe("lataris-lt1..xy.csv");
  });
});

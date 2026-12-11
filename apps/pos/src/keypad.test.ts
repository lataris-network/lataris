import { describe, expect, it } from "vitest";
import { GROUP_DECIMALS } from "@ltr/ui-kit";
import { chargeable, type Key, keyFor, press, typedParts } from "./keypad";

const type = (keys: string, start = "") =>
  [...keys].reduce((t, k) => press(t, (k === "<" ? "back" : k) as Key), start);

describe("amount keypad", () => {
  it("builds a decimal of LTR, key by key", () => {
    expect(type("12.5")).toBe("12.5");
    expect(type(".5")).toBe("0.5");
    expect(type("007")).toBe("7");
    expect(type("1..2")).toBe("1.2");
    expect(type("12<3")).toBe("13");
    expect(press("12", "clear")).toBe("");
    expect(press("", "back")).toBe("");
  });

  it("refuses a 9th decimal and a 10th integer digit", () => {
    expect(type("0.123456789")).toBe("0.12345678");
    expect(type("1234567890")).toBe("123456789");
  });

  it("charges exact units, at least the dust limit", () => {
    expect(chargeable("1.5")).toEqual({ ok: true, units: 150_000_000n });
    expect(chargeable("5.")).toEqual({ ok: true, units: 500_000_000n });
    expect(chargeable("0.00005")).toEqual({ ok: true, units: 5_000n });
    expect(chargeable("0.00004999")).toEqual({ ok: false, why: { limit: "min", units: 5_000n } });
    expect(chargeable("")).toEqual({ ok: false, why: null });
    expect(chargeable("0.000")).toEqual({ ok: false, why: null });
    const max = chargeable("21000000.00000001");
    expect(max.ok).toBe(false);
    // 0.1 + 0.2 is not 0.3 in floating point; typed amounts never pass through one.
    expect(chargeable("0.3")).toEqual({ ok: true, units: 30_000_000n });
  });

  it("maps keyboard keys", () => {
    expect(keyFor({ key: "7" })).toBe("7");
    // The decimal mark is the language's own: "," is not a key in English, "." is not one in German.
    expect(keyFor({ key: "," })).toBeNull();
    expect(keyFor({ key: "." })).toBe(".");
    expect(keyFor({ key: "," }, ",")).toBe(".");
    expect(keyFor({ key: "." }, ",")).toBeNull();
    expect(keyFor({ key: ",", code: "NumpadDecimal" })).toBe(".");
    expect(keyFor({ key: ".", code: "NumpadDecimal" }, ",")).toBe(".");
    expect(keyFor({ key: "Backspace" })).toBe("back");
    expect(keyFor({ key: "Escape" })).toBe("clear");
    expect(keyFor({ key: "a" })).toBeNull();
    expect(keyFor({ key: "1", ctrlKey: true })).toBeNull();
  });

  it("takes the typed text apart for the figure without changing the amount", () => {
    expect(typedParts("")).toEqual({ whole: ["0"], point: false, fraction: [] });
    expect(typedParts("123")).toEqual({ whole: ["123"], point: false, fraction: [] });
    expect(typedParts("0.")).toEqual({ whole: ["0"], point: true, fraction: [] });
    const p = typedParts("1234567.12345");
    expect(p.whole).toEqual(["1", "234", "567"]);
    expect(p.fraction).toEqual(GROUP_DECIMALS ? ["123", "45"] : ["12345"]);
    // Nothing is added or lost: the groups are the typed digits.
    expect(`${p.whole.join("")}.${p.fraction.join("")}`).toBe("1234567.12345");
  });
});

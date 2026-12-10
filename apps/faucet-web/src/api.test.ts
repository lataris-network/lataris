import { describe, expect, it } from "vitest";
import { askingMore, formatWait } from "./api";

describe("formatWait", () => {
  it("speaks in seconds, minutes and hours", () => {
    expect(formatWait(0)).toBe("0 s");
    expect(formatWait(59)).toBe("59 s");
    expect(formatWait(60)).toBe("1 min");
    expect(formatWait(61)).toBe("2 min");
    expect(formatWait(3600)).toBe("1 h");
    expect(formatWait(86_400 - 10)).toBe("24 h");
    expect(formatWait(5400)).toBe("1 h 30 min");
  });
});

describe("askingMore", () => {
  it("is true only while the difficulty is above the base", () => {
    expect(askingMore({ pow_bits: 22, pow_bits_base: 22 })).toBe(false);
    expect(askingMore({ pow_bits: 24, pow_bits_base: 22 })).toBe(true);
    // A faucet that does not say its base: never claimed to be busier.
    expect(askingMore({ pow_bits: 24 } as { pow_bits: number; pow_bits_base: number })).toBe(false);
  });
});

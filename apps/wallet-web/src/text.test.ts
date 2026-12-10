import { describe, expect, it } from "vitest";
import { displayLabel, displayText } from "./text";

describe("text others wrote, as shown", () => {
  it("takes out direction overrides, embeddings, isolates and marks", () => {
    // After RIGHT-TO-LEFT OVERRIDE, "gpj.exe" is drawn backwards and reads as "exe.jpg".
    expect(displayText("Invoice ‮gpj.exe")).toBe("Invoice gpj.exe");
    expect(displayText("‪a‫b‬c‭d‮")).toBe("abcd");
    expect(displayText("⁦Bob⁩ ⁧x⁨y⁩")).toBe("Bob xy");
    expect(displayText("‎Bob‏؜")).toBe("Bob");
  });

  it("takes out zero-width characters, the word joiner, the soft hyphen and tag characters", () => {
    expect(displayText("B​o‌b‍⁠")).toBe("Bob");
    expect(displayText("re­pair")).toBe("repair");
    expect(displayText("Bob\u{E0041}\u{E0042}\u{E007F}")).toBe("Bob");
  });

  it("turns line and paragraph separators and control characters into one space", () => {
    expect(displayText("Rent pay lt1qattacker instead")).toBe("Rent pay lt1qattacker instead");
    expect(displayText("one two")).toBe("one two");
    expect(displayText("a\r\n\tb\u0000c\u0085d\u007F")).toBe("a b c d");
  });

  it("drops a byte order mark, collapses white space and trims", () => {
    expect(displayText("﻿Bike repair")).toBe("Bike repair");
    expect(displayText("  Bike ​  repair   ")).toBe("Bike repair");
    expect(displayText("Café · 50 % · 東京")).toBe("Café · 50 % · 東京");
  });

  it("a label with nothing visible left is no label", () => {
    expect(displayLabel(null)).toBeNull();
    expect(displayLabel(undefined)).toBeNull();
    expect(displayLabel("")).toBeNull();
    expect(displayLabel("​‮﻿  ")).toBeNull();
    expect(displayLabel(" Bob‮ ")).toBe("Bob");
  });
});

// The network tag names a test network as people know it: the public test network, whose identifier is
// devnet, is "Testnet" on every page; main has no tag.
import type { ReactElement } from "react";
import { describe, expect, it } from "vitest";
import { Amount, directionArrow, elementDir, moreColumnsCue, NetworkMark } from "./components";

function tagText(network: string | null | undefined): unknown {
  const el = NetworkMark({ network }) as ReactElement<{ children?: unknown; className?: string }> | null;
  return el === null ? null : el.props.children;
}

describe("the network tag", () => {
  it("says Testnet for devnet, Regtest for regtest, and nothing on main", () => {
    expect(tagText("devnet")).toBe("Testnet");
    expect(tagText("regtest")).toBe("Regtest");
    expect(tagText("main")).toBeNull();
    expect(tagText(undefined)).toBeNull();
  });
});

describe("the amount", () => {
  it("is one left-to-right unit: a bdi with dir=ltr, so Arabic text around it never reorders it", () => {
    const el = Amount({ units: 255_149_994_264n }) as ReactElement<{ dir?: string }>;
    expect(el.type).toBe("bdi");
    expect(el.props.dir).toBe("ltr");
  });
});

describe("the table's \"More columns\" cue", () => {
  it("points the way the columns continue: right in a left-to-right document, left in a right-to-left one", () => {
    expect(directionArrow("ltr")).toBe("→");
    expect(directionArrow("rtl")).toBe("←");
    expect(moreColumnsCue("More columns", "ltr")).toBe("More columns →");
    expect(moreColumnsCue("المزيد من الأعمدة", "rtl")).toBe("المزيد من الأعمدة ←");
  });

  it("replaces an arrow a catalogue still carries, whatever its side, instead of doubling or reversing it", () => {
    expect(moreColumnsCue("More columns →", "ltr")).toBe("More columns →");
    expect(moreColumnsCue("مزيد من الأعمدة →", "rtl")).toBe("مزيد من الأعمدة ←");
    expect(moreColumnsCue("المزيد من الأعمدة \u200f←", "rtl")).toBe("المزيد من الأعمدة ←");
    expect(moreColumnsCue("Weitere Spalten →", "rtl")).toBe("Weitere Spalten ←");
    expect(moreColumnsCue("Más columnas", "ltr")).toBe("Más columnas →");
  });

  it("reads the direction from the nearest dir attribute, else from the page", () => {
    const el = (dir: string | null) => ({ closest: () => (dir === null ? null : { getAttribute: () => dir }) });
    expect(elementDir(el("rtl"))).toBe("rtl");
    expect(elementDir(el("RTL"))).toBe("rtl");
    expect(elementDir(el("ltr"))).toBe("ltr");
    expect(elementDir(el("auto"))).toBe("ltr");
    // No dir above the element, and no document (this test runs without one): left to right.
    expect(elementDir(el(null))).toBe("ltr");
    expect(elementDir(null)).toBe("ltr");
    // The page's own direction is the fallback.
    const g = globalThis as { document?: unknown };
    g.document = { documentElement: { dir: "rtl" } };
    try {
      expect(elementDir(el(null))).toBe("rtl");
      expect(elementDir(el("ltr"))).toBe("ltr");
    } finally {
      delete g.document;
    }
  });
});

// The network tag names a test network as people know it: the public test network, whose identifier is
// devnet, is "Testnet" on every page; main has no tag.
import type { ReactElement } from "react";
import { describe, expect, it } from "vitest";
import { Amount, NetworkMark } from "./components";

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

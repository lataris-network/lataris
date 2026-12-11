// Address vectors from crates/ltr-primitives/src/address.rs, re-derived with the independent
// BIP350 reference (scripts/vectors/bech32m_ref.py): vectors/wal8.json.

import { describe, expect, it } from "vitest";
import { type AddressKind, encodeAddress, isValidAddress, parseAddress } from "./address.js";
import { AddressError } from "./errors.js";
import type { Network } from "./network.js";
import { WAL8 } from "./test-util.js";

const hex = (b: Uint8Array) => [...b].map((x) => x.toString(16).padStart(2, "0")).join("");
const fromHex = (h: string) => Uint8Array.from(h.match(/../g) ?? [], (x) => Number.parseInt(x, 16));

describe("addresses (SPEC [ADDR-1])", () => {
  it("parses and encodes the reference vectors", () => {
    for (const v of WAL8.address_vectors.valid) {
      const opts = { activeVersions: v.active_versions ?? [] };
      const a = parseAddress(v.address, undefined, opts);
      expect(a.network).toBe(v.network);
      expect(a.kind).toBe(v.kind);
      expect(hex(a.program)).toBe(v.program);
      expect(encodeAddress(v.network as Network, v.kind as AddressKind, fromHex(v.program))).toBe(v.address);
      expect(parseAddress(v.address.toUpperCase(), undefined, opts).address).toBe(v.address);
      expect(isValidAddress(v.address, v.network as Network, opts)).toBe(true);
    }
  });

  it("refuses the invalid vectors with the expected reason", () => {
    for (const v of WAL8.address_vectors.invalid) {
      let reason: string | undefined;
      try {
        parseAddress(v.address, undefined, { activeVersions: v.active_versions ?? [] });
      } catch (e) {
        expect(e).toBeInstanceOf(AddressError);
        reason = (e as AddressError).reason;
      }
      expect(reason, `${v.address} (${v.why})`).toBe(v.reason);
    }
  });

  it("accepts savings addresses only when the caller says they are active (ADR 0020)", () => {
    const savings = WAL8.address_vectors.valid.filter((v) => v.active_versions !== undefined);
    expect(savings.length).toBeGreaterThanOrEqual(4);
    for (const v of savings) {
      // The default refuses versions 3 and 4, and so does a list naming only the other one.
      for (const opts of [undefined, { activeVersions: [] }, { activeVersions: [1, 2] }]) {
        try {
          parseAddress(v.address, v.network as Network, opts);
          expect.unreachable(v.address);
        } catch (e) {
          expect((e as AddressError).reason).toBe("inactive");
        }
      }
      expect(isValidAddress(v.address, v.network as Network)).toBe(false);
      const other = v.kind === "p2slh" ? 4 : 3;
      expect(isValidAddress(v.address, v.network as Network, { activeVersions: [other] })).toBe(false);
      expect(isValidAddress(v.address, v.network as Network, { activeVersions: [1, 2, 3, 4] })).toBe(true);
    }
    // A list naming a version without an address form is a programming error, refused.
    for (const bad of [0, 6, 255]) {
      expect(() => parseAddress(WAL8.addresses.A, undefined, { activeVersions: [bad] })).toThrow(AddressError);
    }
  });

  it("accepts a policy-tree address (version 5) only when the caller says it is active (ADR 0019)", () => {
    const tree = WAL8.policy_tree_vectors;
    expect(tree.valid.length).toBeGreaterThanOrEqual(3);
    for (const v of tree.valid) {
      const a = parseAddress(v.address, v.network as Network, { activeVersions: v.active_versions });
      expect([a.kind, a.network, hex(a.program)]).toEqual(["p2pt", v.network, v.program]);
      expect(encodeAddress(v.network as Network, "p2pt", fromHex(v.program))).toBe(v.address);
      // Without the caller's word, and with only the savings versions, it is an unsupported version.
      for (const opts of [undefined, { activeVersions: [] }, { activeVersions: [3, 4] }]) {
        try {
          parseAddress(v.address, v.network as Network, opts);
          expect.unreachable(v.address);
        } catch (e) {
          expect((e as AddressError).reason).toBe("version");
        }
      }
      expect(isValidAddress(v.address, v.network as Network, { activeVersions: [1, 2, 3, 4, 5] })).toBe(true);
    }
    for (const v of tree.invalid) {
      let reason: string | undefined;
      try {
        parseAddress(v.address, undefined, { activeVersions: v.active_versions ?? [] });
      } catch (e) {
        reason = (e as AddressError).reason;
      }
      expect(reason, `${v.address} (${v.why})`).toBe(v.reason);
    }
  });

  it("refuses an address for another network, saying which", () => {
    try {
      parseAddress(WAL8.addresses.MAIN, "regtest");
      expect.unreachable();
    } catch (e) {
      expect(e).toBeInstanceOf(AddressError);
      const err = e as AddressError;
      expect([err.reason, err.expected, err.found]).toEqual(["network", "regtest", "main"]);
    }
    expect(isValidAddress(WAL8.addresses.A, "main")).toBe(false);
  });

  it("takes the text as it is: no trimming, nothing outside ASCII", () => {
    expect(isValidAddress(` ${WAL8.addresses.A}`, "regtest")).toBe(false);
    expect(isValidAddress(`${WAL8.addresses.A}\n`, "regtest")).toBe(false);
    expect(isValidAddress(WAL8.addresses.A.replace("q", "ԛ"), "regtest")).toBe(false);
    expect(isValidAddress("x".repeat(91), "regtest")).toBe(false);
  });

  it("only encodes 32-byte programs", () => {
    expect(() => encodeAddress("main", "p2pqh", new Uint8Array(20))).toThrow(AddressError);
  });
});

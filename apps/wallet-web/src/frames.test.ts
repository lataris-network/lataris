import { describe, expect, it } from "vitest";
import { base32Decode, FrameCollector, framesIn, MAX_FRAME_BYTES, MAX_FRAMES, MAX_TRANSPORT_BYTES, parseFrame } from "./frames";

// The same vector is in crates/ltr-wallet/src/frames.rs (`the_shared_vector`).
const VECTOR = ["LTRP/1/3/78C05E60/JRQXIYLSNFZSA", "LTRP/2/3/78C05E60/KBJUYVBAMZZGC", "LTRP/3/3/78C05E60/NVSXG"];

describe("PSLT frames", () => {
  it("reads the shared vector in any order, copies ignored", () => {
    const c = new FrameCollector();
    expect(c.add(VECTOR[2] ?? "")).toBe("new");
    expect(c.add(VECTOR[0] ?? "")).toBe("new");
    expect(c.add(VECTOR[2] ?? "")).toBe("duplicate");
    expect([c.read, c.total, c.missing(), c.complete()]).toEqual([2, 3, [2], false]);
    expect(c.bytes()).toBeNull();
    expect(c.add(`  ${VECTOR[1]}\n`)).toBe("new");
    expect(c.complete()).toBe(true);
    expect(c.frames()).toEqual(VECTOR);
    expect(new TextDecoder().decode(c.bytes() ?? new Uint8Array())).toBe("Lataris PSLT frames");
  });

  it("refuses frames of another payment and changed copies, keeping what was read", () => {
    const c = new FrameCollector();
    c.add(VECTOR[0] ?? "");
    expect(() => c.add("LTRP/2/3/00000000/KBJUYVBAMZZGC")).toThrow("another payment");
    expect(() => c.add("LTRP/2/4/78C05E60/KBJUYVBAMZZGC")).toThrow("another payment");
    expect(() => c.add("LTRP/1/3/78C05E60/JRQXIYLSNFZSB")).toThrow();
    expect(() => c.add("LTRP/1/3/78C05E60/KBJUYVBAMZZGC")).toThrow("differs from an earlier copy");
    expect([c.read, c.total]).toEqual([1, 3]);
  });

  it("refuses malformed frames as the wallet does", () => {
    for (const f of [
      "",
      "LTRP/1/1/2A2C1A9A",
      "LTRQ/1/1/2A2C1A9A/MY",
      "LTRP/0/1/2A2C1A9A/MY",
      "LTRP/2/1/2A2C1A9A/MY",
      "LTRP/01/2/2A2C1A9A/MY",
      "LTRP/1/+1/2A2C1A9A/MY",
      "LTRP/1/4097/2A2C1A9A/MY",
      "LTRP/1/1/2a2c1a9a/MY",
      "LTRP/1/1/2A2C1A9/MY",
      "LTRP/1/1/2A2C1A9A/",
      "LTRP/1/1/2A2C1A9A/my",
      "LTRP/1/1/2A2C1A9A/MZ",
      "LTRP/1/1/2A2C1A9A/MY/X",
    ]) {
      expect("error" in parseFrame(f), f).toBe(true);
    }
    expect(parseFrame("LTRP/1/1/2A2C1A9A/MY")).toEqual({ seq: 1, total: 1, checksum: "2A2C1A9A", payload: "MY" });
  });

  it("decodes base32 strictly (RFC 4648 vectors)", () => {
    const text = (s: string) => new TextDecoder().decode(base32Decode(s) ?? new Uint8Array([0]));
    expect(text("MZXW6YTBOI")).toBe("foobar");
    expect(text("MY")).toBe("f");
    for (const bad of ["M", "MZX", "MZXW6Y", "MZ", "mzxq", "MZ=Q"]) expect(base32Decode(bad), bad).toBeNull();
  });

  it("holds at most 1 MiB of payload, as the wallet does", () => {
    // 419 frames of 2,500 bytes, then 1,076 bytes: exactly 1 MiB (1,048,576 bytes).
    const frame = (seq: number, bytes: number) =>
      `LTRP/${seq}/${MAX_FRAMES}/0123ABCD/${"A".repeat(Math.ceil((bytes * 8) / 5))}`;
    const fill = () => {
      const c = new FrameCollector();
      for (let i = 1; i <= 419; i++) c.add(frame(i, MAX_FRAME_BYTES));
      return c;
    };
    const exact = fill();
    expect(exact.add(frame(420, 1076))).toBe("new");
    expect(exact.read).toBe(420);
    const over = fill();
    expect(() => over.add(frame(420, 1077))).toThrow("at most 1 MiB");
    expect(over.read).toBe(419);
    expect(MAX_TRANSPORT_BYTES).toBe(1_048_576);
  });

  it("finds frames in pasted text", () => {
    expect(framesIn(`${VECTOR[1]}\n\n${VECTOR[0]} ${VECTOR[2]}\n`)).toEqual([VECTOR[1], VECTOR[0], VECTOR[2]]);
    expect(framesIn("cHNsdP8C…")).toBeNull();
    expect(framesIn("   ")).toBeNull();
  });
});

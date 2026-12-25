// The offline signer's page logic (src/signer.ts): the review a signer shows before it signs (docs/SIGNER.md,
// section 6), its delays, exact amounts, the export's batches, the app's calls, and the LTRW frames of a watch-only
// export (src/frames.ts).
import { readFileSync } from "node:fs";
import { formatNumber } from "@ltr/ui-kit";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, type Decoded } from "./api";
import { FrameCollector, framesIn, WATCH_FRAME_PREFIX } from "./frames";
import { en } from "./i18n/en";
import { refusalText } from "./pages/Signer";
import { t } from "./i18n/t";
import {
  appError,
  batchSizes,
  batchStarts,
  type DecodedOutput,
  exportFromPhone,
  fixed8,
  PHONE_SIGNER_OFFERED,
  RESTORE_WINDOW,
  relativeLock,
  sameJudgement,
  signerBridge,
  signerReview,
  signOnPhone,
  timeLock,
  type WatchExport,
} from "./signer";

const out = (amount_units: number, mine: DecodedOutput["mine"], extra: Partial<DecodedOutput> = {}): DecodedOutput => ({
  address: "rlt1qexample",
  role: "payment",
  kind: "p2pqh",
  amount: fixed8(amount_units),
  amount_units,
  mine,
  ...extra,
});

const decoded = (outputs: DecodedOutput[], extra: Partial<Decoded> = {}): Decoded => ({
  network_matches: true,
  txid: "00".repeat(32),
  complete: false,
  version: 2,
  lock_time: 0,
  inputs: [{ address: "rlt1qin", signed: false, mine: true, sequence: 0xffff_fffd, amount: "1.00000000", amount_units: 100_000_000 }],
  outputs,
  fee: "0.00010000",
  fee_units: 10_000,
  fee_rate: 2,
  warnings: [],
  refusal: null,
  ...extra,
});

describe("the signer's review", () => {
  it("lists what leaves the wallet, its own change and receive outputs and data, with exact sums", () => {
    const d = decoded([
      out(60_000_000, null),
      out(10_000_000, null, { kind: "p2pqms" }),
      out(29_990_000, "change", { role: "change" }),
      out(1, "receive"),
      out(0, null, { kind: "data", address: null, data: "6120736d616c6c206e6f7465" }),
    ]);
    const r = signerReview(d);
    expect(r.leaving.map((o) => o.index)).toEqual([0, 1]);
    expect(r.change.map((o) => o.index)).toEqual([2]);
    expect(r.toSelf.map((o) => o.index)).toEqual([3]);
    expect(r.data.map((o) => o.index)).toEqual([4]);
    expect(r.leavingUnits).toBe(70_000_000);
    expect(fixed8(r.leavingUnits)).toBe("0.70000000");
    expect([r.feeUnits, r.feeRate, r.lockedUntil, r.relative, r.foreignInputs]).toEqual([10_000, 2, null, [], 0]);
    expect(r.signable).toBe(true);
  });

  it("never trusts the roles the PSLT's maker wrote: a change label on someone else's output leaves the wallet", () => {
    const d = decoded([out(60_000_000, null), out(39_990_000, null, { role: "change" })], {
      refusal: { reason: "false_change", overridable: false, output: 1 },
    });
    const r = signerReview(d);
    expect(r.change).toEqual([]);
    expect(r.leaving.map((o) => o.index)).toEqual([0, 1]);
    expect(r.signable).toBe(false);
    expect(refusalText(r.refusal ?? { reason: "false_change", overridable: false })).toContain("Output 2");
  });

  it("offers a refused fee only through the override, and refuses another network, a signed payment or no judgement", () => {
    const costly = decoded([out(50_000_000, null)], { refusal: { reason: "fee_rate_above_limit", overridable: true, fee_rate: 9_000 } });
    expect(signerReview(costly).signable).toBe(true);
    expect(signerReview(costly).refusal?.overridable).toBe(true);
    expect(refusalText({ reason: "fee_rate_above_limit", overridable: true, fee_rate: 9_000 })).toBe(
      `The fee rate is ${formatNumber(9_000)} units/vB, above the limit of ${formatNumber(1_000)} units/vB.`,
    );
    expect(signerReview(decoded([out(1, null)], { network_matches: false })).signable).toBe(false);
    expect(signerReview(decoded([out(1, null)], { complete: true })).signable).toBe(false);
    expect(signerReview(decoded([out(1, undefined)])).signable).toBe(false);
    const noReview = decoded([out(1, null)]);
    delete noReview.refusal;
    expect(signerReview(noReview).signable).toBe(false);
  });

  it("words every refusal by its reason", () => {
    for (const r of ["false_change", "outputs_exceed_inputs", "unsized_multisig_input", "fee_rate_above_limit", "fee_above_amount_sent"] as const) {
      const text = refusalText({ reason: r, overridable: false, output: 0, input: 0, fee_rate: 1_001 });
      expect(text.length).toBeGreaterThan(10);
      expect(text).not.toMatch(/\{\w+\}/);
    }
    expect(Object.keys(en).filter((k) => k.startsWith("signer.refusal_"))).toHaveLength(5);
  });

  it("points out own outputs at an index a restore with the default address window may not reach", () => {
    expect(RESTORE_WINDOW).toBe(100);
    const d = decoded([
      out(1, null),
      out(2, "change", { role: "change", key_index: 99 }),
      out(3, "change", { role: "change", key_index: 149 }),
      out(4, "receive", { key_index: 500 }),
      out(5, "vault"),
    ]);
    expect(signerReview(d).farOwn.map((o) => o.index)).toEqual([2, 3]);
    // Without an index (an older service, a vault), nothing to point out.
    expect(signerReview(decoded([out(2, "change", { role: "change" })])).farOwn).toEqual([]);
  });

  it("signs only when the review made with the wallet unlocked judges the payment as the one shown", () => {
    // Shown while locked: the wallet's database said output 1 was its change.
    const shown = decoded([out(60_000_000, null), out(39_990_000, "change", { role: "change" })], { verified: false });
    const again = (o: DecodedOutput["mine"], extra: Partial<Decoded> = {}) =>
      decoded([out(60_000_000, null), out(39_990_000, o, { role: "change" })], { verified: true, ...extra });
    expect(sameJudgement(shown, again("change"))).toBe(true);
    // Checked against the recovery words, the output is someone else's: refused, though the payment is the same.
    expect(sameJudgement(shown, again(null))).toBe(false);
    // Not checked against the words (still locked), or another payment: refused.
    expect(sameJudgement(shown, again("change", { verified: false }))).toBe(false);
    expect(sameJudgement(shown, { ...again("change"), txid: "ff".repeat(32) })).toBe(false);
    // An input counted differently.
    const other = again("change");
    other.inputs = [{ ...other.inputs[0]!, mine: false }];
    expect(sameJudgement(shown, other)).toBe(false);
  });

  it("shows coins that are not the wallet's, which it does not sign", () => {
    const d = decoded([out(1, null)]);
    d.inputs.push({ address: "rlt1qother", signed: false, mine: false, sequence: 0xffff_ffff, amount: "0.5", amount_units: 50_000_000 });
    expect(signerReview(d).foreignInputs).toBe(1);
  });
});

describe("delays", () => {
  it("a relative lock: version 2 and up, bit 31 clear; bit 22 selects time in units of 512 s", () => {
    expect(relativeLock(1, 10)).toBeNull();
    expect(relativeLock(2, 0xffff_fffd)).toBeNull();
    expect(relativeLock(2, 0x8000_000a)).toBeNull();
    expect(relativeLock(2, 10)).toEqual({ kind: "blocks", blocks: 10 });
    expect(relativeLock(2, 0x0040_0003)).toEqual({ kind: "time", seconds: 1536 });
    // Only the low 16 bits are the value.
    expect(relativeLock(2, 0x0001_0005)).toEqual({ kind: "blocks", blocks: 5 });
  });

  it("an absolute lock time that is a time, unless every sequence is final", () => {
    expect(timeLock(0, [0])).toBeNull();
    expect(timeLock(499_999_999, [0])).toBeNull();
    expect(timeLock(500_000_000, [0xffff_fffe])).toBe(500_000_000);
    expect(timeLock(1_800_000_000, [0xffff_ffff, 0xffff_ffff])).toBeNull();
    const d = decoded([out(1, null)], { lock_time: 1_800_000_000 });
    d.inputs.push({ address: null, signed: false, mine: true, sequence: 0x0040_0001, amount: "", amount_units: 1 });
    const r = signerReview(d);
    expect(r.lockedUntil).toBe(1_800_000_000);
    expect(r.relative).toEqual([{ input: 1, lock: { kind: "time", seconds: 512 } }]);
  });
});

describe("exact amounts", () => {
  it("as a decimal of LTR with 8 decimals, by integer arithmetic", () => {
    expect(fixed8(0)).toBe("0.00000000");
    expect(fixed8(1)).toBe("0.00000001");
    expect(fixed8(150_000_000)).toBe("1.50000000");
    expect(fixed8(2_100_000_000_000_000)).toBe("21000000.00000000");
    expect(fixed8(-1)).toBe("");
    expect(fixed8(0.5)).toBe("");
  });
});

describe("the door to a phone", () => {
  afterEach(() => {
    vi.unstubAllEnvs();
    vi.resetModules();
  });

  const offered = async () => {
    vi.resetModules();
    return (await import("./signer")).PHONE_SIGNER_OFFERED;
  };

  it("is shut in the normal build", async () => {
    expect(PHONE_SIGNER_OFFERED).toBe(false);
    for (const value of [undefined, "", "0", "true"]) {
      vi.stubEnv("VITE_PHONE_SIGNER", value);
      expect(await offered()).toBe(false);
    }
  });

  it("opens only in a page built with VITE_PHONE_SIGNER=1", async () => {
    vi.stubEnv("VITE_PHONE_SIGNER", "1");
    expect(await offered()).toBe(true);
  });
});

describe("the export", () => {
  it("offers batches within the keys the signer recognises and what one export may carry", () => {
    expect(batchSizes(265)).toEqual([50, 100, 150]);
    expect(batchSizes(100)).toEqual([50, 100]);
    expect(batchStarts(1000, 150)).toEqual([0, 150, 300, 450, 600, 750]);
    expect(batchStarts(1000, 100).at(-1)).toBe(900);
    expect(batchStarts(1000, 0)).toEqual([]);
  });

  it("reads a watch-only export's frames (LTRW) and refuses a payment's", () => {
    const watch = ["LTRW/1/3/78C05E60/JRQXIYLSNFZSA", "LTRW/2/3/78C05E60/KBJUYVBAMZZGC", "LTRW/3/3/78C05E60/NVSXG"];
    const c = new FrameCollector(WATCH_FRAME_PREFIX);
    expect(() => c.add("LTRP/1/3/78C05E60/JRQXIYLSNFZSA")).toThrow("watch-only export");
    for (const f of [...watch].reverse()) c.add(f);
    expect(c.complete()).toBe(true);
    expect(c.frames()).toEqual(watch);
    expect(() => c.add("LTRW/1/2/00000000/JRQXIYLSNFZSA")).toThrow("another export");
    // A payment's collector refuses an export's frames.
    expect(() => new FrameCollector().add(watch[0] ?? "")).toThrow("payment frame");
    expect(framesIn(watch.join("\n"), WATCH_FRAME_PREFIX)).toEqual(watch);
    expect(framesIn(watch.join("\n"))).toBeNull();
  });
});

describe("the app's calls", () => {
  afterEach(() => {
    delete (globalThis as { __LATARIS_SIGNER__?: unknown }).__LATARIS_SIGNER__;
  });

  it("are there only in the Android app", () => {
    expect(signerBridge()).toBeNull();
    const bridge = { status: async () => null, choose: async () => null, export: async () => null };
    (globalThis as { __LATARIS_SIGNER__?: unknown }).__LATARIS_SIGNER__ = bridge;
    expect(signerBridge()).toBe(bridge);
  });

  it("word their refusals as the wallet service's errors, by reason", () => {
    const e = appError({ code: -13, message: "unlock the wallet", data: { reason: "wallet_locked" } });
    expect(e).toBeInstanceOf(ApiError);
    expect((e as ApiError).code).toBe(-13);
    expect((e as ApiError).data?.reason).toBe("wallet_locked");
    const plain = new Error("x");
    expect(appError(plain)).toBe(plain);
    expect(appError("text")).toBe("text");
  });
});

// The sequences the signer's pages run (pages/Signer.tsx calls these): driven here with a wallet of the test's own,
// whose calls are recorded, since the page's components are rendered to markup only.
describe("signing on the phone", () => {
  const shown = decoded([out(60_000_000, null), out(39_990_000, "change", { role: "change" })]);
  const read = { pslt: "cHNsdA==", decoded: shown };
  /** A wallet whose `decode` of the unsigned PSLT answers `again`, and of the signed one the reviewed payment. */
  function wallet(again: Decoded) {
    const calls: string[] = [];
    return {
      calls,
      unlock: async (password: string, secs: number) => {
        calls.push(`unlock ${password} ${secs}`);
        return null;
      },
      lock: async () => {
        calls.push("lock");
        return null;
      },
      decode: async (pslt: string) => {
        calls.push(`decode ${pslt}`);
        return pslt === "signed" ? { ...shown, complete: true } : again;
      },
      sign: async (pslt: string, allowHighFee?: boolean) => {
        calls.push(`sign ${pslt} ${allowHighFee === true}`);
        return { pslt: "signed", complete: true };
      },
    };
  }

  it("signs only when the payment, read again after the unlock, is judged as on the screen, and locks again", async () => {
    const w = wallet({ ...shown, verified: true });
    await expect(signOnPhone(w, read, false, "pw", 60)).resolves.toBe("signed");
    expect(w.calls).toEqual(["unlock pw 60", "decode cHNsdA==", "sign cHNsdA== false", "decode signed", "lock"]);
  });

  it("does not sign when the second reading judges an output otherwise, says why, and locks again", async () => {
    // Read with the keys at hand, the "change" is not the wallet's own.
    const changed = decoded([out(60_000_000, null), out(39_990_000, null, { role: "change" })], { verified: true });
    const w = wallet(changed);
    await expect(signOnPhone(w, read, false, "pw", 60)).rejects.toThrow(t("signer.judgement_changed"));
    expect(w.calls.some((c) => c.startsWith("sign"))).toBe(false);
    expect(w.calls.at(-1)).toBe("lock");
    // Nor when the reading is not checked against the recovery words.
    const unchecked = wallet({ ...shown, verified: false });
    await expect(signOnPhone(unchecked, read, false, undefined, 60)).rejects.toThrow(t("signer.judgement_changed"));
    expect(unchecked.calls).toEqual(["decode cHNsdA==", "lock"]);
  });

  it("locks again when the unlock fails", async () => {
    const w = wallet({ ...shown, verified: true });
    w.unlock = async () => {
      w.calls.push("unlock refused");
      throw new Error("wrong password");
    };
    await expect(signOnPhone(w, read, true, "bad", 60)).rejects.toThrow("wrong password");
    expect(w.calls).toEqual(["unlock refused", "lock"]);
  });
});

describe("the export on the phone", () => {
  const shown: WatchExport = {
    network: "regtest",
    keys: 100,
    receive: { count: 50, from: 0, to: 49, contiguous: true },
    change: { count: 50, from: 0, to: 49, contiguous: true },
    first_address: "rlt1qfirst",
    frames: ["LTRW/1/1/00"],
  };
  function wallet() {
    const calls: string[] = [];
    return {
      calls,
      unlock: async (password: string, secs: number) => {
        calls.push(`unlock ${password} ${secs}`);
        return null;
      },
      lock: async () => {
        calls.push("lock");
        return null;
      },
    };
  }

  it("locks the wallet again once the code is made", async () => {
    const w = wallet();
    const x = await exportFromPhone(w, async () => {
      w.calls.push("export");
      return shown;
    }, "pw", 60);
    expect(x).toBe(shown);
    expect(w.calls).toEqual(["unlock pw 60", "export", "lock"]);
  });

  it("locks it again on an error too, and without a password (biometric unlock first)", async () => {
    const w = wallet();
    await expect(
      exportFromPhone(w, async () => {
        w.calls.push("export");
        throw new Error("wallet_inconsistent");
      }, undefined, 60),
    ).rejects.toThrow("wallet_inconsistent");
    expect(w.calls).toEqual(["export", "lock"]);
    // A lock that fails is not the error the person is told.
    const failing = wallet();
    failing.lock = async () => {
      throw new Error("lock failed");
    };
    await expect(exportFromPhone(failing, async () => shown, "pw", 60)).resolves.toBe(shown);
  });
});

describe("the signer's pages", () => {
  it("run these sequences, not their own", () => {
    const src = readFileSync(new URL("./pages/Signer.tsx", import.meta.url), "utf8");
    expect(src).toMatch(/await signOnPhone\(wallet, read, /);
    expect(src).toMatch(/await exportFromPhone\(\s*wallet,/);
    // The page calls neither the wallet's signature nor its lock itself: both go through the sequences above.
    expect(src).not.toMatch(/wallet\.sign\(/);
    expect(src).not.toMatch(/wallet\.lock\(/);
  });
});

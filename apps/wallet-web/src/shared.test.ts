// The pure parts of the shared wallet's screens (src/shared.ts): the fingerprint as read aloud, what a key file and a setup
// file are, how many addresses a key file prepares, how far a payment has got, when "Sign" and "Send" are offered, and the writes that happen only for
// the setup the cosigners compared.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Decoded, SharedSetup, WalletInfo } from "./api";
import { en } from "./i18n/en";
import {
  bundleFile,
  checkCommand,
  cosignOffer,
  defaultThreshold,
  fileKeys,
  fileMegabytes,
  fileRefusal,
  firstKeysPart,
  groupFingerprint,
  MAX_KEY_FILE_BYTES,
  MAX_SETUP_BYTES,
  mostCosigners,
  nextKeys,
  placeOfFile,
  QR_KEYS,
  readBundle,
  readSetupFile,
  restoreCommand,
  restoreShared,
  SAVE_EVENT,
  saveSetupFile,
  saveTextFile,
  setupFileFits,
  setupFits,
  signatureProgress,
  signShared,
  stepAfter,
  thresholdSentence,
  writeKeys,
  writeShared,
} from "./shared";

const ADDRESS = "rlt1qpaid0000000000000000000000000000000000000000000000000000";

type Input = Decoded["inputs"][number];
const input = (signedBy: number[], over: Partial<Input> = {}): Input => ({
  address: "rlt1qshared00000000000000000000000000000000000000000000000",
  signed: false,
  mine: true,
  amount: "2.00000000",
  amount_units: 200_000_000,
  signatures: signedBy.length,
  multisig: { threshold: 2, cosigners: 3, signed_by: signedBy },
  ...over,
});

/** A payment of a 2-of-3 wallet as `decodepslt` answers it for this device: who signed, what is missing. */
function decoded(signedBy: number[], over: Partial<Decoded> = {}): Decoded {
  const missing = Math.max(0, 2 - signedBy.length);
  return {
    network_matches: true,
    txid: "11".repeat(32),
    complete: missing === 0,
    inputs: [input(signedBy)],
    outputs: [
      { address: ADDRESS, role: "payment", kind: "p2pqh", amount: "1.50000000", amount_units: 150_000_000, mine: null },
      { address: "rlt1qchange000000000000000000000000000000000000000000000000", role: "change", kind: "p2pqms", amount: "0.49990000", amount_units: 49_990_000, mine: "change" },
    ],
    fee: "0.00010000",
    fee_units: 10_000,
    signatures_missing: missing,
    warnings: [],
    refusal: null,
    ...over,
  };
}

describe("the fingerprint", () => {
  it("is written in groups of four to be read aloud", () => {
    expect(groupFingerprint("3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4")).toBe("3fa9 02c1 d8e7 b456 0f1e 2d3c 4b5a 6978 8796 a5b4");
    expect(groupFingerprint("abc")).toBe("abc");
    expect(groupFingerprint("")).toBe("");
  });
});

describe("how many must sign", () => {
  it("defaults to a majority, never fewer than one", () => {
    expect([2, 3, 4, 5, 16].map(defaultThreshold)).toEqual([2, 2, 3, 3, 9]);
    expect(defaultThreshold(1)).toBe(1);
  });

  it("says in one sentence that one device alone cannot spend, and says the opposite for a threshold of one", () => {
    expect(thresholdSentence(2, 3)).toBe("Any 2 of the 3 devices must sign each payment. One device alone cannot spend.");
    expect(thresholdSentence(1, 3)).toBe(en["shared.threshold_one"].replace("{n}", "3"));
    expect(thresholdSentence(1, 3)).not.toContain("cannot spend");
  });

  it("says that one lost device locks the coins when every device must sign", () => {
    for (const n of [2, 3]) {
      expect(thresholdSentence(n, n)).toContain(`All ${n} devices must sign each payment.`);
      expect(thresholdSentence(n, n)).toContain("One lost device locks the coins for good");
    }
    expect(thresholdSentence(2, 3)).not.toContain("locks the coins");
  });
});

describe("a key file", () => {
  const file = (keys: unknown[] = [{ path: "m/204'/1'/1'/0'/0'", public_key: "aa" }], over: Record<string, unknown> = {}) =>
    JSON.stringify({ format: "lataris-watch-keys", version: 1, network: "regtest", keys, ...over });

  it("is read with the addresses it prepares: its keys for receiving, not those for change", () => {
    const keys = [
      { path: "m/204'/1'/1'/0'/0'", public_key: "aa" },
      { path: "m/204'/1'/1'/0'/1'", public_key: "bb" },
      { path: "m/204'/1'/1'/1'/0'", public_key: "cc" },
      { path: "m/204'/1'/1'/1'/1'", public_key: "dd" },
    ];
    expect(readBundle(file(keys, { key_id: "9f3a1c20" }))).toMatchObject({ ok: true, addresses: 2, place: null, file: { key_id: "9f3a1c20" } });
  });

  it("of later keys names its cosigner's place and the setup it is for", () => {
    const setupId = "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4";
    expect(readBundle(file(undefined, { cosigner: 2, setup_id: setupId }))).toMatchObject({ ok: true, place: { slot: 2, setupId } });
  });

  it("is refused when it is not one: other text, other JSON, no keys, too large", () => {
    for (const text of ["not json", "[1,2]", "null", JSON.stringify({ format: "other", keys: [{}] }), file([]), JSON.stringify({ format: "lataris-watch-keys" })]) {
      const r = readBundle(text);
      expect(r.ok, text).toBe(false);
    }
    expect(readBundle("x".repeat(MAX_KEY_FILE_BYTES + 1))).toEqual({ ok: false, error: en["shared.file_too_large"] });
    expect(readBundle("nope")).toEqual({ ok: false, error: en["shared.not_a_key_file"] });
  });

  it("is saved as the service gave it, with its key id and without the frames", () => {
    const text = bundleFile({ format: "lataris-watch-keys", version: 1, network: "regtest", keys: [1], frames: ["LTRW/1/1/00000000/AA"] }, "9f3a1c20");
    expect(JSON.parse(text)).toEqual({ format: "lataris-watch-keys", version: 1, network: "regtest", keys: [1], key_id: "9f3a1c20" });
  });
});

describe("how many addresses a key file prepares", () => {
  it("is what lets the key files of every number of cosigners fit one call", () => {
    // The same table as bins/ltr-walletd/src/web.rs, `every_setup_the_pages_offer_fits_in_one_call`, tested there on real files.
    const table = Array.from({ length: 15 }, (_, i) => fileKeys(i + 2));
    expect(table).toEqual([1000, 1000, 1000, 800, 600, 500, 500, 400, 400, 300, 300, 300, 250, 250, 250]);
    for (let n = 2; n <= 16; n++) expect(mostCosigners(fileKeys(n)), String(n)).toBeGreaterThanOrEqual(n);
  });

  it("tells how many cosigners keys already made are enough for", () => {
    expect(mostCosigners(1000)).toBe(4);
    expect(mostCosigners(QR_KEYS)).toBe(16);
  });

  it("is said with the file's size, and files too large together are found before the call", () => {
    expect([1000, 500, 250].map(fileMegabytes)).toEqual([8, 4, 2]);
    expect(setupFits([{ keys: ["a".repeat(100)] }, ["LTRW/1/1/00000000/AA"]])).toBe(true);
    expect(setupFits(Array.from({ length: 5 }, () => "a".repeat(7_900_000)))).toBe(false);
  });
});

describe("a setup file", () => {
  const keys = (n: number) => Array.from({ length: n }, (_, i) => ({ path: `m/204'/1'/1'/${i % 2}'/${i >> 1}'`, public_key: "aa" }));
  const bundle = (over: Record<string, unknown> = {}) => ({ format: "lataris-watch-keys", version: 1, network: "regtest", keys: keys(4), ...over });
  const file = (over: Record<string, unknown> = {}) =>
    JSON.stringify({
      format: "lataris-multisig-setup",
      version: 1,
      network: "regtest",
      threshold: 2,
      cosigners: [bundle(), bundle(), bundle()],
      setup_id: "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4",
      ...over,
    });

  it("is read with its threshold, its cosigners in their order and its whole fingerprint", () => {
    const r = readSetupFile(file(), "regtest");
    expect(r).toMatchObject({ ok: true, setup: { threshold: 2, setupId: "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4" } });
    expect(r.ok && r.setup.cosigners).toHaveLength(3);
  });

  it("is refused when it is another file, another version, too large or another network's", () => {
    for (const text of ["not json", "[]", "null", JSON.stringify(bundle()), file({ version: 2 })]) {
      expect(readSetupFile(text, "regtest"), text.slice(0, 40)).toEqual({ ok: false, error: en["shared.not_a_setup_file"] });
    }
    expect(readSetupFile("x".repeat(MAX_SETUP_BYTES + 1), "regtest")).toEqual({ ok: false, error: en["shared.setup_file_too_large"] });
    const other = readSetupFile(file(), "main");
    expect(other.ok).toBe(false);
    expect(!other.ok && other.error).toContain("setup file is for");
  });

  it("is refused when a part of it is missing or cannot be", () => {
    for (const over of [
      { threshold: 0 },
      { threshold: 4 },
      { threshold: 1.5 },
      { cosigners: [bundle()] },
      { cosigners: Array.from({ length: 17 }, () => bundle()) },
      { cosigners: [bundle(), bundle({ keys: [] }), bundle()] },
      { cosigners: [bundle(), bundle({ network: "main" }), bundle()] },
      { cosigners: "none" },
      { setup_id: undefined },
      { setup_id: "3fa902c1d8e7b456" },
      { setup_id: "3FA902C1D8E7B4560F1E2D3C4B5A69788796A5B4" },
    ]) {
      expect(readSetupFile(file(over), "regtest"), JSON.stringify(over).slice(0, 60)).toEqual({ ok: false, error: en["shared.setup_file_damaged"] });
    }
  });
});

describe("the command that prints the fingerprint", () => {
  it("names the service's network, and its port where that is not the network's own", () => {
    expect(checkCommand("main", "47334", false)).toBe("ltr-wallet-cli --network main call getwalletinfo");
    expect(checkCommand("main", "", false)).toBe("ltr-wallet-cli --network main call getwalletinfo");
    expect(checkCommand("regtest", "18200", false)).toBe("ltr-wallet-cli --network regtest call --rpcport 18200 getwalletinfo");
  });

  it("is not given in the desktop app, nor before the network is known", () => {
    expect(checkCommand("main", "47334", true)).toBeNull();
    expect(checkCommand("", "47334", false)).toBeNull();
  });
});

describe("a refusal that names a key file", () => {
  it("is said with the file the person picked, this device's own keys being the last of the call", () => {
    const labels = ["ana.json", "ben.json"];
    expect(fileRefusal("multisig_key_invalid", 1, labels)).toContain("“ben.json”");
    expect(fileRefusal("multisig_key_twice", 1, labels)).toContain("“ben.json”");
    expect(fileRefusal("multisig_key_repeated", 0, labels)).toContain("“ana.json”");
    expect(fileRefusal("multisig_key_repeated", 2, labels)).toBe(en["shared.own_file_among_the_others"]);
    expect(fileRefusal("setup_id_mismatch", undefined, labels)).toBeNull();
    expect(fileRefusal("wrong_password", 0, labels)).toBeNull();
  });
});

describe("how far a payment has got", () => {
  it("counts the signatures that verify on every input and names who signed", () => {
    expect(signatureProgress(decoded([]))).toMatchObject({ have: 0, need: 2, missing: 2, signedBy: [], complete: false });
    expect(signatureProgress(decoded([0]))).toMatchObject({ have: 1, need: 2, missing: 1, signedBy: [0], complete: false });
    expect(signatureProgress(decoded([2, 0]))).toMatchObject({ have: 2, need: 2, missing: 0, signedBy: [0, 2], complete: true });
  });

  it("takes the fewest over the inputs", () => {
    const d = decoded([0, 1]);
    d.inputs.push(input([0]));
    expect(signatureProgress(d)).toMatchObject({ have: 1, signedBy: [0] });
  });

  it("knows no shared-wallet input in a payment that has none", () => {
    const d = decoded([]);
    d.inputs = [{ address: null, signed: false, amount: "1.00000000", amount_units: 100_000_000 }];
    expect(signatureProgress(d).need).toBe(0);
  });
});

describe("when Sign and Send are offered", () => {
  it("offers Sign while a signature is missing and this device has not signed", () => {
    expect(cosignOffer(decoded([0]), true, 1)).toEqual({ sign: true, send: false, override: false, signed: false });
    expect(cosignOffer(decoded([]), true, 0)).toEqual({ sign: true, send: false, override: false, signed: false });
  });

  it("does not offer Sign again to a device whose signature is on every input", () => {
    expect(cosignOffer(decoded([1]), true, 1)).toEqual({ sign: false, send: false, override: false, signed: true });
  });

  it("offers Send, and not Sign, when no signature is missing", () => {
    expect(cosignOffer(decoded([0, 1]), true, 2)).toEqual({ sign: false, send: true, override: false, signed: false });
  });

  it("offers Sign with a tick of its own for a fee above the limits, the one refusal a person may lift", () => {
    const refusal = { reason: "fee_above_amount_sent", overridable: true } as const;
    const costly = decoded([0], { refusal, warnings: ["the fee is larger than the amount sent"] });
    expect(cosignOffer(costly, true, 1)).toMatchObject({ sign: true, override: true });
    expect(cosignOffer(costly, false, null)).toMatchObject({ sign: false, override: false });
  });

  it("offers neither for a payment whose change pays elsewhere (false_change)", () => {
    const forged = decoded([0], { refusal: { reason: "false_change", overridable: false, output: 1 } });
    forged.outputs[1] = { ...forged.outputs[1]!, mine: null };
    expect(cosignOffer(forged, true, 1)).toEqual({ sign: false, send: false, override: false, signed: false });
  });

  it("offers no Sign to a device without keys, to another network's payment, or to one with warnings or no judgement", () => {
    expect(cosignOffer(decoded([0]), false, null).sign).toBe(false);
    expect(cosignOffer(decoded([0], { network_matches: false }), true, 1).sign).toBe(false);
    expect(cosignOffer(decoded([0], { warnings: ["the fee is too high"] }), true, 1).sign).toBe(false);
    const unjudged = decoded([0]);
    delete (unjudged as { refusal?: unknown }).refusal;
    expect(cosignOffer(unjudged, true, 1).sign).toBe(false);
  });

  it("offers no Send while the service counts a signature missing, whatever else the payment says", () => {
    expect(cosignOffer(decoded([0], { complete: true }), true, 1).send).toBe(false);
    expect(cosignOffer(decoded([0, 1], { signatures_missing: null }), true, 2).send).toBe(false);
  });
});

describe("this device's signature", () => {
  /** A service that answers `decodepslt` from a list, signs by adding this device's place, and records every call. */
  function service(over: { again?: Decoded; signed?: Decoded } = {}) {
    const calls: string[] = [];
    const before = decoded([0]);
    const decodes = [over.again ?? { ...before, verified: true }, over.signed ?? decoded([0, 1], { verified: true })];
    return {
      calls,
      before,
      w: {
        unlock: (_p: string, secs: number) => {
          calls.push(`unlock ${secs}`);
          return Promise.resolve();
        },
        lock: () => {
          calls.push("lock");
          return Promise.resolve();
        },
        sign: (_pslt: string, highFee?: boolean) => {
          calls.push(highFee ? "sign with this fee" : "sign");
          return Promise.resolve({ pslt: "SIGNED", signed: 1, complete: true });
        },
        decode: () => {
          calls.push("decode");
          return Promise.resolve(decodes.shift() as Decoded);
        },
      },
    };
  }

  it("unlocks with the password for one signature, signs the payment reviewed and locks again", async () => {
    const { w, calls, before } = service();
    const r = await signShared(w, { pslt: "UNSIGNED", decoded: before }, "pw");
    expect(r.pslt).toBe("SIGNED");
    expect(signatureProgress(r.decoded).have).toBe(2);
    expect(calls).toEqual(["unlock 60", "decode", "sign", "decode", "lock"]);
  });

  it("signs nothing when the wallet, unlocked, judges the payment differently from the screen", async () => {
    const other = decoded([0], { verified: true });
    other.outputs[1] = { ...other.outputs[1]!, mine: null };
    const { w, calls, before } = service({ again: other });
    await expect(signShared(w, { pslt: "UNSIGNED", decoded: before }, "pw")).rejects.toThrow();
    expect(calls).not.toContain("sign");
    expect(calls.at(-1)).toBe("lock");
  });

  it("gives back nothing when what came back signed is not the payment reviewed, or holds no new signature", async () => {
    const changed = decoded([0, 1], { verified: true, txid: "22".repeat(32) });
    const a = service({ signed: changed });
    await expect(signShared(a.w, { pslt: "UNSIGNED", decoded: a.before }, "pw")).rejects.toThrow();
    expect(a.calls.at(-1)).toBe("lock");
    const same = decoded([0], { verified: true });
    const b = service({ signed: same });
    await expect(signShared(b.w, { pslt: "UNSIGNED", decoded: b.before }, "pw")).rejects.toThrow(en["shared.no_signature_added"]);
  });

  it("does not unlock again when the wallet is unlocked already, and still locks it", async () => {
    const { w, calls, before } = service();
    await signShared(w, { pslt: "UNSIGNED", decoded: before }, undefined);
    expect(calls).toEqual(["decode", "sign", "decode", "lock"]);
  });

  it("signs a fee above the limits only when the person confirmed it", async () => {
    const { w, calls, before } = service();
    await signShared(w, { pslt: "UNSIGNED", decoded: before }, undefined, true);
    expect(calls).toEqual(["decode", "sign with this fee", "decode", "lock"]);
  });
});

describe("making the shared wallet", () => {
  const preview: SharedSetup = {
    threshold: 2,
    cosigners: 3,
    own_slot: 1,
    setup_id: "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4",
    keys: { receive: 1000, change: 1000 },
    cosigner_keys: [],
    first_address: ADDRESS,
    dry_run: true,
  };

  function maker(answer: SharedSetup = { ...preview, dry_run: false }) {
    const calls: unknown[] = [];
    return {
      calls,
      w: {
        createMultisig: (r: unknown) => {
          calls.push(r);
          return Promise.resolve(answer);
        },
        importMultisigKeys: (...r: unknown[]) => {
          calls.push(r);
          return Promise.resolve(answer);
        },
      },
    };
  }

  it("is not written before the fingerprint was compared", async () => {
    const m = maker();
    await expect(writeShared(m.w, { threshold: 2, cosigners: [1, 2, 3], password: "pw", preview, compared: false })).rejects.toThrow();
    expect(m.calls).toEqual([]);
  });

  it("is written with the setup_id that was compared, not as a dry run", async () => {
    const m = maker();
    await writeShared(m.w, { threshold: 2, cosigners: [1, 2, 3], password: "pw", preview, compared: true });
    expect(m.calls).toEqual([{ threshold: 2, cosigners: [1, 2, 3], password: "pw", dryRun: false, setupId: "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4" }]);
  });

  it("is refused when what was written is not the setup that was shown", async () => {
    const m = maker({ ...preview, setup_id: "0".repeat(40) });
    await expect(writeShared(m.w, { threshold: 2, cosigners: [], password: "pw", preview, compared: true })).rejects.toThrow(en["shared.setup_changed_while_adding"]);
  });

  it("adds later keys only after the new fingerprint was compared, and only for that setup", async () => {
    const m = maker();
    await expect(writeKeys(m.w, { cosigners: [1], preview, compared: false })).rejects.toThrow();
    expect(m.calls).toEqual([]);
    await writeKeys(m.w, { cosigners: [1], preview, compared: true });
    // The service gets the fingerprint that was compared, and checks it before it writes.
    expect(m.calls).toEqual([[[1], false, preview.setup_id]]);
    const other = maker({ ...preview, setup_id: "f".repeat(40) });
    await expect(writeKeys(other.w, { cosigners: [1], preview, compared: true })).rejects.toThrow();
  });
});

describe("restoring the shared wallet", () => {
  const setupId = "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4";
  const preview = { setup_id: setupId } as SharedSetup;
  const asked = { setup: { threshold: 2, cosigners: [], setupId }, words: { mnemonic: "words" }, passphrase: "", password: "pw" };
  const service = (answer: string) => {
    const calls: unknown[] = [];
    return {
      calls,
      w: {
        restoreMultisig: (r: unknown) => {
          calls.push(r);
          return Promise.resolve({ setup_id: answer } as SharedSetup);
        },
      },
    };
  };

  it("writes nothing before the fingerprint was compared, nor for another setup than the file's", async () => {
    const s = service(setupId);
    await expect(restoreShared(s.w, asked, preview, false)).rejects.toThrow();
    await expect(restoreShared(s.w, asked, { setup_id: "0".repeat(40) } as SharedSetup, true)).rejects.toThrow();
    expect(s.calls).toEqual([]);
  });

  it("restores the setup of the file once it was compared", async () => {
    const s = service(setupId);
    await restoreShared(s.w, asked, preview, true);
    expect(s.calls).toEqual([{ ...asked, dryRun: false }]);
    await expect(restoreShared(service("f".repeat(40)).w, asked, preview, true)).rejects.toThrow(en["shared.setup_changed_while_adding"]);
  });
});

/** The setup of `n` cosigners who hold `keys` on each chain. */
const setupOf = (n: number, keys: number): SharedSetup => ({
  threshold: 2,
  cosigners: n,
  own_slot: 1,
  setup_id: "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4",
  keys: { receive: keys, change: keys },
  cosigner_keys: Array.from({ length: n }, (_, slot) => ({ slot, key_id: "ab".repeat(20), keys: { receive: keys, change: keys }, own: slot === 1 })),
  first_address: ADDRESS,
});

describe("the setup file after Add more keys", () => {
  it.each([2, 3, 4, 5, 8, 16])("of %i cosigners is still one this page can restore from", (n) => {
    const key = (chain: number, i: number) => ({ path: `m/84'/9333'/1'/${chain}'/${i}'`, public_key: "ab".repeat(1952) });
    const first = setupOf(n, fileKeys(n));
    // The next key files are as large as the first ones.
    expect(nextKeys(first)).toBe(fileKeys(n));
    const count = fileKeys(n) + nextKeys(first);
    expect(setupFileFits(setupOf(n, count))).toBe(true);
    const keys = [0, 1].flatMap((c) => Array.from({ length: count }, (_, i) => key(c, i)));
    const one = { format: "lataris-watch-keys", version: 1, network: "main", keys };
    const file = { format: "lataris-multisig-setup", version: 1, network: "main", threshold: 2, setup_id: "0".repeat(40), cosigners: Array.from({ length: n }, () => one) };
    const read = readSetupFile(JSON.stringify(file), "main");
    expect(read.ok ? "" : read.error).toBe("");
  });

  it("is never made larger than that: the key files shrink to the room left, and then no more are made", () => {
    // Three cosigners: 1,000 and 1,000, then what is left of the 2,796 that fit.
    expect(nextKeys(setupOf(3, 2000))).toBe(700);
    expect(nextKeys(setupOf(3, 2700))).toBe(50);
    expect(nextKeys(setupOf(3, 2750))).toBe(0);
    expect(nextKeys(setupOf(3, 5000))).toBe(0);
    for (let n = 2; n <= 16; n++) {
      let held = fileKeys(n);
      for (let more = nextKeys(setupOf(n, held)); more > 0; more = nextKeys(setupOf(n, held))) held += more;
      expect(setupFileFits(setupOf(n, held)), String(n)).toBe(true);
      expect(setupFileFits(setupOf(n, held + 50)), String(n)).toBe(false);
    }
  });
});

describe("a file the page saves", () => {
  afterEach(() => vi.unstubAllGlobals());

  /** A page whose download link does nothing but count; `desktop`: in the desktop app, which answers with `say`. */
  function page(desktop: boolean) {
    const target = new EventTarget();
    const click = vi.fn();
    vi.stubGlobal("window", Object.assign(target, desktop ? { isTauri: true } : {}));
    vi.stubGlobal("document", { createElement: () => ({ click }) });
    let n = 0;
    vi.stubGlobal("URL", { createObjectURL: () => `blob:http://127.0.0.1:47334/${++n}`, revokeObjectURL: () => undefined });
    const say = (url: string, outcome: string) => target.dispatchEvent(Object.assign(new Event(SAVE_EVENT), { detail: { url, outcome } }));
    return { click, say };
  }
  const setup = { exportMultisigSetup: () => Promise.resolve({ setup_id: "a".repeat(40) }) };
  /** What `p` came to, or "waiting". */
  const now = async (p: Promise<unknown>) => {
    await new Promise((r) => setTimeout(r, 0));
    return Promise.race([p, Promise.resolve("waiting")]);
  };

  it("counts as saved in the desktop app only once the app says that this file is", async () => {
    const { click, say } = page(true);
    const outcome = saveTextFile("a.json", "{}");
    expect(click).toHaveBeenCalledOnce();
    expect(await now(outcome)).toBe("waiting");
    say("blob:http://127.0.0.1:47334/9", "saved");
    expect(await now(outcome)).toBe("waiting");
    say("blob:http://127.0.0.1:47334/1", "saved");
    expect(await now(outcome)).toBe("saved");
  });

  it("is not saved when the dialog was closed, and says so when the save failed", async () => {
    const { say } = page(true);
    const closed = saveSetupFile(setup);
    await now(closed);
    say("blob:http://127.0.0.1:47334/1", "cancelled");
    expect(await now(closed)).toBe(false);
    const failed = saveSetupFile(setup);
    await now(failed);
    say("blob:http://127.0.0.1:47334/2", "failed");
    await expect(failed).rejects.toThrow(en["shared.setup_file_save_failed"]);
  });

  it("counts as saved in a browser once the browser has it, which says nothing more", async () => {
    page(false);
    expect(await saveSetupFile(setup)).toBe(true);
  });
});

describe("the command that restores from a setup file of any size", () => {
  const none = (wallet_dir?: string) => ({ loaded: false, network: "main", node_height: null, sync_error: null, ...(wallet_dir ? { wallet_dir } : {}) }) as WalletInfo;

  it("is complete: this service's network and folder, as one word whatever is in its name", () => {
    expect(restoreCommand(none("/home/ana/.lataris/main/wallet"))).toBe(
      "ltr-wallet-cli --network main --walletdir /home/ana/.lataris/main/wallet create-multisig --setup FILE",
    );
    expect(restoreCommand(none("/Users/ana/Library/Application Support/lataris/main/wallet"))).toContain(
      "--walletdir '/Users/ana/Library/Application Support/lataris/main/wallet' create-multisig",
    );
    expect(restoreCommand(none("/home/o'neil $x/w"))).toContain(`--walletdir '/home/o'\\''neil $x/w' create-multisig`);
    expect(restoreCommand(none("/home/a\\b/w"))).toContain("--walletdir '/home/a\\b/w' create-multisig");
    expect(restoreCommand(none("C:\\Users\\Ana Lee\\AppData\\Lataris\\main\\wallet"))).toContain(
      `--walletdir "C:\\Users\\Ana Lee\\AppData\\Lataris\\main\\wallet" create-multisig`,
    );
  });

  it("is not given where the folder is not known, or a wallet is loaded", () => {
    expect(restoreCommand(none())).toBeNull();
    expect(restoreCommand(undefined)).toBeNull();
    expect(restoreCommand({ ...none("/w"), loaded: true } as unknown as WalletInfo)).toBeNull();
  });
});

describe("the steps of the creation", () => {
  it("follow each other, and none is passed over: the setup file is saved before the end", () => {
    expect((["how", "keys", "others", "compare", "save", "done"] as const).map(stepAfter)).toEqual(["keys", "others", "compare", "save", "done", "done"]);
  });

  it("begin a device's keys with its words, whenever there are words to show", () => {
    expect(firstKeysPart(["word", "word"])).toBe("words");
    expect(firstKeysPart([])).toBe("file");
  });
});

describe("the place of a later key file", () => {
  const setup = setupOf(3, 30);
  const place = (slot: number, setupId = setup.setup_id) => ({ setupId, slot });

  it("is the one it names, wherever it was picked; frames go where they were read", () => {
    expect(placeOfFile(setup, 0, place(2))).toEqual({ slot: 2 });
    expect(placeOfFile(setup, 0, null)).toEqual({ slot: 0 });
  });

  it("is none in this setup for a file made for another one, for this device's own, or past the last cosigner", () => {
    expect(placeOfFile(setup, 0, place(2, "0".repeat(40)))).toEqual({ error: en["shared.file_of_another_setup"] });
    expect(placeOfFile(setup, 0, place(1))).toEqual({ error: en["shared.own_file_among_the_others"] });
    expect(placeOfFile(setup, 0, place(3))).toEqual({ error: en["shared.file_of_another_setup"] });
  });
});

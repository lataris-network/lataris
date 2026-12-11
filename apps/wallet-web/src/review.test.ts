import { describe, expect, it } from "vitest";
import type { Decoded } from "./api";
import { type DecodedOutput, reviewPayment, samePayment, signReviewed } from "./review";

const out = (
  address: string,
  amount_units: number,
  role: DecodedOutput["role"],
  mine: DecodedOutput["mine"],
): DecodedOutput => ({ address, amount: String(amount_units), amount_units, role, mine });

const decoded = (outputs: DecodedOutput[], extra: Partial<Decoded> = {}): Decoded => ({
  network_matches: true,
  txid: "00".repeat(32),
  complete: false,
  inputs: [{ address: "lt1qin", signed: false, mine: true, amount: "", amount_units: 10_000 }],
  outputs,
  fee: "",
  fee_units: 100,
  warnings: [],
  ...extra,
});

describe("a payment reviewed before signing", () => {
  it("splits outputs by the wallet's own judgement, never by the roles the PSLT's maker wrote", () => {
    const thief = out("lt1qthief", 5_000, "change", null); // says "change", leaves the wallet
    const ownChange = out("lt1qchange", 2_000, "payment", "change"); // says "payment", is the change
    const toSelf = out("lt1qmine", 1_000, "payment", "receive");
    const unchecked = out("lt1qother", 1_900, "payment", undefined);
    const r = reviewPayment(decoded([thief, ownChange, toSelf, unchecked]));
    expect(r.payments).toEqual([thief, toSelf, unchecked]);
    expect(r.change).toEqual([ownChange]);
    expect(r.paymentUnits).toBe(7_900);
    expect(r.changeUnits).toBe(2_000);
  });

  it("totals what leaves the wallet: the service's figure where it gives one, else payments and fee", () => {
    const outputs = [out("lt1qbob", 7_000, "payment", null), out("lt1qmine", 900, "payment", "receive"), out("lt1qc", 2_000, "change", "change")];
    // Inputs 10,000 less own outputs 2,900: 7,100 leaves (7,000 sent and the fee of 100).
    expect(reviewPayment(decoded(outputs, { leaves_wallet: "", leaves_wallet_units: 7_100 })).totalUnits).toBe(7_100);
    expect(reviewPayment(decoded(outputs)).totalUnits).toBe(7_900 + 100);
  });

  it("is offered for signing only on this network and with no warning", () => {
    const outputs = [out("lt1qbob", 7_000, "payment", null)];
    expect(reviewPayment(decoded(outputs)).signable).toBe(true);
    expect(reviewPayment(decoded(outputs, { warnings: undefined })).signable).toBe(true);
    const warned = reviewPayment(decoded(outputs, { warnings: ["an output marked as change is not this wallet's"] }));
    expect(warned.signable).toBe(false);
    expect(warned.warnings).toEqual(["an output marked as change is not this wallet's"]);
    expect(reviewPayment(decoded(outputs, { network_matches: false })).signable).toBe(false);
  });
});

describe("a payment that came back signed", () => {
  const outputs = [out("lt1qbob", 7_000, "payment", null), out("lt1qc", 2_900, "change", "change")];
  it("is the same payment when the transaction, the outputs and the fee are the same", () => {
    expect(samePayment(decoded(outputs), decoded(outputs, { complete: true }))).toBe(true);
  });
  it("is not when another transaction, another address, another amount or another fee came back", () => {
    const base = decoded(outputs);
    expect(samePayment(base, decoded(outputs, { txid: "11".repeat(32) }))).toBe(false);
    expect(samePayment(base, decoded([out("lt1qeve", 7_000, "payment", null), outputs[1] as DecodedOutput]))).toBe(false);
    expect(samePayment(base, decoded([out("lt1qbob", 7_001, "payment", null), outputs[1] as DecodedOutput]))).toBe(false);
    expect(samePayment(base, decoded(outputs, { fee_units: 101 }))).toBe(false);
    expect(samePayment(base, decoded(outputs.slice(0, 1)))).toBe(false);
  });
});

describe("a reviewed payment signed for broadcast (Cancel, Speed up)", () => {
  const outputs = [out("lt1qbob", 7_000, "payment", null), out("lt1qc", 2_900, "change", "change")];
  const text = { incomplete: "not every input signed", changed: "not the payment reviewed" };
  const signer = (signed: Decoded, complete = true) => {
    const asked: string[] = [];
    return {
      asked,
      sign: (pslt: string, allowHighFee?: boolean) => {
        asked.push(`sign ${pslt} ${allowHighFee === true}`);
        return Promise.resolve({ pslt: "signed-pslt", complete });
      },
      decode: (pslt: string) => {
        asked.push(`decode ${pslt}`);
        return Promise.resolve(signed);
      },
    };
  };
  it("gives back the signed PSLT when it still reads as the payment reviewed", async () => {
    const w = signer(decoded(outputs, { complete: true }));
    await expect(signReviewed(w, "pslt", decoded(outputs), true, text)).resolves.toBe("signed-pslt");
    expect(w.asked).toEqual(["sign pslt true", "decode signed-pslt"]);
  });
  it("refuses a signed PSLT that pays someone else, or one not fully signed", async () => {
    const swapped = decoded([out("lt1qeve", 7_000, "payment", null), outputs[1] as DecodedOutput]);
    await expect(signReviewed(signer(swapped), "pslt", decoded(outputs), false, text)).rejects.toThrow(text.changed);
    await expect(signReviewed(signer(decoded(outputs), false), "pslt", decoded(outputs), false, text)).rejects.toThrow(
      text.incomplete,
    );
  });
});

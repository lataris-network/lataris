// Signed pay links: the known answers shared with the wallet service's link check
// (bins/ltr-walletd/src/pay/link.rs), and every field the pay listener would refuse.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AmountError, BrowserCredentialsError, PayLinkError } from "./errors.js";
import { payLinkMessage, signPayLink } from "./paylink.js";

interface Case {
  units: number;
  reference: string;
  expires: number;
  text?: string;
  message_hex: string;
  sig: string;
  query: string;
  url: string;
}
const V = JSON.parse(readFileSync(fileURLToPath(new URL("../vectors/pay-link.json", import.meta.url)), "utf8")) as {
  key: string;
  base_url: string;
  cases: Case[];
};

const hex = (b: Uint8Array): string => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");

function request(c: Case) {
  return {
    baseUrl: V.base_url,
    key: V.key,
    amount: BigInt(c.units),
    reference: c.reference,
    expires: c.expires,
    ...(c.text === undefined ? {} : { text: c.text }),
  };
}

async function refusal(over: Record<string, unknown>): Promise<unknown> {
  const base = request(V.cases[1] as Case);
  try {
    await signPayLink({ ...base, ...over } as Parameters<typeof signPayLink>[0]);
  } catch (e) {
    return e;
  }
  return null;
}

describe("signPayLink", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("gives the shared known answers, byte for byte", async () => {
    expect(V.cases.length).toBeGreaterThanOrEqual(3);
    for (const c of V.cases) {
      expect(hex(payLinkMessage(BigInt(c.units), c.reference, c.expires, c.text))).toBe(c.message_hex);
      const url = await signPayLink(request(c));
      expect(url).toBe(c.url);
      expect(url.endsWith(`sig=${c.sig}`)).toBe(true);
      expect(new URL(url).search.slice(1)).toBe(c.query);
    }
  });

  it("takes LTR as a decimal string and expires as a Date", async () => {
    const c = V.cases[0] as Case;
    const url = await signPayLink({ ...request(c), amount: "1.5", expires: new Date(c.expires * 1000 + 999), baseUrl: "https://pay.example.com/ignored/path" });
    expect(url).toBe(c.url);
  });

  it("changes the signature with every field", async () => {
    const c = V.cases[1] as Case;
    const sigs = new Set<string>();
    for (const over of [{}, { amount: BigInt(c.units + 1) }, { reference: "order-1044" }, { expires: c.expires + 1 }, { text: "Two coffees" }]) {
      const url = await signPayLink({ ...request(c), ...over });
      sigs.add(url.slice(-64));
    }
    const { text: _t, ...noText } = request(c);
    sigs.add((await signPayLink(noText)).slice(-64));
    expect(sigs.size).toBe(6);
  });

  it("refuses what the pay listener refuses", async () => {
    const reason = async (over: Record<string, unknown>) => ((await refusal(over)) as PayLinkError).reason;
    expect(await reason({ key: "AB".repeat(32) })).toBe("key");
    expect(await reason({ key: "ab" })).toBe("key");
    expect(await reason({ amount: 4_999n })).toBe("amount");
    expect(await refusal({ amount: 0n })).toBeInstanceOf(AmountError);
    expect(await refusal({ amount: 1.5 })).toBeInstanceOf(AmountError);
    expect(await reason({ reference: "" })).toBe("reference");
    expect(await reason({ reference: "r".repeat(65) })).toBe("reference");
    expect(await reason({ reference: "order 1" })).toBe("reference");
    expect(await reason({ expires: 1.5 })).toBe("expires");
    expect(await reason({ text: "" })).toBe("text");
    expect(await reason({ text: "é".repeat(101) })).toBe("text");
    expect(await reason({ text: "a\nb" })).toBe("text");
    expect(await reason({ text: "\u202eevil" })).toBe("text");
    expect(await reason({ baseUrl: "pay.example.com" })).toBe("baseUrl");
    expect(await reason({ baseUrl: "ftp://pay.example.com" })).toBe("baseUrl");
    const ok = await signPayLink({ ...request(V.cases[1] as Case), reference: "r".repeat(64), text: "é".repeat(100) });
    expect(ok).toContain("ref=" + "r".repeat(64));
  });

  it("never signs in a browser", async () => {
    vi.stubGlobal("window", {});
    expect(await refusal({})).toBeInstanceOf(BrowserCredentialsError);
  });
});

import { describe, expect, it } from "vitest";
import { formatUri, isUri, MAX_URI_LEN, parseUri, uriFromSearch, uriTooLong } from "./uri";

// Strings shaped like a regtest and a main address: this parser checks the network prefix; the
// wallet service checks the whole address (checksum included) before anything is paid.
const RLT = "rlt1pqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0jqlxkzgs";
const LT = "lt1pqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0jqqyl8pa";

const ok = (text: string, network = "regtest") => {
  const r = parseUri(text, network);
  if (!r?.ok) throw new Error(`expected a request from ${text}: ${r ? r.error : "not a URI"}`);
  return r.request;
};
const refused = (text: string, network = "regtest") => {
  const r = parseUri(text, network);
  return r !== null && !r.ok ? r.error : null;
};

describe("payment links (SPEC [WAL-8])", () => {
  it("round-trip in the service's canonical form", () => {
    const uri = formatUri({ address: RLT, amount: "1.250", label: "Coffee & cake", message: "Order #12: 2× (it's ok)!" });
    expect(uri).toBe(
      `lataris:${RLT}?amount=1.25&label=Coffee%20%26%20cake&message=Order%20%2312%3A%202%C3%97%20%28it%27s%20ok%29%21`,
    );
    expect(ok(uri)).toEqual({ address: RLT, amount: "1.25", label: "Coffee & cake", message: "Order #12: 2× (it's ok)!" });
    expect(formatUri({ address: RLT })).toBe(`lataris:${RLT}`);
    expect(ok(`  LATARIS:${RLT.toUpperCase()}  `)).toEqual({ address: RLT });
  });

  it("tells links from plain addresses", () => {
    expect(isUri(`lataris:${RLT}`)).toBe(true);
    expect(parseUri(RLT, "regtest")).toBeNull();
    expect(parseUri("othercoin:abc", "regtest")).toBeNull();
  });

  it("reads the link a browser hands over for the scheme it registered, web+lataris", () => {
    const plain = `lataris:${RLT}?amount=1.5&label=Rent%202`;
    const web = `web+${plain}`;
    expect(isUri(web)).toBe(true);
    expect(ok(web)).toEqual(ok(plain));
    expect(ok(`  WEB+LATARIS:${RLT.toUpperCase()}  `)).toEqual({ address: RLT });
    // Every rule of a payment link holds for it.
    expect(refused(`web+lataris:${LT}?amount=1`)).toMatch(/payment on main, and this wallet is on regtest/);
    expect(refused(`web+lataris:${RLT}?req-x=1`)).toMatch(/requires .req-x/);
    expect(refused(`web+lataris:${RLT}?amount=1e3`)).toMatch(/amount/);
    expect(refused("web+lataris:")).toMatch(/does not hold an address/);
    // Another web+ scheme is not ours.
    expect(parseUri(`web+other:${RLT}`, "regtest")).toBeNull();
    // The page address a browser builds from "/send?uri=%s": the link, percent-encoded as a whole.
    expect(uriFromSearch(`?uri=${encodeURIComponent(web)}`)).toBe(web);
    expect(uriFromSearch(`?uri=${web}`)).toBe(web);
  });

  it("refuses a link for another network", () => {
    expect(refused(`lataris:${LT}?amount=1`)).toMatch(/payment on main, and this wallet is on regtest/);
    expect(refused(`lataris:${RLT}`, "main")).toMatch(/on regtest, and this wallet is on main/);
    expect(ok(`lataris:${LT}`, "main")).toEqual({ address: LT });
    expect(refused("lataris:xyz1abc")).toMatch(/not a regtest address/);
    // The public test network (identifier devnet) is "testnet" in what the page says.
    expect(refused(`lataris:${RLT}`, "devnet")).toMatch(/on regtest, and this wallet is on testnet/);
    expect(refused("lataris:xyz1abc", "devnet")).toMatch(/not a testnet address/);
    expect(refused("lataris:")).toMatch(/does not hold an address/);
    expect(refused(`lataris://${RLT}`)).toMatch(/does not hold an address/);
  });

  it("reads amounts exactly", () => {
    const amount = (q: string) => parseUri(`lataris:${RLT}?amount=${q}`, "regtest");
    expect(ok(`lataris:${RLT}?amount=0.1`).amount).toBe("0.1");
    expect(ok(`lataris:${RLT}?amount=0.00000001`).amount).toBe("0.00000001");
    expect(ok(`lataris:${RLT}?amount=21000000`).amount).toBe("21000000");
    expect(ok(`lataris:${RLT}?amount=12.34500000`).amount).toBe("12.345");
    for (const bad of ["", "0", "-1", "+1", "1e3", "0.000000001", "21000000.00000001", "1,5", ".5", "5.", "1%2E5x", "0x10", "1000000000"]) {
      const r = amount(bad);
      expect(r?.ok, bad).toBe(false);
    }
  });

  it("refuses required parameters it does not understand, ignores the rest", () => {
    expect(ok(`lataris:${RLT}?amount=2&foo=bar&exp=9&label=x`)).toEqual({ address: RLT, amount: "2", label: "x" });
    for (const q of ["req-exp=9", "amount=1&req-foo=1", "REQ-foo=1"]) {
      expect(refused(`lataris:${RLT}?${q}`), q).toMatch(/does not understand/);
    }
  });

  it("decodes and checks text", () => {
    const label = (q: string) => parseUri(`lataris:${RLT}?label=${q}`, "regtest");
    expect(ok(`lataris:${RLT}?label=a+b`).label).toBe("a+b");
    expect(ok(`lataris:${RLT}?label=%e2%82%ac`).label).toBe("€");
    expect(ok(`lataris:${RLT}?label=`).label).toBeUndefined();
    for (const bad of ["%", "%2", "%zz", "%+1", "%ff", "a%0Ab", "%E2%80%AEevil", "%07", "x".repeat(257)]) {
      expect(label(bad)?.ok, bad).toBe(false);
    }
    expect(label("x".repeat(256))?.ok).toBe(true);
    for (const dup of ["amount=1&amount=2", "label=a&label=b"]) expect(refused(`lataris:${RLT}?${dup}`)).toMatch(/twice/);
    expect(refused(`lataris:${RLT}?label`)).toMatch(/no value/);
    expect(refused(`lataris:${RLT}?x=${"y".repeat(5000)}`)).toMatch(/too long/);
  });

  it("refuses U+061C ARABIC LETTER MARK, which reorders the digits after it", () => {
    // Review finding: "Order \u061C12-34" displays as "Order 34-12".
    expect(refused(`lataris:${RLT}?message=Order%20%D8%9C12-34`)).toMatch(/text-direction/);
    expect(refused(`lataris:${RLT}?label=a%E2%80%8Eb`)).toMatch(/text-direction/);
    expect(ok(`lataris:${RLT}?message=Order%2012-34`).message).toBe("Order 12-34");
  });

  it("measures length in UTF-8 bytes, as the service does", () => {
    // Review finding: 2,100 "é" are 2,100 UTF-16 units but 4,200 bytes. The service refuses the
    // link; this parser counted UTF-16 units and took it.
    const raw = `lataris:${RLT}?x=${"é".repeat(2100)}`;
    expect(raw.length).toBeLessThan(MAX_URI_LEN);
    expect(uriTooLong(raw)).toBe(true);
    expect(refused(raw)).toMatch(/too long/);
    // A label and a message within 256 characters each, encoded longer than the limit.
    const cjk = "付".repeat(256);
    const uri = formatUri({ address: RLT, amount: "1", label: cjk, message: cjk });
    expect(uriTooLong(uri)).toBe(true);
    expect(refused(uri)).toMatch(/too long/);
    expect(uriTooLong(formatUri({ address: RLT, amount: "1", label: cjk }))).toBe(false);
  });
});

describe("a payment link in the page address (/send?uri=…)", () => {
  // Review finding: URLSearchParams split the link at its own "&" and decoded its escapes.
  const link = `lataris:${RLT}?amount=1&label=Coffee%20%26%20cake&message=100%25%20beans`;

  it("is the rest of the query, as written", () => {
    expect(uriFromSearch(`?uri=${link}`)).toBe(link);
    expect(ok(uriFromSearch(`?uri=${link}`) ?? "")).toEqual({
      address: RLT,
      amount: "1",
      label: "Coffee & cake",
      message: "100% beans",
    });
    expect(uriFromSearch(`?to=x&uri=${link}`)).toBe(link);
  });

  it("is decoded once when it was encoded as a whole", () => {
    expect(uriFromSearch(`?uri=${encodeURIComponent(link)}`)).toBe(link);
  });

  it("is absent without uri=", () => {
    expect(uriFromSearch("")).toBeNull();
    expect(uriFromSearch(`?to=${RLT}`)).toBeNull();
    expect(uriFromSearch("?xuri=lataris:x")).toBeNull();
  });
});

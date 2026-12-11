import { describe, expect, it } from "vitest";
import { faucetLink, faucetOffered } from "./faucet";

describe("get test coins", () => {
  it("links the faucet with the address", () => {
    expect(faucetLink("tlt1pqurswpc8")).toBe("https://faucet.lataris.com/?address=tlt1pqurswpc8");
  });
  it("escapes what is not an address", () => {
    expect(faucetLink("a&b=c d")).toBe("https://faucet.lataris.com/?address=a%26b%3Dc%20d");
  });
  it("is offered on the test network only", () => {
    expect(faucetOffered("devnet")).toBe(true);
    for (const n of ["main", "regtest", "", "testnet"]) expect(faucetOffered(n)).toBe(false);
  });
});

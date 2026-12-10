import { describe, expect, it } from "vitest";
import { ApiError } from "./api";
import { refusal } from "./App";

describe("refusal", () => {
  it("names the network's share of the hour's coins", () => {
    const r = refusal(new ApiError("your network has had its share of this hour's coins", 429, "limit_share", 1800));
    expect(r.title).toBe("Your network has received its share of this hour’s coins.");
    expect(r.detail).toBe("Try again in 30 min.");
  });

  it("keeps the limits it already knew", () => {
    expect(refusal(new ApiError("x", 429, "limit_budget", 60)).title).toBe("The faucet has given out all of this hour’s coins.");
    expect(refusal(new ApiError("x", 429, "rate", 1)).title).toBe("Too many requests from this connection at once.");
  });
});

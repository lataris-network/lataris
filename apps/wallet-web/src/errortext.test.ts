// What a failure says on the page: the wallet service names networks by identifier, and the public test
// network's identifier (devnet) is written as people know it, testnet.
import { describe, expect, it } from "vitest";
import { ApiError, Code } from "./api";
import { errorText } from "./pages/common";

describe("failure text", () => {
  it("calls the public test network testnet in the service's words", () => {
    expect(errorText(new ApiError(200, "address is for main, expected devnet", -5))).toBe("address is for main, expected testnet");
    expect(errorText(new ApiError(200, "no such invoice", -8))).toBe("no such invoice");
  });

  it("keeps its own words for a wrong password", () => {
    expect(errorText(new ApiError(200, "wrong password", Code.WRONG_PASSWORD))).toBe("That password is not right.");
  });
});

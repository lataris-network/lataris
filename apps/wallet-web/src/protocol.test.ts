import { describe, expect, it, vi } from "vitest";
import { handlerUrl, registerPaymentLinks } from "./protocol";

describe("opening web+lataris links with this wallet", () => {
  it("hands the whole link to Send, percent-encoded by the browser", () => {
    expect(handlerUrl("https://wallet.lataris.com")).toBe("https://wallet.lataris.com/send?uri=%s");
  });
  it("asks the browser for the web+lataris scheme", () => {
    const registerProtocolHandler = vi.fn();
    expect(registerPaymentLinks("https://wallet.lataris.com", { registerProtocolHandler })).toBe("asked");
    expect(registerProtocolHandler).toHaveBeenCalledWith("web+lataris", "https://wallet.lataris.com/send?uri=%s");
  });
  it("says so where the browser cannot, or will not", () => {
    expect(registerPaymentLinks("https://x.example", {})).toBe("unsupported");
    expect(registerPaymentLinks("https://x.example", undefined)).toBe("unsupported");
    expect(registerPaymentLinks("", { registerProtocolHandler: vi.fn() })).toBe("unsupported");
    const refuses = () => {
      throw new DOMException("not allowed", "SecurityError");
    };
    expect(registerPaymentLinks("http://insecure.example", { registerProtocolHandler: refuses })).toBe("refused");
  });
});

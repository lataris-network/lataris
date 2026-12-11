import { describe, expect, it } from "vitest";
import { addressFromQuery, safeLink, walletLinks } from "./link";

const ADDRESS = "tlt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnaldsshnjmu";

describe("addressFromQuery", () => {
  it("reads the address", () => {
    expect(addressFromQuery(`?address=${ADDRESS}`)).toBe(ADDRESS);
    expect(addressFromQuery(`address=${ADDRESS}`)).toBe(ADDRESS);
  });
  it("finds it among other parameters", () => {
    expect(addressFromQuery(`?utm=x&address=${ADDRESS}&a=b`)).toBe(ADDRESS);
  });
  it("is null when there is no address, or only a blank one", () => {
    expect(addressFromQuery("")).toBeNull();
    expect(addressFromQuery("?")).toBeNull();
    expect(addressFromQuery("?other=1")).toBeNull();
    expect(addressFromQuery("?address=")).toBeNull();
    expect(addressFromQuery("?address=%20%20")).toBeNull();
    expect(addressFromQuery("?address=+")).toBeNull();
  });
  it("trims whitespace around the address", () => {
    expect(addressFromQuery(`?address=%20${ADDRESS}%0A`)).toBe(ADDRESS);
    expect(addressFromQuery(`?address=+${ADDRESS}+`)).toBe(ADDRESS);
  });
  it("decodes percent-encoded characters", () => {
    expect(addressFromQuery("?address=%74lt1abc")).toBe("tlt1abc");
    expect(addressFromQuery("?address=a%2Fb")).toBe("a/b");
  });
  it("takes the first when the parameter is repeated", () => {
    expect(addressFromQuery(`?address=${ADDRESS}&address=other`)).toBe(ADDRESS);
    expect(addressFromQuery(`?address=&address=${ADDRESS}`)).toBeNull();
  });
  it("hands on text that is not an address as it is, for the address check to refuse", () => {
    expect(addressFromQuery("?address=%3Cscript%3E")).toBe("<script>");
    expect(addressFromQuery("?address=javascript:alert(1)")).toBe("javascript:alert(1)");
  });
  it("survives a malformed escape", () => {
    expect(addressFromQuery("?address=%E0%A4%A")).toBe("�%A");
  });
});

describe("safeLink", () => {
  it("passes http and https addresses", () => {
    expect(safeLink("https://wallet.example.org/")).toBe("https://wallet.example.org/");
    expect(safeLink("http://localhost:5173/app")).toBe("http://localhost:5173/app");
    expect(safeLink("HTTPS://Wallet.Example.org")).toBe("HTTPS://Wallet.Example.org");
  });
  it("trims it", () => {
    expect(safeLink("  https://example.org/x \n")).toBe("https://example.org/x");
  });
  it("ignores everything else", () => {
    for (const bad of [
      "javascript:alert(1)",
      "JavaScript:alert(1)",
      "data:text/html,<b>x</b>",
      "ftp://example.org/",
      "//example.org/",
      "/wallet",
      "wallet.example.org",
      "https:/example.org",
      "https://",
      "https://exa mple.org",
      " javascript:https://example.org",
      "",
    ]) {
      expect(safeLink(bad), bad).toBeNull();
    }
    expect(safeLink(null)).toBeNull();
    expect(safeLink(undefined)).toBeNull();
    expect(safeLink(42 as unknown as string)).toBeNull();
  });
});

describe("walletLinks", () => {
  it("lists the wallet, then the download", () => {
    expect(walletLinks({ wallet_url: "https://wallet.example.org/", download_url: "https://example.org/download" })).toEqual([
      { label: "Open the wallet", href: "https://wallet.example.org/" },
      { label: "Download the desktop wallet", href: "https://example.org/download" },
    ]);
  });
  it("leaves out what is missing or unsafe", () => {
    expect(walletLinks({ wallet_url: null, download_url: "https://example.org/download" })).toEqual([
      { label: "Download the desktop wallet", href: "https://example.org/download" },
    ]);
    expect(walletLinks({ wallet_url: "javascript:alert(1)", download_url: "data:x" })).toEqual([]);
    expect(walletLinks({})).toEqual([]);
  });
});

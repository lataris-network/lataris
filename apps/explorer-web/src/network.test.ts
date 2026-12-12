import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { networkTheme, overviewLede } from "./network";

describe("the network theme", () => {
  it("leaves main alone, and the page before the summary arrives", () => {
    expect(networkTheme("main")).toBeNull();
    expect(networkTheme(undefined)).toBeNull();
  });

  it("marks every other network by its name alone", () => {
    for (const [network, id, name] of [
      ["devnet", "devnet", "Testnet"],
      ["regtest", "regtest", "Regtest"],
      ["signet", "other", "signet"],
    ] as const) {
      const t = networkTheme(network);
      expect(t?.id, network).toBe(id);
      expect(t?.banner, network).toBe(name);
    }
  });
});

describe("the overview's lede", () => {
  it("names the public test network (identifier devnet) Testnet", () => {
    expect(overviewLede("devnet")).toBe("Testnet as this node sees it.");
    expect(overviewLede("regtest")).toBe("Regtest as this node sees it.");
    expect(overviewLede("main")).toBe("The main network as this node sees it.");
  });
});

// No page says anything about a test network beyond its name: no sentence on its coins' value or
// its resets, no notice from the server, no operator line, no pre-launch footer.
describe("what the pages say about the network and the explorer", () => {
  const layout = readFileSync(new URL("./layout.tsx", import.meta.url), "utf8");
  const network = readFileSync(new URL("./network.ts", import.meta.url), "utf8");

  it("is the name only", () => {
    for (const src of [layout, network]) {
      expect(src).not.toMatch(/no value|may be reset|not main|development and tests/i);
    }
    expect(layout).not.toMatch(/data-testid="network-banner"/);
  });

  it("renders neither the server's notice nor the operator line, nor a pre-launch footer", () => {
    expect(layout).not.toMatch(/trust\.notice|trust\.operator|Run by|operator is not named/);
    expect(layout).not.toMatch(/pre-launch/i);
  });
});

// A test network draws no colour of its own: its one sign is the kit's network tag, a small engraved
// plate with the network's name in the header rail, never red. These read the layout and the
// stylesheets to keep it that way.
const appCss = readFileSync(new URL("./app.css", import.meta.url), "utf8");
const kitCss = readFileSync(new URL("../../ui-kit/src/styles.css", import.meta.url), "utf8");
const layoutSrc = readFileSync(new URL("./layout.tsx", import.meta.url), "utf8");

/** The declarations of the kit's `.net-mark` rule. */
function netMarkRule(css: string): string {
  const m = /(?:^|\n)\.net-mark\s*\{([^}]*)\}/.exec(css);
  return m?.[1] ?? "";
}

describe("the network's look", () => {
  it("is the kit's network tag in the header, not a band or colours of the explorer's own", () => {
    // The tag sits in the header rail, beside the lockup.
    expect(layoutSrc).toMatch(/<header[\s\S]*<NetworkMark network=\{network\}[^>]*\/>[\s\S]*<\/header>/);
    // No band across the page: neither the old hook nor a rule keyed on the document's network.
    expect(layoutSrc).not.toMatch(/useNetworkBand/);
    expect(appCss).not.toMatch(/\[data-network/);
    expect(appCss).not.toMatch(/--(accent|net)[a-z-]*\s*:/);
    // The old regtest and devnet accents, in either scheme.
    for (const hex of ["#5b2b8c", "#c6a5f0", "#0b5f58", "#5fd0c3"]) expect(appCss.toLowerCase()).not.toContain(hex);
    // The explorer does not restyle the tag; the kit draws it as an engraved plate, never in the key tag's red.
    expect(appCss).not.toMatch(/\.net-mark/);
    const tag = netMarkRule(kitCss);
    expect(tag).toMatch(/background:\s*var\(--c-plate-hi\)/);
    expect(tag).not.toMatch(/--c-red|--red-/);
  });
});

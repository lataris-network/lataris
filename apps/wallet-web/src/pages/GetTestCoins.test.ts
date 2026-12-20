// "Get test coins" (pages/GetTestCoins.tsx): a link to the faucet in a browser, and in the Android app, whose one window
// must not be sent away (apps/mobile/src-tauri/src/lib.rs, `page_may_load`), the faucet's address as text to copy.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { faucetLink } from "../faucet";
import { en } from "../i18n/en";
import { GetTestCoins } from "./GetTestCoins";

const network = vi.hoisted(() => ({ current: "devnet" }));
vi.mock("../session", () => ({
  useSession: () => ({ state: { status: "ready", network: network.current } }),
}));

const ADDRESS = "tlt1pqurswpc8x4q6h0vnsmk3w9j5tdgyz7l2f4ek";
const holder = globalThis as { __LATARIS_NETWORK__?: unknown };

afterEach(() => {
  delete holder.__LATARIS_NETWORK__;
  network.current = "devnet";
});

function render(): string {
  const client = new QueryClient();
  client.setQueryData(["addresses", "current"], ADDRESS);
  return renderToStaticMarkup(createElement(QueryClientProvider, { client }, createElement(GetTestCoins)));
}

describe("Get test coins", () => {
  it("is a link to the faucet, in a new tab, in a browser", () => {
    const html = render();
    expect(html).toContain(`href="${faucetLink(ADDRESS)}"`);
    expect(html).toContain('target="_blank"');
    expect(html).toContain(en["faucet.get_test_coins"]);
  });

  it("is the faucet's address as text to select and copy, and no link, in the Android app", () => {
    // The window script of the app defines these calls; nothing else does.
    holder.__LATARIS_NETWORK__ = { status: () => Promise.resolve({}), choose: () => Promise.resolve({}) };
    const html = render();
    expect(html).not.toContain("<a ");
    expect(html).not.toContain("href=");
    expect(html).not.toContain("_blank");
    // The words that were on the button label the address (no new text), and the whole address is on the page.
    expect(html).toContain(en["faucet.get_test_coins"]);
    expect(html.replace(/<[^>]*>/g, "")).toContain(faucetLink(ADDRESS));
    // The kit's copy button, with the kit's own words.
    expect(html).toContain('class="copy"');
  });

  it("shows nothing on the main network, in a browser or in the app", () => {
    network.current = "main";
    expect(render()).toBe("");
    holder.__LATARIS_NETWORK__ = { status: () => Promise.resolve({}), choose: () => Promise.resolve({}) };
    expect(render()).toBe("");
  });
});

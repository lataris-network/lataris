import { describe, expect, it } from "vitest";
import { PAGES } from "./App";
import { pageHtml } from "./render.test-helpers";
import { documentTitle, GROUPS, htmlFileFor, NAV_SECTIONS, NOT_FOUND, ROUTES, route } from "./routes";

describe("the route table", () => {
  it("has unique paths, titles and headings", () => {
    for (const key of ["path", "title", "h1", "label"] as const) {
      const values = ROUTES.map((r) => r[key]);
      expect(new Set(values).size, key).toBe(values.length);
    }
  });

  it("has every page the site promises, and no other", () => {
    expect(ROUTES.map((r) => r.label)).toEqual([
      "Home",
      "Why Lataris",
      "How it works",
      "Monetary policy",
      "Cryptography",
      "Security",
      "Download",
      "Wallets",
      "Run a node",
      "Mining",
      "Developers",
      "Community",
      "Status",
      "FAQ",
      "Testnet",
    ]);
    for (const gone of ["/roadmap", "/research", "/lips", "/brand", "/verify", "/economics"]) {
      expect(ROUTES.some((r) => r.path === gone), gone).toBe(false);
    }
  });

  it("groups the menu as Learn, Use and Build; Status, the FAQ and Testnet are in the footer only", () => {
    expect(GROUPS).toEqual(["Learn", "Use", "Build"]);
    const of = (g: string) => ROUTES.filter((r) => r.group === g).map((r) => r.path);
    expect(of("Learn")).toEqual(["/why", "/how-it-works", "/monetary-policy", "/cryptography", "/security"]);
    expect(of("Use")).toEqual(["/download", "/wallets", "/run-a-node", "/mining"]);
    expect(of("Build")).toEqual(["/developers", "/community"]);
    expect(ROUTES.filter((r) => r.group === null).map((r) => r.path)).toEqual(["/", "/status", "/faq", "/testnet"]);
  });

  it("names in the navigation only sections that exist on their page", () => {
    const sections = Object.values(NAV_SECTIONS).flat();
    expect(sections.length).toBeGreaterThan(0);
    for (const s of sections) {
      const [path, id] = s.to.split("#");
      expect(id, s.to).toBeTruthy();
      expect(pageHtml(path ?? "/"), s.to).toContain(`id="${id}"`);
    }
  });

  it("gives every route a page and real text", () => {
    for (const r of ROUTES) {
      expect(PAGES[r.path], r.path).toBeTypeOf("function");
      if (r.group !== null) expect(GROUPS).toContain(r.group);
      expect(r.path).toMatch(/^\/([a-z]+(-[a-z]+)*)?$/);
      expect(r.description.length).toBeGreaterThan(30);
      expect(r.h1.trim()).toBe(r.h1);
    }
    expect(Object.keys(PAGES).sort()).toEqual(ROUTES.map((r) => r.path).sort());
  });

  it("maps paths to static files", () => {
    expect(htmlFileFor("/")).toBe("index.html");
    expect(htmlFileFor("/why")).toBe("why/index.html");
    expect(htmlFileFor("/run-a-node/")).toBe("run-a-node/index.html");
  });

  it("titles every document with the site name", () => {
    expect(documentTitle(route("/faq").title)).toBe("FAQ · Lataris");
    expect(documentTitle(NOT_FOUND.title)).toBe("Page not found · Lataris");
    expect(() => route("/nope")).toThrow();
  });
});

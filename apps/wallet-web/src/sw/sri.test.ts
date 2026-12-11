// vite/sri.ts: sha384 integrity on every script and stylesheet the built index.html loads, from the bytes
// written to disk.
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { addIntegrity, sri } from "../../vite/sri";

const sha384 = (s: string) => `sha384-${createHash("sha384").update(s).digest("base64")}`;
const FILES: Record<string, string> = {
  "assets/index-a1.js": "console.log(1)",
  "assets/index-b2.css": "body{color:red}",
  "assets/vendor-c3.js": "export const v=1",
};
const read = (path: string) => (path in FILES ? new TextEncoder().encode(FILES[path]) : null);

describe("addIntegrity", () => {
  it("adds integrity and crossorigin to module scripts, stylesheets and module preloads", () => {
    const html = [
      '<script type="module" crossorigin src="/assets/index-a1.js"></script>',
      '<link rel="modulepreload" crossorigin href="/assets/vendor-c3.js">',
      '<link rel="stylesheet" href="/assets/index-b2.css">',
      '<link rel="icon" href="/favicon.svg" type="image/svg+xml" />',
      '<link rel="manifest" href="/manifest.webmanifest">',
    ].join("\n");
    expect(addIntegrity(html, read).split("\n")).toEqual([
      `<script type="module" crossorigin src="/assets/index-a1.js" integrity="${sha384(FILES["assets/index-a1.js"] ?? "")}"></script>`,
      `<link rel="modulepreload" crossorigin href="/assets/vendor-c3.js" integrity="${sha384(FILES["assets/vendor-c3.js"] ?? "")}">`,
      `<link rel="stylesheet" href="/assets/index-b2.css" integrity="${sha384(FILES["assets/index-b2.css"] ?? "")}" crossorigin>`,
      '<link rel="icon" href="/favicon.svg" type="image/svg+xml" />',
      '<link rel="manifest" href="/manifest.webmanifest">',
    ]);
  });

  it("resolves relative paths, drops query and fragment, and replaces an integrity already there", () => {
    const html = `<script type="module" src="./assets/index-a1.js?v=1#x" integrity="sha384-old" crossorigin></script>`;
    expect(addIntegrity(html, read)).toBe(
      `<script type="module" src="./assets/index-a1.js?v=1#x" crossorigin integrity="${sha384(FILES["assets/index-a1.js"] ?? "")}"></script>`,
    );
  });

  it("refuses a script or stylesheet it cannot hash", () => {
    expect(() => addIntegrity('<script type="module" src="/assets/gone.js"></script>', read)).toThrow(/gone\.js/);
    expect(() => addIntegrity('<link rel="stylesheet" href="https://cdn.test/x.css">', read)).toThrow(/cdn\.test/);
    expect(() => addIntegrity('<script src="/../etc/passwd"></script>', read)).toThrow();
  });

  it("refuses an inline script (the page's policy would block it)", () => {
    expect(() => addIntegrity("<script>alert(1)</script>", read)).toThrow();
    expect(() => addIntegrity('<script type="module">import "./x.js"</script>', read)).toThrow();
  });
});

describe("sri()", () => {
  it("rewrites the index.html written to outDir", async () => {
    const root = mkdtempSync(join(tmpdir(), "ltr-sri-"));
    try {
      mkdirSync(join(root, "dist", "assets"), { recursive: true });
      for (const [p, s] of Object.entries(FILES)) writeFileSync(join(root, "dist", p), s);
      writeFileSync(join(root, "dist", "index.html"), '<script type="module" crossorigin src="/assets/index-a1.js"></script>');
      const plugin = sri();
      const hook = <T>(h: unknown) => (typeof h === "function" ? h : (h as { handler: T }).handler) as T;
      hook<(c: unknown) => void>(plugin.configResolved)({ root, build: { outDir: "dist" } });
      await hook<() => Promise<void> | void>(plugin.writeBundle)();
      expect(readFileSync(join(root, "dist", "index.html"), "utf8")).toContain(
        `integrity="${sha384(FILES["assets/index-a1.js"] ?? "")}"`,
      );
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

// sri(): Subresource Integrity for the browser wallet's index.html (docs: the browser wallet design,
// "Page security and pinning").
//
// Contract
// - Build only. After the bundle is written (writeBundle, order "post"), it reads <outDir>/index.html and
//   gives every `<script src>` and every `<link rel="stylesheet">` / `<link rel="modulepreload">` an
//   `integrity="sha384-…"` of the file's bytes on disk, and `crossorigin` when it has none. An integrity
//   already there is replaced.
// - Why the bytes on disk and not transformIndexHtml: Vite's own import analysis edits chunk code in its
//   generateBundle, after index.html's transformIndexHtml hooks ran, so a hash taken there can miss the
//   final bytes.
// - The build fails on a script or stylesheet it cannot hash (missing, outside outDir, another origin) and
//   on an inline <script>: the page's policy (script-src 'self', Integrity-Policy for scripts) would block
//   them.
// - It warns about chunks loaded with import(): the browser fetches them without integrity metadata, and
//   Integrity-Policy blocked-destinations=(script) then blocks them. Keep the page's code in chunks that
//   index.html loads, or that its scripts import statically (Vite preloads those, with integrity).
// - Put it before pinnedServiceWorker() in the plugin list: the worker pins index.html as sri() left it.

import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import type { Plugin } from "vite";

const TAG = /<(script|link)\b((?:[^>"']|"[^"]*"|'[^']*')*)>/gi;
const ATTR = /([^\s=/>]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?/g;

function attributes(raw: string): Map<string, string> {
  const out = new Map<string, string>();
  for (const m of raw.matchAll(ATTR)) {
    const name = m[1]?.toLowerCase();
    if (name !== undefined && !out.has(name)) out.set(name, m[2] ?? m[3] ?? m[4] ?? "");
  }
  return out;
}

/** The path under outDir that `url` names, or null when it is not a file of this site. */
function localPath(url: string): string | null {
  if (/^[a-z][a-z0-9+.-]*:|^\/\//i.test(url)) return null;
  const path = url.replace(/[?#].*$/, "").replace(/^\.?\//, "");
  let decoded: string;
  try {
    decoded = decodeURIComponent(path);
  } catch {
    return null;
  }
  const parts = decoded.split("/");
  return decoded !== "" && parts.every((p) => p !== "" && p !== "." && p !== "..") ? decoded : null;
}

/**
 * `html` with sha384 integrity (and crossorigin) on every script and stylesheet it loads. `read` returns
 * the bytes of a file of the build by its path under outDir ("assets/x.js"), or null. Throws on a
 * reference it cannot hash and on an inline script.
 */
export function addIntegrity(html: string, read: (path: string) => Uint8Array | null): string {
  return html.replace(TAG, (tag: string, name: string, raw: string) => {
    const attrs = attributes(raw);
    let url: string | undefined;
    if (name.toLowerCase() === "script") {
      url = attrs.get("src");
      if (url === undefined) throw new Error(`sri: inline <script> in index.html: ${tag}`);
    } else {
      const rel = (attrs.get("rel") ?? "").toLowerCase().split(/\s+/);
      if (!rel.includes("stylesheet") && !rel.includes("modulepreload")) return tag;
      url = attrs.get("href");
      if (url === undefined) return tag;
    }
    const path = localPath(url);
    const bytes = path === null ? null : read(path);
    if (bytes === null) throw new Error(`sri: cannot hash ${url} (not a file of this build)`);
    const integrity = `sha384-${createHash("sha384").update(bytes).digest("base64")}`;
    let body = raw.replace(/\s+integrity\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'>]+)/i, "");
    const selfClosing = /\s*\/\s*$/.exec(body);
    if (selfClosing) body = body.slice(0, selfClosing.index);
    body += ` integrity="${integrity}"`;
    if (!attrs.has("crossorigin")) body += " crossorigin";
    return `<${name}${body}${selfClosing ? " /" : ""}>`;
  });
}

export function sri(): Plugin {
  let outDir = "";
  return {
    name: "ltr:sri",
    apply: "build",
    configResolved(config) {
      outDir = resolve(config.root, config.build.outDir);
    },
    generateBundle(_options, bundle) {
      const lazy = Object.values(bundle).flatMap((c) => (c.type === "chunk" ? c.dynamicImports : []));
      if (lazy.length > 0) {
        this.warn(`chunks loaded with import() carry no integrity and Integrity-Policy blocks them: ${[...new Set(lazy)].join(", ")}`);
      }
    },
    writeBundle: {
      order: "post",
      handler() {
        const index = join(outDir, "index.html");
        const html = readFileSync(index, "utf8");
        const read = (path: string): Uint8Array | null => {
          try {
            return readFileSync(join(outDir, path));
          } catch {
            return null;
          }
        };
        writeFileSync(index, addIntegrity(html, read));
      },
    },
  };
}

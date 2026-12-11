// Serves dist/ with a plain static file server: no rewrites and no fallback to index.html, so the tests see
// exactly what a static host would serve. Build first (`pnpm build`).
import { existsSync, readFileSync, statSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

const DIST = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../dist");

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ttf": "font/ttf",
  ".woff2": "font/woff2",
  ".ico": "image/x-icon",
  ".webmanifest": "application/manifest+json",
  ".json": "application/json",
  ".webp": "image/webp",
  ".txt": "text/plain; charset=utf-8",
  ".xml": "application/xml",
};

/** The file under dist/ for a request path, or null (outside dist/, or missing). */
function resolve(urlPath: string): string | null {
  let rel: string;
  try {
    rel = decodeURIComponent(urlPath.split("?")[0] ?? "/");
  } catch {
    return null;
  }
  const file = path.resolve(DIST, `.${rel}`);
  if (file !== DIST && !file.startsWith(DIST + path.sep)) return null;
  if (existsSync(file) && statSync(file).isDirectory()) {
    const index = path.join(file, "index.html");
    return existsSync(index) ? index : null;
  }
  return existsSync(file) ? file : null;
}

export default async function setup() {
  if (!existsSync(path.join(DIST, "index.html"))) {
    throw new Error(`no build in ${DIST}: run \`pnpm --filter @ltr/website build\` first`);
  }
  const server = createServer((req, res) => {
    const file = resolve(req.url ?? "/");
    if (!file) {
      // A missing address gets the not-found page of its language: /es/… the Spanish one, as the deployed
      // site's error page does by the address's language prefix.
      const prefix = /^\/([A-Za-z]{2}(?:-[A-Za-z]{2})?)(?:\/|$)/.exec(decodeURIComponent((req.url ?? "/").split("?")[0] ?? "/"))?.[1];
      const own = prefix ? path.join(DIST, prefix, "404.html") : null;
      res.writeHead(404, { "content-type": TYPES[".html"] });
      res.end(readFileSync(own && existsSync(own) ? own : path.join(DIST, "404.html")));
      return;
    }
    res.writeHead(200, { "content-type": TYPES[path.extname(file)] ?? "application/octet-stream" });
    res.end(readFileSync(file));
  });
  await new Promise<void>((ok) => server.listen(0, "127.0.0.1", ok));
  const { port } = server.address() as AddressInfo;
  process.env.LTR_SITE_URL = `http://127.0.0.1:${port}`;
  return async () => {
    await new Promise<void>((ok) => server.close(() => ok()));
  };
}

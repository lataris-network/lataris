// Test helpers: read files of the repository this site describes.
import { readdirSync, readFileSync, statSync } from "node:fs";

/** The repository root (apps/website/src → ../../..). */
export const REPO = new URL("../../../", import.meta.url);

export function repoText(path: string): string {
  return readFileSync(new URL(path, REPO), "utf8");
}

/** Every file under `dir` (a URL of a directory), recursively. */
export function walk(dir: URL): URL[] {
  const out: URL[] = [];
  for (const name of readdirSync(dir)) {
    const u = new URL(name, dir);
    if (statSync(u).isDirectory()) out.push(...walk(new URL(`${name}/`, dir)));
    else out.push(u);
  }
  return out;
}

/** The site's own source files (pages, components, routes), without the tests. */
export function siteSources(): { file: string; text: string }[] {
  return walk(new URL("./", import.meta.url))
    .filter((u) => /\.(tsx|ts)$/.test(u.pathname) && !/\.test(-helpers)?\.ts$/.test(u.pathname))
    .map((u) => ({ file: u.pathname, text: readFileSync(u, "utf8") }));
}

// The site's pages: one table for the router, the navigation, the static build (vite.config.ts writes
// one HTML file per route, so any static host serves every address) and the end-to-end tests.
// Plain data only: vite.config.ts imports this file. The words are the catalogues' (src/i18n); ROUTES carries
// the English ones.
import { en } from "./i18n/en";

/** The groups of the main navigation, in its order. */
export type Group = "Learn" | "Use" | "Build";

export interface Route {
  /** The address, without the site's base path. */
  path: string;
  /** The page's one h1. */
  h1: string;
  /** The document title, before " · Lataris". */
  title: string;
  /** The link text in the navigation and the footer. */
  label: string;
  /** One sentence for the navigation. */
  description: string;
  /** The document title as search results and browser tabs show it, the site's name included. */
  seoTitle: string;
  /** The description search results and link previews show. */
  seoDescription: string;
  /** Its group in the main navigation; null for the home page and the pages only the footer lists. */
  group: Group | null;
}

export const SITE_NAME = "Lataris";

/** The pages, in the order of the navigation, with the group each belongs to. Their words (heading, title,
 * navigation label, description) are in the catalogues under `route.<slug>.*`. */
const ROUTE_TABLE: readonly { path: string; group: Group | null }[] = [
  { path: "/", group: null },
  { path: "/why", group: "Learn" },
  { path: "/how-it-works", group: "Learn" },
  { path: "/monetary-policy", group: "Learn" },
  { path: "/cryptography", group: "Learn" },
  { path: "/security", group: "Learn" },
  { path: "/download", group: "Use" },
  { path: "/wallets", group: "Use" },
  { path: "/run-a-node", group: "Use" },
  { path: "/mining", group: "Use" },
  { path: "/developers", group: "Build" },
  { path: "/community", group: "Build" },
  { path: "/status", group: null },
  { path: "/faq", group: null },
  { path: "/testnet", group: null },
];

/** The part of the catalogue keys that names a page: `why`, `how-it-works`, `home` for "/". */
export function routeSlug(path: string): string {
  return path === "/" ? "home" : path.slice(1);
}

/** A page's words in a language: `catalogue` is that language's catalogue, English fills any gap. */
export function routeText(path: string, catalogue: Readonly<Record<string, string>> = en): Pick<Route, "h1" | "title" | "label" | "description" | "seoTitle" | "seoDescription"> {
  const get = (k: string): string => catalogue[`route.${routeSlug(path)}.${k}`] ?? (en as Readonly<Record<string, string>>)[`route.${routeSlug(path)}.${k}`] ?? "";
  return {
    h1: get("h1"),
    title: get("title"),
    label: get("label"),
    description: get("description"),
    seoTitle: get("seo.title"),
    seoDescription: get("seo.description"),
  };
}

/** The pages with their English words (the language the tests and the sources are written in). */
export const ROUTES: readonly Route[] = ROUTE_TABLE.map((p) => ({ ...p, ...routeText(p.path) }));

export const NOT_FOUND = {
  h1: en["route.notfound.h1"],
  title: en["route.notfound.title"],
} as const;

/** The main navigation's groups. Status, the FAQ and Testnet are in the footer only. */
export const GROUPS: readonly Group[] = ["Learn", "Use", "Build"];

/** Sections of a page that the navigation also names under a group: Build lists the specification, the
 * APIs and the SDKs, which are sections of Developers. */
export const NAV_SECTIONS: Readonly<Partial<Record<Group, readonly { label: string; to: string; key: "nav.spec" | "nav.apis" | "nav.sdks" }[]>>> = {
  Build: [
    { label: en["nav.spec"], to: "/developers#spec", key: "nav.spec" },
    { label: en["nav.apis"], to: "/developers#apis", key: "nav.apis" },
    { label: en["nav.sdks"], to: "/developers#sdks", key: "nav.sdks" },
  ],
};

/** The route for `path`. Throws for a path that is not in the table (a programming error). */
export function route(path: string): Route {
  const r = ROUTES.find((x) => x.path === path);
  if (!r) throw new Error(`no route ${path}`);
  return r;
}

/** The full document title of a page. */
export function documentTitle(title: string): string {
  return `${title} · ${SITE_NAME}`;
}

/** The file a static host serves for `path` (relative to the build output). */
export function htmlFileFor(path: string): string {
  return path === "/" ? "index.html" : `${path.replace(/^\/+|\/+$/g, "")}/index.html`;
}

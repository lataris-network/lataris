import { pwaPluginOptions } from "@ltr/ui-kit/pwa-config";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";
import type { Plugin } from "vite";
import { VitePWA } from "vite-plugin-pwa";
import { defineConfig } from "vitest/config";
import { CATALOGUES } from "./src/i18n/catalogues.ts";
import { dirOf, LOCALES, type Locale, localePath } from "./src/i18n/paths.ts";
import { documentTitle, htmlFileFor, NOT_FOUND, ROUTES, routeText } from "./src/routes.ts";
import { CARD, NOT_FOUND_HEAD, pageHead, robotsTxt, siteUrl, sitemapXml } from "./src/seo.ts";

function escapeHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

/** Writes one HTML file per route and per language (`why/index.html`, `es/why/index.html`, …) and a 404.html
 * for each language, each with the page's own `<html lang dir>`, title, description, canonical address,
 * its alternates in every language and its link-preview card, so any static host serves every address
 * without a rewrite rule. The script and styles are the same hashed files for all of them. robots.txt and
 * sitemap.xml list the pages (src/seo.ts), all from the route table and the catalogues; the site's address
 * is LTR_WEBSITE_URL (default https://lataris.com/). */
function staticRoutes(): Plugin {
  const site = siteUrl(process.env.LTR_WEBSITE_URL);
  return {
    name: "ltr-static-routes",
    apply: "build",
    enforce: "post",
    generateBundle(_options, bundle) {
      const index = bundle["index.html"];
      if (!index || index.type !== "asset") this.error("index.html is missing from the bundle");
      const html = typeof index.source === "string" ? index.source : new TextDecoder().decode(index.source);
      const page = (locale: Locale, title: string, description: string | null, head: string) => {
        const text = CATALOGUES[locale];
        const say = (key: string) => escapeHtml(text[key] ?? CATALOGUES.en[key] ?? key);
        let out = html
          .replace(/<html lang="en" dir="ltr">/, `<html lang="${locale}" dir="${dirOf(locale)}">`)
          .replace(/<title>[^<]*<\/title>/, `<title>${escapeHtml(documentTitle(title))}</title>`)
          .replace(/<p>Lataris\. Money that outlasts the machine\.<\/p>/, `<p>${say("shell.noscript1")}</p>`)
          .replace(/<p>This site needs JavaScript to show its pages\.<\/p>/, `<p>${say("shell.noscript2")}</p>`);
        if (description) {
          out = out.replace(
            /<meta name="description" content="[^"]*" \/>/,
            `<meta name="description" content="${escapeHtml(description)}" />`,
          );
        }
        return out.replace("</head>", `  ${head}\n  </head>`);
      };
      for (const locale of LOCALES) {
        const text = CATALOGUES[locale];
        for (const r of ROUTES) {
          const fileName = htmlFileFor(localePath(locale, r.path));
          const words = routeText(r.path, text);
          const source = page(locale, words.title, words.description, pageHead(site, { path: r.path, ...words }, locale, text["card.alt"] ?? CARD.alt));
          if (fileName === "index.html") index.source = source;
          else this.emitFile({ type: "asset", fileName, source });
        }
        const notFound = text["route.notfound.title"] ?? NOT_FOUND.title;
        this.emitFile({
          type: "asset",
          fileName: locale === "en" ? "404.html" : `${locale}/404.html`,
          source: page(locale, notFound, null, NOT_FOUND_HEAD),
        });
      }
      this.emitFile({ type: "asset", fileName: "robots.txt", source: robotsTxt(site) });
      this.emitFile({ type: "asset", fileName: "sitemap.xml", source: sitemapXml(site) });
    },
  };
}

const base = process.env.LTR_SITE_BASE ?? "/";

// A static site: `vite build` writes dist/ and nothing serves it but a plain file server. LTR_SITE_BASE
// sets the path it is served under (default "/"). The build adds the web app manifest and a service worker
// (the kit's pwa-config.ts): pages network-first, each with its own HTML, and offline.html (its own entry)
// where a page was never kept.
export default defineConfig({
  base,
  plugins: [react(), staticRoutes(), VitePWA(pwaPluginOptions("website", base))],
  build: {
    outDir: "dist",
    assetsDir: "assets",
    target: "es2022",
    sourcemap: false,
    rolldownOptions: {
      input: {
        main: fileURLToPath(new URL("index.html", import.meta.url)),
        offline: fileURLToPath(new URL("offline.html", import.meta.url)),
      },
    },
  },
  test: {
    include: ["src/**/*.test.ts"],
  },
});

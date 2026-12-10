import { pwaPluginOptions } from "@ltr/ui-kit/pwa-config";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";
import type { Plugin } from "vite";
import { VitePWA } from "vite-plugin-pwa";
import { defineConfig } from "vitest/config";
import { documentTitle, htmlFileFor, NOT_FOUND, ROUTES } from "./src/routes.ts";
import { NOT_FOUND_HEAD, pageHead, robotsTxt, siteUrl, sitemapXml } from "./src/seo.ts";

function escapeHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

/** Writes one HTML file per route (`why/index.html`, …) and `404.html`, each with the page's own title and
 * description, so any static host serves every address without a rewrite rule. The script and styles are
 * the same hashed files for all of them. Each page also names its canonical address and its link-preview
 * card, and robots.txt and sitemap.xml list the pages (src/seo.ts), all from the route table; the site's
 * address is LTR_WEBSITE_URL (default https://lataris.com/). */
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
      const page = (title: string, description: string | null, head: string) => {
        let out = html.replace(/<title>[^<]*<\/title>/, `<title>${escapeHtml(documentTitle(title))}</title>`);
        if (description) {
          out = out.replace(
            /<meta name="description" content="[^"]*" \/>/,
            `<meta name="description" content="${escapeHtml(description)}" />`,
          );
        }
        return out.replace("</head>", `  ${head}\n  </head>`);
      };
      for (const r of ROUTES) {
        const fileName = htmlFileFor(r.path);
        const source = page(r.title, r.description, pageHead(site, r));
        if (fileName === "index.html") index.source = source;
        else this.emitFile({ type: "asset", fileName, source });
      }
      this.emitFile({ type: "asset", fileName: "404.html", source: page(NOT_FOUND.title, null, NOT_FOUND_HEAD) });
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

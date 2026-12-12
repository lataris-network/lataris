// browserManifest(): the web app manifest of the browser wallet (wallet.lataris.com), which makes it
// installable. The browser build has no vite-plugin-pwa (its worker is the pinned one, vite/pinned-sw.ts), so
// this plugin does the manifest's two jobs and nothing else: it links /manifest.webmanifest from index.html
// and writes that file into the build. The walletd build keeps vite-plugin-pwa's manifest (src/pwa.ts).
//
// Contract
// - The manifest is the kit's wallet manifest (apps/ui-kit/src/pwa-config.ts, manifestFor("wallet")): the
//   same name, icons, colours, start_url "/", scope "/", display "standalone" and id "/" as the walletd
//   build's. Its icons and screenshots are the files of public/, copied into the build like any other.
// - It is a file of the build like the rest: written before index.html's integrity pass (sri()) and the
//   service worker's pinning (pinnedServiceWorker()), so the worker holds its SHA-384 with the icons', serves
//   it from the pinned cache only, and the release's SHA256SUMS.wallet lists it (release_wallet_files hashes
//   every file of the build). Nothing in it is fetched from another origin.
// - The page's policy needs `manifest-src 'self'` (contrib/deploy/templates/caddy/sites/wallet.caddy, the
//   page's only policy: index.html carries no <meta> policy); Integrity-Policy covers scripts only, so the
//   <link rel="manifest"> carries no integrity, and sri() leaves it as it is.
// - Build only; the dev server and the walletd build do not use it.

import { manifestFor } from "@ltr/ui-kit/pwa-config";
import type { Plugin } from "vite";

export const MANIFEST_FILE = "manifest.webmanifest";

/** The manifest's bytes: the kit's wallet manifest, two-space JSON and a final newline (the build is reproducible). */
export function walletManifestJson(): string {
  return `${JSON.stringify(manifestFor("wallet", "/"), null, 2)}\n`;
}

export function browserManifest(): Plugin {
  return {
    name: "ltr:browser-manifest",
    apply: "build",
    transformIndexHtml: {
      order: "post",
      handler() {
        return [{ tag: "link", attrs: { rel: "manifest", href: `/${MANIFEST_FILE}` }, injectTo: "head" }];
      },
    },
    generateBundle() {
      this.emitFile({ type: "asset", fileName: MANIFEST_FILE, source: walletManifestJson() });
    },
  };
}

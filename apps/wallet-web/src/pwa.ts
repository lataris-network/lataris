// The web wallet's service worker (vite-plugin-pwa), as vite.config.ts builds it: the kit's "shell"
// worker (apps/ui-kit/src/pwa-config.ts), which keeps the built shell only. Nothing under /api is ever cached
// or answered by the worker: navigations there never fall back to the shell, every /api request goes to
// the network (NetworkOnly), and no file under api/ is ever precached, even one put in public/ by
// mistake. pwa.test.ts checks all three.
import { pwaPluginOptions } from "@ltr/ui-kit/pwa-config";

/** Files the worker never precaches: workbox's own default (node_modules), and anything under api/
 * (the kit's `**\/*.{js,css,html,woff2}` would otherwise take public/api/x.js, and the worker would then
 * answer /api/x.js itself). */
export const PRECACHE_IGNORES = ["**/node_modules/**/*", "api/**"];

export function walletPwaOptions() {
  const o = pwaPluginOptions("wallet");
  return { ...o, workbox: { ...o.workbox, globIgnores: PRECACHE_IGNORES } };
}

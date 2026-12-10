// `pnpm --filter @ltr/pos dev`: Vite serves the app and passes `/api` on to a running POS server.
// The proxy changes `Host` to the POS server's (`changeOrigin`), and the server takes a POST only
// when its `Origin` is `http://<Host>` (server/src/server.ts, checkOrigin). Vite rewrites `Origin`
// only for WebSockets, so here a request from the dev server's own page (Origin equal to
// `http://<the Host it was sent to>`) has its Origin changed to the POS server's as well. Any other
// Origin is passed on unchanged, and the POS server refuses it as before. Development only: the
// built app is served by the POS server itself.

import type { IncomingMessage } from "node:http";
import type { ProxyOptions } from "vite";

/** The `server.proxy` setting for a POS server at `target` (e.g. `http://127.0.0.1:47538`). */
export function devProxy(target: string): Record<string, ProxyOptions> {
  const targetOrigin = new URL(target).origin;
  return {
    "/api": {
      target,
      changeOrigin: true,
      configure(proxy) {
        proxy.on("proxyReq", (proxyReq, req: IncomingMessage) => {
          const origin = req.headers.origin;
          const host = req.headers.host;
          if (host !== undefined && origin === `http://${host}`) proxyReq.setHeader("origin", targetOrigin);
        });
      },
    },
  };
}

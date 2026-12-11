// The offline page (offline.html, its own entry): what the service worker answers for a page it has never
// kept while there is no connection (apps/ui-kit/src/pwa-config.ts). It is the site's own room: the rail
// with the lockup, an empty box door as the 404 page has, the way on as the view's one key tag, and the
// pages this device keeps, which still open. Every link is a plain page load, so the worker answers it.
import "@ltr/ui-kit/styles.css";
import "./site.css";
import { EmptyState, Logo, SkipLink } from "@ltr/ui-kit";
import { SITE_CACHES } from "@ltr/ui-kit/pwa-config";
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { Masthead } from "./components";
import { ROUTES, type Route } from "./routes";

const BASE = import.meta.env.BASE_URL;

/** A page's address under the site's base path. */
function href(path: string): string {
  return path === "/" ? BASE : `${BASE}${path.replace(/^\/+/, "")}`;
}

/** An address as a route's path: without the base, a closing slash or index.html. */
function routePath(pathname: string): string {
  const rest = pathname.startsWith(BASE) ? pathname.slice(BASE.length) : pathname.replace(/^\/+/, "");
  const trimmed = rest.replace(/(?:^|\/)index\.html$/, "").replace(/\/+$/, "");
  return `/${trimmed}`;
}

/** The pages this device keeps for reading offline, in the navigation's order: those read here, and the
 * start page, which the worker precaches with the shell (its index.html, under a revision query). */
async function keptPages(): Promise<Route[]> {
  if (typeof caches === "undefined") return [];
  const kept = new Set<string>();
  if (await caches.match(`${BASE}index.html`, { ignoreSearch: true })) kept.add("/");
  if (await caches.has(SITE_CACHES.pages)) {
    const cache = await caches.open(SITE_CACHES.pages);
    for (const r of await cache.keys()) kept.add(routePath(new URL(r.url).pathname));
  }
  return ROUTES.filter((r) => kept.has(r.path));
}

/** Whether the site answers now: any reply counts, a failed or timed-out request does not. A plain fetch is
 * not a navigation, so the worker leaves it to the network. */
async function siteAnswers(): Promise<boolean> {
  try {
    await fetch(window.location.href, { method: "HEAD", cache: "no-store", signal: AbortSignal.timeout(5000) });
    return true;
  } catch {
    return false;
  }
}

function OfflinePage() {
  const asked = ROUTES.find((r) => r.path === routePath(window.location.pathname));
  const [kept, setKept] = useState<Route[]>([]);
  useEffect(() => {
    keptPages().then(setKept, () => setKept([]));
    // The page comes back by itself with the connection. The browser's "online" is only a hint (it also
    // flickers when the network changes, and a reload then would cancel the page the reader just opened
    // from the list), so the page reloads only once the site itself answers.
    const back = () => {
      if (!navigator.onLine) return;
      void siteAnswers().then((answers) => {
        if (answers && navigator.onLine) window.location.reload();
      });
    };
    window.addEventListener("online", back);
    return () => window.removeEventListener("online", back);
  }, []);
  const others = kept.filter((r) => r !== asked);
  // The worker answers with this page whenever the network fails: offline, or with the site not answering.
  const heading = navigator.onLine === false ? "You are offline" : "The site is not answering";
  return (
    <div className="shell">
      <SkipLink />
      <header className="site-header">
        <div className="site-header-inner">
          <div className="site-bar">
            <a href={href("/")} className="brand" aria-label="Lataris, home">
              <Logo size={26} />
            </a>
          </div>
        </div>
      </header>
      <main id="main" className="page" tabIndex={-1}>
        <article className="article not-found offline">
          <Masthead h1={heading} />
          <div className="door not-found-door">
            <div className="not-found-body">
              <EmptyState
                action={
                  <a className="button button-primary" href={window.location.href}>
                    Try again
                  </a>
                }
              >
                {asked ? `${asked.label} is not kept on this device yet.` : "This page is not kept on this device yet."} It
                opens as soon as the connection returns.
              </EmptyState>
              {others.length > 0 && (
                <div className="offline-kept-group">
                  <h2 className="offline-kept" id="offline-kept">
                    Kept on this device
                  </h2>
                  <ul className="not-found-links" aria-labelledby="offline-kept">
                    {others.map((r) => (
                      <li key={r.path}>
                        <a href={href(r.path)}>{r.label}</a>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
          </div>
        </article>
      </main>
    </div>
  );
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <OfflinePage />
    </StrictMode>,
  );
}

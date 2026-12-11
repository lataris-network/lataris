// The offline page (offline.html, its own entry): what the service worker answers for a page it has never
// kept while there is no connection (apps/ui-kit/src/pwa-config.ts). It is the site's own room: the rail
// with the lockup, an empty box door as the 404 page has, the way on as the view's one key tag, and the
// pages this device keeps, which still open. Every link is a plain page load, so the worker answers it. It
// speaks the language of the address that was asked for (`/es/why` is Spanish), and lists the pages kept in it.
import "@ltr/ui-kit/styles.css";
import "./site.css";
import { EmptyState, Logo, SkipLink } from "@ltr/ui-kit";
import { SITE_CACHES } from "@ltr/ui-kit/pwa-config";
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { Masthead } from "./components";
import { loadCatalogue } from "./i18n/load";
import { dirOf, type Locale, localePath, splitLocale } from "./i18n/paths";
import { I18nProvider, useI18n } from "./i18n/use";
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

/** The language of the address that was asked for, and its page's path (`/es/why` is `es` and `/why`). */
const ASKED = splitLocale(routePath(window.location.pathname));

/** The pages this device keeps for reading offline in `locale`, in the navigation's order: those read here,
 * and the start page, which the worker precaches with the shell (its index.html, under a revision query). */
async function keptPages(locale: Locale): Promise<Route[]> {
  if (typeof caches === "undefined") return [];
  const kept = new Set<string>();
  if (await caches.match(`${BASE}index.html`, { ignoreSearch: true })) kept.add("/");
  if (await caches.has(SITE_CACHES.pages)) {
    const cache = await caches.open(SITE_CACHES.pages);
    for (const r of await cache.keys()) kept.add(routePath(new URL(r.url).pathname));
  }
  return ROUTES.filter((r) => kept.has(localePath(locale, r.path)));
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
  const x = useI18n();
  const asked = ROUTES.find((r) => r.path === ASKED.path);
  const [kept, setKept] = useState<Route[]>([]);
  useEffect(() => {
    keptPages(x.locale).then(setKept, () => setKept([]));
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
  }, [x.locale]);
  const others = kept.filter((r) => r !== asked);
  // The worker answers with this page whenever the network fails: offline, or with the site not answering.
  const heading = navigator.onLine === false ? x.t("offline.heading.offline") : x.t("offline.heading.down");
  return (
    <div className="shell">
      <SkipLink />
      <header className="site-header">
        <div className="site-header-inner">
          <div className="site-bar">
            <a href={href(localePath(x.locale, "/"))} className="brand" aria-label={x.t("nav.home")}>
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
                    {x.t("offline.retry")}
                  </a>
                }
              >
                {asked ? x.t("offline.asked", { page: x.route(asked.path).label }) : x.t("offline.unknown")}
              </EmptyState>
              {others.length > 0 && (
                <div className="offline-kept-group">
                  <h2 className="offline-kept" id="offline-kept">
                    {x.t("offline.kept")}
                  </h2>
                  <ul className="not-found-links" aria-labelledby="offline-kept">
                    {others.map((r) => (
                      <li key={r.path}>
                        <a href={href(localePath(x.locale, r.path))}>{x.route(r.path).label}</a>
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
  const { locale } = ASKED;
  document.documentElement.lang = locale;
  document.documentElement.dir = dirOf(locale);
  // The catalogue first, so the page is drawn once, in its language (English if it cannot be loaded).
  void loadCatalogue(locale).then((catalogue) => {
    createRoot(root).render(
      <StrictMode>
        <I18nProvider locale={locale} catalogue={catalogue}>
          <OfflinePage />
        </I18nProvider>
      </StrictMode>,
    );
  });
}

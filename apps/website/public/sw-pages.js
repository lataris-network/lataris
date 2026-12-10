// Loaded by the website's service worker (sw.js, built by vite-plugin-pwa from apps/ui-kit/src/pwa-config.ts).
// When a new worker takes over, the pages kept for reading offline ("ltr-pages", SITE_CACHES.pages) still
// name the scripts and styles of the build they came from, which the new worker no longer keeps. So it
// fetches each kept page again, from the server (past the browser's HTTP cache), into the same cache: the
// reader keeps every page they had, now naming the files of the build that runs. A page that cannot be
// fetched then (no connection, or gone from the site) is let go, since it could no longer open offline.
// The start page needs nothing here: the new worker precaches it with the shell.
const KEPT_PAGES = "ltr-pages";
// The pages' own network timeout (pwa-config.ts): navigations wait while a new worker activates.
const REFETCH_TIMEOUT_MS = 6000;

async function refetch(url) {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), REFETCH_TIMEOUT_MS);
  try {
    const response = await fetch(url, { cache: "no-cache", credentials: "same-origin", signal: abort.signal });
    // Only a page that opens as itself: a redirect cannot answer a navigation, and an error is not kept.
    return response.status === 200 && !response.redirected ? response : null;
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

async function refreshKeptPages() {
  if (!(await caches.has(KEPT_PAGES))) return;
  const cache = await caches.open(KEPT_PAGES);
  const kept = await cache.keys();
  await Promise.all(
    kept.map(async (request) => {
      const fresh = await refetch(request.url);
      if (fresh) await cache.put(request, fresh);
      else await cache.delete(request);
    }),
  );
}

self.addEventListener("activate", (event) => {
  event.waitUntil(refreshKeptPages());
});

import "@ltr/ui-kit/styles.css";
import "@ltr/ui-kit/i18n.css";
import "./app.css";
import "./everyday.css";
import { Announcer, applyStoredTheme, startPwa } from "@ltr/ui-kit";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { LanguageProvider, startLanguage } from "./i18n/language";

// The language comes first: the app's modules are loaded after it is set, since text that a module computes
// when it loads stays in the language it loaded with (i18n/t.ts). The browser wallet offers the browser's
// language, the desktop app takes it.
const BROWSER = import.meta.env.VITE_WALLET_BACKEND === "browser";
const locale = await startLanguage(BROWSER);
const [{ ApiError }, { App }, { SessionProvider }] = await Promise.all([import("./api"), import("./App"), import("./session")]);

const client = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 5_000,
      retry: (count, err) => !(err instanceof ApiError && err.status !== 0) && count < 2,
    },
  },
});

// A light or dark scheme chosen by hand (Settings, "Appearance"), before the first paint of the app.
applyStoredTheme();

// The installable app (desktop): the shell's service worker (built by vite-plugin-pwa; none in
// development), the "Reload" plate for a new version and the install offer (the kit's pwa.tsx). Inside the
// desktop app's wallet window the kit registers no worker and offers no install: that window keeps
// nothing on disk.
const root = document.getElementById("root");
if (root && BROWSER) {
  // The browser wallet (wallet.lataris.com): the vault's worker and its own pinned service worker.
  void import("./browser/mount").then((m) => m.mountBrowser(root, client, locale));
} else if (root) {
  startPwa({ app: "wallet", serviceWorker: import.meta.env.PROD ? { url: "/sw.js", scope: "/", update: "prompt" } : null });
  createRoot(root).render(
    <StrictMode>
      <LanguageProvider initial={locale}>
        <QueryClientProvider client={client}>
          <Announcer>
            <BrowserRouter>
              <SessionProvider>
                <App />
              </SessionProvider>
            </BrowserRouter>
          </Announcer>
        </QueryClientProvider>
      </LanguageProvider>
    </StrictMode>,
  );
}

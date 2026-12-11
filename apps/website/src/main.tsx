import "@ltr/ui-kit/styles.css";
import "@ltr/ui-kit/i18n.css";
import "./site.css";
import { readStoredLocale, startPwa } from "@ltr/ui-kit";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { App } from "./App";
import { I18nProvider } from "./i18n/use";
import { loadCatalogue } from "./i18n/load";
import { localePath, splitLocale, stripBase } from "./i18n/paths";
import { ROUTES } from "./routes";

// The site's service worker (built by vite-plugin-pwa; none in development): pages network-first, the
// offline page where one was never kept. A new version takes over at once (pages are fetched fresh anyway).
// The site makes no install offer of its own: the browser's menu installs it.
startPwa({
  app: "website",
  serviceWorker: import.meta.env.PROD ? { url: `${import.meta.env.BASE_URL}sw.js`, scope: import.meta.env.BASE_URL, update: "auto" } : null,
  offerInstall: false,
});

const base = import.meta.env.BASE_URL;
const { locale, path } = splitLocale(stripBase(window.location.pathname, base));

// The English address of a page for a reader who has chosen another language (the language menu, or the
// offer's answer) opens that language's page: the choice is theirs and it is kept. Only the English
// addresses do this; a page in any language is shown as it was asked for, and no link is ever rewritten.
const chosen = readStoredLocale();
if (locale === "en" && chosen !== null && chosen !== "en" && ROUTES.some((r) => r.path === path)) {
  window.location.replace(`${base.replace(/\/+$/, "")}${localePath(chosen, path)}${window.location.search}${window.location.hash}`);
} else {
  const root = document.getElementById("root");
  if (root) {
    // The page's own language is loaded before it is drawn: it never shows keys or English first.
    void loadCatalogue(locale).then((catalogue) =>
      createRoot(root).render(
        <StrictMode>
          <I18nProvider locale={locale} catalogue={catalogue}>
            <BrowserRouter basename={base}>
              <App />
            </BrowserRouter>
          </I18nProvider>
        </StrictMode>,
      ),
    );
  }
}

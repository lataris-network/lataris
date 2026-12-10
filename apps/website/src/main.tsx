import "@ltr/ui-kit/styles.css";
import "./site.css";
import { startPwa } from "@ltr/ui-kit";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { App } from "./App";

// The site's service worker (built by vite-plugin-pwa; none in development): pages network-first, the
// offline page where one was never kept. A new version takes over at once (pages are fetched fresh anyway).
// The site makes no install offer of its own: the browser's menu installs it.
startPwa({
  app: "website",
  serviceWorker: import.meta.env.PROD ? { url: `${import.meta.env.BASE_URL}sw.js`, scope: import.meta.env.BASE_URL, update: "auto" } : null,
  offerInstall: false,
});

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <BrowserRouter basename={import.meta.env.BASE_URL}>
        <App />
      </BrowserRouter>
    </StrictMode>,
  );
}

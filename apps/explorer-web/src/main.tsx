import "@ltr/ui-kit/styles.css";
import "./app.css";
import { Announcer, startPwa } from "@ltr/ui-kit";
import { onlineManager, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { ApiError } from "./api";
import { App } from "./App";
import { LiveProvider } from "./live";

const client = new QueryClient({
  defaultOptions: {
    queries: {
      // Live events drive refreshes; a slow poll is the fallback.
      staleTime: 10_000,
      refetchInterval: 60_000,
      retry: (count, err) => !(err instanceof ApiError && err.status >= 400 && err.status < 500) && count < 2,
    },
  },
});

// The installable app: the shell's service worker (built by vite-plugin-pwa; none in development), the
// "Reload" plate for a new version, the install offer and the offline state (the kit's pwa.tsx).
startPwa({ app: "explorer", serviceWorker: import.meta.env.PROD ? { url: "/sw.js", scope: "/", update: "prompt" } : null });
// The queries start from the browser's own state (TanStack Query assumes online until an "offline" event):
// opened without a connection, their requests wait and go out when the "online" event comes, and the
// pages say their figures will appear then (connection.ts).
onlineManager.setOnline(navigator.onLine !== false);

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <QueryClientProvider client={client}>
        <Announcer>
          <LiveProvider>
            <BrowserRouter>
              <App />
            </BrowserRouter>
          </LiveProvider>
        </Announcer>
      </QueryClientProvider>
    </StrictMode>,
  );
}

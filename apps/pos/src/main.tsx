import "@ltr/ui-kit/styles.css";
import "./app.css";
import { Announcer, startPwa } from "@ltr/ui-kit";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";

// The installable app: the shell's service worker (built by vite-plugin-pwa; none in development), the
// "Reload" plate for a new version, the install offer and the offline state (the kit's pwa.tsx).
startPwa({ app: "pos", serviceWorker: import.meta.env.PROD ? { url: "/sw.js", scope: "/", update: "prompt" } : null });

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <Announcer>
        <App />
      </Announcer>
    </StrictMode>,
  );
}

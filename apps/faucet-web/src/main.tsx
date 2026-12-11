import "@ltr/ui-kit/styles.css";
import "@ltr/ui-kit/i18n.css";
import "./app.css";
import { Announcer, detectLocale, LocaleProvider, readStoredLocale } from "@ltr/ui-kit";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      {/* The language: the reader's stored choice, else the browser's (the apps follow the browser and have a menu). */}
      <LocaleProvider initial={detectLocale({ stored: readStoredLocale(), languages: navigator.languages ?? [navigator.language] })}>
        <Announcer>
          <App />
        </Announcer>
      </LocaleProvider>
    </StrictMode>,
  );
}

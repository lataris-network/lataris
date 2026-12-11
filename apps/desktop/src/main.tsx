import "@ltr/ui-kit/styles.css";
import "@ltr/ui-kit/i18n.css";
import "./app.css";
import { Announcer, detectLocale, LocaleProvider, readStoredLocale, useLocale } from "@ltr/ui-kit";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { setLanguage } from "./i18n/t";

/** The app in the language of the menu: set before the screen renders, so one render is in one language. */
function Localized() {
  const { locale } = useLocale();
  setLanguage(locale);
  return <App />;
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      {/* The language: the reader's stored choice, else the system's (the browser's list in the webview). */}
      <LocaleProvider initial={detectLocale({ stored: readStoredLocale(), languages: navigator.languages ?? [navigator.language] })}>
        <Announcer>
          <Localized />
        </Announcer>
      </LocaleProvider>
    </StrictMode>,
  );
}

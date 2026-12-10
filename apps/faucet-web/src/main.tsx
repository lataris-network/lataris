import "@ltr/ui-kit/styles.css";
import "./app.css";
import { Announcer } from "@ltr/ui-kit";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";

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

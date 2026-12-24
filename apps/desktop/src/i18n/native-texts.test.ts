// The texts the system shows for the app (tray menu, notifications, the wallet window's title, the save dialog, the
// question before a payment link replaces a payment being written) are made in
// Rust. The app sends them from the screen's language, and before the screen has, Rust uses the system language's
// from src-tauri/native-texts.json. That file is made from the catalogues' `native.…` keys: this test fails when it is
// out of step. `WRITE_NATIVE_TEXTS=1 pnpm --filter @ltr/desktop test native-texts` writes it.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { LOCALE_INFO, LOCALES } from "@ltr/ui-kit";
import { expect, it } from "vitest";
import { CATALOGUES } from "./index";

const FILE = fileURLToPath(new URL("../../src-tauri/native-texts.json", import.meta.url));

function made(): Record<string, Record<string, string>> {
  const out: Record<string, Record<string, string>> = {};
  for (const l of LOCALES) {
    const c = CATALOGUES[l] ?? {};
    const text = (k: string) => c[`native.${k}`] ?? "";
    out[l] = {
      tray_show: text("tray_show"),
      tray_wallet: text("tray_wallet"),
      tray_quit: text("tray_quit"),
      tray_tooltip: text("tray_tooltip"),
      notify_title: text("notify_title"),
      payment_received: text("payment_received"),
      payment_confirmed: text("payment_confirmed"),
      payments_several: text("payments_several"),
      wallet_window: text("wallet_window"),
      dialog_save_diagnostics: text("dialog_save_diagnostics"),
      dialog_text_files: text("dialog_text_files"),
      link_replace_send: text("link_replace_send"),
      link_open: text("link_open"),
      link_keep: text("link_keep"),
      start_failed: text("start_failed"),
      app_stopped: text("app_stopped"),
      webview_stuck: text("webview_stuck"),
      error_log: text("error_log"),
      file_not_saved: text("file_not_saved"),
      decimal_mark: LOCALE_INFO[l].decimal,
    };
  }
  return out;
}

it("native-texts.json holds the catalogues' native texts in all thirteen languages", () => {
  const want = `${JSON.stringify(made(), null, 2)}\n`;
  if (process.env.WRITE_NATIVE_TEXTS === "1") writeFileSync(FILE, want);
  expect(readFileSync(FILE, "utf8")).toBe(want);
});

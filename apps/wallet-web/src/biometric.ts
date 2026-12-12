// Unlock with fingerprint or face, in the Android app only (docs/ANDROID.md, "Biometric unlock"). The app's window
// script defines `__LATARIS_BIOMETRIC__`; anywhere else (a browser, the desktop app, the browser wallet) it is absent
// and nothing of this is shown. The page asks; the app shows the phone's prompt and unlocks the wallet in the page's
// own session, so the page may sign as after a password unlock. The password the prompt opens never reaches the page.
import { ApiError } from "./api";
import { failureText } from "./errorreason";
import { t } from "./i18n/t";

/** Why it turned itself off (its sealed password deleted). */
export type OffReason = "biometrics_changed" | "password_changed" | "wallet_changed" | "wallet_removed";
/** Why the password is needed before the next fingerprint or face unlock. */
export type NeedsPassword = "attempts" | "time";

export interface BiometricStatus {
  /** What the phone's sensor offers (`none_enrolled`: a sensor with no fingerprint or face enrolled). */
  sensor: "strong" | "none_enrolled" | "unavailable";
  /** The phone has a strong fingerprint or face sensor with one enrolled. */
  available: boolean;
  enabled: boolean;
  needs_password: NeedsPassword | null;
  failures_left: number;
  /** Why it turned itself off, until it is turned on again or the notice dismissed. */
  off_reason: OffReason | null;
}

export type Outcome = "done" | "cancelled" | "needs_password" | "turned_off" | "unavailable" | "refused" | "failed";

/** Every step's answer: how it ended, the state now, and the wallet service's error or what failed. */
export interface BiometricAnswer {
  outcome: Outcome;
  status: BiometricStatus;
  error: { code?: number; message?: string; data?: Record<string, unknown> } | null;
}

/** The prompt's title and its button, in the reader's language. */
export interface PromptTexts {
  title: string;
  cancel: string;
}

/** The app's calls (apps/mobile/src-tauri/src/shim.js). */
export interface BiometricBridge {
  status(): Promise<BiometricAnswer>;
  enable(password: string, texts: PromptTexts): Promise<BiometricAnswer>;
  /** Turn it off; also dismisses why it turned itself off. */
  disable(): Promise<BiometricAnswer>;
  unlock(secs: number, texts: PromptTexts): Promise<BiometricAnswer>;
}

/** The app's calls, or null outside the Android app. */
export function biometricBridge(): BiometricBridge | null {
  return (globalThis as { __LATARIS_BIOMETRIC__?: BiometricBridge }).__LATARIS_BIOMETRIC__ ?? null;
}

/** Whether the unlock screen offers the fingerprint or face. */
export function offersUnlock(s: BiometricStatus | undefined): boolean {
  return s !== undefined && s.available && s.enabled && s.needs_password === null;
}

/** Whether Settings shows the section: the phone can, it is on, or it turned itself off (to say why). */
export function showsSettings(s: BiometricStatus): boolean {
  return s.available || s.enabled || s.off_reason !== null;
}

export function offReasonText(r: OffReason): string {
  switch (r) {
    case "biometrics_changed":
      return t("biometric.off_biometrics_changed");
    case "password_changed":
      return t("biometric.off_password_changed");
    case "wallet_changed":
      return t("biometric.off_wallet_changed");
    case "wallet_removed":
      return t("biometric.off_wallet_removed");
  }
}

export function needsPasswordText(n: NeedsPassword): string {
  return n === "attempts" ? t("biometric.needs_password_attempts") : t("biometric.needs_password_time");
}

/** What to tell the reader after a step (null: nothing, it went as asked or they closed the prompt). */
export function answerText(a: BiometricAnswer): string | null {
  switch (a.outcome) {
    case "done":
    case "cancelled":
      return null;
    case "needs_password":
      return needsPasswordText(a.status.needs_password ?? "attempts");
    case "turned_off":
      return a.status.off_reason === null ? t("biometric.unavailable") : offReasonText(a.status.off_reason);
    case "unavailable":
      return t("biometric.unavailable");
    case "refused": {
      const e = new ApiError(200, a.error?.message ?? "", a.error?.code ?? null, a.error?.data ?? null);
      return failureText(e) ?? e.message;
    }
    case "failed":
      return t("biometric.the_phone_could_not_do_it", { detail: a.error?.message ?? "" });
  }
}

export function promptTexts(kind: "unlock" | "enable"): PromptTexts {
  return {
    title: kind === "unlock" ? t("biometric.prompt_unlock") : t("biometric.prompt_turn_on"),
    cancel: t("biometric.prompt_use_password"),
  };
}

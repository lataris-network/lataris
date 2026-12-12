import { afterEach, describe, expect, it } from "vitest";
import {
  answerText,
  type BiometricAnswer,
  type BiometricStatus,
  biometricBridge,
  needsPasswordText,
  offersUnlock,
  offReasonText,
  promptTexts,
  showsSettings,
} from "./biometric";
import { t } from "./i18n/t";

function status(over: Partial<BiometricStatus> = {}): BiometricStatus {
  return { sensor: "strong", available: true, enabled: true, needs_password: null, failures_left: 5, off_reason: null, ...over };
}

function answer(over: Partial<BiometricAnswer> = {}): BiometricAnswer {
  return { outcome: "done", status: status(), error: null, ...over };
}

const holder = globalThis as { __LATARIS_BIOMETRIC__?: unknown };

afterEach(() => {
  delete holder.__LATARIS_BIOMETRIC__;
});

describe("where biometric unlock is offered", () => {
  it("is nowhere but the Android app, whose window script defines it", () => {
    expect(biometricBridge()).toBeNull();
    const app = { status: () => Promise.resolve(answer()) };
    holder.__LATARIS_BIOMETRIC__ = app;
    expect(biometricBridge()).toBe(app);
  });

  it("offers the fingerprint on the unlock screen only when on, usable and not waiting for the password", () => {
    expect(offersUnlock(status())).toBe(true);
    expect(offersUnlock(undefined)).toBe(false);
    expect(offersUnlock(status({ enabled: false }))).toBe(false);
    expect(offersUnlock(status({ available: false }))).toBe(false);
    expect(offersUnlock(status({ needs_password: "attempts" }))).toBe(false);
    expect(offersUnlock(status({ needs_password: "time" }))).toBe(false);
  });

  it("shows Settings' section when the phone can, when it is on, or to say why it turned off", () => {
    expect(showsSettings(status({ enabled: false }))).toBe(true);
    expect(showsSettings(status({ available: false }))).toBe(true);
    expect(showsSettings(status({ available: false, enabled: false, off_reason: "password_changed" }))).toBe(true);
    expect(showsSettings(status({ available: false, enabled: false }))).toBe(false);
  });
});

describe("what the page says", () => {
  it("says why it turned itself off, one sentence per reason", () => {
    const reasons = ["biometrics_changed", "password_changed", "wallet_changed", "wallet_removed"] as const;
    const texts = reasons.map(offReasonText);
    expect(new Set(texts).size).toBe(reasons.length);
    expect(texts[0]).toBe(t("biometric.off_biometrics_changed"));
  });

  it("says why the password is needed this time", () => {
    expect(needsPasswordText("attempts")).toBe(t("biometric.needs_password_attempts"));
    expect(needsPasswordText("time")).toBe(t("biometric.needs_password_time"));
  });

  it("says nothing after a step that went as asked, or a prompt the person closed", () => {
    expect(answerText(answer())).toBeNull();
    expect(answerText(answer({ outcome: "cancelled" }))).toBeNull();
  });

  it("words the wallet service's refusals as the rest of the wallet does", () => {
    const refused = answer({
      outcome: "refused",
      error: { code: -14, message: "wrong password", data: { reason: "wrong_password" } },
    });
    expect(answerText(refused)).toBe(t("err.wrong_password"));
    const locked = answer({ outcome: "refused", error: { code: -13, message: "unlock first", data: { reason: "wallet_locked" } } });
    expect(answerText(locked)).toBe(t("err.wallet_locked"));
  });

  it("says why when it turned off or needs the password", () => {
    const off = answer({ outcome: "turned_off", status: status({ enabled: false, off_reason: "biometrics_changed" }) });
    expect(answerText(off)).toBe(offReasonText("biometrics_changed"));
    const again = answer({ outcome: "needs_password", status: status({ needs_password: "attempts", failures_left: 0 }) });
    expect(answerText(again)).toBe(needsPasswordText("attempts"));
  });

  it("names a failure of the phone with its own words", () => {
    const failed = answer({ outcome: "failed", error: { message: "Keystore busy" } });
    expect(answerText(failed)).toBe(t("biometric.the_phone_could_not_do_it", { detail: "Keystore busy" }));
    expect(answerText(answer({ outcome: "unavailable" }))).toBe(t("biometric.unavailable"));
  });

  it("gives the prompt its words in the reader's language", () => {
    expect(promptTexts("unlock")).toEqual({ title: t("biometric.prompt_unlock"), cancel: t("biometric.prompt_use_password") });
    expect(promptTexts("enable").title).toBe(t("biometric.prompt_turn_on"));
  });
});

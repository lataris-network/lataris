// The failures a person can meet are named by stable reasons (docs/RPC.md, "Error reasons"): each has a sentence in
// all thirteen catalogues, the figures its sentence takes, and the Rust that raises a reason and the table here agree.
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { placeholders } from "@ltr/ui-kit";
import { afterEach, describe, expect, it } from "vitest";
import { ApiError, Code } from "./api";
import { isReason, REASON_LIST, REASONS, reasonKey, reasonOf } from "./errorreason";
import { en } from "./i18n/en";
import { catalogues, LANGUAGE_CODES, loadLanguage, setLanguage } from "./i18n/t";
import { errorText } from "./pages/common";
import { quoteErrorText } from "./pages/SwapApi";

const ROOT = fileURLToPath(new URL("../../../", import.meta.url));
const read = (p: string) => readFileSync(ROOT + p, "utf8");

/** The reasons the Rust sources raise (the places listed in docs/RPC.md, "Error reasons"). */
function rustReasons(): Set<string> {
  const found = new Set<string>();
  const files = [
    "crates/ltr-wallet-api/src/methods.rs",
    "crates/ltr-wallet-api/src/methods/control.rs",
    "crates/ltr-wallet-api/src/attempts.rs",
    "crates/ltr-wallet-api/src/swap/runtime.rs",
    "crates/ltr-wallet/src/wallet.rs",
    "crates/ltr-wallet/src/wallet/aside.rs",
    "crates/ltr-wallet/src/watchframes.rs",
    "crates/ltr-wallet/src/wallet/everyday.rs",
    "crates/ltr-wallet/src/wallet/making.rs",
    "crates/ltr-wallet/src/wallet/migrate.rs",
    "crates/ltr-wallet/src/wallet/treevaults.rs",
    "crates/ltr-wallet/src/multisig.rs",
    "crates/ltr-wallet-api/src/methods/multisig.rs",
    "crates/ltr-wallet/src/treevault.rs",
    "crates/ltr-wallet-api/src/methods/vaults.rs",
    "crates/ltr-wallet/src/error.rs",
    "crates/ltr-wallet/src/split.rs",
    "crates/ltr-wallet-api/src/methods/sheets.rs",
    "crates/ltr-swap/src/error.rs",
    "crates/ltr-rpc/src/lib.rs",
    "crates/ltr-rpc/src/jsonrpc.rs",
    "crates/ltr-json/src/params.rs",
    "crates/ltr-wallet-web/src/vault.rs",
    "bins/ltr-walletd/src/lib.rs",
    "bins/ltr-walletd/src/service.rs",
    "bins/ltr-walletd/src/methods.rs",
  ];
  for (const f of files) {
    // Up to the tests module: a switch or a hook for tests can stand anywhere above it.
    const src = read(f).split(/^#\[cfg\(test\)\]\nmod tests\b/m)[0] ?? "";
    for (const m of src.matchAll(/(?:with_reason|reasoned|QuoteFail::new)\(\s*"([a-z_]+)"/g)) found.add(m[1] as string);
    if (f.endsWith("wallet-api/src/methods.rs")) for (const m of src.matchAll(/Some\("([a-z_]+)"\)/g)) found.add(m[1] as string);
    for (const m of src.matchAll(/reason:\s*"([a-z_]+)"/g)) found.add(m[1] as string);
    // The shared wallet's checks name their reason as the first argument of `bad` and `bad_cosigner`.
    if (f.endsWith("ltr-wallet/src/multisig.rs")) for (const m of src.matchAll(/\bbad(?:_cosigner)?\(\s*"([a-z_]+)"/g)) found.add(m[1] as string);
    // The sheets' reasons are raised through a closure, `r("share_checksum")` (crates/ltr-wallet/src/split.rs).
    if (f.endsWith("ltr-wallet/src/split.rs")) for (const m of src.matchAll(/\br\(\s*"([a-z_]+)"/g)) found.add(m[1] as string);
    for (const m of src.matchAll(/\(\s*"[^"]+",\s*"(swap_[a-z_]+)",?\s*\)/g)) found.add(m[1] as string);
    if (f.endsWith("ltr-swap/src/error.rs")) for (const m of src.matchAll(/map_or\(\s*"([a-z_]+)"/g)) found.add(m[1] as string);
    if (f.endsWith("ltr-swap/src/error.rs")) for (const m of src.matchAll(/=> "([a-z_]+)",/g)) found.add(m[1] as string);
  }
  return found;
}

describe("the reasons of failures", () => {
  afterEach(() => setLanguage("en"));

  it("have a sentence in the English catalogue and in each of the other twelve", async () => {
    await Promise.all(LANGUAGE_CODES.map(loadLanguage));
    expect(Object.keys(catalogues).sort()).toEqual([...LANGUAGE_CODES].sort());
    const problems: string[] = [];
    for (const [code, c] of Object.entries(catalogues)) {
      for (const r of REASON_LIST) {
        const text = (c as Record<string, string | undefined>)[reasonKey(r)];
        if (text === undefined || text.trim() === "") problems.push(`${code}: no sentence for ${r}`);
      }
    }
    expect(problems).toEqual([]);
  });

  it("have no sentence without a reason (a key that nothing can ask for)", () => {
    const keys = Object.keys(en).filter((k) => k.startsWith("err."));
    expect(keys.sort()).toEqual(REASON_LIST.map((r) => reasonKey(r)).sort());
  });

  it("take, from the failure, every figure their sentence writes", () => {
    for (const r of REASON_LIST) {
      const wanted = placeholders((en as Record<string, string>)[reasonKey(r)] ?? "");
      const given = Object.keys(REASONS[r]({}, "message")).sort();
      expect(given, r).toEqual(wanted);
    }
  });

  it("are the ones the Rust sources raise, and every one of those is known here", () => {
    const raised = rustReasons();
    const unknown = [...raised].filter((r) => !isReason(r));
    expect(unknown).toEqual([]);
    // Reasons only this side makes up: a session the service no longer knows, a missing wallet answered by an older service, a
    // large call that did not arrive in time.
    const tsOnly = new Set(["session_expired", "session_refused", "sign_in_link_refused", "upload_too_slow"]);
    const unraised = REASON_LIST.filter((r) => !raised.has(r) && !tsOnly.has(r));
    expect(unraised).toEqual([]);
  });

  it("are shown in the language of the reader, the figures filled in", async () => {
    await loadLanguage("de");
    setLanguage("de");
    const e = new ApiError(200, "insufficient funds: need 9 units, 4 spendable", Code.INSUFFICIENT_FUNDS, {
      reason: "insufficient_funds",
      needed_units: 150_000_000,
      available_units: 50_000_000,
    });
    const text = errorText(e);
    expect(text).not.toBe(e.message);
    expect(text).toContain("1.5");
    expect(text).toContain("0.5");
    expect(text).not.toMatch(/\{\w+\}/);
  });

  it("fall back to the service's own words only for a reason this wallet does not know, or none", () => {
    const unknown = new ApiError(200, "something new happened", -4, { reason: "a_reason_from_a_newer_service" });
    expect(reasonOf(unknown)).toBeNull();
    expect(errorText(unknown)).toBe("something new happened");
    expect(errorText(new ApiError(200, "no such invoice", -8))).toBe("no such invoice");
    // An older service names no reason: the code still says what it can.
    expect(errorText(new ApiError(200, "wrong password", Code.WRONG_PASSWORD))).toBe(en["err.wrong_password"]);
    expect(errorText(new ApiError(401, "no session"))).toBe(en["err.session_expired"]);
    expect(errorText(new ApiError(429, "slow down"))).toBe(en["err.rate_limited"]);
    // The sign-in's own 401 is a link that is used up or expired, not a session that ended (api.ts, signIn).
    expect(errorText(new ApiError(401, "that link is used up or expired", null, { reason: "sign_in_link_refused" }))).toBe(en["err.sign_in_link_refused"]);
  });

  it("word a wrong network's address with the test network called testnet", () => {
    const e = new ApiError(200, "x: address is for main, expected devnet", -5, { reason: "address_wrong_network", found: "main", expected: "devnet" });
    expect(errorText(e)).toBe("That address is for main, but this wallet is on testnet.");
  });

  it("word a maker's refusal by its reason", () => {
    expect(quoteErrorText("paused", "swap_maker_paused")).toBe(en["err.swap_maker_paused"]);
    expect(quoteErrorText("takes from 1 to 2", "swap_amount_range", { min_units: 100_000_000, max_units: 200_000_000, asset: "BTC" })).toBe("This maker takes from 1\u00a0BTC to 2\u00a0BTC.");
    expect(quoteErrorText("odd", "not_a_reason")).toBe("odd");
  });
});

// The shared wallet's screens (pages/Shared*.tsx), rendered to markup: the comparison before the wallet is written, the
// review a cosigner reads before signing and when "Sign" and "Send" are offered, the start screen of a device whose keys
// wait, and the sentence of each failure.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { describe, expect, it } from "vitest";
import { ApiError, type Decoded, type SharedSetup, type WalletInfo } from "../api";
import { en } from "../i18n/en";
import { catalogues, LANGUAGE_CODES, loadLanguage } from "../i18n/t";
import { SessionProvider } from "../session";
import { defaultThreshold } from "../shared";
import { HowStep, KeysForm, OthersStep } from "./SharedCreate";
import { CosignActions, CosignReview, SharedSendControls } from "./SharedPay";
import { CompareCode, errorText } from "./common";
import { CompareStep, DiscardKeys, SaveSetup, SetupLedger } from "./SharedParts";
import { FileStep, RestoreCommand, restoreRefusal } from "./SharedRestore";
import { AddKeys, mayRemove, RemoveShared } from "./SharedSettings";
import { WelcomePage } from "./Welcome";

const text = (html: string) => html.replace(/<[^>]*>/g, " ").replace(/&#x27;/g, "'").replace(/&quot;/g, '"').replace(/&amp;/g, "&").replace(/\s+/g, " ");

function render(node: ReactElement, info?: WalletInfo): string {
  const client = new QueryClient();
  if (info) client.setQueryData(["info"], info);
  return renderToStaticMarkup(createElement(QueryClientProvider, { client }, createElement(MemoryRouter, null, createElement(SessionProvider, null, node))));
}

const SETUP: SharedSetup = {
  threshold: 2,
  cosigners: 3,
  own_slot: 1,
  setup_id: "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4",
  keys: { receive: 30, change: 30 },
  cosigner_keys: [
    { slot: 0, key_id: "aaaa1111", keys: { receive: 30, change: 30 }, own: false },
    { slot: 1, key_id: "bbbb2222", keys: { receive: 30, change: 30 }, own: true },
    { slot: 2, key_id: "cccc3333", keys: { receive: 30, change: 30 }, own: false },
  ],
  first_address: "rlt1qfirst0000000000000000000000000000000000000000000000000",
  dry_run: true,
};

/** SETUP's fingerprint as a screen writes it. */
const GROUPS = "3fa9 02c1 d8e7 b456 0f1e 2d3c 4b5a 6978 8796 a5b4";

const loaded = (over: Record<string, unknown> = {}): WalletInfo =>
  ({
    loaded: true,
    network: "regtest",
    kind: "multisig",
    locked: true,
    unlocked_for: null,
    multisig: { ...SETUP, keys_left: { receive: 30, change: 30 }, signs: true },
    ...over,
  }) as unknown as WalletInfo;

function step(compared: boolean, busy = false) {
  return createElement(CompareStep, {
    setup: SETUP,
    busy,
    error: null,
    compared,
    action: en["shared.create_the_shared_wallet"],
    onCompared: () => undefined,
    onBack: () => undefined,
    onRetry: () => undefined,
    onAction: () => undefined,
  });
}
const button = (html: string, label: string) => html.match(new RegExp(`<button[^>]*>${label}</button>`))?.[0];

describe("the comparison before the shared wallet is made", () => {
  it("shows the fingerprint in groups, the first address, every cosigner's key id with this device marked, and says the page cannot prove it", () => {
    const out = text(render(step(false)));
    expect(out).toContain(GROUPS);
    expect(out.replace(/\s/g, "")).toContain(SETUP.first_address);
    for (const id of ["aaaa 1111", "bbbb 2222", "cccc 3333"]) expect(out).toContain(id);
    expect(out).toContain(en["shared.this_device"]);
    expect(out).toContain(en["shared.compare_it_on_every_device"]);
    expect(out).toContain(en["shared.this_page_cannot_prove_it"]);
    expect(out).toContain(en["shared.the_fingerprint_is_the_same"]);
    // There is no wallet yet whose fingerprint a command could print.
    expect(out).not.toContain("ltr-wallet-cli");
  });

  it("shows all 40 digits of the fingerprint, each group of four in a place of its own", () => {
    const value = render(step(false)).match(/<code class="compare-code compare-code-large"[^>]*>(.*?)<\/code>/)?.[1] ?? "";
    expect(value.match(/<span>[0-9a-f]{4}<\/span>/g)).toHaveLength(10);
    expect(value.replace(/<[^>]*>/g, "")).toBe(GROUPS);
  });

  it("is written as every code people compare is: a vault's in the same class, in the text's size", () => {
    const code = render(createElement(CompareCode, { value: SETUP.setup_id }));
    expect(code).toMatch(/^<code class="compare-code" dir="ltr">/);
    expect(code.match(/<span>[0-9a-f]{4}<\/span>/g)).toHaveLength(10);
    expect(code.replace(/<[^>]*>/g, "")).toBe(GROUPS);
  });

  it("does not offer the final step before the tick", () => {
    const create = en["shared.create_the_shared_wallet"];
    expect(button(render(step(false)), create)).toMatch(/disabled/);
    expect(button(render(step(true)), create)).toBeDefined();
    expect(button(render(step(true)), create)).not.toMatch(/disabled/);
    expect(button(render(step(true, true)), en["shared.creating"])).toMatch(/disabled/);
  });
});

describe("the setup's list", () => {
  it("names how many must sign and every cosigner", () => {
    const out = text(render(createElement(SetupLedger, { setup: SETUP })));
    expect(out).toContain("2 of 3");
    expect(out).toContain("Cosigner 2");
  });
});

describe("how many must sign", () => {
  const how = (n: number, m: number, most = 16) => render(createElement(HowStep, { n, m, most, onNext: () => undefined }));

  it("starts at 2 of 3 and says what that means", () => {
    expect(defaultThreshold(3)).toBe(2);
    expect(text(how(3, 2))).toContain("Any 2 of the 3 devices must sign each payment. One device alone cannot spend.");
  });

  it("warns where every device must sign, and where any one can", () => {
    const all = how(3, 3);
    expect(text(all)).toContain("One lost device locks the coins for good");
    expect(all).toContain("notice-warn");
    expect(how(3, 1)).toContain("notice-warn");
    expect(how(3, 2)).not.toContain("notice-warn");
  });

  it("offers only as many cosigners as the keys already made are enough for", () => {
    expect(how(3, 2).match(/<select id="shared-n".*?<\/select>/s)?.[0].match(/<option/g)).toHaveLength(15);
    const made = how(3, 2, 4);
    expect(made.match(/<select id="shared-n".*?<\/select>/s)?.[0].match(/<option/g)).toHaveLength(3);
    expect(text(made)).toContain("enough for up to 4 cosigners");
  });
});

describe("this device's keys", () => {
  const form = (over: Record<string, unknown> = {}) =>
    text(render(createElement(KeysForm, { n: 3, pending: null, unchecked: false, onMade: () => undefined, onBack: () => undefined, ...over })));

  it("offers a key file whose size fits the number of cosigners", () => {
    expect(form()).toMatch(/Addresses to prepare: 1\s000/);
    expect(form()).toContain("about 8 MB");
    expect(form({ n: 5 })).toContain("Addresses to prepare: 800");
    expect(form({ n: 16 })).toContain("Addresses to prepare: 250");
    expect(form({ n: 16 })).toContain("about 2 MB");
  });

  it("made already, are opened with their password, with no size to choose again", () => {
    const again = form({ pending: 1000 });
    expect(again).toContain(en["shared.your_keys_are_made_already"]);
    expect(again).not.toContain("Addresses to prepare");
    expect(again).not.toContain(en["shared.words_wait"]);
  });

  it("whose words were never checked show the words again first", () => {
    const again = form({ pending: 1000, unchecked: true });
    expect(again).toContain(en["shared.words_wait"]);
    expect(again).toContain(en["create.show_the_words_again"]);
  });
});

describe("the other cosigners' key files", () => {
  it("are asked for one by one, with no order to agree on and no place to choose for this device", () => {
    const html = render(
      createElement(OthersStep, {
        places: [0, 1],
        others: { 0: { label: "ana.json", addresses: 1000, place: null, value: {} } },
        onEntry: () => undefined,
        onRemove: () => undefined,
        onBack: () => undefined,
        onNext: () => undefined,
      }),
    );
    const out = text(html);
    expect(out).toContain("Key file 1 of 2");
    expect(out).toContain("Key file 2 of 2");
    expect(out).toMatch(/ana\.json · Addresses: 1\s000/);
    expect(html).not.toContain("<select");
    expect(button(html, en["shared.compare_the_setup"])).toMatch(/disabled/);
  });
});

describe("the setup file", () => {
  it("is said to be saved only after it was given, with what each cosigner keeps in one sentence", () => {
    const html = render(createElement(SaveSetup, { action: en["create.continue"] }));
    expect(text(html)).toContain("Each cosigner keeps two things: their own 24 recovery words and this setup file.");
    expect(html.match(/<input type="checkbox"[^>]*>/)?.[0]).toMatch(/disabled/);
    expect(button(html, en["create.continue"])).toMatch(/disabled/);
    expect(button(html, en["shared.save_the_setup_file"])).not.toMatch(/disabled/);
  });

  it("comes with the fingerprint to write down, shown where the page does not show it already", () => {
    const save = (id?: string) => text(render(createElement(SaveSetup, { action: "x", ...(id ? { id } : {}) })));
    expect(save()).toContain(en["shared.write_the_fingerprint_down"]);
    expect(save()).not.toContain(GROUPS);
    expect(save(SETUP.setup_id)).toContain(GROUPS);
  });

  it("too large for this page is restored with a command, given in full", () => {
    const command = "ltr-wallet-cli --network main --walletdir /w create-multisig --setup FILE";
    const out = render(createElement(RestoreCommand, { command }));
    expect(text(out)).toContain(command);
    expect(text(out)).toContain(en["shared.restore_command_note"]);
    expect(text(render(createElement(RestoreCommand, { command: null }))).trim()).toBe("");
  });

  it("restores a wallet once it is read: its fingerprint in full and how many must sign", () => {
    const step = (setup: { threshold: number; cosigners: never[]; setupId: string } | null) =>
      render(createElement(FileStep, { network: "regtest", command: null, setup, onSetup: () => undefined, onNext: () => undefined }));
    expect(button(step(null), en["create.continue"])).toMatch(/disabled/);
    const read = step({ threshold: 2, cosigners: Array.from({ length: 3 }) as never[], setupId: SETUP.setup_id });
    expect(text(read)).toContain(GROUPS);
    expect(text(read)).toContain("2 of 3");
    expect(button(read, en["create.continue"])).not.toMatch(/disabled/);
  });

  it("and words that are none of its cosigners' are refused in those terms", () => {
    expect(restoreRefusal(new ApiError(200, "x", -8, { reason: "multisig_not_a_cosigner" }))).toBe(en["shared.words_not_in_the_setup"]);
    expect(restoreRefusal(new ApiError(200, "x", -8, { reason: "wrong_password" }))).toBe(en["err.wrong_password"]);
  });
});

describe("starting over with new keys", () => {
  it("says what it means for a wallet that uses the keys, and waits for a tick", () => {
    const html = render(createElement(DiscardKeys));
    expect(text(html)).toContain(en["shared.discard_warning"]);
    expect(text(html)).toContain(en["shared.discard_kept"]);
    expect(button(html, en["shared.discard_the_keys"])).toMatch(/disabled/);
  });
});

describe("the next keys of the shared wallet", () => {
  it("begin with this device's own, and say that every cosigner's are needed", () => {
    expect(text(render(createElement(AddKeys, { setup: SETUP }), loaded()))).toContain(en["shared.add_more_keys_lede"]);
  });

  it("are not made when the setup file has no room for them: the way on is a new shared wallet", () => {
    const keys = { receive: 2750, change: 2750 };
    const full = { ...SETUP, keys, cosigner_keys: SETUP.cosigner_keys.map((c) => ({ ...c, keys })) };
    const html = render(createElement(AddKeys, { setup: full }), loaded());
    expect(text(html)).toContain(en["shared.no_room_for_more_keys"]);
    expect(html).not.toContain("<button");
  });
});

describe("removing a shared wallet made from a wrong setup", () => {
  it("says when it can be done and what stays, and waits for the password and a tick", () => {
    const html = render(createElement(RemoveShared, { setupId: SETUP.setup_id }));
    for (const k of ["shared.remove_lede", "shared.remove_keeps_the_keys", "shared.no_address_was_given_out"] as const) expect(text(html)).toContain(en[k]);
    expect(button(html, en["shared.remove_this_shared_wallet"])).toMatch(/disabled/);
    expect(mayRemove("a password", true)).toBe(true);
    expect(mayRemove("a password", false)).toBe(false);
    expect(mayRemove("", true)).toBe(false);
  });

  it("says in every language that the database which stays is not locked with the password", async () => {
    const database: Record<string, string> = {
      en: "The database",
      es: "La base de datos",
      "pt-BR": "O banco de dados",
      fr: "La base de données",
      de: "Die Datenbank",
      "zh-CN": "数据库",
      ja: "データベース",
      it: "Il database",
      tr: "veritabanı",
      ko: "데이터베이스",
      ru: "База данных",
      ar: "قاعدة البيانات",
      sq: "Baza e të dhënave",
    };
    await Promise.all(LANGUAGE_CODES.map(loadLanguage));
    expect(Object.keys(database).sort()).toEqual([...LANGUAGE_CODES].sort());
    for (const [code, c] of Object.entries(catalogues)) expect(c["shared.remove_keeps_the_keys"], code).toContain(database[code]);
  }, 60_000);
});

function decoded(signedBy: number[], over: Partial<Decoded> = {}): Decoded {
  const missing = Math.max(0, 2 - signedBy.length);
  return {
    network_matches: true,
    txid: "11".repeat(32),
    complete: missing === 0,
    inputs: [
      {
        address: "rlt1qshared00000000000000000000000000000000000000000000000",
        signed: false,
        mine: true,
        amount: "2.00000000",
        amount_units: 200_000_000,
        multisig: { threshold: 2, cosigners: 3, signed_by: signedBy },
      },
    ],
    outputs: [
      { address: "rlt1qpaid0000000000000000000000000000000000000000000000000000", role: "payment", kind: "p2pqh", amount: "1.50000000", amount_units: 150_000_000, mine: null },
      { address: "rlt1qchange00000000000000000000000000000000000000000000000000", role: "change", kind: "p2pqms", amount: "0.49990000", amount_units: 49_990_000, mine: "change" },
    ],
    fee: "0.00010000",
    fee_units: 10_000,
    signatures_missing: missing,
    warnings: [],
    refusal: null,
    ...over,
  };
}

function actions(d: Decoded, over: { locked?: boolean; signed?: boolean } = {}) {
  return render(
    createElement(CosignActions, {
      pslt: "UEFZTUVOVA==",
      decoded: d,
      signs: true,
      ownSlot: 1,
      locked: over.locked ?? false,
      busy: false,
      error: null,
      signed: over.signed ?? false,
      onSign: () => undefined,
      onSend: () => undefined,
    }),
    loaded(),
  );
}

describe("the review a cosigner reads before signing", () => {
  it("shows what is paid in full, the change as the wallet's own, the fee, who has signed and how many are missing", () => {
    const out = text(render(createElement(CosignReview, { decoded: decoded([0]), network: null }), loaded()));
    expect(out.replace(/\s/g, "")).toContain("rlt1qpaid0000000000000000000000000000000000000000000000000000");
    expect(out).toContain(en["signer.leaves_the_wallet"]);
    expect(out).toContain(en["signer.back_to_this_wallet"]);
    expect(out).toContain("1 of 2 signatures");
    expect(out).toContain("Cosigner 1");
    expect(out).toContain(en["shared.signatures_missing"]);
  });

  it("says a refusal in words: a change that pays elsewhere is shown as paying out, and refused", () => {
    const forged = decoded([0], { refusal: { reason: "false_change", overridable: false, output: 1 } });
    forged.outputs[1] = { ...forged.outputs[1]!, mine: null };
    const out = text(render(createElement(CosignReview, { decoded: forged, network: null }), loaded()));
    expect(out).toContain("Output 2");
    expect(out).toContain(en["shared.not_signed_because_refused"]);
    expect(out).not.toContain("This phone");
  });
});

describe("what a cosigner may do with the payment", () => {
  it("offers Sign while a signature is missing, and asks the password while the wallet is locked", () => {
    expect(button(actions(decoded([0]), { locked: false }), en["shared.sign"])).toBeDefined();
    const locked = actions(decoded([0]), { locked: true });
    expect(locked).toContain("type=\"password\"");
    expect(button(locked, en["shared.sign"])).toBeDefined();
    expect(button(actions(decoded([0])), en["shared.send"])).toBeUndefined();
  });

  it("offers Send, and no Sign, when no signature is missing", () => {
    const out = actions(decoded([0, 1]));
    expect(button(out, en["shared.send"])).toBeDefined();
    expect(button(out, en["shared.sign"])).toBeUndefined();
  });

  it("offers neither Sign nor Send for a refused payment, and does not pass it on", () => {
    const forged = decoded([0], { refusal: { reason: "false_change", overridable: false, output: 1 } });
    const out = actions(forged);
    expect(button(out, en["shared.sign"])).toBeUndefined();
    expect(button(out, en["shared.send"])).toBeUndefined();
    expect(text(out)).not.toContain(en["shared.save_the_payment_file"]);
  });

  it("says that this device has signed already, and passes the payment on", () => {
    const out = text(actions(decoded([1])));
    expect(out).toContain(en["shared.already_signed"]);
    expect(out).not.toContain(en["shared.cannot_sign_this"]);
    expect(out).toContain(en["shared.save_the_payment_file"]);
  });

  it("offers a fee above the limits with a tick and a button of its own, in the review and on Send", () => {
    const costly = decoded([0], { refusal: { reason: "fee_above_amount_sent", overridable: true }, warnings: ["the fee is larger than the amount sent"] });
    const out = actions(costly);
    expect(text(out)).toContain(en["signer.override_fee"]);
    expect(button(out, en["signer.sign_with_this_fee"])).toMatch(/disabled/);
    expect(button(out, en["shared.sign"])).toBeUndefined();
    const send = (feeConfirmed: boolean) =>
      render(createElement(SharedSendControls, { pslt: "UEFZTUVOVA==", decoded: costly, mayGo: true, feeConfirmed, onSent: () => undefined }), loaded({ locked: false }));
    expect(button(send(false), en["signer.sign_with_this_fee"])).toMatch(/disabled/);
    expect(button(send(true), en["signer.sign_with_this_fee"])).not.toMatch(/disabled/);
    const review = text(render(createElement(CosignReview, { decoded: costly, network: null }), loaded()));
    expect(review).toContain(en["shared.refused_unless_overridden"]);
    expect(review).not.toContain("This phone");
  });

  it("passes a signed payment on as a file, and as a QR code only while it is small", () => {
    const small = text(actions(decoded([0, 1]), { signed: true }));
    expect(small).toContain(en["shared.save_the_payment_file"]);
    expect(small).toContain(en["shared.show_as_a_qr_code"]);
    const big = render(
      createElement(CosignActions, {
        pslt: "A".repeat(20_000),
        decoded: decoded([0]),
        signs: true,
        ownSlot: 1,
        locked: false,
        busy: false,
        error: null,
        signed: true,
        onSign: () => undefined,
        onSend: () => undefined,
      }),
      loaded(),
    );
    expect(text(big)).toContain(en["shared.too_large_for_qr"]);
    expect(text(big)).not.toContain(en["shared.show_as_a_qr_code"]);
  });
});

describe("the start screen", () => {
  const welcome = (info: WalletInfo) => text(render(createElement(WelcomePage), info));
  it("offers a shared wallet, new or restored, beside Create and Restore", () => {
    const out = welcome({ loaded: false, network: "regtest", node_height: 1, sync_error: null });
    expect(out).toContain(en["shared.create_a_shared_wallet"]);
    expect(out).toContain(en["shared.restore_a_shared_wallet"]);
    expect(out).not.toContain(en["shared.continue_creating"]);
  });

  it("offers to continue, and to save the key file again, when this device's keys wait", () => {
    const out = welcome({ loaded: false, network: "regtest", node_height: 1, sync_error: null, multisig_keys_pending: true });
    expect(out).toContain(en["shared.continue_creating"]);
    expect(out).toContain(en["shared.save_your_key_file_again"]);
  });
});

describe("the sentence of each failure", () => {
  const say = (reason: string, data: Record<string, unknown> = {}) => errorText(new ApiError(200, "english message", -8, { reason, ...data }));

  it("words every shared-wallet reason, its figures filled in and the cosigner counted from 1", () => {
    expect(say("multisig_cosigner_count", { max: 16 })).toBe("A shared wallet needs between 2 and 16 cosigners.");
    expect(say("multisig_threshold", { cosigners: 3 })).toContain("which is 3");
    expect(say("multisig_bundle_count", { given: 2, cosigners: 3 })).toContain("2 key files were given for 3 cosigners");
    expect(say("multisig_key_invalid", { cosigner: 0 })).toContain("cosigner 1");
    expect(say("multisig_key_differs", { cosigner: 2 })).toContain("cosigner 3");
    expect(say("multisig_key_repeated", { cosigner: 1 })).toContain("cosigner 2");
    expect(say("multisig_own_key_differs", { cosigner: 1 })).toContain("cosigner 2");
    expect(say("multisig_key_gap", { cosigner: 0, from: 30 })).toContain("start at key 30");
    expect(say("multisig_keys_missing")).toBe(en["err.multisig_keys_missing"]);
    expect(say("multisig_not_a_cosigner")).toBe(en["err.multisig_not_a_cosigner"]);
    expect(say("cosigner_keys_needed")).toBe(en["err.cosigner_keys_needed"]);
    expect(say("setup_id_needed")).toBe(en["err.setup_id_needed"]);
    expect(say("multisig_keys_exist")).toBe(en["err.multisig_keys_exist"]);
    expect(say("not_multisig")).toBe(en["err.not_multisig"]);
    expect(say("no_multisig_keys")).toBe(en["err.no_multisig_keys"]);
    expect(say("invoice_shared_wallet")).toBe(en["err.invoice_shared_wallet"]);
    expect(say("shared_keys_used_up")).toContain(`“${en["shared.add_more_keys"]}”`);
  });

  it("writes both fingerprints of a mismatch in groups of four", () => {
    const out = say("setup_id_mismatch", { setup_id: SETUP.setup_id, expected: "0000111122223333444455556666777788889999" });
    expect(out).toContain(GROUPS);
    expect(out).toContain("0000 1111 2222 3333 4444 5555 6666 7777 8888 9999");
  });

  it("says how many digits a fingerprint has when one of another length is given", () => {
    const out = say("setup_id_length", { digits: 16, needed: 40 });
    expect(out).toContain("16 digits instead of 40");
  });

  it("words the ones already known that a shared wallet meets", () => {
    for (const r of ["wallet_locked", "unlocked_elsewhere", "wrong_password", "invalid_pslt", "wallet_exists"]) {
      expect(say(r)).toBe((en as Record<string, string>)[`err.${r}`]);
    }
  });
});

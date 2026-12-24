import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { backupHold, type CreateFlow, created, creationFailed, getFlow, sessionEnded, setFlow, startCreating, wordsChecked, wordsUnchecked } from "./backup";
import type { WalletInfo } from "./api";
import { App } from "./App";
import { en } from "./i18n/en";

// The session is "ready" on main for the shell's renders below.
vi.mock("./session", () => ({
  useSession: () => ({ state: { status: "ready", network: "main" }, signIn: async () => {}, signOut: async () => {} }),
  SessionProvider: ({ children }: { children: unknown }) => children,
}));

const WORDS = Array.from({ length: 24 }, (_, i) => `word${i + 1}`).join(" ");
const PW = "a wallet password";

beforeEach(() => setFlow(null));
afterEach(() => setFlow(null));

const flowAt = (step: CreateFlow["step"], creating = false): CreateFlow => ({
  step,
  words: [],
  passphrase: false,
  password: "",
  creating,
  resumed: false,
});

describe("what the shell holds its routes on", () => {
  it("holds them on the flow from createwallet sent until the words are checked", () => {
    for (const f of [flowAt("password", true), flowAt("words"), flowAt("verify")]) {
      expect(backupHold({ flow: f, unchecked: false })).toBe("flow");
      expect(backupHold({ flow: f, unchecked: true })).toBe("flow");
    }
    expect(backupHold({ flow: flowAt("password"), unchecked: false })).toBeNull();
    expect(backupHold({ flow: flowAt("done"), unchecked: false })).toBeNull();
  });

  it("without the flow, the wallet's own record holds them on finishing: password, the words again, the check", () => {
    expect(backupHold({ flow: null, unchecked: true })).toBe("resume");
    expect(backupHold({ flow: flowAt("password"), unchecked: true })).toBe("resume");
    expect(backupHold({ flow: null, unchecked: false })).toBeNull();
  });

  it("reads the record from getwalletinfo, for a wallet with words of its own only", () => {
    expect(wordsUnchecked({ ...INFO, words_unchecked: true })).toBe(true);
    expect(wordsUnchecked({ ...INFO, words_unchecked: false })).toBe(false);
    // A service from before the record, a watch-only wallet, no wallet.
    expect(wordsUnchecked(INFO)).toBe(false);
    expect(wordsUnchecked({ ...INFO, kind: "watchonly", words_unchecked: true })).toBe(false);
    expect(wordsUnchecked({ loaded: false, network: "main", node_height: 0, sync_error: null })).toBe(false);
    expect(wordsUnchecked(undefined)).toBe(false);
  });

  it("reads the record of a shared wallet too, where this device holds a cosigner's keys", () => {
    const info = (over: Record<string, unknown>) => ({ loaded: true, kind: "multisig", ...over }) as unknown as WalletInfo;
    expect(wordsUnchecked(info({ words_unchecked: true }))).toBe(true);
    expect(wordsUnchecked(info({ words_unchecked: true, multisig: { own_slot: 0 } }))).toBe(true);
    expect(wordsUnchecked(info({ words_unchecked: false, multisig: { own_slot: 0 } }))).toBe(false);
    // One that only watches has no words of its own.
    expect(wordsUnchecked(info({ words_unchecked: true, multisig: { own_slot: null } }))).toBe(false);
  });
});

describe("the creation flow", () => {
  it("keeps the words and the password from createwallet until the check, then drops them", () => {
    startCreating();
    expect(getFlow()).toMatchObject({ step: "password", creating: true, resumed: false });
    created(WORDS, false, PW);
    expect(getFlow()).toMatchObject({ step: "words", password: PW, creating: false });
    expect(getFlow()?.words).toHaveLength(24);
    wordsChecked();
    expect(getFlow()).toEqual({ step: "done", words: [], passphrase: false, password: "", creating: false, resumed: false });
  });

  it("finishing a cut-short creation ends without the ready step", () => {
    startCreating(true);
    created(WORDS, true, PW);
    expect(getFlow()).toMatchObject({ step: "words", passphrase: true, resumed: true });
    wordsChecked();
    expect(getFlow()).toBeNull();
  });

  it("is dropped, words and password, when the session ends", () => {
    startCreating();
    created(WORDS, false, PW);
    sessionEnded();
    expect(getFlow()).toBeNull();
  });

  it("is dropped when createwallet or revealmnemonic fails", () => {
    startCreating();
    creationFailed();
    expect(getFlow()).toBeNull();
  });
});

/** The loaded wallet as getwalletinfo says it: new, locked. */
const INFO = {
  loaded: true as const,
  network: "main",
  kind: "hd" as const,
  locked: true,
  unlocked_for: null,
  synced_height: 0,
  birth_height: 0,
  keypool: 20,
  next_index: 0,
  txcount: 0,
  gap_exceeded: false,
  restore_scanning: false,
  rescanning: false,
  pre_restore_receive_end: null,
  encrypted_db: false,
  db_locked: false,
  keys_left: [20, 20],
  gap_window: 20,
  gap_window_set: null,
  gap_window_max: 1000,
  warnings: [],
  node_height: 0,
  sync_error: null,
  balances: {
    total: "0", total_units: 0, confirmed: "0", confirmed_units: 0, unconfirmed: "0", unconfirmed_units: 0, immature: "0", immature_units: 0,
  },
};

/** The lockup as a link to the overview. */
const BRAND_LINK = /<a(?=[^>]*class="brand")(?=[^>]*href="\/")[^>]*>/;

/** The walletd page at `path`, rendered once (no effects run), for a wallet whose words are (not) checked. */
function page(path: string, unchecked = false, info: Record<string, unknown> = INFO): string {
  const client = new QueryClient();
  client.setQueryData(["info"], { ...info, words_unchecked: unchecked });
  return renderToStaticMarkup(
    createElement(QueryClientProvider, { client }, createElement(MemoryRouter, { initialEntries: [path] }, createElement(App))),
  );
}

/** No way out of the hold: the lockup is not a link, the lock control (a link to /unlock) and the wallet's pages are not there. */
function noWayOut(html: string, path: string) {
  expect(html, path).toMatch(/<span class="brand">/);
  expect(html, path).not.toContain('href="/"');
  expect(html, path).not.toContain('href="/unlock"');
  expect(html, path).not.toContain('href="/receive"');
}

describe("the shell while the words are not checked", () => {
  it("keeps the words on screen whatever the route (the lockup, back, a typed address), with no way out", () => {
    startCreating();
    created(WORDS, false, PW);
    for (const path of ["/", "/receive", "/settings", "/create"]) {
      const html = page(path, true);
      expect(html, path).toContain(en["create.write_down_your_recovery_words"]);
      expect(html, path).toContain("word24");
      expect(html, path).toContain(en["create.only_now"]);
      noWayOut(html, path);
    }
  });

  it("keeps the check on screen, with 'show the words again' going back inside the flow", () => {
    startCreating();
    created(WORDS, false, PW);
    setFlow({ ...getFlow()!, step: "verify" });
    const html = page("/", true);
    expect(html).toContain(en["create.check_your_recovery_words"]);
    expect(html).toContain(en["create.show_the_words_again"]);
    expect(html).not.toContain('href="/"');
  });

  it("after a reload, a change of language or a restart, sends every route to the password that shows the words again", () => {
    for (const path of ["/", "/receive", "/settings", "/create"]) {
      const html = page(path, true);
      expect(html, path).toContain(en["create.write_down_your_recovery_words"]);
      expect(html, path).toContain(en["health.your_paper_copy_of_the_recovery"]);
      expect(html, path).toContain(en["settings.wallet_password"]);
      expect(html, path).toContain(en["create.show_the_words_again"]);
      expect(html, path).not.toContain("word24");
      // Not the creation of a new wallet.
      expect(html, path).not.toContain(en["create.create_the_wallet"]);
      noWayOut(html, path);
    }
  });

  it("shows the words again with no 'only now', in the same steps", () => {
    startCreating(true);
    created(WORDS, false, PW);
    const html = page("/", true);
    expect(html).toContain("word24");
    expect(html).toContain(en["recoverycard.write_each_word_by_hand_in"]);
    expect(html).not.toContain(en["create.only_now"]);
    expect(html).toContain(en["create.i_have_written_down_all_24"]);
    noWayOut(html, "/");
  });

  it("shows the wallet once the words are checked, with the lockup a link again", () => {
    startCreating();
    created(WORDS, false, PW);
    wordsChecked();
    setFlow(null);
    const html = page("/", false);
    expect(html).not.toContain(en["health.your_paper_copy_of_the_recovery"]);
    expect(html).toMatch(BRAND_LINK);
    expect(html).toContain('href="/unlock"');
  });

  it("a restored wallet (no record) is used at once", () => {
    const html = page("/", false);
    expect(html).not.toContain(en["health.your_paper_copy_of_the_recovery"]);
    expect(html).toMatch(BRAND_LINK);
  });
});

/** A loaded shared wallet of which this device holds a cosigner's keys. */
const SHARED = {
  ...INFO,
  kind: "multisig",
  multisig: {
    threshold: 2,
    cosigners: 3,
    own_slot: 1,
    setup_id: "3fa902c1d8e7b4560f1e2d3c4b5a69788796a5b4",
    keys: { receive: 30, change: 30 },
    cosigner_keys: [],
    first_address: null,
    keys_left: { receive: 30, change: 30 },
    signs: true,
    setup_saved: true,
  },
};
/** No wallet yet, and this device's own keys wait for their shared wallet. */
const WAITING = { loaded: false, network: "main", node_height: 0, sync_error: null, multisig_keys_pending: true, multisig_keys_count: 1000 };

describe("the shell and a shared wallet", () => {
  it("sends every route to the words while they were never checked, and offers no sheets for them", () => {
    for (const path of ["/", "/receive", "/create"]) {
      const html = page(path, true, SHARED);
      expect(html, path).toContain(en["create.show_the_words_again"]);
      noWayOut(html, path);
    }
    startCreating(true);
    created(WORDS, false, PW);
    const html = page("/", true, SHARED);
    expect(html).toContain("word24");
    // What these words are to a shared wallet: one device's share, which needs the setup file too.
    expect(html).toContain("share of the shared wallet");
    expect(html).not.toContain(en["recoverycard.write_each_word_by_hand_in"]);
    expect(html).not.toContain(en["sheets.split_the_backup_into_sheets"]);
    expect(page("/", true)).toContain(en["sheets.split_the_backup_into_sheets"]);
  });

  it("has no payment requests, neither in the navigation nor at their address", () => {
    expect(page("/receive", false, SHARED)).not.toContain('href="/requests"');
    expect(page("/receive")).toContain('href="/requests"');
    expect(page("/requests", false, SHARED)).toContain(en["app.page_not_found"]);
  });

  it("says on Receive that every cosigner's device counts the addresses on its own", () => {
    expect(en["shared.each_device_counts_addresses"]).toContain("two devices can show the same next address");
  });

  it("reminds of the setup file until it was saved", () => {
    const unsaved = { ...SHARED, multisig: { ...SHARED.multisig, setup_saved: false } };
    expect(page("/", false, unsaved)).toContain('href="/shared/setup-file"');
    expect(page("/", false, SHARED)).not.toContain('href="/shared/setup-file"');
    const save = page("/shared/setup-file", false, unsaved);
    expect(save).toContain(en["shared.i_saved_the_setup_file"]);
  });

  it("offers nothing but the waiting keys while they wait: no other wallet, whatever the address", () => {
    for (const path of ["/", "/history"]) {
      const html = page(path, false, { ...WAITING, multisig_keys_unchecked: false });
      expect(html, path).toContain('href="/shared/create"');
      expect(html, path).toContain('href="/shared/key-file"');
      expect(html, path).toContain(en["shared.discard_these_keys"]);
      for (const other of ["/create", "/restore", "/shared/restore", "/watch-only"]) expect(html, path).not.toContain(`href="${other}"`);
    }
    // The pages that make another wallet are left at once (a redirect draws nothing on the server).
    for (const path of ["/create", "/restore", "/shared/restore", "/watch-only"]) {
      const html = page(path, false, WAITING);
      expect(html, path).not.toContain(en["restore.recovery_words"]);
      expect(html, path).not.toContain(en["create.create_the_wallet"]);
      expect(html, path).not.toContain(en["shared.choose_the_setup_file"]);
    }
  });

  it("leads to the words first while those of the waiting keys were never checked", () => {
    const html = page("/", false, { ...WAITING, multisig_keys_unchecked: true });
    expect(html).toContain(en["shared.words_wait"]);
    expect(html).not.toContain('href="/shared/key-file"');
  });
});

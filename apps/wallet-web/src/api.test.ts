import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CSRF_KEY, type KeyBundle, setSignedOutHandler, signIn, wallet } from "./api";

function json(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
}

const SIGNED_IN = { network: "regtest", csrf: "c" };
const SESSION = { network: "regtest" };
const UNAUTHORIZED = { error: "not signed in" };
const WRONG_TOKEN = { error: "missing or wrong CSRF token" };

/** A tab's sessionStorage, in memory. */
function tabStorage(kept: Record<string, string> = {}): Storage & { items: Map<string, string> } {
  const items = new Map(Object.entries(kept));
  return {
    items,
    get length() {
      return items.size;
    },
    key: (i: number) => [...items.keys()][i] ?? null,
    getItem: (k: string) => items.get(k) ?? null,
    setItem: (k: string, v: string) => void items.set(k, String(v)),
    removeItem: (k: string) => void items.delete(k),
    clear: () => items.clear(),
  };
}

/** The api module as a page loads it, with `storage` as the tab's sessionStorage. */
async function loadPage(storage: Storage) {
  vi.stubGlobal("sessionStorage", storage);
  vi.resetModules();
  return import("./api");
}

/** The x-csrf-token header of each call to `fetch`, by path and method. */
function tokensSent(fetch: { mock: { calls: unknown[][] } }): string[] {
  return fetch.mock.calls.map(([path, init]) => {
    const i = init as RequestInit;
    const headers = (i.headers ?? {}) as Record<string, string>;
    return `${i.method ?? "GET"} ${String(path)} ${headers["x-csrf-token"] ?? "-"}`;
  });
}

beforeEach(() => {
  vi.stubGlobal("sessionStorage", tabStorage());
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("a 401", () => {
  it("to a request sent before the latest sign-in does not end the new session", async () => {
    // The stale request is answered only after the sign-in completes (the race the
    // keyboard e2e test hit once: a header poll sent with another wallet service's cookie).
    let answerStale: (r: Response) => void = () => {};
    const fetch = vi.fn((path: string) =>
      path === "/api/rpc" ? new Promise<Response>((r) => (answerStale = r)) : Promise.resolve(json(200, SIGNED_IN)),
    );
    vi.stubGlobal("fetch", fetch);
    const storage = tabStorage();
    vi.stubGlobal("sessionStorage", storage);
    const ended = vi.fn();
    setSignedOutHandler(ended);

    const stale = wallet.info();
    await signIn("t".repeat(64));
    answerStale(json(401, UNAUTHORIZED));
    await expect(stale).rejects.toMatchObject({ status: 401 });
    expect(ended).not.toHaveBeenCalled();
    expect(storage.getItem(CSRF_KEY)).toBe("c");
  });

  it("to a request of the current session ends it, and forgets the token", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((path: string) => Promise.resolve(path === "/api/rpc" ? json(401, UNAUTHORIZED) : json(200, SIGNED_IN))),
    );
    const storage = tabStorage();
    vi.stubGlobal("sessionStorage", storage);
    const ended = vi.fn();
    setSignedOutHandler(ended);
    await signIn("t".repeat(64));
    expect(storage.getItem(CSRF_KEY)).toBe("c");
    await expect(wallet.info()).rejects.toMatchObject({ status: 401 });
    expect(ended).toHaveBeenCalledOnce();
    expect(storage.getItem(CSRF_KEY)).toBeNull();
  });
});

describe("a 403", () => {
  it("to a request of the current session (a token the service no longer takes) sends the page to sign-in", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((path: string) => Promise.resolve(path === "/api/rpc" ? json(403, WRONG_TOKEN) : json(200, SIGNED_IN))),
    );
    const storage = tabStorage();
    vi.stubGlobal("sessionStorage", storage);
    const ended = vi.fn();
    setSignedOutHandler(ended);
    await signIn("t".repeat(64));
    await expect(wallet.info()).rejects.toMatchObject({ status: 403 });
    expect(ended).toHaveBeenCalledOnce();
    expect(storage.getItem(CSRF_KEY)).toBeNull();
  });
});

describe("the CSRF token", () => {
  it("is kept from the sign-in and sent with GET /api/session (after a reload) and /api/rpc", async () => {
    const storage = tabStorage();
    const fetch = vi.fn((path: string, init: RequestInit) =>
      Promise.resolve(
        path === "/api/rpc"
          ? json(200, { jsonrpc: "2.0", id: 1, result: { loaded: false } })
          : init.method === "POST"
            ? json(200, { network: "regtest", csrf: "tok" })
            : json(200, SESSION),
      ),
    );
    vi.stubGlobal("fetch", fetch);
    const first = await loadPage(storage);
    // The sign-in's answer is the only one with the token; the caller gets the network only.
    expect(await first.signIn("t".repeat(64))).toEqual(SESSION);
    expect(storage.getItem("ltr.wallet.csrf")).toBe("tok");

    // The page is loaded again (a reload): the token is read from the tab's storage.
    const page = await loadPage(storage);
    expect(await page.getSession()).toEqual(SESSION);
    await page.wallet.info();
    expect(tokensSent(fetch)).toEqual(["POST /api/session -", "GET /api/session tok", "POST /api/rpc tok"]);
  });

  it("not kept: getSession asks nothing and there is no session", async () => {
    const fetch = vi.fn(() => Promise.resolve(json(200, SESSION)));
    vi.stubGlobal("fetch", fetch);
    const page = await loadPage(tabStorage());
    expect(await page.getSession()).toBeNull();
    expect(fetch).not.toHaveBeenCalled();
  });

  it.each([
    [403, WRONG_TOKEN],
    [401, UNAUTHORIZED],
  ])("refused with %i on GET /api/session: no session, and the token is forgotten", async (status, body) => {
    const storage = tabStorage({ [CSRF_KEY]: "old" });
    const fetch = vi.fn(() => Promise.resolve(json(status, body)));
    vi.stubGlobal("fetch", fetch);
    const ended = vi.fn();
    const page = await loadPage(storage);
    page.setSignedOutHandler(ended);
    expect(await page.getSession()).toBeNull();
    expect(storage.getItem(CSRF_KEY)).toBeNull();
    expect(tokensSent(fetch)).toEqual(["GET /api/session old"]);
    // Forgotten: the next look asks nothing.
    expect(await page.getSession()).toBeNull();
    expect(fetch).toHaveBeenCalledOnce();
    expect(ended).not.toHaveBeenCalled();
  });

  it("refused for a question sent before a sign-in: the new session's token stays", async () => {
    const storage = tabStorage({ [CSRF_KEY]: "old" });
    let answerOld: (r: Response) => void = () => {};
    const fetch = vi.fn((_path: string, init: RequestInit) =>
      init.method === "GET"
        ? new Promise<Response>((r) => (answerOld = r))
        : Promise.resolve(json(200, { network: "regtest", csrf: "new" })),
    );
    vi.stubGlobal("fetch", fetch);
    const page = await loadPage(storage);
    const looking = page.getSession();
    await page.signIn("t".repeat(64));
    answerOld(json(403, WRONG_TOKEN));
    expect(await looking).toBeNull();
    expect(storage.getItem(CSRF_KEY)).toBe("new");
  });

  it("is forgotten on signing out, even when the service cannot be reached", async () => {
    const storage = tabStorage({ [CSRF_KEY]: "tok" });
    const fetch = vi.fn(() => Promise.resolve(json(200, {})));
    vi.stubGlobal("fetch", fetch);
    const page = await loadPage(storage);
    await page.signOut();
    expect(tokensSent(fetch)).toEqual(["DELETE /api/session tok"]);
    expect(storage.getItem(CSRF_KEY)).toBeNull();
    expect(await page.getSession()).toBeNull();
    expect(fetch).toHaveBeenCalledOnce();

    const unreachable = tabStorage({ [CSRF_KEY]: "tok" });
    vi.stubGlobal("fetch", vi.fn(() => Promise.reject(new TypeError("offline"))));
    const offline = await loadPage(unreachable);
    await expect(offline.signOut()).rejects.toMatchObject({ status: 0 });
    expect(unreachable.getItem(CSRF_KEY)).toBeNull();
  });
});

describe("the calls of a shared wallet", () => {
  /** What one call puts on the wire: its method header, its method and its parameters. */
  async function sent(call: (w: typeof wallet) => Promise<unknown>) {
    const fetch = vi.fn((_path: string, _init: RequestInit) => Promise.resolve(json(200, { jsonrpc: "2.0", id: 1, result: {} })));
    vi.stubGlobal("fetch", fetch);
    await call((await loadPage(tabStorage({ [CSRF_KEY]: "tok" }))).wallet);
    const init = fetch.mock.calls[0]?.[1] as RequestInit;
    const body = JSON.parse(String(init.body)) as { method: string; params: Record<string, unknown> };
    return { header: (init.headers as Record<string, string>)["x-ltr-method"], ...body };
  }
  const words = "word ".repeat(24).trim();
  const setup = { threshold: 2, cosigners: ["a", "b", "c"] as unknown as KeyBundle[], setupId: "f".repeat(40) };

  it("that carry every key file name their method in the header, and only those", async () => {
    const made = await sent((w) => w.createMultisig({ threshold: 2, cosigners: ["a"], password: "p", dryRun: true }));
    expect([made.header, made.method]).toEqual(["createmultisig", "createmultisig"]);
    const added = await sent((w) => w.importMultisigKeys(["a"], true));
    expect([added.header, added.method]).toEqual(["importmultisigkeys", "importmultisigkeys"]);
    expect(added.params).toEqual({ cosigners: ["a"], dry_run: true });
    expect((await sent((w) => w.info())).header).toBeUndefined();
  });

  it("make the wallet in the order of the key IDs, so that every device has the same setup", async () => {
    const { params } = await sent((w) => w.createMultisig({ threshold: 2, cosigners: ["b", "a"], password: "p", dryRun: false, setupId: setup.setupId }));
    expect(params).toEqual({ threshold: 2, cosigners: ["b", "a"], own_keys: true, by_key_id: true, password: "p", setup_id: setup.setupId });
  });

  it("write later keys, and take a wrong wallet away, only under the fingerprint given", async () => {
    const { params } = await sent((w) => w.importMultisigKeys(["a"], false, setup.setupId));
    expect(params).toEqual({ cosigners: ["a"], setup_id: setup.setupId });
    const gone = await sent((w) => w.discardMultisigWallet("p", setup.setupId));
    expect([gone.method, gone.params]).toEqual(["discardmultisigwallet", { password: "p", setup_id: setup.setupId }]);
  });

  it("that did not arrive in time are said to be so, in the reader's language", async () => {
    vi.stubGlobal("fetch", () => Promise.resolve(json(408, { error: "the upload did not finish within 120 seconds: send it again" })));
    const { wallet: w } = await loadPage(tabStorage({ [CSRF_KEY]: "tok" }));
    await expect(w.importMultisigKeys(["a"], true)).rejects.toMatchObject({ status: 408, reason: "upload_too_slow" });
  });

  it("restore it in the setup file's own order, under the setup file's fingerprint", async () => {
    const { params } = await sent((w) => w.restoreMultisig({ setup, words: { mnemonic: words }, passphrase: "", password: "p", dryRun: false }));
    expect(params).toEqual({ threshold: 2, cosigners: setup.cosigners, setup_id: setup.setupId, restore: true, password: "p", mnemonic: words });
    const sheets = await sent((w) => w.restoreMultisig({ setup, words: { sheets: ["s", "t"] }, passphrase: "pp", password: "p", dryRun: true }));
    expect(sheets.params).toEqual({ threshold: 2, cosigners: setup.cosigners, setup_id: setup.setupId, restore: true, password: "p", shares: ["s", "t"], passphrase: "pp", dry_run: true });
  });
});

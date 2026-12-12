// The pinned service worker (sw.ts) in a fake ServiceWorkerGlobalScope: what it caches at install, what
// it answers, and how it answers the page's messages. Release fixtures as in sshsig.test.ts.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

const fixture = (name: string) => readFileSync(new URL(`./fixtures/wallet/${name}`, import.meta.url));
/** The build number in fixtures/wallet/current.json. */
const BUILD = 1795392000;
const ORIGIN = "https://wallet.test";
const b64sha384 = (s: string) => createHash("sha384").update(s).digest("base64");

const INDEX = "<!doctype html><title>w</title>";
const APP = "console.log('app')";
const PIN = {
  files: { "/index.html": b64sha384(INDEX), "/assets/app.js": b64sha384(APP) },
  build: "b1",
  number: BUILD,
  signers: [
    { name: "k1", key: fixture("k1.pub").toString().trim() },
    { name: "k2", key: fixture("k2.pub").toString().trim() },
  ],
};

type Listener = (e: unknown) => void;
const listeners = new Map<string, Listener>();
const scope = {
  location: { origin: ORIGIN },
  addEventListener: (type: string, l: Listener) => listeners.set(type, l),
  skipWaiting: vi.fn(async () => {}),
  registration: { update: vi.fn(async () => undefined) },
};

/** CacheStorage, in memory. */
const stores = new Map<string, Map<string, Response>>();
const fakeCaches = {
  async open(name: string) {
    let s = stores.get(name);
    if (!s) {
      s = new Map();
      stores.set(name, s);
    }
    const store = s;
    return {
      put: async (key: string, res: Response) => void store.set(key, res),
      match: async (key: string) => store.get(key)?.clone(),
    };
  },
  keys: async () => [...stores.keys()],
  delete: async (name: string) => stores.delete(name),
};

/** What the network answers, by path. */
let server: Record<string, { body: string | Uint8Array; headers?: Record<string, string> } | undefined> = {};
let offline = false;
const fetchMock = vi.fn(async (input: string, _init?: RequestInit) => {
  if (offline) throw new TypeError("offline");
  const hit = server[input];
  if (hit === undefined) return new Response("no", { status: 404 });
  return new Response(typeof hit.body === "string" ? hit.body : new Uint8Array(hit.body), { headers: hit.headers });
});

function fire(type: string, event: object): void {
  const l = listeners.get(type);
  if (!l) throw new Error(`no ${type} listener`);
  l(event);
}

async function extendable(type: string, extra: object = {}): Promise<void> {
  let wait: Promise<unknown> = Promise.resolve();
  fire(type, { ...extra, waitUntil: (p: Promise<unknown>) => void (wait = p) });
  await wait;
}

function request(path: string, init: { method?: string; mode?: string; origin?: string } = {}) {
  let answer: Promise<Response> | Response | null = null;
  fire("fetch", {
    request: { url: `${init.origin ?? ORIGIN}${path}`, method: init.method ?? "GET", mode: init.mode ?? "cors" },
    respondWith: (r: Promise<Response> | Response) => void (answer = r),
    waitUntil: () => {},
  });
  return answer as Promise<Response> | Response | null;
}

async function message(data: unknown): Promise<unknown[]> {
  const port = { postMessage: vi.fn() };
  await extendable("message", { data, ports: [port], source: null });
  return port.postMessage.mock.calls.map((c) => c[0]);
}

function serveBuild(): void {
  server = {
    "/index.html": {
      body: INDEX,
      headers: {
        "content-type": "text/html",
        "content-security-policy": "default-src 'none'",
        "content-encoding": "gzip",
      },
    },
    "/assets/app.js": { body: APP, headers: { "content-type": "text/javascript" } },
  };
}

function serveRelease(): void {
  server["/sw.js"] = { body: new Uint8Array(fixture("sw.js")) };
  server["/release/current.json"] = { body: new Uint8Array(fixture("current.json")) };
  server["/release/SHA256SUMS"] = { body: new Uint8Array(fixture("SHA256SUMS")) };
  server["/release/SHA256SUMS.k1.sig"] = { body: fixture("SHA256SUMS.k1.sig").toString() };
  server["/release/SHA256SUMS.k2.sig"] = { body: fixture("SHA256SUMS.k2.sig").toString() };
}

beforeAll(async () => {
  vi.stubGlobal("__LTR_PIN__", PIN);
  vi.stubGlobal("self", scope);
  vi.stubGlobal("caches", fakeCaches);
  vi.stubGlobal("fetch", fetchMock);
  await import("./sw");
});

beforeEach(() => {
  stores.clear();
  server = {};
  offline = false;
  fetchMock.mockClear();
  scope.skipWaiting.mockClear();
  scope.registration.update.mockClear();
});

describe("install", () => {
  it("verifies every file of the build and caches it under build-<hash>, without taking over", async () => {
    serveBuild();
    await extendable("install");
    const store = stores.get("build-b1");
    expect([...(store?.keys() ?? [])].sort()).toEqual(["/assets/app.js", "/index.html"]);
    const index = store?.get("/index.html");
    expect(await index?.clone().text()).toBe(INDEX);
    // The page's own policy comes with it; the transfer encoding does not (the body is decoded).
    expect(index?.headers.get("content-security-policy")).toBe("default-src 'none'");
    expect(index?.headers.get("content-encoding")).toBeNull();
    expect(fetchMock.mock.calls.every(([, init]) => init?.cache === "no-store")).toBe(true);
    expect(scope.skipWaiting).not.toHaveBeenCalled();
  });

  it("fails when one file differs from the build, and caches nothing", async () => {
    serveBuild();
    server["/assets/app.js"] = { body: "console.log('evil')" };
    await expect(extendable("install")).rejects.toThrow();
    expect(stores.get("build-b1")?.size ?? 0).toBe(0);
  });

  it("fails when a file is missing", async () => {
    serveBuild();
    server["/assets/app.js"] = undefined;
    await expect(extendable("install")).rejects.toThrow();
    expect(stores.get("build-b1")?.size ?? 0).toBe(0);
  });
});

describe("activate", () => {
  it("drops the other builds' caches and keeps its own", async () => {
    for (const name of ["build-old", "build-b1", "other"]) await fakeCaches.open(name);
    await extendable("activate");
    expect([...stores.keys()].sort()).toEqual(["build-b1", "other"]);
  });
});

describe("fetch", () => {
  beforeEach(async () => {
    serveBuild();
    await extendable("install");
    fetchMock.mockClear();
  });

  it("answers a navigation with the cached /index.html", async () => {
    const res = await request("/send?to=x", { mode: "navigate" });
    expect(await res?.text()).toBe(INDEX);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("answers the build's files from its cache only", async () => {
    expect(await (await request("/assets/app.js"))?.text()).toBe(APP);
    stores.get("build-b1")?.delete("/assets/app.js");
    expect((await request("/assets/app.js"))?.status).toBe(504);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("leaves /api, other methods, other origins and unknown paths to the network", () => {
    expect(request("/api/wallet/v1/tip")).toBeNull();
    expect(request("/api/wallet/v1/tip", { mode: "navigate" })).toBeNull();
    expect(request("/api", { mode: "navigate" })).toBeNull();
    expect(request("/assets/app.js", { method: "POST" })).toBeNull();
    expect(request("/assets/app.js", { origin: "https://other.test" })).toBeNull();
    expect(request("/release/SHA256SUMS")).toBeNull();
    expect(request("/sw.js")).toBeNull();
    expect(fetchMock).not.toHaveBeenCalled();
  });
});

describe("messages", () => {
  it("answers build with the embedded build hash", async () => {
    expect(await message({ type: "build" })).toEqual([{ type: "build", hash: "b1" }]);
  });

  it("takes over only when the page asks", async () => {
    await message({ type: "activate" });
    expect(scope.skipWaiting).toHaveBeenCalledTimes(1);
  });

  it("checks the release files and answers signed, with the version, then looks for the update", async () => {
    serveRelease();
    expect(await message({ type: "check" })).toEqual([{ type: "release", status: "signed", version: "0.2.0" }]);
    expect(fetchMock.mock.calls.map(([url]) => url).sort()).toEqual([
      "/release/SHA256SUMS",
      "/release/SHA256SUMS.k1.sig",
      "/release/SHA256SUMS.k2.sig",
      "/release/current.json",
      "/sw.js",
    ]);
    expect(scope.registration.update).toHaveBeenCalledTimes(1);
  });

  it("answers release without looking for the update", async () => {
    serveRelease();
    expect(await message({ type: "release" })).toEqual([{ type: "release", status: "signed", version: "0.2.0" }]);
    expect(scope.registration.update).not.toHaveBeenCalled();
  });

  it("answers unsigned with one signature, without a version, and looks for no update", async () => {
    serveRelease();
    server["/release/SHA256SUMS.k2.sig"] = undefined;
    expect(await message({ type: "check" })).toEqual([{ type: "release", status: "unsigned" }]);
    expect(scope.registration.update).not.toHaveBeenCalled();
  });

  it("answers unsigned when the served /sw.js is not the one listed", async () => {
    serveRelease();
    server["/sw.js"] = { body: "self.evil = 1" };
    expect(await message({ type: "check" })).toEqual([{ type: "release", status: "unsigned" }]);
  });

  it("answers unsigned when the network fails", async () => {
    serveRelease();
    offline = true;
    expect(await message({ type: "check" })).toEqual([{ type: "release", status: "unsigned" }]);
  });

  it("answers unsigned for a notice that is not the signed one, so its version and build are not believed", async () => {
    serveRelease();
    server["/release/current.json"] = { body: JSON.stringify({ version: "9.9.9", build: BUILD + 1 }) };
    expect(await message({ type: "check" })).toEqual([{ type: "release", status: "unsigned" }]);
  });

  it("refuses a signed release older than the running build, and takes an equal or newer one", async () => {
    serveRelease();
    try {
      PIN.number = BUILD + 1;
      expect(await message({ type: "check" })).toEqual([{ type: "release", status: "unsigned" }]);
      expect(scope.registration.update).not.toHaveBeenCalled();
      PIN.number = BUILD - 1;
      expect(await message({ type: "check" })).toEqual([{ type: "release", status: "signed", version: "0.2.0" }]);
    } finally {
      PIN.number = BUILD;
    }
  });

  it("answers unsigned for a release whose sw.js is listed under another site's folder", async () => {
    serveRelease();
    server["/release/SHA256SUMS"] = { body: new Uint8Array(fixture("SHA256SUMS.website")) };
    server["/release/SHA256SUMS.k1.sig"] = { body: fixture("SHA256SUMS.website.k1.sig").toString() };
    server["/release/SHA256SUMS.k2.sig"] = { body: fixture("SHA256SUMS.website.k2.sig").toString() };
    expect(await message({ type: "check" })).toEqual([{ type: "release", status: "unsigned" }]);
  });

  it("ignores other messages", async () => {
    expect(await message({ type: "other" })).toEqual([]);
    expect(await message("check")).toEqual([]);
  });
});

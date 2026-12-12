// The browser wallet's service worker, /sw.js (docs: the browser wallet design, "Page security and
// pinning"). vite/pinned-sw.ts builds this file into a classic script and replaces __LTR_PIN__ with the
// build's data: the SHA-384 of every file of the build, the build hash, and the release keys of
// contrib/release-signers.
//
// - Install fetches every file of the build, checks its SHA-384, and only then puts them all in the cache
//   `build-<hash>`. One mismatch or a missing file fails the install: the browser keeps the old worker,
//   and the old build stays.
// - Fetch: a navigation gets the cached /index.html; a file of the build comes from that cache only (never
//   the network, even when the cache lost it); /api/* and everything else go to the network, never cached.
// - It never takes over by itself (no skipWaiting at install, no clients.claim): a waiting worker
//   activates only when the page posts {type:"activate"}, after the user's tap.
//
// Messages from the page (an answer goes to the MessageChannel port sent with the message, else to the
// sender):
//   {type:"build"}    -> {type:"build", hash}
//   {type:"release"}  -> {type:"release", status, version?}: is the /sw.js the site serves now a signed
//                        release? (manifest.ts). It fetches, never cached:
//                          /release/current.json            {"version": "…", "build": N}: listed in SHA256SUMS,
//                                                           so signed with it; N must not be below this
//                                                           worker's own number (manifest.ts)
//                          /release/SHA256SUMS              sha256sum lines; wallet/sw.js and
//                                                           wallet/release/current.json among them
//                          /release/SHA256SUMS.<name>.sig   one per embedded signer, <name> from
//                                                           contrib/release-signers (docs/RELEASE.md)
//                          /sw.js                           hashed with SHA-256
//   {type:"check"}    -> the same answer; when signed it also asks the browser to fetch /sw.js now
//                        (registration.update()), so a signed update waits for the user's tap.
//   {type:"activate"} -> skipWaiting(), on the waiting worker the page posts it to.

import { checkRelease, parseCurrent, type ReleaseStatus } from "./manifest";

/** What the build embeds (vite/pinned-sw.ts, `PinData`). */
interface Pin {
  /** URL path ("/assets/x.js") -> SHA-384, base64. */
  files: Record<string, string>;
  /** SHA-384 (hex) of the sorted "path hash" lines: the build's name. */
  build: string;
  /** The build's number, the commit's time in seconds (0 for a build that is not a release): the oldest signed release this worker accepts as an update. */
  number: number;
  /** The release keys: name (the .sig file's) and key line `ssh-ed25519 AAAA… name`. */
  signers: { name: string; key: string }[];
}

declare const __LTR_PIN__: Pin;

// The parts of the ServiceWorkerGlobalScope this file uses (the WebWorker lib is not in this project's
// tsconfig, whose DOM lib describes the page).
interface SwExtendableEvent extends Event {
  waitUntil(p: Promise<unknown>): void;
}
interface SwFetchEvent extends SwExtendableEvent {
  readonly request: { url: string; method: string; mode: string };
  respondWith(r: Promise<Response> | Response): void;
}
interface SwPort {
  postMessage(message: unknown): void;
}
interface SwMessageEvent extends SwExtendableEvent {
  readonly data: unknown;
  readonly ports: readonly SwPort[];
  readonly source: SwPort | null;
}
interface SwScope {
  readonly location: { origin: string };
  readonly registration: { update(): Promise<unknown> };
  skipWaiting(): Promise<void>;
  addEventListener(type: "install" | "activate", listener: (e: SwExtendableEvent) => void): void;
  addEventListener(type: "fetch", listener: (e: SwFetchEvent) => void): void;
  addEventListener(type: "message", listener: (e: SwMessageEvent) => void): void;
}
declare const self: SwScope;

export interface ReleaseAnswer {
  type: "release";
  status: ReleaseStatus;
  version?: string;
}

const PIN: Pin = __LTR_PIN__;
const CACHE = "build-" + PIN.build;
const INDEX = "/index.html";
/** Headers not kept with a cached copy: the body is stored decoded and whole. */
const DROPPED = new Set(["content-encoding", "content-length", "transfer-encoding"]);

function base64(buf: ArrayBuffer): string {
  return btoa(String.fromCharCode(...new Uint8Array(buf)));
}

function hex(buf: ArrayBuffer): string {
  return [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

async function install(): Promise<void> {
  const verified = await Promise.all(
    Object.entries(PIN.files).map(async ([path, want]) => {
      const res = await fetch(path, { cache: "no-store", credentials: "same-origin" });
      if (!res.ok) throw new Error(path);
      const body = await res.arrayBuffer();
      if (base64(await crypto.subtle.digest("SHA-384", body)) !== want) throw new Error(path);
      const headers = new Headers();
      res.headers.forEach((value, name) => {
        if (!DROPPED.has(name)) headers.set(name, value);
      });
      return [path, new Response(body, { status: 200, headers })] as const;
    }),
  );
  const cache = await caches.open(CACHE);
  await Promise.all(verified.map(([path, res]) => cache.put(path, res)));
}

async function dropOldBuilds(): Promise<void> {
  for (const name of await caches.keys()) {
    if (name.startsWith("build-") && name !== CACHE) await caches.delete(name);
  }
}

async function fromCache(path: string): Promise<Response> {
  const hit = await (await caches.open(CACHE)).match(path);
  // Never the network for a file of the build: a 504 rather than bytes nobody checked.
  return hit ?? new Response(null, { status: 504 });
}

/** The answer for a request, or null to leave it to the network. */
function route(req: SwFetchEvent["request"]): Promise<Response> | null {
  if (req.method !== "GET") return null;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return null;
  if (url.pathname === "/api" || url.pathname.startsWith("/api/")) return null;
  if (req.mode === "navigate") return fromCache(INDEX);
  if (Object.hasOwn(PIN.files, url.pathname)) return fromCache(url.pathname);
  return null;
}

async function get(path: string, init: RequestInit = {}): Promise<Response | null> {
  try {
    const res = await fetch(path, { cache: "no-store", credentials: "same-origin", ...init });
    return res.ok ? res : null;
  } catch {
    return null;
  }
}

async function bytesOf(path: string, init?: RequestInit): Promise<Uint8Array<ArrayBuffer> | null> {
  const res = await get(path, init);
  return res === null ? null : new Uint8Array(await res.arrayBuffer());
}

async function textOf(path: string): Promise<string | null> {
  const res = await get(path);
  return res === null ? null : res.text();
}

async function release(): Promise<ReleaseAnswer> {
  const keys = PIN.signers.map((s) => s.key);
  if (keys.length === 0) return { type: "release", status: "no-keys" };
  const [sums, sw, current, ...sigs] = await Promise.all([
    bytesOf("/release/SHA256SUMS"),
    // The header the browser sends when it fetches a worker's script, so the server answers as it would
    // the browser's own update check.
    bytesOf("/sw.js", { headers: { "Service-Worker": "script" } }),
    bytesOf("/release/current.json"),
    ...PIN.signers.map((s) => textOf(`/release/SHA256SUMS.${s.name}.sig`)),
  ]);
  const notice = current === null ? null : parseCurrent(current);
  const status = await checkRelease({
    sums: sums ?? new Uint8Array(0),
    sigs: sigs.filter((s): s is string => typeof s === "string"),
    keys,
    swHash: sw === null ? "" : hex(await crypto.subtle.digest("SHA-256", sw)),
    currentHash: current === null ? "" : hex(await crypto.subtle.digest("SHA-256", current)),
    build: notice?.build ?? null,
    minBuild: PIN.number,
  });
  return status === "signed" && notice?.version !== undefined
    ? { type: "release", status, version: notice.version }
    : { type: "release", status };
}

/** One check at a time: messages that arrive during a check share its answer. */
let pending: Promise<ReleaseAnswer> | null = null;

async function answerRelease(update: boolean): Promise<ReleaseAnswer> {
  pending ??= release()
    .catch((): ReleaseAnswer => ({ type: "release", status: "unsigned" }))
    .finally(() => {
      pending = null;
    });
  const answer = await pending;
  if (update && answer.status === "signed") await self.registration.update().catch(() => undefined);
  return answer;
}

self.addEventListener("install", (e) => {
  e.waitUntil(install());
});

self.addEventListener("activate", (e) => {
  e.waitUntil(dropOldBuilds());
});

self.addEventListener("fetch", (e) => {
  const answer = route(e.request);
  if (answer !== null) e.respondWith(answer);
});

self.addEventListener("message", (e) => {
  const type = typeof e.data === "object" && e.data !== null ? (e.data as { type?: unknown }).type : undefined;
  const to = e.ports[0] ?? e.source;
  const reply = (m: unknown) => to?.postMessage(m);
  if (type === "build") reply({ type: "build", hash: PIN.build });
  else if (type === "activate") e.waitUntil(self.skipWaiting());
  else if (type === "release" || type === "check") e.waitUntil(answerRelease(type === "check").then(reply));
});

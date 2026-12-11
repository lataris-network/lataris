// The page's side of the pinned service worker (sw.ts): registering it, the tripwire, the user's
// update, and the data of the Settings "About" plate (the copy is the screens'; this returns data only).
//
// The tripwire. A browser installs whatever /sw.js the server sends; this page, already running the
// pinned build, is the one left to notice. It trips when:
// - a new worker is found waiting or installing, and the active (pinned) worker's release check of the
//   /sw.js served now is not "signed": "unsigned-build" for "unsigned", "unknown-build" for "no-keys",
//   "unsupported", or no answer within 30 s;
// - the page's controller changes without the page asking ("controller-change"): the pinned worker
//   never takes over by itself, so only a worker the user did not accept does that.
// Before release keys exist every new build trips it ("unknown-build"). It catches the first visit after
// a compromise, not the second, and a server that sends one /sw.js to the browser and another to the
// worker's check is not caught (the design's documented limits).
//
// The build hash: the page asks the active worker ({type:"build"}), whose script embeds it; the page's own
// bundle cannot hold the hash of the build it is part of. /build.json holds the same data for tools.

import type { ReleaseStatus } from "./manifest";

export type TripReason = "unknown-build" | "unsigned-build" | "controller-change";

export interface ReleaseInfo {
  /** The active worker's release check; null without an active worker (none in this browser yet). */
  status: ReleaseStatus | null;
  /** The release's version, when signed. */
  version?: string;
  /** The running build's hash (SHA-384, hex); null without an active worker. */
  build: string | null;
  /** A signed update is installed and waits for {@link activateUpdate}. */
  update: boolean;
}

const SW_URL = "/sw.js";
const POLICY = "lataris-sw";
const CHECK_EVERY_MS = 6 * 60 * 60 * 1000;
/** How long an answer from the worker may take: a release check fetches and verifies. */
const ANSWER_MS = 30_000;
const STATUSES: readonly string[] = ["signed", "unsigned", "no-keys", "unsupported"] satisfies ReleaseStatus[];

interface ScriptUrlPolicy {
  createScriptURL(url: string): unknown;
}
interface TrustedTypesFactory {
  createPolicy(name: string, rules: { createScriptURL(url: string): string }): ScriptUrlPolicy;
}

/** Created once: the page's CSP allows one policy of each name. */
let policy: ScriptUrlPolicy | null = null;
/** The worker the user accepted ({@link activateUpdate}); its taking over is expected. */
let accepted: ServiceWorker | null = null;
let reloading = false;

function container(): ServiceWorkerContainer | undefined {
  return typeof navigator === "undefined" ? undefined : (navigator as { serviceWorker?: ServiceWorkerContainer }).serviceWorker;
}

/** /sw.js as a TrustedScriptURL from the lataris-sw policy, or the plain string without Trusted Types. */
function scriptURL(): string {
  const tt = (globalThis as { trustedTypes?: TrustedTypesFactory }).trustedTypes;
  if (tt === undefined) return SW_URL;
  policy ??= tt.createPolicy(POLICY, {
    createScriptURL(url) {
      if (url !== SW_URL) throw new TypeError(POLICY);
      return url;
    },
  });
  // register() takes a TrustedScriptURL where the DOM typings say string.
  return policy.createScriptURL(SW_URL) as string;
}

function reload(): void {
  if (reloading) return;
  reloading = true;
  location.reload();
}

/** Posts `message` to `worker` with a MessageChannel and resolves with its answer, or null. */
function ask(worker: ServiceWorker | null | undefined, message: { type: string }): Promise<unknown> {
  if (!worker) return Promise.resolve(null);
  return new Promise((resolve) => {
    const channel = new MessageChannel();
    const done = (answer: unknown) => {
      clearTimeout(timer);
      channel.port1.close();
      resolve(answer);
    };
    const timer = setTimeout(() => done(null), ANSWER_MS);
    channel.port1.onmessage = (e: MessageEvent) => done(e.data);
    worker.postMessage(message, [channel.port2]);
  });
}

function releaseOf(answer: unknown): { status: ReleaseStatus; version?: string } | null {
  if (typeof answer !== "object" || answer === null) return null;
  const { type, status, version } = answer as { type?: unknown; status?: unknown; version?: unknown };
  if (type !== "release" || typeof status !== "string" || !STATUSES.includes(status)) return null;
  const s = status as ReleaseStatus;
  return typeof version === "string" ? { status: s, version } : { status: s };
}

function buildOf(answer: unknown): string | null {
  if (typeof answer !== "object" || answer === null) return null;
  const { type, hash } = answer as { type?: unknown; hash?: unknown };
  return type === "build" && typeof hash === "string" ? hash : null;
}

/** Resolves once `worker` has finished installing (or failed), or after {@link ANSWER_MS}. */
function installed(worker: ServiceWorker | null): Promise<void> {
  if (worker === null) return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ANSWER_MS);
    worker.addEventListener("statechange", () => {
      if (worker.state !== "installing") {
        clearTimeout(timer);
        resolve();
      }
    });
  });
}

/** Registers /sw.js (scope "/", never through the HTTP cache). Nothing where service workers do not exist. */
export async function registerPinnedWorker(): Promise<void> {
  const sw = container();
  if (sw === undefined) return;
  await sw.register(scriptURL(), { scope: "/", updateViaCache: "none" });
}

/** Watches for a build the user did not accept; calls `onTrip` once, with the first reason found. */
export function watchTripwire(onTrip: (reason: TripReason) => void): void {
  const sw = container();
  if (sw === undefined) return;
  let tripped = false;
  const trip = (reason: TripReason) => {
    if (tripped) return;
    tripped = true;
    onTrip(reason);
  };
  sw.addEventListener("controllerchange", () => {
    if (accepted !== null && sw.controller === accepted) reload();
    else trip("controller-change");
  });
  void sw.ready.then((reg) => {
    const judge = (worker: ServiceWorker | null) => {
      const active = reg.active;
      if (worker === null || active === null || worker === active) return;
      void ask(active, { type: "release" }).then((answer) => {
        const status = releaseOf(answer)?.status;
        if (status === "signed") return;
        trip(status === "unsigned" ? "unsigned-build" : "unknown-build");
      });
    };
    judge(reg.waiting);
    judge(reg.installing);
    reg.addEventListener("updatefound", () => judge(reg.installing));
    const check = () => void ask(reg.active, { type: "check" });
    check();
    setInterval(check, CHECK_EVERY_MS);
  });
}

/** The user's tap on "Update": the waiting worker takes over and the page reloads into the new build. */
export function activateUpdate(): void {
  const sw = container();
  if (sw === undefined) return;
  void sw.getRegistration("/").then((reg) => {
    const next = reg?.waiting ?? null;
    if (next === null) return;
    accepted = next;
    // A page no worker controlled (the first visit) sees no controller change: reload once it is active.
    next.addEventListener("statechange", () => {
      if (next.state === "activated") reload();
    });
    next.postMessage({ type: "activate" });
  });
}

/** The About plate's data: the release check (it also looks for a signed update), the build, the update. */
export async function releaseStatus(): Promise<ReleaseInfo> {
  const reg = await container()?.getRegistration("/");
  const active = reg?.active ?? null;
  const [release, build] = await Promise.all([ask(active, { type: "check" }), ask(active, { type: "build" })]);
  const r = releaseOf(release);
  if (r?.status === "signed") await installed(reg?.installing ?? null);
  return {
    status: r?.status ?? null,
    ...(r?.status === "signed" && r.version !== undefined ? { version: r.version } : {}),
    build: buildOf(build),
    update: r?.status === "signed" && (reg?.waiting ?? null) !== null,
  };
}

/** The running build's hash, from the active worker; null without one. */
export async function buildHash(): Promise<string | null> {
  const reg = await container()?.getRegistration("/");
  return buildOf(await ask(reg?.active ?? null, { type: "build" }));
}

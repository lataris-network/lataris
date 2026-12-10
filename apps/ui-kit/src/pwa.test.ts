// The page side of the installable apps (pwa.tsx), in a stand-in browser: the worker registers after the
// page's load and never inside the desktop app's window; a waiting version is offered only when an older
// one controls the page, and Reload hands it SKIP_WAITING; the install offer appears only when the browser
// makes one, and a "Not now" is remembered; the connection follows the browser's online and offline events.
import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it } from "vitest";
import {
  applyUpdate,
  DOCK_ATTRIBUTE,
  DOCK_HEIGHT_PROPERTY,
  dismissInstall,
  getPwaState,
  inDesktopApp,
  isIosSafari,
  reserveDockSpace,
  resetPwaForTests,
  startPwa,
} from "./pwa";

type Listener = (e: Event) => void;

/** A minimal window, navigator and document, with a service worker container that records what it is asked. */
function fakeBrowser(over: { tauri?: boolean; controlled?: boolean; waiting?: boolean; standalone?: boolean; onLine?: boolean } = {}) {
  const win = new EventTarget() as EventTarget & Record<string, unknown>;
  const store = new Map<string, string>();
  const registered: { url: string; scope: string; updateViaCache: string }[] = [];
  const posted: unknown[] = [];
  let reloads = 0;
  const waiting = { state: "installed", postMessage: (m: unknown) => posted.push(m), addEventListener() {} };
  const reg = new EventTarget() as EventTarget & Record<string, unknown>;
  reg.waiting = over.waiting ? waiting : null;
  reg.installing = null;
  reg.update = () => Promise.resolve();
  const container = new EventTarget() as EventTarget & Record<string, unknown>;
  container.controller = over.controlled ? {} : null;
  container.register = (url: string, o: { scope: string; updateViaCache: string }) => {
    registered.push({ url, ...o });
    return Promise.resolve(reg);
  };
  Object.assign(win, {
    matchMedia: (q: string) => ({ matches: over.standalone === true && q.includes("standalone"), addEventListener() {} }),
    localStorage: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) },
    location: { reload: () => void (reloads += 1) },
    setInterval: () => 0,
  });
  if (over.tauri) win.isTauri = true;
  const doc = new EventTarget() as EventTarget & Record<string, unknown>;
  doc.readyState = "complete";
  doc.visibilityState = "visible";
  const g = globalThis as unknown as Record<string, unknown>;
  g.window = win;
  g.document = doc;
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { onLine: over.onLine ?? true, userAgent: "test", serviceWorker: container },
  });
  return { win, store, registered, posted, reloads: () => reloads, container };
}

const SW = { url: "/sw.js", scope: "/", update: "prompt" as const };
const flush = () => new Promise((r) => setTimeout(r, 0));

/** The event Chromium fires when it would install the app. */
function installOffer(outcome: "accepted" | "dismissed" = "dismissed") {
  const e = new Event("beforeinstallprompt", { cancelable: true }) as Event & Record<string, unknown>;
  let prompted = 0;
  e.prompt = () => {
    prompted += 1;
    return Promise.resolve();
  };
  e.userChoice = Promise.resolve({ outcome, platform: "web" });
  return { e, prompted: () => prompted };
}

afterEach(() => {
  resetPwaForTests();
  const g = globalThis as unknown as Record<string, unknown>;
  delete g.window;
  delete g.document;
});

describe("the service worker", () => {
  it("registers the app's worker for its scope, checked against the server each time", async () => {
    const b = fakeBrowser();
    startPwa({ app: "explorer", serviceWorker: SW });
    await flush();
    expect(b.registered).toEqual([{ url: "/sw.js", scope: "/", updateViaCache: "none" }]);
  });

  it("registers nothing in a development build", async () => {
    const b = fakeBrowser();
    startPwa({ app: "explorer", serviceWorker: null });
    await flush();
    expect(b.registered).toEqual([]);
  });

  it("registers nothing inside the desktop app's window, and offers no install there", async () => {
    const b = fakeBrowser({ tauri: true });
    expect(inDesktopApp()).toBe(true);
    startPwa({ app: "wallet", serviceWorker: SW });
    await flush();
    expect(b.registered).toEqual([]);
    const offer = installOffer();
    b.win.dispatchEvent(offer.e);
    expect(offer.e.defaultPrevented).toBe(false);
    expect(getPwaState().installReady).toBe(false);
  });

  it("offers a waiting version only when an older one controls the page; Reload hands it SKIP_WAITING", async () => {
    const first = fakeBrowser({ waiting: true, controlled: false });
    startPwa({ app: "pos", serviceWorker: SW });
    await flush();
    expect(getPwaState().updateReady).toBe(false);
    expect(first.posted).toEqual([]);
    resetPwaForTests();

    const b = fakeBrowser({ waiting: true, controlled: true });
    startPwa({ app: "pos", serviceWorker: SW });
    await flush();
    expect(getPwaState().updateReady).toBe(true);
    applyUpdate();
    expect(b.posted).toEqual([{ type: "SKIP_WAITING" }]);
    // The page reloads once the new version controls it.
    expect(b.reloads()).toBe(0);
    b.container.dispatchEvent(new Event("controllerchange"));
    expect(b.reloads()).toBe(1);
  });

  it("never offers a version on the website, whose worker takes over by itself", async () => {
    fakeBrowser({ waiting: true, controlled: true });
    startPwa({ app: "website", serviceWorker: { ...SW, update: "auto" }, offerInstall: false });
    await flush();
    expect(getPwaState().updateReady).toBe(false);
  });
});

describe("the install offer", () => {
  it("appears only when the browser makes one, and a turned-down offer is remembered", async () => {
    const b = fakeBrowser();
    startPwa({ app: "explorer", serviceWorker: SW });
    expect(getPwaState().installReady).toBe(false);
    const offer = installOffer();
    b.win.dispatchEvent(offer.e);
    // Kept for the plate (the browser's own banner stays away).
    expect(offer.e.defaultPrevented).toBe(true);
    expect(getPwaState().installReady).toBe(true);
    dismissInstall();
    expect(getPwaState().installReady).toBe(false);
    expect(b.store.get("ltr-install-dismissed:explorer")).toBe("1");

    // The next visit: the browser offers again, the plate stays away.
    resetPwaForTests();
    const again = fakeBrowser();
    again.store.set("ltr-install-dismissed:explorer", "1");
    startPwa({ app: "explorer", serviceWorker: SW });
    again.win.dispatchEvent(installOffer().e);
    expect(getPwaState().installReady).toBe(false);
  });

  it("is never made to an app already installed, nor after installing", async () => {
    const b = fakeBrowser({ standalone: true });
    startPwa({ app: "explorer", serviceWorker: SW });
    expect(getPwaState().standalone).toBe(true);
    b.win.dispatchEvent(installOffer().e);
    expect(getPwaState().installReady).toBe(false);

    resetPwaForTests();
    const c = fakeBrowser();
    startPwa({ app: "pos", serviceWorker: SW });
    c.win.dispatchEvent(installOffer().e);
    expect(getPwaState().installReady).toBe(true);
    c.win.dispatchEvent(new Event("appinstalled"));
    expect(getPwaState().installReady).toBe(false);
  });

  it("is left to the browser where the app makes no offer of its own (the website)", () => {
    const b = fakeBrowser();
    startPwa({ app: "website", serviceWorker: null, offerInstall: false });
    const offer = installOffer();
    b.win.dispatchEvent(offer.e);
    expect(offer.e.defaultPrevented).toBe(false);
    expect(getPwaState().installReady).toBe(false);
  });
});

describe("the connection", () => {
  it("follows the browser's online and offline events", () => {
    const b = fakeBrowser({ onLine: false });
    startPwa({ app: "explorer", serviceWorker: null });
    expect(getPwaState().online).toBe(false);
    b.win.dispatchEvent(new Event("online"));
    expect(getPwaState().online).toBe(true);
    b.win.dispatchEvent(new Event("offline"));
    expect(getPwaState().online).toBe(false);
  });
});

describe("the dock's space", () => {
  /** A root element that records its attributes and custom properties, and a dock of a given height. */
  function fakeRoot() {
    const attrs = new Map<string, string>();
    const props = new Map<string, string>();
    const root = {
      setAttribute: (k: string, v: string) => void attrs.set(k, v),
      removeAttribute: (k: string) => void attrs.delete(k),
      style: { setProperty: (k: string, v: string) => void props.set(k, v), removeProperty: (k: string) => void props.delete(k) },
    };
    return { root: root as unknown as HTMLElement, attrs, props };
  }
  const dock = (height: number) => ({ getBoundingClientRect: () => ({ height }) }) as unknown as HTMLElement;

  it("is kept free while the dock is shown, at its measured height, and given back after", () => {
    const { root, attrs, props } = fakeRoot();
    const release = reserveDockSpace(dock(96.4), root);
    expect(attrs.has(DOCK_ATTRIBUTE)).toBe(true);
    expect(props.get(DOCK_HEIGHT_PROPERTY)).toBe("97px");
    release();
    expect(attrs.has(DOCK_ATTRIBUTE)).toBe(false);
    expect(props.has(DOCK_HEIGHT_PROPERTY)).toBe(false);
  });

  it("follows the dock as it wraps or the window changes", () => {
    const g = globalThis as unknown as Record<string, unknown>;
    const before = g.ResizeObserver;
    const seen: { notify?: (entries: unknown[]) => void } = {};
    let disconnected = false;
    g.ResizeObserver = class {
      constructor(cb: (entries: unknown[]) => void) {
        seen.notify = cb;
      }
      observe() {}
      disconnect() {
        disconnected = true;
      }
    };
    try {
      const { root, props } = fakeRoot();
      const release = reserveDockSpace(dock(80), root);
      seen.notify?.([{ borderBoxSize: [{ blockSize: 152 }], target: dock(152) }]);
      expect(props.get(DOCK_HEIGHT_PROPERTY)).toBe("152px");
      release();
      expect(disconnected).toBe(true);
    } finally {
      g.ResizeObserver = before;
    }
  });

  it("is the shell's padding at its foot: the dock, a step, and the safe area", () => {
    const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");
    expect(css).toContain(
      `:root[${DOCK_ATTRIBUTE}] .shell {\n  padding-block-end: calc(var(${DOCK_HEIGHT_PROPERTY}, 0px) + var(--s-4) + env(safe-area-inset-bottom, 0px));`,
    );
  });
});

describe("Safari on an iPhone or iPad", () => {
  const SAFARI_IPHONE =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1";
  const CHROME_IPHONE =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0 Mobile/15E148 Safari/604.1";
  const IPAD_DESKTOP_MODE =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15";
  const ANDROID_CHROME =
    "Mozilla/5.0 (Linux; Android 15; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Mobile Safari/537.36";

  it("is told how to add the app to the Home Screen; nobody else is", () => {
    expect(isIosSafari(SAFARI_IPHONE)).toBe(true);
    expect(isIosSafari(IPAD_DESKTOP_MODE, true)).toBe(true);
    expect(isIosSafari(IPAD_DESKTOP_MODE, false)).toBe(false);
    expect(isIosSafari(CHROME_IPHONE)).toBe(false);
    expect(isIosSafari(ANDROID_CHROME)).toBe(false);
  });
});

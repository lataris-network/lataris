// Installable web apps, in the page: the service worker's registration, the "new version" plate, the
// install offer and the connection state, shared by the apps that install (explorer, point of sale,
// wallet, website). Build-time settings: pwa-config.ts. Styles: styles.css ("Installable apps").
//
// Call startPwa() once in main.tsx, before the first render; components read the state with usePwa().

import { type ReactNode, useEffect, useId, useRef, useSyncExternalStore } from "react";
import { Logo, NodeGlyph } from "./components";

/** The event Chromium fires when it would install the app (not in the DOM typings yet). */
interface BeforeInstallPromptEvent extends Event {
  prompt(): Promise<void>;
  readonly userChoice: Promise<{ outcome: "accepted" | "dismissed"; platform: string }>;
}

export interface PwaState {
  /** The browser has a network connection (navigator.onLine). */
  online: boolean;
  /** A new version of the app is installed and waits: applyUpdate() reloads into it. */
  updateReady: boolean;
  /** The browser would install the app (it fired beforeinstallprompt) and the offer was not turned down
   * here; never while the app already runs installed. */
  installReady: boolean;
  /** The page runs as an installed app, in its own window or full screen. */
  standalone: boolean;
}

export interface ServiceWorkerOptions {
  /** The worker's script, from vite-plugin-pwa ("/sw.js", or under the site's base path). */
  url: string;
  scope: string;
  /** "prompt": a new version waits for the "Reload" plate (the apps, whose open screens must not change
   * under the user). "auto": it takes over at once (the website, whose pages are fetched fresh). */
  update: "prompt" | "auto";
}

export interface StartPwaOptions {
  /** A short key for the app ("explorer"), under which a turned-down install offer is remembered. */
  app: string;
  /** The worker to register, or null for none (a development build). */
  serviceWorker: ServiceWorkerOptions | null;
  /** Offer installation from the page when the browser would install it (default true). */
  offerInstall?: boolean;
}

/** How often an open app looks for a new version (also when it comes back to the front). */
const UPDATE_CHECK_MS = 60 * 60 * 1000;

const initial: PwaState = { online: true, updateReady: false, installReady: false, standalone: false };
let state: PwaState = initial;
const listeners = new Set<() => void>();
let started = false;
let installEvent: BeforeInstallPromptEvent | null = null;
let waiting: ServiceWorker | null = null;
let dismissKey = "";

function update(patch: Partial<PwaState>): void {
  const next = { ...state, ...patch };
  if ((Object.keys(next) as (keyof PwaState)[]).every((k) => next[k] === state[k])) return;
  state = next;
  for (const l of listeners) l();
}

function subscribe(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

/** The installable-app state now (outside React). */
export function getPwaState(): PwaState {
  return state;
}

/** The installable-app state, kept current. Before startPwa() (and on the server) it says online, no
 * update, no install offer. */
export function usePwa(): PwaState {
  return useSyncExternalStore(subscribe, () => state, () => initial);
}

/**
 * Whether this page runs inside the Lataris desktop app (Tauri marks every page it opens, the wallet
 * window's included: `window.isTauri`, and `__TAURI_INTERNALS__`). The desktop app keeps nothing of the
 * wallet page on disk, so no worker is registered there and no install is offered.
 */
export function inDesktopApp(): boolean {
  if (typeof window === "undefined") return false;
  const w = window as unknown as { isTauri?: unknown };
  return w.isTauri === true || "__TAURI_INTERNALS__" in window;
}

/** Whether the page runs as an installed app (its own window, full screen, or an iOS home-screen app). */
export function isStandalone(): boolean {
  if (typeof window === "undefined") return false;
  const nav = navigator as Navigator & { standalone?: boolean };
  const mq = (q: string) => window.matchMedia?.(q).matches === true;
  return mq("(display-mode: standalone)") || mq("(display-mode: fullscreen)") || mq("(display-mode: window-controls-overlay)") || nav.standalone === true;
}

/** Whether the browser is Safari on an iPhone or iPad, which installs from Share → Add to Home Screen only. */
export function isIosSafari(ua = typeof navigator === "undefined" ? "" : navigator.userAgent, touchMac = false): boolean {
  const ios = /iPad|iPhone|iPod/.test(ua) || (touchMac && /Macintosh/.test(ua));
  return ios && /Safari\//.test(ua) && !/CriOS|FxiOS|EdgiOS|OPiOS|GSA\//.test(ua);
}

function remembered(): boolean {
  try {
    return window.localStorage.getItem(dismissKey) === "1";
  } catch {
    return false;
  }
}

function remember(): void {
  try {
    window.localStorage.setItem(dismissKey, "1");
  } catch {
    // Storage is off (a private window): the offer comes back next time, which is all that happens.
  }
}

async function register(options: ServiceWorkerOptions): Promise<void> {
  const sw = navigator.serviceWorker;
  // `updateViaCache: "none"`: the browser asks the server for sw.js itself every time it checks.
  const reg = await sw.register(options.url, { scope: options.scope, updateViaCache: "none" });
  if (options.update === "prompt") {
    // A version waits only when an older one controls the page; the first one takes over at once.
    const offer = (w: ServiceWorker) => {
      if (!sw.controller) return;
      waiting = w;
      update({ updateReady: true });
    };
    if (reg.waiting) offer(reg.waiting);
    reg.addEventListener("updatefound", () => {
      const w = reg.installing;
      w?.addEventListener("statechange", () => {
        if (w.state === "installed") offer(w);
      });
    });
  }
  let checked = Date.now();
  const check = () => {
    if (Date.now() - checked < UPDATE_CHECK_MS) return;
    checked = Date.now();
    reg.update().catch(() => {});
  };
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") check();
  });
  window.setInterval(check, UPDATE_CHECK_MS);
}

/**
 * Start the installable-app behaviour, once, before the first render: follow the connection, register the
 * service worker (never inside the desktop app), and keep the browser's install offer for the Install
 * plate. The faucet does not call it: it has a manifest and icons, and no worker.
 */
export function startPwa(options: StartPwaOptions): void {
  if (started || typeof window === "undefined") return;
  started = true;
  dismissKey = `ltr-install-dismissed:${options.app}`;
  const desktop = inDesktopApp();

  update({ online: navigator.onLine !== false, standalone: isStandalone() });
  window.addEventListener("online", () => update({ online: true }));
  window.addEventListener("offline", () => update({ online: false }));
  for (const q of ["(display-mode: standalone)", "(display-mode: fullscreen)"]) {
    window.matchMedia?.(q).addEventListener?.("change", () => update({ standalone: isStandalone() }));
  }

  if (options.offerInstall !== false && !desktop) {
    window.addEventListener("beforeinstallprompt", (e) => {
      // Keep the offer for the plate (Android's own banner stays away: the plate makes the same offer,
      // and turning it down here is remembered).
      e.preventDefault();
      installEvent = e as BeforeInstallPromptEvent;
      update({ installReady: !remembered() && !isStandalone() });
    });
    window.addEventListener("appinstalled", () => {
      installEvent = null;
      update({ installReady: false });
    });
  }

  if (options.serviceWorker && !desktop && "serviceWorker" in navigator) {
    const sw = options.serviceWorker;
    // After the page's own load, so the worker's precaching never competes with it.
    const go = () => void register(sw).catch(() => {});
    if (document.readyState === "complete") go();
    else window.addEventListener("load", go, { once: true });
  }
}

/** Reload into the waiting version. */
export function applyUpdate(): void {
  const w = waiting;
  if (!w || !navigator.serviceWorker) {
    window.location.reload();
    return;
  }
  navigator.serviceWorker.addEventListener("controllerchange", () => window.location.reload(), { once: true });
  w.postMessage({ type: "SKIP_WAITING" });
}

/** Put the "new version" plate away; the new version starts the next time the app opens. */
export function dismissUpdate(): void {
  update({ updateReady: false });
}

/** Show the browser's install sheet (after the Install button: it needs the user's gesture). */
export async function install(): Promise<void> {
  const e = installEvent;
  installEvent = null;
  update({ installReady: false });
  if (!e) return;
  await e.prompt();
  const choice = await e.userChoice;
  if (choice.outcome === "dismissed") remember();
}

/** Turn the install offer down; remembered on this browser. */
export function dismissInstall(): void {
  installEvent = null;
  remember();
  update({ installReady: false });
}

/** Test hook: forget everything startPwa() set up (unit tests run several starts in one module). */
export function resetPwaForTests(): void {
  started = false;
  installEvent = null;
  waiting = null;
  state = initial;
  listeners.clear();
}

export interface PwaDockText {
  /** "A new version is ready." */
  updateTitle: string;
  /** "Reload" */
  updateAction: string;
  /** "Later" */
  updateLater: string;
  /** "Install the app" */
  installTitle: string;
  /** One sentence on what installing gives: "Open … in its own window, from your desktop or home screen." */
  installBody: string;
  /** "Install" */
  installAction: string;
  /** "Not now" */
  installLater: string;
}

/** The English words of the dock; `appName` names the app in the install sentence. */
export function pwaDockText(appName: string): PwaDockText {
  return {
    updateTitle: "A new version is ready.",
    updateAction: "Reload",
    updateLater: "Later",
    installTitle: "Install the app",
    installBody: `Open ${appName} in its own window, from your desktop or home screen.`,
    installAction: "Install",
    installLater: "Not now",
  };
}

/** The custom property, on the root element, that carries the dock's height while it is shown. */
export const DOCK_HEIGHT_PROPERTY = "--pwa-dock-h";
/** The root element's attribute while the dock is shown: the shell then keeps its space free. */
export const DOCK_ATTRIBUTE = "data-pwa-dock";

/**
 * Keep the dock's space free while it is shown: the root element carries its height (measured, and kept
 * current as it wraps or the window changes) and `data-pwa-dock`, and the kit's styles give the app's
 * shell that much padding at its foot, so the dock never covers the last of the content. Returns the
 * function that gives the space back.
 */
export function reserveDockSpace(dock: HTMLElement, root: HTMLElement = document.documentElement): () => void {
  const set = (height: number) => root.style.setProperty(DOCK_HEIGHT_PROPERTY, `${Math.ceil(height)}px`);
  set(dock.getBoundingClientRect().height);
  root.setAttribute(DOCK_ATTRIBUTE, "");
  const observer =
    typeof ResizeObserver === "undefined"
      ? null
      : new ResizeObserver((entries) => {
          for (const e of entries) set(e.borderBoxSize?.[0]?.blockSize ?? e.target.getBoundingClientRect().height);
        });
  observer?.observe(dock);
  return () => {
    observer?.disconnect();
    root.removeAttribute(DOCK_ATTRIBUTE);
    root.style.removeProperty(DOCK_HEIGHT_PROPERTY);
  };
}

/**
 * The quiet plate at the foot of the window, over the content: "A new version is ready. Reload" when one
 * waits, otherwise "Install the app" when the browser offered it (never when already installed). Both are
 * secondary plates (the view's one red key tag stays the view's own), both can be put away, and a
 * turned-down install offer is remembered. While one is shown the shell keeps its space free at its foot
 * (reserveDockSpace). Place it once, last in the app's shell. Never printed.
 */
export function PwaDock({ text }: { text: PwaDockText }) {
  const s = usePwa();
  const id = useId();
  const ref = useRef<HTMLElement>(null);
  const shown = s.updateReady ? "update" : s.installReady && !s.standalone ? "install" : null;
  useEffect(() => {
    const dock = ref.current;
    if (!shown || !dock) return;
    return reserveDockSpace(dock);
  }, [shown]);
  if (shown === "update") {
    return (
      <aside className="pwa-dock no-print" aria-labelledby={`${id}-t`} ref={ref}>
        <p className="pwa-dock-title" id={`${id}-t`} role="status">
          {text.updateTitle}
        </p>
        <div className="pwa-dock-actions">
          <button type="button" className="button-secondary" onClick={applyUpdate}>
            {text.updateAction}
          </button>
          <button type="button" className="button-quiet" onClick={dismissUpdate}>
            {text.updateLater}
          </button>
        </div>
      </aside>
    );
  }
  if (shown === "install") {
    return (
      <aside className="pwa-dock pwa-dock-install no-print" aria-labelledby={`${id}-t`} ref={ref}>
        <Logo tone="full" size={40} />
        <div className="pwa-dock-text">
          <p className="pwa-dock-title" id={`${id}-t`}>
            {text.installTitle}
          </p>
          <p className="pwa-dock-body">{text.installBody}</p>
        </div>
        <div className="pwa-dock-actions">
          <button type="button" className="button-secondary" onClick={() => void install()}>
            {text.installAction}
          </button>
          <button type="button" className="button-quiet" onClick={dismissInstall}>
            {text.installLater}
          </button>
        </div>
      </aside>
    );
  }
  return null;
}

/**
 * The band under the header rail while the browser is offline: a waiting lamp and the sentence
 * (`children`, e.g. "You are offline. Figures resume when the connection returns."). `id` lets the page
 * point at it (aria-describedby) from the content it marks as not current. Nothing while online.
 * `offline` overrides the browser's state for an app that knows more (the explorer when its server does
 * not answer at all).
 */
export function OfflineBand({ id, offline, children }: { id?: string; offline?: boolean; children: ReactNode }) {
  const { online } = usePwa();
  if (!(offline ?? !online)) return null;
  return (
    <div className="offline-band no-print">
      <p className="offline-band-inner" id={id} role="status">
        <NodeGlyph kind="pending" />
        <span>{children}</span>
      </p>
    </div>
  );
}

/** One quiet line for Safari on an iPhone or iPad, which installs from its Share menu only; nothing
 * anywhere else, or once installed. For an app's help text, never as a banner. */
export function IosInstallHint({ children }: { children: ReactNode }) {
  const { standalone } = usePwa();
  const ios = typeof navigator !== "undefined" && isIosSafari(navigator.userAgent, (navigator.maxTouchPoints ?? 0) > 1);
  if (!ios || standalone || isStandalone()) return null;
  return <p className="install-hint">{children}</p>;
}

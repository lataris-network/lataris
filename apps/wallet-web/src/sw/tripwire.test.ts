// The page's side of the pinned worker (tripwire.ts) against a fake ServiceWorkerContainer: registration
// through the Trusted Types policy, the tripwire's verdicts, the user's activation and the About data.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

type Answer = (message: { type: string }) => unknown;

/** A worker that answers the page's messages on the port sent with them. */
class FakeWorker extends EventTarget {
  posted: unknown[] = [];
  state = "installed";
  constructor(private readonly answer: Answer = () => undefined) {
    super();
  }
  postMessage(message: { type: string }, transfer?: MessagePort[]): void {
    this.posted.push(message);
    const reply = this.answer(message);
    if (reply !== undefined) transfer?.[0]?.postMessage(reply);
  }
}

class FakeRegistration extends EventTarget {
  active: FakeWorker | null = null;
  waiting: FakeWorker | null = null;
  installing: FakeWorker | null = null;
}

class FakeContainer extends EventTarget {
  controller: FakeWorker | null = null;
  constructor(readonly reg: FakeRegistration) {
    super();
  }
  ready = Promise.resolve().then(() => this.reg);
  register = vi.fn(async (_url: unknown, _opts?: unknown) => this.reg);
  getRegistration = vi.fn(async () => this.reg);
}

/** An active worker of the pinned build: its release check answers `status`. */
function pinned(status: string, version?: string): FakeWorker {
  return new FakeWorker((m) => {
    if (m.type === "build") return { type: "build", hash: "b1" };
    if (m.type === "release" || m.type === "check") return version ? { type: "release", status, version } : { type: "release", status };
    return undefined;
  });
}

let reg: FakeRegistration;
let container: FakeContainer;
const reload = vi.fn();

async function load() {
  vi.resetModules();
  return import("./tripwire");
}

/** Lets the fake workers' MessageChannel answers and the promises after them run. */
async function settle(): Promise<void> {
  for (let i = 0; i < 10; i++) await new Promise((r) => setImmediate(r));
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"] });
  reg = new FakeRegistration();
  container = new FakeContainer(reg);
  reload.mockClear();
  vi.stubGlobal("navigator", { serviceWorker: container });
  vi.stubGlobal("location", { reload });
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("registerPinnedWorker", () => {
  it("registers /sw.js through the lataris-sw policy, which admits nothing else", async () => {
    let rules: { createScriptURL(url: string): string } | undefined;
    const createPolicy = vi.fn((_name: string, r: { createScriptURL(url: string): string }) => {
      rules = r;
      return { createScriptURL: (url: string) => ({ trusted: r.createScriptURL(url) }) };
    });
    vi.stubGlobal("trustedTypes", { createPolicy });
    const { registerPinnedWorker } = await load();
    await registerPinnedWorker();
    expect(createPolicy).toHaveBeenCalledWith("lataris-sw", expect.anything());
    expect(container.register).toHaveBeenCalledWith({ trusted: "/sw.js" }, { scope: "/", updateViaCache: "none" });
    expect(() => rules?.createScriptURL("/evil.js")).toThrow();
    expect(() => rules?.createScriptURL("https://wallet.test/sw.js")).toThrow();
    await registerPinnedWorker();
    expect(createPolicy).toHaveBeenCalledTimes(1);
  });

  it("registers the plain URL where Trusted Types do not exist", async () => {
    const { registerPinnedWorker } = await load();
    await registerPinnedWorker();
    expect(container.register).toHaveBeenCalledWith("/sw.js", { scope: "/", updateViaCache: "none" });
  });

  it("does nothing without service workers", async () => {
    vi.stubGlobal("navigator", {});
    const { registerPinnedWorker } = await load();
    await expect(registerPinnedWorker()).resolves.toBeUndefined();
  });
});

describe("watchTripwire", () => {
  it("trips on a controller change the page did not start, once", async () => {
    reg.active = pinned("signed");
    const { watchTripwire } = await load();
    const onTrip = vi.fn();
    watchTripwire(onTrip);
    container.controller = new FakeWorker();
    container.dispatchEvent(new Event("controllerchange"));
    container.dispatchEvent(new Event("controllerchange"));
    expect(onTrip.mock.calls).toEqual([["controller-change"]]);
    expect(reload).not.toHaveBeenCalled();
  });

  it("asks the active worker for a release check at once and every 6 hours", async () => {
    const active = pinned("signed");
    reg.active = active;
    const { watchTripwire } = await load();
    watchTripwire(vi.fn());
    await settle();
    expect(active.posted).toEqual([{ type: "check" }]);
    vi.advanceTimersByTime(6 * 60 * 60 * 1000);
    await settle();
    expect(active.posted).toEqual([{ type: "check" }, { type: "check" }]);
  });

  it.each([
    ["unsigned", "unsigned-build"],
    ["no-keys", "unknown-build"],
    ["unsupported", "unknown-build"],
  ])("trips when a new worker waits and the release is %s", async (status, reason) => {
    reg.active = pinned(status);
    reg.waiting = new FakeWorker();
    const { watchTripwire } = await load();
    const onTrip = vi.fn();
    watchTripwire(onTrip);
    await settle();
    expect(onTrip.mock.calls).toEqual([[reason]]);
    expect(reg.active.posted).toContainEqual({ type: "release" });
  });

  it("does not trip when the new worker is a signed release", async () => {
    reg.active = pinned("signed");
    reg.waiting = new FakeWorker();
    const { watchTripwire } = await load();
    const onTrip = vi.fn();
    watchTripwire(onTrip);
    await settle();
    expect(reg.active.posted).toContainEqual({ type: "release" });
    expect(onTrip).not.toHaveBeenCalled();
  });

  it("judges a worker found installing later", async () => {
    reg.active = pinned("unsigned");
    const { watchTripwire } = await load();
    const onTrip = vi.fn();
    watchTripwire(onTrip);
    await settle();
    expect(onTrip).not.toHaveBeenCalled();
    reg.installing = new FakeWorker();
    reg.dispatchEvent(new Event("updatefound"));
    await settle();
    expect(onTrip.mock.calls).toEqual([["unsigned-build"]]);
  });

  it("trips as unknown when the active worker does not answer", async () => {
    reg.active = new FakeWorker();
    reg.waiting = new FakeWorker();
    const { watchTripwire } = await load();
    const onTrip = vi.fn();
    watchTripwire(onTrip);
    await settle();
    expect(onTrip).not.toHaveBeenCalled();
    vi.advanceTimersByTime(30_000);
    await settle();
    expect(onTrip.mock.calls).toEqual([["unknown-build"]]);
  });
});

describe("activateUpdate", () => {
  it("posts activate to the waiting worker; its controller change reloads instead of tripping", async () => {
    reg.active = pinned("signed");
    const next = new FakeWorker();
    reg.waiting = next;
    const { watchTripwire, activateUpdate } = await load();
    const onTrip = vi.fn();
    watchTripwire(onTrip);
    activateUpdate();
    await settle();
    expect(next.posted).toEqual([{ type: "activate" }]);
    container.controller = next;
    container.dispatchEvent(new Event("controllerchange"));
    expect(onTrip).not.toHaveBeenCalled();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("still trips when another worker takes over after the tap", async () => {
    reg.active = pinned("signed");
    reg.waiting = new FakeWorker();
    const { watchTripwire, activateUpdate } = await load();
    const onTrip = vi.fn();
    watchTripwire(onTrip);
    activateUpdate();
    await settle();
    container.controller = new FakeWorker();
    container.dispatchEvent(new Event("controllerchange"));
    expect(onTrip.mock.calls).toEqual([["controller-change"]]);
    expect(reload).not.toHaveBeenCalled();
  });

  it("reloads a page no worker controlled once the new worker is active", async () => {
    reg.active = pinned("signed");
    const next = new FakeWorker();
    reg.waiting = next;
    const { activateUpdate } = await load();
    activateUpdate();
    await settle();
    next.state = "activated";
    next.dispatchEvent(new Event("statechange"));
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("does nothing without a waiting worker", async () => {
    reg.active = pinned("signed");
    const { activateUpdate } = await load();
    activateUpdate();
    await settle();
    expect(reg.active.posted).toEqual([]);
  });
});

describe("releaseStatus and buildHash", () => {
  it("returns the active worker's answer, its build and whether a signed update waits", async () => {
    reg.active = pinned("signed", "0.2.0");
    reg.waiting = new FakeWorker();
    const { releaseStatus, buildHash } = await load();
    const status = releaseStatus();
    await settle();
    expect(await status).toEqual({ status: "signed", version: "0.2.0", build: "b1", update: true });
    const hash = buildHash();
    await settle();
    expect(await hash).toBe("b1");
  });

  it("offers no update when the release is not signed", async () => {
    reg.active = pinned("no-keys");
    reg.waiting = new FakeWorker();
    const { releaseStatus } = await load();
    const status = releaseStatus();
    await settle();
    expect(await status).toEqual({ status: "no-keys", build: "b1", update: false });
  });

  it("returns nulls without an active worker", async () => {
    const { releaseStatus, buildHash } = await load();
    expect(await releaseStatus()).toEqual({ status: null, build: null, update: false });
    expect(await buildHash()).toBeNull();
  });
});

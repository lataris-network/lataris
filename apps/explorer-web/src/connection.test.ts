import { describe, expect, it } from "vitest";
import { ApiError } from "./api";
import {
  cutOff,
  lamp,
  liveRetryDelayMs,
  lookupMiss,
  NETWORK_KEY,
  pageOffline,
  type QueryState,
  rememberedNetwork,
  rememberNetwork,
  slotView,
  unreachable,
} from "./connection";

const noAnswer = new ApiError(0, "The explorer could not be reached.");
const notFound = new ApiError(404, "no block at height 9");
const badInput = new ApiError(400, "not a block height or hash");
const serverError = new ApiError(500, "Internal Server Error");

/** A query's state: the first answer on its way unless `over` says otherwise. */
function q(over: Partial<QueryState> = {}): QueryState {
  return { status: "pending", fetchStatus: "fetching", data: undefined, error: null, failureReason: null, ...over };
}

describe("an answer from the explorer, or none", () => {
  it("counts only a request that got no response as unreachable", () => {
    expect(unreachable(noAnswer)).toBe(true);
    for (const e of [notFound, badInput, serverError, new TypeError("Failed to fetch"), null, undefined]) {
      expect(unreachable(e)).toBe(false);
    }
  });

  it("counts 404 and 400 as a lookup miss", () => {
    expect(lookupMiss(notFound)).toBe(true);
    expect(lookupMiss(badInput)).toBe(true);
    expect(lookupMiss(serverError)).toBe(false);
    expect(lookupMiss(noAnswer)).toBe(false);
  });

  it("sees a query cut off when it is held for the connection or its attempt got no answer", () => {
    expect(cutOff(q())).toBe(false);
    expect(cutOff(q({ fetchStatus: "paused" }))).toBe(true);
    expect(cutOff(q({ failureReason: noAnswer }))).toBe(true);
    expect(cutOff(q({ status: "error", fetchStatus: "idle", error: noAnswer, failureReason: noAnswer }))).toBe(true);
    // A new attempt after a failure with no answer: still cut off until one succeeds.
    expect(cutOff(q({ status: "error", fetchStatus: "fetching", error: noAnswer, failureReason: null }))).toBe(true);
    expect(cutOff(q({ status: "error", fetchStatus: "idle", error: serverError, failureReason: serverError }))).toBe(false);
  });
});

describe("what a data slot shows", () => {
  it("online, as before: loading, the data, a lookup miss, a failure", () => {
    expect(slotView(q(), true)).toBe("loading");
    expect(slotView(q({ status: "success", fetchStatus: "idle", data: { blocks: [] } }), true)).toBe("data");
    expect(slotView(q({ status: "error", fetchStatus: "idle", error: notFound }), true)).toBe("missing");
    expect(slotView(q({ status: "error", fetchStatus: "idle", error: badInput }), true)).toBe("missing");
    expect(slotView(q({ status: "error", fetchStatus: "idle", error: serverError }), true)).toBe("failed");
    // A failed refresh of data already shown is still a failure while the explorer answers.
    expect(slotView(q({ status: "error", fetchStatus: "idle", data: { blocks: [] }, error: serverError }), true)).toBe("failed");
  });

  it("a cold start offline waits for the connection instead of loading for ever", () => {
    // The browser is offline: the request is held (paused) or not yet tried.
    expect(slotView(q({ fetchStatus: "paused" }), false)).toBe("waiting");
    expect(slotView(q(), false)).toBe("waiting");
    // It was tried and got no answer.
    expect(slotView(q({ status: "error", fetchStatus: "idle", error: noAnswer, failureReason: noAnswer }), false)).toBe("waiting");
  });

  it("the explorer not answering while the browser is online also waits, never a failure plate", () => {
    expect(slotView(q({ failureReason: noAnswer }), true)).toBe("waiting");
    expect(slotView(q({ status: "error", fetchStatus: "idle", error: noAnswer, failureReason: noAnswer }), true)).toBe("waiting");
    expect(slotView(q({ status: "error", fetchStatus: "fetching", error: noAnswer }), true)).toBe("waiting");
  });

  it("keeps what it last received when the connection goes", () => {
    const data = { blocks: [{ height: 1 }] };
    expect(slotView(q({ status: "success", fetchStatus: "paused", data }), false)).toBe("data");
    expect(slotView(q({ status: "error", fetchStatus: "idle", data, error: noAnswer, failureReason: noAnswer }), true)).toBe("data");
    expect(slotView(q({ status: "error", fetchStatus: "idle", data, error: serverError }), false)).toBe("data");
  });

  it("an answer that there is no such thing stays an answer offline", () => {
    expect(slotView(q({ status: "error", fetchStatus: "idle", error: notFound }), false)).toBe("missing");
  });
});

describe("the page and the header", () => {
  it("marks the page offline when the browser is, or when the summary gets no answer", () => {
    const fine = q({ status: "success", fetchStatus: "idle", data: {} });
    expect(pageOffline(true, fine)).toBe(false);
    expect(pageOffline(true, q())).toBe(false);
    expect(pageOffline(false, fine)).toBe(true);
    expect(pageOffline(false, q({ fetchStatus: "paused" }))).toBe(true);
    expect(pageOffline(true, q({ status: "error", fetchStatus: "idle", error: noAnswer, failureReason: noAnswer }))).toBe(true);
    expect(pageOffline(true, q({ status: "success", fetchStatus: "fetching", data: {}, failureReason: noAnswer }))).toBe(true);
    // The explorer answered, with a failure: not offline.
    expect(pageOffline(true, q({ status: "error", fetchStatus: "idle", error: serverError }))).toBe(false);
  });

  it("lights the lamp Offline whenever the browser is offline, whatever the live feed says", () => {
    expect(lamp(false, false)).toBe("offline");
    expect(lamp(false, true)).toBe("offline");
    expect(lamp(true, true)).toBe("live");
    expect(lamp(true, false)).toBe("reconnecting");
  });
});

describe("the remembered network", () => {
  function store(initial: Record<string, string> = {}) {
    const m = new Map(Object.entries(initial));
    let writes = 0;
    return {
      getItem: (k: string) => m.get(k) ?? null,
      setItem: (k: string, v: string) => {
        writes += 1;
        m.set(k, v);
      },
      writes: () => writes,
    };
  }

  it("keeps the last network the summary named, and reads it back", () => {
    const s = store();
    expect(rememberedNetwork(s)).toBeNull();
    rememberNetwork(s, "regtest");
    expect(rememberedNetwork(s)).toBe("regtest");
    rememberNetwork(s, "regtest");
    expect(s.writes()).toBe(1);
    rememberNetwork(s, "testnet");
    expect(rememberedNetwork(s)).toBe("testnet");
  });

  it("ignores anything that is not a network name, and storage that is missing or refuses", () => {
    expect(rememberedNetwork(store({ [NETWORK_KEY]: "<b>x</b>" }))).toBeNull();
    expect(rememberedNetwork(store({ [NETWORK_KEY]: "" }))).toBeNull();
    const s = store();
    rememberNetwork(s, "Not a name!");
    expect(s.writes()).toBe(0);
    expect(rememberedNetwork(null)).toBeNull();
    const refusing = {
      getItem: () => {
        throw new Error("SecurityError");
      },
      setItem: () => {
        throw new Error("QuotaExceededError");
      },
    };
    expect(rememberedNetwork(refusing)).toBeNull();
    expect(() => rememberNetwork(refusing, "regtest")).not.toThrow();
  });
});

describe("liveRetryDelayMs", () => {
  it("opens a refused live stream again after 5 s, doubling up to a minute", () => {
    expect([0, 1, 2, 3, 4, 5, 50].map(liveRetryDelayMs)).toEqual([5_000, 10_000, 20_000, 40_000, 60_000, 60_000, 60_000]);
    expect(liveRetryDelayMs(-1)).toBe(5_000);
  });
});

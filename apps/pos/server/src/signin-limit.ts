// Wrong access tokens, counted per client address: after a few, that address waits before it may try
// again, twice as long after each further wrong one, up to a cap. The table is bounded, so a flood of
// addresses cannot grow the server's memory: forgotten entries go first, then the stalest.
//
// Behind a reverse proxy every till connects from the proxy's address. With --trusted-proxy the client
// address is read from the proxy's X-Forwarded-For instead, and only when the connection comes from a
// trusted proxy: anyone else's X-Forwarded-For is ignored, so it cannot be used to dodge the wait.

import { BlockList, isIP } from "node:net";

/** The --trusted-proxy entries (an address, or a network as address/prefix) as a list to check
 * addresses against. Throws on an entry that is neither. */
export function trustedProxyList(entries: readonly string[]): BlockList {
  const list = new BlockList();
  for (const entry of entries) {
    const slash = entry.indexOf("/");
    const address = slash === -1 ? entry : entry.slice(0, slash);
    const family = isIP(address);
    if (family === 0) throw new Error(`${entry} is not an IP address or network`);
    const type = family === 4 ? "ipv4" : "ipv6";
    if (slash === -1) {
      list.addAddress(address, type);
      continue;
    }
    const prefix = entry.slice(slash + 1);
    if (!/^\d{1,3}$/.test(prefix) || Number(prefix) > (family === 4 ? 32 : 128)) {
      throw new Error(`${entry}: the prefix length must be 0 to ${family === 4 ? 32 : 128}`);
    }
    list.addSubnet(address, Number(prefix), type);
  }
  return list;
}

function isTrusted(list: BlockList, address: string): boolean {
  const family = isIP(address);
  return family !== 0 && list.check(address, family === 4 ? "ipv4" : "ipv6");
}

/**
 * The address a request comes from: the connection's peer, or, when the peer is a trusted proxy, the
 * nearest address in X-Forwarded-For (read from the right, the end the proxy appends to) that is not
 * itself a trusted proxy. An entry that is not an address ends the walk at the last good one.
 */
export function clientAddress(
  peer: string | undefined,
  forwardedFor: string | readonly string[] | undefined,
  proxies: BlockList | undefined,
): string | undefined {
  if (proxies === undefined || peer === undefined || !isTrusted(proxies, peer)) return peer;
  const header = typeof forwardedFor === "string" ? forwardedFor : forwardedFor?.join(",");
  if (header === undefined) return peer;
  const hops = header
    .split(",")
    .map((h) => h.trim())
    .filter((h) => h !== "");
  let client = peer;
  for (let i = hops.length - 1; i >= 0; i--) {
    const hop = hops[i] ?? "";
    if (isIP(hop) === 0) break;
    client = hop;
    if (!isTrusted(proxies, hop)) break;
  }
  return client;
}

export interface SignInLimits {
  /** Wrong tokens an address may send before it has to wait. */
  freeFailures: number;
  /** The first wait (ms), doubled after each further wrong token. */
  firstWaitMs: number;
  /** The longest wait (ms). */
  maxWaitMs: number;
  /** Addresses tracked at most. */
  maxTracked: number;
  /** An address with no wrong token for this long (ms), and none to wait for, starts afresh. */
  forgetMs: number;
}

export const DEFAULT_SIGN_IN_LIMITS: Readonly<SignInLimits> = {
  freeFailures: 5,
  firstWaitMs: 30_000,
  maxWaitMs: 15 * 60_000,
  maxTracked: 1_024,
  forgetMs: 60 * 60_000,
};

interface Entry {
  failures: number;
  /** When the last wrong token came (ms). */
  last: number;
  /** No attempt is taken before this (ms). */
  until: number;
}

/**
 * The address a client is counted by: an IPv4 address as it is (also when written as an IPv4-mapped
 * IPv6 address), an IPv6 address by its /64, which one machine usually holds whole.
 */
export function clientKey(address: string | undefined): string {
  if (address === undefined || address === "") return "unknown";
  let a = address.toLowerCase();
  const zone = a.indexOf("%");
  if (zone !== -1) a = a.slice(0, zone);
  const mapped = /^::ffff:(\d{1,3}(?:\.\d{1,3}){3})$/.exec(a);
  if (mapped?.[1] !== undefined) return mapped[1];
  if (!a.includes(":")) return a;
  const [head = "", tail] = a.split("::", 2);
  const left = head === "" ? [] : head.split(":");
  const right = tail === undefined || tail === "" ? [] : tail.split(":");
  const fill = tail === undefined ? [] : new Array<string>(Math.max(0, 8 - left.length - right.length)).fill("0");
  const groups = [...left, ...fill, ...right];
  return `${groups
    .slice(0, 4)
    .map((g) => g.replace(/^0+(?=.)/, ""))
    .join(":")}::/64`;
}

export class SignInLimiter {
  readonly #now: () => number;
  readonly #limits: SignInLimits;
  readonly #entries = new Map<string, Entry>();

  constructor(now: () => number, limits: Partial<SignInLimits> = {}) {
    this.#now = now;
    this.#limits = { ...DEFAULT_SIGN_IN_LIMITS, ...limits };
  }

  /** Addresses tracked now. */
  get size(): number {
    return this.#entries.size;
  }

  /** Milliseconds `key` must wait before its next attempt is taken (0: now). */
  waitMs(key: string): number {
    const e = this.#entries.get(key);
    return e === undefined ? 0 : Math.max(0, e.until - this.#now());
  }

  /** A wrong token from `key`. Returns the wait it now has to sit out (ms), 0 while it has tries left. */
  failed(key: string): number {
    const t = this.#now();
    let e = this.#entries.get(key);
    if (e !== undefined && t - e.last > this.#limits.forgetMs && t >= e.until) {
      this.#entries.delete(key);
      e = undefined;
    }
    if (e === undefined) {
      this.#makeRoom(t);
      e = { failures: 0, last: t, until: 0 };
      this.#entries.set(key, e);
    }
    e.failures += 1;
    e.last = t;
    const over = e.failures - this.#limits.freeFailures;
    if (over < 0) return 0;
    // Doubling from the first wait; the exponent is capped long before the wait could overflow.
    const wait = Math.min(this.#limits.maxWaitMs, this.#limits.firstWaitMs * 2 ** Math.min(over, 30));
    e.until = t + wait;
    return wait;
  }

  /** The right token from `key`: it starts afresh. */
  succeeded(key: string): void {
    this.#entries.delete(key);
  }

  /** Room for one more address: drop forgotten entries, then the one whose last wrong token is oldest. */
  #makeRoom(t: number): void {
    if (this.#entries.size < this.#limits.maxTracked) return;
    for (const [k, e] of this.#entries) {
      if (t - e.last > this.#limits.forgetMs && t >= e.until) this.#entries.delete(k);
    }
    while (this.#entries.size >= this.#limits.maxTracked) {
      let stalest: [string, Entry] | undefined;
      for (const kv of this.#entries) if (stalest === undefined || kv[1].last < stalest[1].last) stalest = kv;
      if (stalest === undefined) return;
      this.#entries.delete(stalest[0]);
    }
  }
}

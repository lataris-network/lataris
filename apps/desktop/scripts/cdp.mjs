// Finding WebView2's remote debugging endpoint (used by smoke.mjs; kept apart so it can be tested on any OS).

/** The loopback names Chromium may bind its debugging port to: IPv4 and IPv6 are separate sockets. */
export const CDP_HOSTS = ["127.0.0.1", "[::1]", "localhost"];

/**
 * The first `http://host:port` whose `/json/version` answers, or undefined; `fetchImpl` is for tests.
 * Every host is tried: a port bound on ::1 only does not answer on 127.0.0.1.
 */
export async function findCdp(port, hosts = CDP_HOSTS, fetchImpl = fetch) {
  const errors = [];
  for (const host of hosts) {
    const base = `http://${host}:${port}`;
    try {
      const r = await fetchImpl(`${base}/json/version`, { signal: AbortSignal.timeout(3000) });
      if (r.ok) return { base, errors };
      errors.push(`${base}: HTTP ${r.status}`);
    } catch (e) {
      errors.push(`${base}: ${e.cause?.code ?? e.message ?? e}`);
    }
  }
  return { base: undefined, errors };
}

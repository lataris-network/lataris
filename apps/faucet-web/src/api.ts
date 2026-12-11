// The faucet's JSON API (bins/ltr-faucet/src/api.rs), on the same origin.

export interface Status {
  network: string;
  hrp: string;
  amount: string;
  amount_units: number;
  /** The difficulty in force now: it rises while the hourly budget runs hot. */
  pow_bits: number;
  /** The difficulty while the faucet is quiet. */
  pow_bits_base: number;
  /** The most it rises to. */
  pow_bits_max: number;
  challenge_secs: number;
  limits: {
    per_address: number;
    per_network: number;
    window_secs: number;
    hourly_budget: string;
    claimed_last_hour: string;
    claimed_last_hour_units: number;
    hourly_budget_units: number;
  };
  queue: {
    unpaid: number;
    batch_secs: number;
    next_batch_in: number;
    last_round: number | null;
    last_error: string | null;
  };
  wallet: { balance: string | null; balance_units: number | null; address: string | null };
  explorer_url: string | null;
  /** The web wallet's address and the desktop wallet's download page (absent or null: none). */
  wallet_url?: string | null;
  download_url?: string | null;
  operator: string;
}

export interface Challenge {
  challenge: string;
  bits: number;
  expires_at: number;
  expires_in: number;
}

export type ClaimStatus = "queued" | "sending" | "paid";

export interface Claim {
  id: number;
  status: ClaimStatus;
  address: string;
  amount: string;
  amount_units: number;
  created: number;
  txid: string | null;
  next_batch_in?: number;
}

/** A refusal from the faucet: its message, machine-readable reason and, for limits, the wait. */
export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly reason: string,
    readonly retryAfter?: number,
  ) {
    super(message);
  }
}

async function call<T>(path: string, init?: RequestInit): Promise<T> {
  let r: Response;
  try {
    r = await fetch(path, { ...init, headers: { Accept: "application/json", ...init?.headers } });
  } catch {
    throw new ApiError("The faucet cannot be reached. Check your connection and try again.", 0, "network");
  }
  const body: unknown = await r.json().catch(() => null);
  if (!r.ok) {
    const b = (body ?? {}) as { error?: string; reason?: string; retry_after?: number };
    throw new ApiError(b.error ?? `The faucet answered with an error (HTTP ${r.status}).`, r.status, b.reason ?? "unknown", b.retry_after);
  }
  return body as T;
}

export const api = {
  status: () => call<Status>("/api/status"),
  challenge: () => call<Challenge>("/api/challenge"),
  claim: (address: string, challenge: string, nonce: string) =>
    call<Claim>("/api/claim", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ address, challenge, nonce }),
    }),
  claimStatus: (id: number) => call<Claim>(`/api/claim/${id}`),
};

/** Whether the faucet asks for more work than usual now: its difficulty rises while the last hour's
 * claims use up its hourly budget, and falls back as they age out. */
export function askingMore(s: Pick<Status, "pow_bits" | "pow_bits_base">): boolean {
  return typeof s.pow_bits_base === "number" && s.pow_bits > s.pow_bits_base;
}

/** "3 h 20 min", "45 s": a wait in words. */
export function formatWait(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  if (s < 60) return `${s} s`;
  const m = Math.ceil(s / 60);
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  const rest = m % 60;
  return rest ? `${h} h ${rest} min` : `${h} h`;
}

/** The link to a transaction in the configured explorer, if one is configured. */
export function txLink(explorer: string | null, txid: string): string | null {
  if (!explorer) return null;
  try {
    const u = new URL(explorer, window.location.href);
    if (u.protocol !== "https:" && u.protocol !== "http:") return null;
    return new URL(`tx/${encodeURIComponent(txid)}`, u.href.endsWith("/") ? u.href : `${u.href}/`).href;
  } catch {
    return null;
  }
}

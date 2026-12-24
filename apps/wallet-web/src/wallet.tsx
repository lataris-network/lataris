// The wallet's state, polled; when it moves (a block, a payment), everything shown refreshes.

import { useAnnounce } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { type WalletInfo, wallet } from "./api";
import { useSession } from "./session";
import { t } from "./i18n/t";

export const POLL_MS = 1500;

/** The wallet's state; asked for only once signed in (the header shows it on every page). */
export function useWalletInfo() {
  const signedIn = useSession().state.status === "ready";
  return useQuery({ queryKey: ["info"], queryFn: wallet.info, refetchInterval: POLL_MS, enabled: signedIn });
}

type Loaded = Extract<WalletInfo, { loaded: true }>;

/** The loaded wallet's info (call only under a loaded wallet). */
export function useLoaded(): Loaded | undefined {
  const { data } = useWalletInfo();
  return data?.loaded ? data : undefined;
}

/** What the wallet's other views depend on: its chain tip, payments and balances, and whether a scan is on, since the wallet
 * hands out no address until it ends (which may be a while after the tip is reached). */
export function stateKey(info: Loaded): string {
  const b = info.balances;
  const scanning = info.rescanning === true || info.restore_scanning === true;
  return [info.synced_height, info.txcount, b.total_units, b.unconfirmed_units, b.confirmed_units, scanning].join(":");
}

/** Refresh the wallet's other views when its state changes, and announce received coins. */
export function useWalletChanges() {
  const client = useQueryClient();
  const announce = useAnnounce();
  const info = useLoaded();
  const last = useRef<{ key: string; total: number } | null>(null);
  useEffect(() => {
    if (!info) return;
    const b = info.balances;
    const key = stateKey(info);
    const prev = last.current;
    last.current = { key, total: b.total_units };
    if (!prev || prev.key === key) return;
    for (const k of ["history", "tx", "addresses", "book", "invoices", "savings", "vaults", "coins"]) void client.invalidateQueries({ queryKey: [k] });
    if (b.total_units > prev.total) announce(t("wallet.coins_received_your_balance_went_up"));
  }, [info, client, announce]);
}

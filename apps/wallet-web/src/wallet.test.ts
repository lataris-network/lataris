// When the wallet's other views are asked for again (wallet.tsx): a page that was refused an address during a scan shows it
// once the scan ends, though the tip, the payments and the balances are the same as before.
import { describe, expect, it } from "vitest";
import type { WalletInfo } from "./api";
import { stateKey } from "./wallet";

type Loaded = Extract<WalletInfo, { loaded: true }>;

const INFO: Loaded = {
  loaded: true,
  network: "regtest",
  kind: "multisig",
  locked: true,
  unlocked_for: null,
  synced_height: 7,
  birth_height: 0,
  txcount: 0,
  gap_exceeded: false,
  restore_scanning: false,
  rescanning: true,
  gap_window: 100,
  gap_window_set: null,
  gap_window_max: 5000,
  node_height: 7,
  sync_error: null,
  balances: {
    confirmed: "0.00000000",
    confirmed_units: 0,
    unconfirmed: "0.00000000",
    unconfirmed_units: 0,
    immature: "0.00000000",
    immature_units: 0,
    total: "0.00000000",
    total_units: 0,
  },
};

describe("the wallet's state", () => {
  it("changes when a scan ends, and is the same while nothing does", () => {
    const during = stateKey(INFO);
    expect(stateKey({ ...INFO, node_height: 8, locked: false })).toBe(during);
    const after = stateKey({ ...INFO, rescanning: false });
    expect(after).not.toBe(during);
    // A restored wallet's first scan, the same way.
    expect(stateKey({ ...INFO, rescanning: false, restore_scanning: true })).not.toBe(after);
    expect(stateKey({ ...INFO, rescanning: false, synced_height: 8 })).not.toBe(after);
  });
});

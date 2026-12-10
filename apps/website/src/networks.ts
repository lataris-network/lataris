// The three networks as SPEC §6.1 and crates/ltr-primitives/src/network.rs define them. The unit tests
// read both and fail if a figure here drifts.
import { DEVNET, MAIN, type MonetaryParams, REGTEST } from "./monetary";

export interface Net {
  name: "main" | "devnet" | "regtest";
  params: MonetaryParams;
  /** Address human-readable part: addresses start with `<hrp>1`. */
  hrp: string;
  p2pPort: number;
  rpcPort: number;
  /** Blocks are mined by command, not at a target spacing. */
  minedOnDemand: boolean;
}

export const NETS: readonly Net[] = [
  { name: "main", params: MAIN, hrp: "lt", p2pPort: 47333, rpcPort: 47332, minedOnDemand: false },
  { name: "devnet", params: DEVNET, hrp: "tlt", p2pPort: 47433, rpcPort: 47432, minedOnDemand: false },
  { name: "regtest", params: REGTEST, hrp: "rlt", p2pPort: 47533, rpcPort: 47532, minedOnDemand: true },
];

export function net(name: Net["name"]): Net {
  const n = NETS.find((x) => x.name === name);
  if (!n) throw new Error(`unknown network ${name}`);
  return n;
}

// Networks, their address prefixes ([ADDR-1]) and the services' default ports (docs/RPC.md,
// docs/WALLET.md).

/** A Lataris network. */
export type Network = "main" | "devnet" | "regtest";

/** Every network. */
export const NETWORKS: readonly Network[] = ["main", "devnet", "regtest"];

/** Address human-readable parts by network (SPEC [ADDR-1]). */
export const HRP: Readonly<Record<Network, string>> = { main: "lt", devnet: "tlt", regtest: "rlt" };

/** The node's default JSON-RPC port (`Network::default_rpc_port`). */
export const DEFAULT_RPC_PORT: Readonly<Record<Network, number>> = { main: 47332, devnet: 47432, regtest: 47532 };

/** `ltr-walletd`'s default port: the node's RPC port plus two. */
export const DEFAULT_WALLET_PORT: Readonly<Record<Network, number>> = { main: 47334, devnet: 47434, regtest: 47534 };

/** True for the name of a network. */
export function isNetwork(name: unknown): name is Network {
  return typeof name === "string" && (NETWORKS as readonly string[]).includes(name);
}

// The name of a test network (any network but main). The page shows only that name, as the kit's network tag
// (<NetworkMark>) in the header rail. No sentence about the network, its coins or its resets.

import { networkLabel } from "@ltr/ui-kit";

export interface NetworkTheme {
  /** Which kind of network: devnet, regtest or another test network. */
  id: "devnet" | "regtest" | "other";
  /** The network's name, and nothing else. */
  banner: string;
}

/** The theme for `network` (the name `/api/summary` gives), or null on main. */
export function networkTheme(network: string | undefined): NetworkTheme | null {
  switch (network) {
    case undefined:
    case "main":
      return null;
    case "devnet":
      // The public test network: its identifier is devnet, its name on every page Testnet.
      return { id: "devnet", banner: networkLabel(network) };
    case "regtest":
      return { id: "regtest", banner: networkLabel(network) };
    default:
      return { id: "other", banner: network };
  }
}

/** The overview's lede: "The main network as this node sees it.", "Testnet as this node sees it." */
export function overviewLede(network: string): string {
  return network === "main" ? "The main network as this node sees it." : `${networkLabel(network)} as this node sees it.`;
}

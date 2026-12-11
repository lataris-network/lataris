// "Get test coins": the testnet's faucet, opened with the wallet's receive address filled in. Only on
// the test network, whose coins have no value.

export const FAUCET_URL = "https://faucet.lataris.com/";

/** The network name the wallet service reports for the test network (`devnet` in code). */
export const TESTNET = "devnet";

/** Where the faucet pays `address`: its address field is filled in by the link. */
export function faucetLink(address: string): string {
  return `${FAUCET_URL}?address=${encodeURIComponent(address)}`;
}

/** The faucet is offered on the test network only. */
export function faucetOffered(network: string): boolean {
  return network === TESTNET;
}

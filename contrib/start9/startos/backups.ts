import { sdk } from './sdk'
import { volumeId } from './utils'

// The node keeps no wallet and no key to any coins. What is worth a backup is small: its peer address book (peers.dat,
// anchors.dat, banlist.dat), its p2p identity (p2pidentity.key), and a lataris.toml if the owner wrote one. The chain, the
// indexes, the explorer's index, the mempool and the fee estimates are rebuilt from the network, so they stay
// out; so does the cookie, which the node makes at every start.
export const { createBackup, restoreInit } = sdk.setupBackups(async () =>
  sdk.Backups.ofVolumes(volumeId).setOptions({
    exclude: [
      '/main/blocks/',
      '/main/indexes/',
      '/main/explorer/',
      '/main/chain.redb',
      '/main/txindex.redb',
      '/main/blockfilter.redb',
      '/main/utxo.dat',
      '/main/mempool.dat',
      '/main/fee_estimates.dat',
      '/main/.cookie',
      '/main/.lock',
    ],
  }),
)

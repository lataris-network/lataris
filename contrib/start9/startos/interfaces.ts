import { i18n } from './i18n'
import { sdk } from './sdk'
import { peerPort, uiPort } from './utils'

export const setInterfaces = sdk.setupInterfaces(async ({ effects }) => {
  // The block explorer of the node. It reads the chain, and has no login of its own: reachable as any
  // StartOS interface is, on the LAN and over Tor.
  const uiMulti = sdk.MultiHost.of(effects, 'ui')
  const uiOrigin = await uiMulti.bindPort(uiPort, {
    protocol: 'http',
    preferredExternalPort: 80,
  })
  const ui = sdk.createInterface(effects, {
    name: i18n('Block Explorer'),
    id: 'ui',
    description: i18n(
      'The chain, the mempool and the network as this node sees them',
    ),
    type: 'ui',
    masked: false,
    schemeOverride: null,
    username: null,
    path: '',
    query: {},
  })

  // The peer-to-peer port: other nodes connect here. Raw TCP, not HTTP.
  const peerMulti = sdk.MultiHost.of(effects, 'peer')
  const peerOrigin = await peerMulti.bindPort(peerPort, {
    protocol: null,
    transport: 'tcp',
    addSsl: null,
    preferredExternalPort: peerPort,
    secure: { ssl: false },
  })
  const peer = sdk.createInterface(effects, {
    name: i18n('Peer'),
    id: 'peer',
    description: i18n('Takes connections from other Lataris nodes'),
    type: 'p2p',
    masked: false,
    schemeOverride: null,
    username: null,
    path: '',
    query: {},
  })

  return [await uiOrigin.export([ui]), await peerOrigin.export([peer])]
})

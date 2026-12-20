export const DEFAULT_LANG = 'en_US'

const dict = {
  // main.ts
  'Starting Lataris': 0,
  'Block Explorer': 1,
  'The block explorer is ready': 2,
  'The block explorer is not ready': 3,
  Node: 4,
  'The node is not answering yet': 5,
  'The node reports a fatal error: see the logs': 6,
  'The node is catching up with the network: block ${height}': 7,
  'The node is in sync: block ${height}': 8,
  // interfaces.ts
  'The chain, the mempool and the network as this node sees them': 9,
  Peer: 10,
  'Takes connections from other Lataris nodes': 11,
} as const

/**
 * Plumbing. DO NOT EDIT.
 */
export type I18nKey = keyof typeof dict
export type LangDict = Record<(typeof dict)[I18nKey], string>
export default dict

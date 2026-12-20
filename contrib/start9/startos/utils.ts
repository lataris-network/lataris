// Constants shared across this package's startos/ code.

// The image (manifest/index.ts) and the volume (manifest/index.ts, backups.ts) this package runs on.
export const imageId = 'lataris'
export const volumeId = 'main'
// Where the volume is mounted: the image's LTR_DATADIR (contrib/docker/Dockerfile).
export const dataDir = '/data'
// The user and group the image's programs run as (USER 10001:10001 in the image).
export const nodeUid = 10001
// The block explorer page of the node (the main network's explorer port), and the node's peer-to-peer port.
export const uiPort = 47335
export const peerPort = 47333

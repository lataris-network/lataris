import { i18n } from './i18n'
import { sdk } from './sdk'
import { dataDir, imageId, nodeUid, uiPort, volumeId } from './utils'

export const main = sdk.setupMain(async ({ effects }) => {
  console.info(i18n('Starting Lataris'))

  // One container runs the node and, beside it, its block explorer (the image's entrypoint, LTR_EXPLORER=1).
  // Both stop together on SIGTERM. The node mines nothing: the image holds no miner.
  const subcontainer = sdk.SubContainer.of(
    effects,
    { imageId },
    sdk.Mounts.of().mountVolume({
      volume: sdk.volumes[volumeId],
      subpath: null,
      mountpoint: dataDir,
      readonly: false,
    }),
    'lataris',
  )

  return sdk.Daemons.of(effects)
    // StartOS mounts the volume root-owned at every start; the image's programs run as nodeUid. Only what is not
    // theirs yet is changed, so a restart with the chain on disk does not rewrite every file.
    .addOneshot('own-data', {
      subcontainer,
      exec: {
        command: [
          'sh',
          '-c',
          `chown ${nodeUid}:${nodeUid} ${dataDir} && find ${dataDir} -xdev \\( ! -user ${nodeUid} -o ! -group ${nodeUid} \\) -exec chown -h ${nodeUid}:${nodeUid} {} +`,
        ],
        user: 'root',
      },
      requires: [],
    })
    .addDaemon('lataris', {
      subcontainer,
      exec: {
        // The image's own entrypoint and command (lataris-entrypoint latarisd).
        command: sdk.useEntrypoint(),
        env: {
          LTR_NETWORK: 'main',
          LTR_EXPLORER: '1',
          LTR_EXPLORER_PORT: String(uiPort),
        },
      },
      // The explorer's page. The node itself is checked below, with its own result.
      ready: {
        display: i18n('Block Explorer'),
        gracePeriod: 60_000,
        fn: () =>
          sdk.healthCheck.checkPortListening(effects, uiPort, {
            successMessage: i18n('The block explorer is ready'),
            errorMessage: i18n('The block explorer is not ready'),
          }),
      },
      requires: ['own-data'],
    })
    .addHealthCheck('node', {
      ready: {
        display: i18n('Node'),
        fn: async (signal) => {
          // gethealth: the chain, the peers and the disk in one answer (docs/NODE.md).
          const res = await subcontainer.exec(['lataris-cli', 'gethealth'], {
            abort: signal,
          })
          if (res.exitCode !== 0) {
            return {
              result: 'starting' as const,
              message: i18n('The node is not answering yet'),
            }
          }
          let health: {
            fatal_error?: unknown
            chain?: { blocks?: number; initialblockdownload?: boolean }
          }
          try {
            health = JSON.parse(String(res.stdout))
          } catch {
            return {
              result: 'starting' as const,
              message: i18n('The node is not answering yet'),
            }
          }
          if (health.fatal_error) {
            return {
              result: 'failure' as const,
              message: i18n('The node reports a fatal error: see the logs'),
            }
          }
          const height = String(health.chain?.blocks ?? 0)
          return health.chain?.initialblockdownload
            ? {
                result: 'loading' as const,
                message: i18n(
                  'The node is catching up with the network: block ${height}',
                  { height },
                ),
              }
            : {
                result: 'success' as const,
                message: i18n('The node is in sync: block ${height}', {
                  height,
                }),
              }
        },
      },
      requires: ['lataris'],
    })
})

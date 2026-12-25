import { setupManifest } from '@start9labs/start-sdk'
import { long, short } from './i18n'

export const manifest = setupManifest({
  id: 'lataris',
  title: 'Lataris',
  license: 'MIT',
  packageRepo: 'https://github.com/lataris-network/lataris/tree/main/contrib/start9',
  upstreamRepo: 'https://github.com/lataris-network/lataris',
  marketingUrl: 'https://lataris.com',
  donationUrl: null,
  description: { short, long },
  volumes: ['main'],
  images: {
    lataris: {
      source: {
        // Tag and digest of the image's manifest: contrib/docker/pin-image.sh sets both from the pushed image.
        dockerTag:
          'ghcr.io/lataris-network/lataris:0.1.1-p7@sha256:781c3c45ddd509ca444d70f3a4ab5b80eaffab5d6cc77fe3e1f7b02ff0fa1ef7',
      },
      // The image is built for x86-64 only (docs/DOCKER.md).
      arch: ['x86_64'],
      emulateMissing: false,
    },
  },
})

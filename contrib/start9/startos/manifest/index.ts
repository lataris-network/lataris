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
          'ghcr.io/lataris-network/lataris:0.1.1-p9@sha256:f5979c5e88e98a92590301170ca0414fae2ea118a5fae115ed584620fb2a8f84',
      },
      // The image is built for x86-64 only (docs/DOCKER.md).
      arch: ['x86_64'],
      emulateMissing: false,
    },
  },
})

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
          'ghcr.io/lataris-network/lataris:0.1.1-p6@sha256:7393310853a79b9883f090dbe6ea34e6b093b4085fab4c587a9fdb43d009ff21',
      },
      // The image is built for x86-64 only (docs/DOCKER.md).
      arch: ['x86_64'],
      emulateMissing: false,
    },
  },
})

# Updating the upstream version

The package runs the node image of the Lataris project (`contrib/docker/` in the upstream repository, `docs/DOCKER.md`).
The image is pinned by tag and digest in `startos/manifest/index.ts`. Lataris publishes the files of a release in place:
a patch replaces the files of the release `v<version>`, and the image follows with a new patch tag.

## Determining the upstream version

The pin is `images.lataris.source.dockerTag` in `startos/manifest/index.ts`: the image name, a tag of the form
`<version>-p<patch>`, and the digest of the image's manifest. To see what is published:

```
gh release view v<version> -R lataris-network/lataris
docker buildx imagetools inspect ghcr.io/lataris-network/lataris:<version>-p<patch>
```

`RELEASE.txt` in the release names the version, the commit and the patch. The image carries the same data in its
labels (`org.opencontainers.image.version`, `.revision` and `network.lataris.release.patch`).

## Applying the bump

From the upstream repository's root, with the tag and digest of the published image:

```
contrib/docker/pin-image.sh <version>-p<patch> sha256:<digest>
```

This rewrites the `dockerTag` of this package and of the Umbrel package. By hand: edit `dockerTag` in
`startos/manifest/index.ts` to `ghcr.io/lataris-network/lataris:<version>-p<patch>@sha256:<digest>`.

Then set the package version in `startos/versions/current.ts`:

- A new upstream version: `<version>:0`.
- The same upstream version with a new patch of its image, or a change to this package: raise the number after the
  colon.

Check the digest against the attestation before publishing the package:

```
gh attestation verify oci://ghcr.io/lataris-network/lataris@sha256:<digest> --repo lataris-network/lataris
```

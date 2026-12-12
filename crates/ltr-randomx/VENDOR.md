# Vendored RandomX

`vendor/RandomX/` holds the `src/` folder and the `LICENSE` of the RandomX reference implementation, exactly as
released, with one changed line. Nothing is fetched at build time: `build.rs` compiles these files with the `cc` crate.

| | |
|---|---|
| Project | <https://github.com/tevador/RandomX> |
| Release | tag `v2.0.1` (2026-05-10) |
| Commit | `aaafe71322df6602c21a5c72937ac284724ae561` |
| Tarball | `https://github.com/tevador/RandomX/archive/refs/tags/v2.0.1.tar.gz` |
| Tarball SHA-256 | `cfa62704ab3c2fe85128a9987055edac44d02c7fd284673dec45f4f1fac7935d` |
| Licence | BSD-3-Clause (`vendor/RandomX/LICENSE`); the bundled Argon2 is CC0 or Apache-2.0 and BLAKE2 is CC0 |

Taken from the tarball: `RandomX-2.0.1/src/` (125 files) and `RandomX-2.0.1/LICENSE`. Left out: the CMake and
Visual Studio project files, `doc/` and `README.md`.

## The one change

`src/configuration.h`, line 41, the Argon2 salt that fills the cache (SPEC [POW-4], ADR 0022):

```diff
-#define RANDOMX_ARGON_SALT         "RandomX\x03"
+#define RANDOMX_ARGON_SALT         "LTR/RandomX/1"
```

Upstream asks every network to choose its own salt of at least 8 bytes; this one is 13. The salt enters only Argon2d,
so the cache and dataset of a key differ from every other network's while the programs, the virtual machine and the
JIT compilers stay as upstream's. Every other parameter keeps its upstream value. Version 2 of the algorithm is chosen at
run time with `RANDOMX_FLAG_V2`, which the Rust side sets on every virtual machine.

## Checking it

`scripts/vendor_randomx.sh` downloads the tarball again, checks its SHA-256 against the value above, and compares it
with `vendor/RandomX/`: it fails unless the only difference is the line above. `scripts/randomx_upstream_vectors.sh`
builds upstream's own test program (`src/tests/tests.cpp`) from the vendored files with the upstream salt put back and
the flags of `build.rs`, and requires every test to pass, the version 2 hash tests included.

## Updating

Change the tag, commit and SHA-256 here and in `scripts/vendor_randomx.sh`, replace `vendor/RandomX/`, apply the salt
line again, run both scripts, regenerate nothing: the Lataris vectors (`testdata/randomx/vectors.json`) must still pass.
A new release that changes any hash is a consensus change and needs its own ADR.

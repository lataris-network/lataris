## What and why

<!-- What this change does and the problem it solves. Link the issue or LIP it addresses. -->

## How it was tested

<!-- The tests you added or changed, and what you ran. -->

- [ ] `scripts/check.sh --quick` (rustfmt and clippy) passes
- [ ] The tests of the code I changed pass (`cargo test -p <crate>`, `pnpm --filter <app> test`, ...)
- [ ] `scripts/check.sh` passes, or I listed above which steps I could not run

## Checklist

- [ ] The change is small and focused, and each commit is one logical change (CONTRIBUTING.md)
- [ ] A change to consensus, the P2P protocol or a wallet format links its LIP, and `docs/SPEC.md` changes in the same pull request
- [ ] Every new or changed consensus rule has a valid and an invalid test vector
- [ ] Documentation is updated where behaviour, options or RPC methods change
- [ ] No secrets, keys, wallet files or personal data are included

By submitting this pull request, I agree that my contribution is licensed under the MIT License of this repository.

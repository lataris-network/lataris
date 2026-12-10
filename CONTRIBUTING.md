# Contributing to Lataris

Thank you for helping. Lataris is security-critical software: a bug in consensus code can split the network,
and a bug in the wallet can lose coins. The process below exists to keep both from happening, and applies to
everyone, maintainers included.

Security vulnerabilities are never reported in a public issue or pull request: see [SECURITY.md](SECURITY.md).

## Before you start

- **Bugs and small fixes**: open a pull request directly, or an issue first if you are unsure it is a bug.
- **Features and larger changes**: open an issue or a discussion first, so the approach can be agreed before
  you spend time on it.
- **Consensus rules, the P2P protocol and wallet formats** (anything another implementation would have to
  match): these start as a Lataris Improvement Proposal, written and reviewed as described in
  [docs/LIP.md](docs/LIP.md). The specification (`docs/SPEC.md`) changes first, in the same pull request as the
  code, with test vectors. A pull request that changes consensus behaviour without a LIP is not merged,
  however small the change.

## Workflow

1. Fork the repository and create a branch from `main`:
   ```sh
   git switch -c fix-mempool-expiry main
   ```
2. Make one focused change. A pull request should do one thing: a bug fix, a feature, a refactoring. Do not mix
   formatting changes or unrelated clean-ups into a functional change; send them separately.
3. Add or update tests, and update the documentation in `docs/` when behaviour, flags or RPC methods change.
4. Run the checks below.
5. Open a pull request against `main` and fill in the template. Keep it up to date with `main` by rebasing,
   not by merging `main` into it.

Draft pull requests are welcome for early feedback.

## Build and test

The build guides cover the toolchains: [Linux](docs/build-linux.md), [macOS](docs/build-macos.md),
[Windows](docs/build-windows.md). Before you push:

```sh
scripts/check.sh --quick                        # rustfmt and clippy -D warnings: always
scripts/heavy.sh cargo test -p <crate> --locked # the tests of the crates you changed
pnpm --filter <app> run typecheck               # for a web app or the TypeScript SDK
pnpm --filter <app> run test
```

Before asking for review of anything beyond a small fix, run the full gate, `scripts/check.sh`. It is what CI
runs on every push and pull request, plus the chaos test and the fuzz corpus replay (see
[docs/TESTING.md](docs/TESTING.md)). If a step cannot run on your machine, say which in the pull request.

Formatting is enforced: `cargo fmt --all` for Rust (settings in `rustfmt.toml`); the TypeScript code follows
the style of the file you are editing. Clippy runs with `-D warnings` and the workspace lints in `Cargo.toml`;
fix a warning rather than allowing it, and when an `#[allow]` is really needed, give the reason in a comment
beside it.

What every change must respect (no `unsafe`, no `unwrap` in consensus and network code, checked arithmetic, a
test vector per consensus rule, error messages, logging): [docs/developer-notes.md](docs/developer-notes.md).

## Commit messages

- A summary line of at most 72 characters, starting with the area it touches, then what the change does:
  ```
  ltr-p2p: drop announcements of blocks the peer already sent
  ```
- A blank line, then a body that explains **why**: the problem, what was wrong, and anything a reviewer
  should check. Wrap it at 72 characters. Reference issues as `Fixes #123`.
- One logical change per commit. Each commit should build and pass its tests, so `git bisect` keeps working.
  Squash fix-up commits before the pull request is merged.

## Review

- Every pull request needs an approving review from a maintainer before it is merged, and CI must pass.
- Changes to consensus (`ltr-primitives`, `ltr-consensus`, `ltr-chain`, `ltr-storage`), cryptography
  (`ltr-crypto`) or the P2P protocol (`ltr-p2p`) need two approving reviews, and a new test that fails without
  the change.
- Reviewers check correctness first: does the change do what it says, what happens on bad input, are the
  limits and error paths tested. Style comments come after.
- Expect questions, and answer them in the pull request so the reasoning stays on record. A reviewer may ask
  for a change to be split.
- Maintainers aim to give a first response within a week. If your pull request has had no answer after two
  weeks, a polite reminder is welcome.

## Licensing

Lataris is released under the [MIT License](LICENSE). By submitting a contribution you agree that it is licensed
under the same terms, and you confirm that you have the right to submit it. Do not submit code copied from
projects under incompatible licences. New dependencies must have licences that `deny.toml` allows, and they
are checked by `cargo deny` in CI.

## Conduct

Be respectful and assume good faith. Criticise code and ideas, never people. Harassment of any kind is not
tolerated; maintainers may remove comments, lock threads or block accounts that cross that line.

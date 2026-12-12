# Security policy

Lataris is pre-launch software. The main network has not launched, so it must not be used to secure real
value. Reports are still taken seriously: finding problems now is
what keeps them out of the main network.

## Reporting a vulnerability

Report vulnerabilities privately. **Do not open a public issue, pull request or discussion.**

- **GitHub private vulnerability reporting**:
  https://github.com/lataris-network/lataris/security/advisories/new

If you are unsure whether something is a vulnerability, report it privately anyway.

### What to include
- The affected component (crate, program, app or script) and the version or commit.
- The SPEC rule or document involved, if there is one (`docs/SPEC.md`).
- What an attacker can do, and under which conditions.
- A reproduction: a test, a test vector, a script or exact steps, preferably on regtest.
- Whether you plan to publish, and when.

Do not test against nodes, wallets or services that you do not run yourself, other than through their normal
public interfaces, and never in a way that degrades the public testnet for others.

## What happens next

| Step | Target |
|---|---|
| Acknowledgement of your report | within 48 hours |
| First assessment: severity, affected versions | within 7 days |
| Fix or mitigation of critical issues (consensus failure, inflation, theft, remote crash) | as fast as it can be done safely, coordinated with you |
| Public disclosure | after a fix is released and operators have had time to upgrade, normally within 90 days of the report |

How a confirmed issue is handled (severity classes, the fix, the release and the advisory) is described in
[docs/INCIDENT_RESPONSE.md](docs/INCIDENT_RESPONSE.md).

## Coordinated disclosure

We ask you to keep the issue confidential until a fix is released and the advisory is published. We keep you
informed while we work on it, agree the disclosure date with you, and credit you in the advisory and the
release notes unless you ask us not to. If a fix takes longer than 90 days, we explain why and agree a new date
with you. A reproduction you send becomes a regression test.

There is no bug bounty programme.

## Scope

In scope:
- **The node**: consensus (`ltr-primitives`, `ltr-consensus`, `ltr-chain`, `ltr-storage`), cryptography and its
  use (`ltr-crypto`, the encrypted P2P transport and peer authentication), P2P denial of service, the mempool,
  and the RPC, REST and event interfaces (`latarisd`, `lataris-cli`).
- **The wallet**: `ltr-wallet`, the wallet service `ltr-walletd`, `ltr-wallet-cli`, wallet files, recovery
  words, PSLT and the offline signer.
- **Services**: the explorer, the faucet, the pool and the miner, and the status probe.
- **Web apps and the desktop app**: the web wallet (sessions, CSRF, the browser API), the explorer and faucet
  pages, the point of sale and the desktop app.
- **The SDKs** in `packages/`.
- **The release and deployment kit**: reproducible builds, release signing and verification
  (`scripts/release.sh`), the build image (`contrib/build-image`) and the deployment kit (`contrib/deploy`).

Out of scope: reports that need physical access to an unlocked machine or root on the user's machine, social
engineering, denial of service by sheer traffic volume against the public testnet services, and findings in
third-party dependencies that do not affect Lataris (report those upstream; tell us if Lataris is affected).

The priorities for review and the entry points of untrusted input are listed in [docs/SECURITY_MAP.md](docs/SECURITY_MAP.md).
The cryptography Lataris uses, with the standards and libraries, is in [docs/CRYPTOGRAPHY.md](docs/CRYPTOGRAPHY.md).

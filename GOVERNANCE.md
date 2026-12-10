# Governance

How the Lataris project makes decisions, who can merge and sign releases, how disagreements are settled and
how money, if any, is handled. Nothing here gives anyone power over the network itself: a node runs the rules
its operator installed, and no key, person or organisation can change them remotely.

## Principles
- **No admin key in the protocol.** There is no alert key, kill switch, remotely changeable checkpoint or
  self-applied upgrade (`docs/LAUNCH.md`). Governance of this repository cannot reach a running node.
- **Rules change by proposal and adoption.** Consensus rules, the P2P protocol and wallet formats change only
  through a Lataris Improvement Proposal (`docs/LIP.md`). A LIP activates only if node operators run software
  that enforces it. Maintainers can decline to ship a change in their releases, and anyone can ship another.
- **Decisions are made in public, in writing.** Code changes are argued in their pull request, protocol
  changes in their LIP, design decisions in an ADR (`docs/adr/`). The only exception is an undisclosed
  security issue, handled privately until disclosure (`SECURITY.md`).
- **No premine, no founder reward, no development fund** in the protocol ([GEN-1], [BLK-11], `docs/LAUNCH.md`).

## Maintainers
Maintainers review and merge pull requests, triage issues, answer security reports and prepare releases. Being
a maintainer gives no power over the rules a node enforces.

**Becoming a maintainer.** A contributor is invited when they have:
1. a record of reviewed contributions over at least six months (code, review, tests or audits), including at
   least one change to a consensus or cryptography area of `docs/AUDIT.md`, or a substantive review of one;
2. built a release reproducibly from source and compared its `SHA256SUMS` (`docs/RELEASE.md`);
3. a real identity known to the other maintainers (it need not be public) and a published key for signing
   commits and receiving security reports;
4. disclosed their conflicts of interest: employers, paid work for exchanges, miners or pools, holdings in
   other projects. They update the disclosure when it changes.

An existing maintainer proposes the invitation in public. It stands open for 14 days and takes effect if no
other maintainer has an unresolved objection.

**Stepping down and removal.** A maintainer steps down by saying so. A maintainer with no review or commit for
twelve months is removed after a public notice of 30 days. A maintainer acting against the project (merging
without review, signing an unreviewed release, hiding a security issue) can be removed on the proposal of two
maintainers, decided by the others; the evidence is published unless it would disclose an unfixed
vulnerability. Removal takes away merge rights and, separately, any release-signing key.

## Review and merging
- Every pull request needs an approving review from a maintainer and passing CI before it is merged.
- Changes to consensus, cryptography or the P2P protocol need two approving reviews and a test that fails
  without the change.
- A maintainer does not merge their own change without the reviews above.
- `CONTRIBUTING.md` describes the process from the contributor's side.

## Release signers
`contrib/release-signers` (OpenSSH allowed-signers format, namespace `lataris-release`) lists the keys whose
signatures count. `scripts/release.sh --verify` requires valid signatures from at least two distinct listed
keys, so no single person can publish a release that verifies.

- **Adding a key.** A maintainer who has built the release reproducibly adds their key in a commit that another
  signer reviews (`docs/RELEASE.md`). The key is generated on hardware the signer controls and used for nothing
  else, and its fingerprint is announced through a second channel (the website, or a message signed by an
  existing signer).
- **Rotation.** A signer rotates their key at least every two years and when changing hardware: the new key is
  added in one commit, signs at least one release beside the old one, and the old line is then removed. Old
  releases stay verifiable with the signers file of the commit they were built from.
- **Revocation.** A key that is lost, suspected compromised or whose holder is removed is taken out of the file
  at once, in a commit reviewed by another signer. The revocation is announced (`docs/INCIDENT_RESPONSE.md`,
  "Release key compromise") with the list of releases that key signed. A release signed by that key and only
  one other is signed again by a third signer, or withdrawn.
- **Threshold.** Two signatures. Once there are five signers, the verification instructions raise
  `--min-signers` to three.

## Disagreements
1. **Non-consensus changes** (code, policy, documentation, releases) are decided by rough consensus of the
   maintainers in the pull request or issue. A maintainer who disagrees can record a dissent, which is kept in
   the ADR or the pull request.
2. **Consensus changes** are not decided by maintainers. A LIP is written, reviewed and implemented, and
   activates only if node operators adopt it (`docs/LIP.md`).
3. **Deadlock.** If the maintainers cannot reach rough consensus within 30 days, the status quo stands and the
   arguments are recorded in an ADR marked rejected or proposed.

## Before the main network
The main network launches only when the conditions of `docs/LAUNCH.md` hold, and in addition:
- at least three maintainers can review and merge changes, so that the project does not depend on one person;
- at least two independent release signers are listed in `contrib/release-signers`;
- the incident response of `docs/INCIDENT_RESPONSE.md` has been rehearsed on the public testnet.

## Funding transparency
Any money the project receives (a grant, a donation, a sponsored audit) is handled as follows:
- **Every source is published** within 30 days in a file in this repository: who, how much, for what, and any
  condition attached. Anonymous donations are listed as anonymous, with the amount.
- **Funding buys no protocol change.** A funder's proposal goes through a LIP like anyone else's, and maintainers
  paid by a party disclose it.
- **Spending is published** at least every quarter: what was paid, to whom (by role, if a person asks for
  privacy) and for what deliverable.
- **Keys holding project funds** are multisig with independent holders (at least 2-of-3, as in
  `docs/CUSTODY.md`), so no single maintainer can spend them, and their addresses are published.
- **Audits name their funder**, and the audit report is published in full with the status of each finding
  (`docs/AUDIT.md`).
- A foundation, if one is set up, funds and does not rule: it has no special power in the protocol, and its
  people are maintainers on the same terms as everyone else.

## Changing this document
This document changes by pull request, open for comment for at least 14 days, with the approval of a majority of
the maintainers.

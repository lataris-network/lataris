# Lataris Improvement Proposals (LIPs)

A LIP (Lataris Improvement Proposal) is how the rules of Lataris change: a written proposal with an exact
specification, test vectors and a reference implementation, reviewed in public. A consensus change activates
only once node operators run software that enforces it.

## What needs a LIP
- **Always:** any change to consensus (SPEC §1–§6), the P2P protocol (§7), address or wallet formats
  (§4, §9), or the PSLT format.
- **Not:** refactors, tests, documentation and node policy that no other implementation must follow. These
  need a normal review only.

## A LIP contains
1. **Header:** number, title, author(s), status, type (consensus, P2P, wallet, process) and created date.
2. **Motivation:** the problem, and why it can't be solved without a change.
3. **Specification:**
   - the exact SPEC text that is added, changed or removed, with rule ids;
   - written well enough that a second implementation can follow it without reading our code.
4. **Rationale:** the alternatives considered, and why this one.
5. **Compatibility:** a soft fork or a hard fork, and how old nodes behave.
6. **Test vectors:**
   - valid and invalid cases for every rule the LIP adds or changes;
   - each produced by our code and checked by the independent Python references.
7. **Security considerations:** what an attacker can do with the change, and denial of service.
8. **Reference implementation:** a branch or a commit.
9. **Deployment:** for consensus changes, the activation mechanism and its parameters.

## Status
`Draft` → `Proposed` (complete, vectors included) → `Final` (activated, or merged for non-consensus types).
Also `Rejected`, `Withdrawn` and `Replaced`.

Every LIP that reaches `Final` gets a page at `lataris.com/upgrades/<number>`. The page shows its status,
activation height, audit links and vectors.

## Activation of consensus changes
- **Soft forks** use the reserved output versions ([LOCK-5]). They activate by height, after node software
  that enforces them has been released and adopted. Miners signal readiness, but they don't decide.
- **Hard forks** are avoided. If one is ever unavoidable, it needs a long notice period, and old nodes must
  fail loudly rather than follow a minority chain.
- **Before launch:** changes before mainnet (for example the rename, ADR 0010, and one-minute blocks, ADR
  0011) are recorded as ADRs. LIP numbering starts at mainnet: LIP-1 is this process.

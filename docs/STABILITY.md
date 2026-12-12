# Interface stability and release support

Which interfaces of Lataris other programs can rely on, how they change, and how long a release is supported.
Both policies apply from the first release, 0.1.0; until version 1.0 the relaxation in "Before version 1.0"
applies.

The interfaces and formats this covers:
- The node's JSON-RPC, REST, server-sent events and metrics (`docs/RPC.md`); the wallet service's JSON-RPC
  (`docs/WALLET.md`); the explorer's JSON API (`docs/EXPLORER.md`); the wallet's webhooks.
- The error codes listed in `docs/RPC.md` and `docs/WALLET.md`, among them the wallet's −50 (fee cap) and
  −51 (uneconomic output). `gethealth`'s warning codes are documented as stable: "an alert should match `code`, never
  `message`" (`docs/RPC.md`).
- Versioned formats: the wallet file (`"LTWALLET"`, version 1, [WAL-3]), PSLT (version 2, version 1 still
  read, unknown records kept, [WAL-4]), watch-key bundles (`lataris-watch-keys`, version 1, [WAL-6]),
  animated-QR frames (`LTRP/…`, [WAL-10]), message proofs (version byte 0x01, [WAL-11]), webhook signatures
  (`v1=`), the UTXO snapshot file ([CHAIN-6]), the genesis ceremony's result file
  (`lataris-genesis-result`, version 2: main's block only, `docs/GENESIS.md`), the P2P protocol version in `version`
  ([P2P-2]) and the user agent `/lataris:<version>/`.

## Part 1: RPC and API stability

### What it covers
| Interface | Covered |
|---|---|
| `latarisd` JSON-RPC methods listed in `docs/RPC.md`, REST routes, `/events` event names and fields | yes |
| `ltr-walletd` JSON-RPC methods listed in `docs/WALLET.md`, webhook headers and body | yes |
| `ltr-explorer` JSON API (`/api/…`) | yes |
| Prometheus metric names and labels (`docs/DEVNET.md`, "Metrics") | yes |
| Error **codes** | yes; error **messages** are not |
| Command-line flags of the programs | yes, as for methods |
| Human-readable output: `help` texts, CLI prompts and tables, log lines (`--log-json` field names are covered) | no |
| Regtest-only methods (`generatetoaddress`) and test flags (`--mocktime-offset`, [OPS-4]) | no |
| The browser routes of `ltr-walletd` (`/api/session`, `/api/rpc`): an internal interface of the bundled web wallet | no |

### Rules for a covered interface
1. **Additions are not breaking.** A new method, a new optional parameter at the end (or by name), a new
   field in a result, a new event type, a new metric, a new warning code. **Clients must ignore fields and
   event types they do not know**, and must not depend on field order.
2. **Breaking changes** are: removing or renaming a method, parameter, field, event or metric; changing a
   field's type or meaning; making an optional parameter required; changing an error code; changing the
   unit of an amount or fee rate.
3. **Amounts keep their two forms.** Every amount stays an exact decimal string (`"1.50000000"`) beside an
   integer in base units (`…_units`). Neither form is dropped, and no amount becomes a JSON float. Fee rates
   stay integer units per virtual byte.
4. **A breaking change goes through deprecation**, except for a security fix that cannot wait:
   - release N documents the old form as deprecated (in `docs/RPC.md` or `docs/WALLET.md` and the release
     notes) and, where possible, offers the new form beside it;
   - the old form keeps working for at least two further releases or six months, whichever is longer.
5. **Security fixes** may break an interface at once (for example, refusing a method to browser sessions).
   The release notes say what broke and why.
6. **Formats on disk and on the wire** carry a version. A reader keeps reading every version written by a
   supported release; a writer writes the newest version the readers of supported releases understand.
   PSLT records of an unknown type are kept and written back unchanged ([WAL-4]), which lets fields be
   added without a new PSLT version.
7. **Consensus and P2P** are not governed by this policy but by `docs/LIP.md`: SPEC changes first, with
   vectors, and activation by height.

### Before version 1.0
Until a 1.0 release, the rules above are followed as far as possible, but a breaking change needs only a line
in the release notes. From 1.0 they hold in full.

## Part 2: release support and end of life

### Version numbers
`MAJOR.MINOR.PATCH`. A **major** release may contain breaking interface changes (after deprecation, Part 1)
and consensus changes. A **minor** release adds features without breaking anything covered. A **patch**
release contains fixes only. Every release is reproducible and signed as `docs/RELEASE.md` describes.

### Support window
| Kind of fix | Supported releases |
|---|---|
| Consensus failures, inflation, theft, remote crash (the critical class of `SECURITY.md`) | the latest major and the one before it, as patch releases of each |
| Other security fixes | the latest major |
| Ordinary bugs | the latest minor |

A major release reaches **end of life** twelve months after its successor's first release, or when a
consensus change it does not enforce activates, whichever comes first. The end-of-life date is announced
with the successor's release, and again 90 days before it.

### No remote switches
Lataris has no alert key, no kill switch and no self-updating code (`docs/LAUNCH.md`, "No admin key"). A node
cannot be told that its release reached end of life, and nothing stops it running. End of life is therefore
communicated only by people: release notes, the website, `SECURITY.md` advisories and the channels named in
`docs/INCIDENT_RESPONSE.md`. An end-of-life node keeps following the chain it can validate; after a soft
fork it accepts blocks that newer nodes would refuse, so it should not be trusted for incoming payments.

### Consensus upgrades and support
A soft fork activates by height after enforcing software has been released and adopted (`docs/LIP.md`). The
activation height is set at least six months after the first release that enforces it, so every supported
release can be replaced in time, and the release notes of every supported line name the height.

### What this relies on
- **Reproducible builds of older lines.** The build image is pinned by digest (`contrib/build-image/`), and
  `scripts/release.sh --in-image` builds a release in the image of its own commit, so a patch release of an
  older line builds to the same bytes on any builder (`docs/RELEASE.md`).
- **Release signers.** Every release, patch releases of older lines included, is signed by two distinct keys
  listed in `contrib/release-signers` (`GOVERNANCE.md`, "Release signers").
- **People.** Supporting two major lines takes maintainers to backport and review fixes. If there are too few,
  the support window is shortened by a change to this document, announced with the next release.

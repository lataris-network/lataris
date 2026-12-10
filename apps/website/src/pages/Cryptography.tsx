import { type Column, Digits, formatNumber, Table } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { Block, More, Note, Page, Section } from "../components";
import { BENCH_MACHINE, RAW_VERIFY, WORST_CASE, type WorstCase } from "../facts";
import { SizesDrawing } from "../drawings";
import { MAIN } from "../monetary";

interface Row {
  asset: string;
  threat: string;
  protection: ReactNode;
  assumption: string;
  risk: string;
}

const ROWS: Row[] = [
  {
    asset: "Spending a coin",
    threat: "A forged signature, by a classical or a quantum attacker",
    protection: (
      <>
        ML-DSA-65, pure mode, hedged signing, context string <code>"LATARIS/tx/v1"</code>, strict FIPS 204 decoding
      </>
    ),
    assumption: "Module-LWE and Module-SIS are hard (NIST category 3), and the implementation is right",
    risk: "Lattice cryptanalysis, or a flaw in the implementation",
  },
  {
    asset: "A coin not yet spent",
    threat: "Shor’s algorithm run against its public key",
    protection: "The output holds only a 256-bit tagged hash of the key until the coin is spent",
    assumption: "SHA-256 preimage resistance (about 128 bits against Grover)",
    risk: "Reusing an address reveals its key. A spend shows the key while it waits in the mempool",
  },
  {
    asset: "Transactions",
    threat: "Replay on another network or another input, or reuse of a signature by another protocol",
    protection:
      "The signed message commits to the genesis hash, the input index, every spent amount and lock, and a context string",
    assumption: "Tagged SHA-256 is collision resistant",
    risk: "A flaw in the signature-hash design",
  },
  {
    asset: "Agreement on the chain",
    threat: "Two implementations disagreeing on which blocks or signatures are valid (a chain split)",
    protection: "A numbered specification, canonical encodings and strict decoding",
    assumption: "The specification is unambiguous",
    risk: "An ambiguity in the specification",
  },
  {
    asset: "Peer traffic",
    threat: "Eavesdropping, recording for a future quantum computer, or tampering",
    protection: "Transport v2: ML-KEM-768 and X25519 together, HKDF-SHA256, ChaCha20-Poly1305, a new key every 224 packets",
    assumption: "ML-KEM-768 or X25519 holds (either is enough)",
    risk: "Unpinned connections are not authenticated. An attacker in the path from the start can read them or force plain v1",
  },
  {
    asset: "A peer the operator trusts",
    threat: "An attacker sitting between two pinned nodes",
    protection: "The peer signs the session id with its ML-DSA-65 identity key",
    assumption: "ML-DSA-65, and the identity key file stays secret",
    risk: "Only pinned peers are authenticated",
  },
  {
    asset: "The wallet file",
    threat: "Theft of the disk, or of a copy of the wallet file",
    protection: "Argon2id (64 MiB, 3 passes) and XChaCha20-Poly1305, with the header authenticated",
    assumption: "A strong password",
    risk: "Keys in memory may be copied by moves, the allocator or swap",
  },
  {
    asset: "The 24 recovery words",
    threat: "Guessing, with Grover’s search",
    protection: "256 bits of entropy and hardened-only key derivation",
    assumption: "The words are kept secret and safe",
    risk: "Loss or theft of the recovery words",
  },
  {
    asset: "Proof of work",
    threat: "A quantum speed-up of mining",
    protection: "Difficulty adjustment absorbs any change in hash rate",
    assumption: "SHA-256",
    risk: "Hash rate rented or built by an attacker, which a young chain may not outweigh",
  },
  {
    asset: "Every coin, if ML-DSA breaks",
    threat: "Anyone able to sign for a known public key",
    protection: "Hash-based and hybrid outputs, active on regtest, and the drafted rescue rule below",
    assumption: "Hash functions only",
    risk: "Neither is active on the testnet or main: there, a signature break exposes every revealed key",
  },
];

const COLUMNS: Column<Row>[] = [
  { header: "Asset", cell: (r) => r.asset, rowHeader: true },
  { header: "Threat", cell: (r) => r.threat },
  { header: "Protection", cell: (r) => r.protection },
  { header: "Assumption", cell: (r) => r.assumption },
  { header: "Remaining risk", cell: (r) => r.risk },
];

interface Primitive {
  name: string;
  use: string;
  sizes: string;
}

const PRIMITIVES: Primitive[] = [
  { name: "ML-DSA-65 (FIPS 204)", use: "Transaction signatures and peer identity", sizes: `public key ${formatNumber(1952)} B, signature ${formatNumber(3309)} B` },
  {
    name: "SLH-DSA-SHA2-128s (FIPS 205)",
    use: "Hash-based and hybrid outputs, active on regtest only",
    sizes: `public key 32 B, signature ${formatNumber(7856)} B`,
  },
  { name: "ML-KEM-768", use: "Peer key exchange, with X25519", sizes: `key ${formatNumber(1184)} B, ciphertext ${formatNumber(1088)} B` },
  { name: "SHA-256, tagged", use: "Proof of work, ids, merkle trees, output programs", sizes: "32 B" },
  { name: "HMAC-SHA512, BIP39", use: "Wallet seeds and hardened key derivation", sizes: "24 words" },
  { name: "Argon2id, XChaCha20-Poly1305", use: "The encrypted wallet file", sizes: "64 MiB, 3 passes" },
  { name: "HKDF-SHA256, ChaCha20-Poly1305", use: "Peer transport packets", sizes: "new key every 224 packets" },
];

const PRIMITIVE_COLUMNS: Column<Primitive>[] = [
  { header: "Primitive", cell: (p) => p.name, rowHeader: true },
  { header: "Used for", cell: (p) => p.use },
  { header: "Sizes", cell: (p) => p.sizes },
];

const BENCH_COLUMNS: Column<WorstCase>[] = [
  { header: "Block", cell: (r) => r.label, rowHeader: true },
  // Right-aligned where the head is one or two words: the kit sets a numeric column's head on one line
  // (.num, white-space: nowrap), and the long heads below would push the table past a 1280 px page.
  { header: "Weight", cell: (r) => <Digits value={r.weight} />, align: "end" },
  { header: "Signatures (ML-DSA, SLH-DSA)", cell: (r) => `${r.mlDsa}, ${r.slhDsa}` },
  { header: "One thread", cell: (r) => r.cold, align: "end" },
  { header: "Every core (12 threads)", cell: (r) => r.allCores },
  { header: "One thread, software SHA-256", cell: (r) => r.softCold },
  { header: "One thread, transactions seen before", cell: (r) => r.warm },
];

function slowest(key: "cold" | "softCold"): WorstCase {
  return WORST_CASE.reduce((a, b) => (Number(b[key]) > Number(a[key]) ? b : a));
}
const maxCold = () => slowest("cold");
const maxSoft = () => slowest("softCold");

export function CryptographyPage() {
  return (
    <Page
      path="/cryptography"
      aside={<SizesDrawing slhSignatureBytes={7856} />}
      lede="Lataris rests on a small set of standardised primitives. Each one protects something specific, on a stated assumption, with a risk that remains."
    >
      <Section id="assurance" title="What protects what">
        <div className="stacked stacked-wide">
          <Table
            caption="Asset, threat, protection, assumption and remaining risk"
            columns={COLUMNS}
            rows={ROWS}
            rowKey={(r) => r.asset}
          />
        </div>
        <More doc="threatModel">The threat model, with the evidence for each protection</More>
      </Section>

      <Section id="primitives" title="The primitives">
        <div className="stacked">
          <Table caption="Cryptographic primitives and where they are used" columns={PRIMITIVE_COLUMNS} rows={PRIMITIVES} rowKey={(p) => p.name} />
        </div>
        <p>
          The ML-DSA library the node uses is young (version 0.1). It is tested against NIST’s test vectors, and
          fuzzing compares it with a second, independent implementation on every input.
        </p>
      </Section>

      <Section id="rescue" title="The hash-preimage rescue rule">
        <Note tone="warn">
          <p>
            The rescue rule is a draft, and <strong>not part of consensus</strong>. It activates only through a Lataris
            Improvement Proposal, after an external cryptographer’s review, on public evidence of a break.
          </p>
        </Note>
        <p>
          Every key a standard wallet makes is <code>ML-DSA-65.KeyGen(ξ)</code>, where ξ is a 32-byte seed derived from
          the 24 recovery words. Key generation expands ξ through SHAKE-256 before any lattice arithmetic, so even an
          attacker who could forge ML-DSA signatures, or recover a secret key from a public key, would not learn ξ.
          Knowing ξ is therefore a second, hash-based proof of ownership, even for keys already revealed.
        </p>
        <p>The draft rule has three steps.</p>
        <ol>
          <li>
            <strong>Commit.</strong> The owner publishes <code>TaggedHash("LTR/rescue", ξ ‖ outpoint ‖ txid)</code> in a
            data-carrier output.
          </li>
          <li>
            <strong>Wait.</strong> The commitment must be D blocks deep, which is {formatNumber(1440)} blocks, about one
            day.
          </li>
          <li>
            <strong>Reveal.</strong> The spend carries ξ in a data-carrier output. It is valid only if ξ generates the
            signing key and the commitment is old enough. An attacker who copies ξ has a younger commitment.
          </li>
        </ol>
        <p>
          After activation, coins whose ξ cannot be shown, because their recovery words are lost, are frozen: nobody,
          an attacker included, can move them, and nothing is confiscated or reassigned.
        </p>
        <p>
          Every wallet derives its keys from ξ and imports no raw secret key, so the second proof is possible for
          every coin a standard wallet holds.
        </p>
        <More doc="rescue">Read the rescue draft</More>
      </Section>

      <Section id="slh-dsa" title="SLH-DSA and hybrid outputs">
        <p>
          Hash-based signatures (SLH-DSA, FIPS 205) rest only on the hash function, the same assumption as proof of
          work and addresses. A P2SLH output is spent with one SLH-DSA-SHA2-128s signature. A hybrid output needs{" "}
          <strong>both</strong> an ML-DSA-65 and an SLH-DSA signature, so a hybrid coin stays safe while either scheme
          holds. Their cost is size, which suits savings that move rarely, not daily payments.
        </p>
        <Block wide>{`0x03  P2SLH   SLH-DSA-SHA2-128s key (32 B), signature ${formatNumber(7856)} B    about 7.9 kWU per input
0x04  hybrid  ML-DSA-65 and SLH-DSA keys; BOTH signatures      about 13.2 kWU per input
0x01  P2PQH   the standard ML-DSA-65 output, for comparison    about 5.3 kWU per input`}</Block>
        <p>
          Output versions 0x03 and 0x04 are active on regtest, where the wallet has a savings account and savings
          addresses for them. The rules are checked against NIST’s test vectors and an independent verifier written
          from FIPS 205. On the testnet and main both versions are reserved: anyone-can-spend by consensus, never
          relayed and never created by wallets.
        </p>
      </Section>

      <Section id="benchmarks" title="How long a worst-case block takes to verify">
        <p>
          The weight limit bounds the work. Each block below is filled to main’s {formatNumber(MAIN.maxBlockWeight)} weight
          units with the most expensive spend of one kind, with real signatures, and connected through the node’s full
          validation path from a cold signature cache: the worst case, a block whose transactions the node has not seen
          before.
        </p>
        <div className="stacked">
          <Table
            caption={`Connecting a full block of one kind of spend, in milliseconds (${BENCH_MACHINE.date})`}
            columns={BENCH_COLUMNS}
            rows={[...WORST_CASE]}
            rowKey={(r) => r.label}
          />
        </div>
        <ul>
          <li>
            The slowest block on one thread takes {maxCold().cold} ms ({maxCold().label}). That is less than a tenth of
            a percent of main’s one-minute interval. With software SHA-256 the slowest is {maxSoft().softCold} ms (
            {maxSoft().label}).
          </li>
          <li>
            One ML-DSA-65 signature verifies in {RAW_VERIFY.mlDsa.sha} µs. One SLH-DSA-SHA2-128s signature takes{" "}
            {RAW_VERIFY.slhDsa.sha} µs with the CPU’s SHA extensions and {RAW_VERIFY.slhDsa.soft} µs without. So these
            outputs do not make the worst block slower where the extensions exist, and no cap on signatures per block is
            needed.
          </li>
          <li>
            Measured on one machine ({BENCH_MACHINE.machine}), one run per configuration. The software SHA-256 column is
            the portable code on that machine, not a CPU without the extensions.
          </li>
        </ul>
        <More doc="benchmarks">The full benchmarks</More>
      </Section>
    </Page>
  );
}

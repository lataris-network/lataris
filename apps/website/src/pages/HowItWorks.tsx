import { type Column, formatNumber, Table } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { Link } from "react-router";
import { Block, More, Page, Section } from "../components";
import { daysFor, FULL_BLOCK_ESTIMATE, hoursFor, MAIN } from "../monetary";
import { HeaderDrawing } from "../drawings";
import { net } from "../networks";

interface Version {
  version: string;
  name: string;
  program: ReactNode;
  spend: ReactNode;
  active: string;
}

const VERSIONS: Version[] = [
  {
    version: "0x00",
    name: "Data carrier",
    program: "0–80 bytes of anything",
    spend: "Never: value 0, not added to the UTXO set",
    active: "Every network",
  },
  {
    version: "0x01",
    name: "P2PQH (single key)",
    program: "32-byte hash of an ML-DSA-65 public key",
    spend: `Public key (${formatNumber(1952)} bytes) and signature (${formatNumber(3309)} bytes)`,
    active: "Every network",
  },
  {
    version: "0x02",
    name: "P2PQMS (M-of-N multisig)",
    program: "32-byte hash of a policy: M, N (up to 16) and the N public keys",
    spend: "The policy and exactly M signatures",
    active: "Every network",
  },
  {
    version: "0x03",
    name: "P2SLH (hash-based, SLH-DSA)",
    program: "Hash of a SLH-DSA-SHA2-128s public key",
    spend: `Public key (32 bytes) and signature (${formatNumber(7856)} bytes)`,
    active: "Regtest. Reserved on the testnet and main",
  },
  {
    version: "0x04",
    name: "Hybrid (ML-DSA and SLH-DSA)",
    program: "Hash of both public keys",
    spend: "Both signatures",
    active: "Regtest. Reserved on the testnet and main",
  },
  {
    version: "0x05–0xFF",
    name: "Reserved",
    program: "0–80 bytes",
    spend: "Anyone-can-spend by consensus, never relayed: wallets never create them",
    active: "None",
  },
];

const VERSION_COLUMNS: Column<Version>[] = [
  { header: "Version", cell: (v) => <code>{v.version}</code>, rowHeader: true },
  { header: "Name", cell: (v) => v.name },
  { header: "Program", cell: (v) => v.program },
  { header: "Spend", cell: (v) => v.spend },
  { header: "Active on", cell: (v) => v.active },
];

interface Conf {
  n: string;
  time: string;
  fit: string;
}

const CONFS: Conf[] = [
  { n: "1", time: "about 1 minute", fit: "small payments" },
  { n: "10", time: "about 10 minutes", fit: "everyday amounts" },
  { n: "60", time: "about 1 hour", fit: "large amounts" },
];

const CONF_COLUMNS: Column<Conf>[] = [
  { header: "Confirmations", cell: (c) => c.n, rowHeader: true },
  { header: "Network work on top", cell: (c) => c.time },
  { header: "Enough for", cell: (c) => c.fit },
];

export function HowItWorksPage() {
  return (
    <Page
      path="/how-it-works"
      aside={<HeaderDrawing />}
      lede="Lataris is proof-of-work money built from unspent outputs, a most-work chain and post-quantum signatures. Here are the parts and how they fit."
    >
      <Section id="utxo" title="Coins are unspent outputs">
        <p>
          There are no accounts. A transaction spends earlier outputs and creates new ones. The coins a wallet owns
          are the unspent outputs its keys can unlock (the UTXO set). Inputs must add up to at least the outputs, and
          the difference is the fee.
        </p>
        <p>
          Witnesses (the public keys and signatures) are kept apart from the rest of a transaction, and the
          transaction id does not cover them, so nobody can change a transaction’s id without its keys.
        </p>
      </Section>

      <Section id="outputs" title="Hash-committed ML-DSA-65 outputs">
        <p>
          An output’s lock is a version byte and a program. The standard lock, version 1, stores only a hash of its
          owner’s ML-DSA-65 public key:
        </p>
        <Block wide>{`program = TaggedHash("LTR/p2pqh", public key)          32 bytes
witness = [public key (${formatNumber(1952)} bytes), signature (${formatNumber(3309)} bytes)]`}</Block>
        <p>
          To spend it, the witness must give a public key that hashes to the program, and an ML-DSA-65 signature
          (FIPS 204, pure mode, hedged) that verifies under it. The signed message commits to the genesis block, so a
          signature cannot be replayed on another network, and to the amount and lock of every output the transaction
          spends, so an offline signer can check the fee without the earlier transactions. The context string{" "}
          <code>"LATARIS/tx/v1"</code> keeps the signature from meaning anything to another protocol.
        </p>
        <p>
          ML-DSA signatures are large, so a single-input payment weighs about {formatNumber(5800)} weight units, most of
          it witness. Witness bytes count a quarter of other bytes toward the block weight.
        </p>
      </Section>

      <Section id="versions" title="Versioned outputs instead of a script language">
        <p>
          Lataris has no script language. Payments, multisig and time locks need no interpreter, and script
          interpreters have been a large source of consensus bugs. Unknown versions are valid but never relayed, which
          leaves a soft-fork path for new signature schemes.
        </p>
        <div className="stacked">
          <Table caption="Output versions" columns={VERSION_COLUMNS} rows={VERSIONS} rowKey={(v) => v.version} />
        </div>
        <p>
          Time locks are fields of the transaction: an absolute lock time, and a relative lock for each input. With no
          script language there are no hash-time-locked contracts, so payment channels would need a later soft fork.
        </p>
      </Section>

      <Section id="blocks" title="Blocks and proof of work">
        <p>
          A block header is 120 bytes: version, the previous block’s hash, two merkle roots (transaction ids and
          witness ids), a 64-bit time, the target and a 64-bit nonce. Its double SHA-256 must be at or below the
          target. The valid chain with the most work is the active one.
        </p>
        <p>
          Merkle trees use tagged hashes and never duplicate an odd leaf. That rules out two known ambiguities, the
          duplicated leaf and the 64-byte transaction.
        </p>
        <p>
          On main, a block may weigh at most {formatNumber(MAIN.maxBlockWeight)} weight units: about{" "}
          {FULL_BLOCK_ESTIMATE.payments} single-input payments.
        </p>
        <p>
          Because the header is 120 bytes, <Link to="/mining">today’s SHA-256 ASICs cannot mine it</Link>.
        </p>
      </Section>

      <Section id="one-minute" title="One-minute blocks">
        <p>
          Main targets a block every {MAIN.targetSpacing} seconds. A new coinbase output can be spent after{" "}
          {formatNumber(MAIN.coinbaseMaturity)} blocks, about {hoursFor(MAIN.coinbaseMaturity).toFixed(1)} hours.
          Compact block relay keeps stale blocks rare: on an emulated network of six nodes on three continents, full
          blocks went stale at a rate of 0.19% with warm mempools, and 0.48% in a deliberately cold worst case.
        </p>
        <p>
          Security comes from the work on top of a payment, so the wallet counts confirmations in time, not in blocks.
          It never calls a payment final.
        </p>
        <Table caption="Confirmations on one-minute blocks" columns={CONF_COLUMNS} rows={CONFS} rowKey={(c) => c.n} />
      </Section>

      <Section id="asert" title="Difficulty: ASERT, every block">
        <p>
          The difficulty is recomputed for every block with ASERT (the aserti3-2d construction), in integer arithmetic.
          It depends only on an anchor block and the latest block. Every two days (
          {formatNumber(MAIN.asertHalfLife)} s) behind schedule halves the difficulty, and every two days ahead doubles
          it.
        </p>
        <p>
          At launch the half-life is one hour until block {formatNumber(MAIN.launchUntil)} (about{" "}
          {Math.round(daysFor(MAIN.launchUntil))} days). Then ASERT re-anchors on that block and uses two days. The fast
          start keeps any miner from collecting cheap coins while the difficulty finds the real hash rate. See{" "}
          <Link to="/monetary-policy#launch">the launch period</Link>.
        </p>
      </Section>

      <Section id="addresses" title="Addresses">
        <p>
          Addresses are Bech32m and say which network they belong to: <code>{net("main").hrp}1…</code> on main,{" "}
          <code>{net("devnet").hrp}1…</code> on the testnet, <code>{net("regtest").hrp}1…</code> on regtest. Single-key
          and multisig outputs have addresses on every network. Savings outputs (versions 3 and 4) have addresses only
          where they are active: on regtest.
        </p>
      </Section>

      <Section id="network" title="The network">
        <p>
          Nodes sync headers first, relay blocks in compact form and relay transactions by witness id. Connections are
          encrypted by default (transport v2) with keys from ML-KEM-768 and X25519 together, and fall back to plain v1
          for peers without it. An operator can pin a peer’s identity, an ML-DSA-65 key. Other connections are encrypted
          but not authenticated. Tor and I2P peers are supported.
        </p>
        <More doc="spec">Read the specification</More>
      </Section>
    </Page>
  );
}

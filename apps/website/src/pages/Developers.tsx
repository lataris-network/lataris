import { Link } from "react-router";
import { Block, More, Page, Section } from "../components";
import { REPO_URL } from "../links";
import { net } from "../networks";

export function DevelopersPage() {
  const testnet = net("devnet");
  return (
    <Page
      path="/developers"
      lede="Lataris is open source, under the MIT licence. The specification comes first: every rule is numbered, and the code cites the rules it enforces."
    >
      <Section id="code" title="The code">
        <p>
          The repository holds the node, the wallet, the miner, the pool, the explorer, the faucet, the web apps, the
          desktop app and the SDKs, with their tests and documentation. Lataris is written in Rust, with the web apps
          in React and TypeScript. Every Rust crate of the node, the wallet, the tools and the Rust SDK forbids unsafe
          code, except one small Windows-only crate that calls the operating system.
        </p>
        <ul>
          <li>
            <strong>Consensus:</strong> encodings, validation, the chain state and storage.
          </li>
          <li>
            <strong>Cryptography:</strong> ML-DSA and ML-KEM wrappers, tagged hashes, merkle trees.
          </li>
          <li>
            <strong>The node:</strong> peer-to-peer, the mempool and the APIs.
          </li>
          <li>
            <strong>The wallet:</strong> the wallet library, the wallet service and the web wallet.
          </li>
          <li>
            <strong>Independent references:</strong> Python checkers written from the specification alone.
          </li>
        </ul>
        <p className="more">
          <a href={REPO_URL}>The repository on GitHub</a>
        </p>
      </Section>

      <Section id="spec" title="The specification">
        <p>
          In Specification v0.1, sections 1–6 (hashing, encodings, transactions, outputs, the signature hash, blocks
          and consensus) are normative, and sections 7–9 (peer to peer, policy, wallet) describe node behaviour
          outside consensus. Each rule has an identifier, such as BLK-10, and Rust tests that name it. Every rule of sections
          3–6 also has test vectors, most of them both a valid and an invalid case. Sections 1–2 and 7–9 have
          known-answer vectors for some parts.
        </p>
        <ul>
          <li>
            <strong>Consensus vectors:</strong> the rules that are pure functions, and a block for each rule of §3–§6
            with its expected verdict, for a second implementation to use.
          </li>
          <li>
            <strong>Cryptographic vectors:</strong> NIST’s test vectors for ML-DSA-65 and ML-KEM-768.
          </li>
          <li>
            <strong>Wallet and peer-to-peer vectors:</strong> BIP39, key derivation, the rescue vectors, the v2
            handshake, compact blocks and block filters.
          </li>
        </ul>
        <p>The specification changes first, then the code, in the same commit.</p>
        <More doc="spec">Read the specification</More>
      </Section>

      <Section id="apis" title="APIs">
        <ul>
          <li>
            <strong>The node’s API:</strong> JSON-RPC 2.0, read-only REST, server-sent events and Prometheus metrics, on
            loopback, with a cookie or users with roles (read, mining, wallet, admin).
          </li>
          <li>
            <strong>Transaction inclusion proofs:</strong> <code>gettxoutproof</code> proves that transactions are in a
            block (the header and a partial merkle tree), and <code>verifytxoutproof</code> checks one with only the
            header, so a pruned node can verify proofs of blocks it no longer keeps.
          </li>
          <li>
            <strong>The wallet service’s API</strong>, including payment requests and PSLT creation, signing and
            combination.
          </li>
          <li>
            <strong>The explorer’s API:</strong> blocks, transactions, addresses and the mempool as JSON.
          </li>
        </ul>
        <Block>{`curl --user "$(cat ~/.lataris/devnet/.cookie)" -H 'Content-Type: application/json' \\
  --data '{"jsonrpc":"2.0","id":1,"method":"getblockchaininfo","params":[]}' \\
  http://127.0.0.1:${testnet.rpcPort}/`}</Block>
        <More doc="rpc">The node API reference</More>
      </Section>

      <Section id="sdks" title="SDKs">
        <p>
          Three SDKs give the same checks in the same order, tested against the same vectors: exact amounts, addresses
          and payment links checked as the wallet checks them, and clients for the node’s and the wallet service’s
          APIs. Each is used from a copy of the repository.
        </p>
        <ul>
          <li>
            <strong>TypeScript:</strong> <code>@ltr/sdk</code>, with no runtime dependencies, for Node 22 or later and
            browsers. In a page it signs in with a one-time token, as the web wallet does, so credentials never reach
            the browser. The point-of-sale app is built on it.
          </li>
          <li>
            <strong>Rust:</strong> <code>lataris-sdk</code>, with a blocking JSON-RPC client.
          </li>
          <li>
            <strong>Python:</strong> <code>lataris_sdk</code>, for Python 3.10 or newer, on the standard library alone.
          </li>
        </ul>
        <Block>{`import { NodeClient } from "@ltr/sdk";
import { cookieAuth, nodeCookiePath } from "@ltr/sdk/node";

const node = new NodeClient({ url: "http://127.0.0.1:${testnet.rpcPort}/", auth: cookieAuth(nodeCookiePath("devnet")) });
console.log(await node.getBlockCount());`}</Block>
        <More doc="sdk">The SDK guide</More>
      </Section>

      <Section id="building" title="Building">
        <p>
          Every program, the web apps and the desktop app build on Linux; the programs also build on macOS and
          Windows. The Rust toolchain is pinned, and rustup installs it. The web apps need Node.js 22 and pnpm.
        </p>
        <Block>{`cargo build --release --locked --bins
pnpm install --frozen-lockfile
pnpm build`}</Block>
        <More doc="buildLinux">Building on Linux</More>
      </Section>

      <Section id="contributing" title="Contributing">
        <p>
          Bug fixes go straight to a pull request; features and larger changes start with an issue, so the approach is
          agreed first. A pull request does one thing, with its tests, and passes the check script, the gate CI runs
          on every push: formatting, lints, every test, the independent vector check and the web apps. Security
          problems are never reported in public: see <Link to="/security#report">Security</Link>.
        </p>
        <Block>{`scripts/check.sh --quick     # formatting and lints, before every push
scripts/check.sh             # the full gate`}</Block>
        <More doc="contributing">How to contribute</More>
      </Section>

      <Section id="proposals" title="Improvement proposals">
        <p>
          Rules change through a Lataris Improvement Proposal (LIP): any change to consensus, the peer protocol,
          address or wallet formats or PSLT needs one. A LIP gives the exact specification text, the alternatives,
          compatibility, valid and invalid test vectors checked by the independent references, security
          considerations, a reference implementation and, for consensus, how it activates. Soft forks use the reserved
          output versions and activate by height once node software that enforces them is released and adopted; hard
          forks are avoided.
        </p>
        <More doc="lip">The LIP process</More>
      </Section>
    </Page>
  );
}

import { type Column, formatNumber, Table } from "@ltr/ui-kit";
import { Link } from "react-router";
import { Block, DesktopDownload, More, Page, Section } from "../components";
import { TESTNET_SERVICES } from "../links";
import { FULL_BLOCK_ESTIMATE } from "../monetary";
import { type Net, net } from "../networks";

/** The networks in the order a reader meets them: the testnet first, main last. */
const SHOWN: readonly { net: Net; name: string; use: string }[] = [
  { net: net("devnet"), name: "Testnet", use: "The public test network. Mined at real difficulty, with coins for testing" },
  { net: net("regtest"), name: "Regtest", use: "Tests and development, with blocks mined by command" },
  { net: net("main"), name: "Main", use: "Real payments, from its launch" },
];

type Row = (typeof SHOWN)[number];

function blocks(n: Net): string {
  if (n.minedOnDemand) return "on demand";
  return n.name === "main" ? `${n.params.targetSpacing} s (target)` : `${n.params.targetSpacing} s`;
}

const NET_COLUMNS: Column<Row>[] = [
  { header: "Network", cell: (r) => r.name, rowHeader: true },
  { header: "Blocks", cell: (r) => blocks(r.net) },
  { header: "Addresses", cell: (r) => <code>{r.net.hrp}1…</code> },
  { header: "P2P port", cell: (r) => r.net.p2pPort, align: "end" },
  { header: "RPC port", cell: (r) => r.net.rpcPort, align: "end" },
  { header: "What for", cell: (r) => r.use },
];

export function RunANodePage() {
  const seeds = TESTNET_SERVICES.seeds;
  return (
    <Page
      path="/run-a-node"
      lede="Run Lataris on your own computer: the desktop app, or the node from the command line. A node checks every block and every payment against the rules itself."
    >
      <DesktopDownload title="Download the desktop app" />

      <Section id="networks" title="Networks">
        <div className="stacked">
          <Table caption="The three networks" columns={NET_COLUMNS} rows={[...SHOWN]} rowKey={(r) => r.name} />
        </div>
      </Section>

      <Section id="build" title="Build from source">
        <p>
          Every program builds on Linux, macOS and Windows with the same command. The Rust toolchain is pinned, and
          rustup installs it. Run the command from the root of the repository.
        </p>
        <Block>{`cargo build --release --locked --bins`}</Block>
        <ul>
          <li>
            <strong>Linux:</strong> a C compiler and the C library headers (<code>build-essential</code> on Debian and
            Ubuntu).
          </li>
          <li>
            <strong>macOS:</strong> the Command Line Tools (<code>xcode-select --install</code>).
          </li>
          <li>
            <strong>Windows:</strong> Visual Studio Build Tools with the C++ workload, and Git for Windows, whose Git
            Bash runs the commands.
          </li>
        </ul>
        <More doc="docs">The build guide for each system</More>
      </Section>

      <Section id="start" title="Start a node">
        <p>
          On the testnet a new node finds its first peers through three DNS seeds: {seeds.join(", ")}. The node
          writes a fresh RPC cookie (mode 0600) at every start and serves its API on loopback only.
        </p>
        <p>
          <code className="nowrap">--addnode &lt;host&gt;</code> adds a peer of your own, and{" "}
          <code className="nowrap">--noseeds</code> leaves the seeds out. On regtest (
          <code className="nowrap">--network regtest</code>) the node needs no peers, and blocks are mined by command.
        </p>
        <Block>{`target/release/latarisd --network testnet &
ltcli() { target/release/lataris-cli --network testnet --rpcwait 30 "$@"; }
ltcli getblockchaininfo
ltcli getpeerinfo
ltcli stop`}</Block>
        <p>
          For development, one script starts a private network with the testnet’s rules on one machine: three nodes,
          the miner, the explorer and two web wallets. It prints the explorer’s address and the wallets’ sign-in links.
        </p>
        <Block>{`devnet/up.sh --build
devnet/down.sh`}</Block>
        <More doc="node">The node guide</More>
      </Section>

      <Section id="features" title="What a node does">
        <ul>
          <li>
            Checks every block and transaction against the specification, and follows the valid chain with the most
            work.
          </li>
          <li>
            Encrypts peer connections (ML-KEM-768 and X25519) and can pin a peer’s identity with{" "}
            <code>--addnode &lt;address&gt;#&lt;fingerprint&gt;</code>.
          </li>
          <li>
            Makes room when every inbound slot is taken. The fastest peers and those that recently brought
            transactions or blocks are protected. The peer dropped comes from the network range or autonomous system
            that holds the most connections.
          </li>
          <li>
            Serves compact block filters to light clients (<code className="nowrap">--blockfilterindex</code>), keeps a
            transaction index on request (<code className="nowrap">--txindex</code>), and proves that a transaction is in
            a block (<code>gettxoutproof</code>, <code>verifytxoutproof</code>).
          </li>
          <li>
            Reads settings from <code>~/.lataris/lataris.toml</code>, with a table per network (<code>[testnet]</code>,{" "}
            <code>[main]</code>, <code>[regtest]</code>).
          </li>
        </ul>
      </Section>

      <Section id="pruning" title="Pruning and disk space">
        <p>
          The block weight sets an upper bound: if every one-minute block were full, the chain would grow by about{" "}
          {FULL_BLOCK_ESTIMATE.gbPerYear} GB a year. <code>--prune &lt;MiB&gt;</code> deletes old block and undo files
          once they take more than that. The least is {formatNumber(3072)} MiB on main and the testnet, and 0, the
          default, keeps everything. The node still checks every block and keeps the whole set of unspent coins. It
          always keeps the last {formatNumber(2880)} blocks, and tells peers it serves recent blocks only.
        </p>
        <ul>
          <li>
            A pruning node cannot use <code className="nowrap">--txindex</code> or{" "}
            <code className="nowrap">--blockfilterindex</code>, and cannot serve old blocks: <code>getblock</code>{" "}
            answers “block not available (pruned data)”.
          </li>
          <li>
            A wallet restored from its 24 recovery words reads every block from the start. Restore on a full node, or
            before the node has pruned.
          </li>
          <li>It cannot follow a reorganisation deeper than the blocks it kept. It stops and says so.</li>
          <li>
            It still verifies transaction proofs (<code>verifytxoutproof</code>) of blocks it no longer stores, since a
            proof needs only the header.
          </li>
        </ul>
      </Section>

      <Section id="privacy" title="Tor, onion and I2P peers">
        <ul>
          <li>
            <code>--proxy 127.0.0.1:9050</code> makes every outbound connection through Tor (or another SOCKS5 proxy),
            one circuit per peer. The node then stops listening unless you add <code className="nowrap">--listen</code>.
          </li>
          <li>
            Onion and I2P peers work by name (<code>--addnode &lt;name&gt;.onion</code>), with{" "}
            <code className="nowrap">--onion</code> and <code className="nowrap">--i2pproxy</code> for their proxies.
          </li>
          <li>
            <strong>Inbound over Tor:</strong> <code>--onionbind 127.0.0.1:&lt;port&gt;</code> opens a second P2P listener
            for your onion service to point at. Its peers count as onion peers, kept apart from IP bans, and{" "}
            <code>--externalip &lt;name&gt;.onion</code> advertises the service.
          </li>
          <li>
            <code>--onlynet onion</code> (repeatable: <code>ipv4</code>, <code>ipv6</code>, <code>onion</code>,{" "}
            <code>i2p</code>) dials only those networks: seeds, <code className="nowrap">--addnode</code> and automatic
            connections alike, with no DNS lookup unless IPv4 or IPv6 is allowed. It does not close the clearnet
            listener: for a Tor-only node use <code className="nowrap">--tor-only</code>, which is{" "}
            <code>--onlynet onion</code> through Tor’s SOCKS5 port with no clearnet listener, no DNS lookups, and a
            refusal to start with a clearnet <code className="nowrap">--addnode</code> or{" "}
            <code className="nowrap">--connect</code>; <code className="nowrap">--i2p-only</code> does the same on I2P.
          </li>
          <li>
            <code>--asmap &lt;file&gt;</code> groups peers by autonomous system instead of by address prefix, so one
            provider’s addresses fill fewer slots. You supply the prefix list, with a SHA-256 checksum.
          </li>
        </ul>
        <p>
          To run the testnet’s public services yourself, see <Link to="/testnet#deploy">Testnet</Link>.
        </p>
      </Section>
    </Page>
  );
}

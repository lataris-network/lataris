import { type Column, formatCoins, formatNumber, Table } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { Link } from "react-router";
import { Block, More, Note, Page, Section, Side, Terms } from "../components";
import { TESTNET } from "../facts";
import { TESTNET_SERVICES } from "../links";
import { DEVNET } from "../monetary";
import { net } from "../networks";

const DEV = net("devnet");

interface Param {
  what: string;
  value: ReactNode;
}

const PARAMS: Param[] = [
  {
    what: "Block time",
    value: (
      <>
        {DEVNET.targetSpacing} s, ASERT difficulty with a {formatNumber(DEVNET.asertHalfLife)} s half-life
      </>
    ),
  },
  {
    what: "Subsidy and maturity",
    value: `${formatCoins(DEVNET.initialSubsidy)} LTR per block, spendable after ${formatNumber(DEVNET.coinbaseMaturity)} blocks`,
  },
  {
    what: "Addresses",
    value: (
      <>
        Start with <code>{DEV.hrp}1</code>
      </>
    ),
  },
  {
    what: "Ports",
    value: `P2P ${DEV.p2pPort}, node RPC ${DEV.rpcPort}, wallet service ${TESTNET.walletPort}, explorer ${TESTNET.explorerPort}, faucet ${TESTNET.faucetPort}`,
  },
  { what: "Genesis block", value: <code>{TESTNET.genesis}</code> },
];

const PARAM_COLUMNS: Column<Param>[] = [
  { header: "Parameter", cell: (p) => p.what, rowHeader: true },
  { header: "Testnet", cell: (p) => p.value },
];

const F = TESTNET.faucet;

/** A host name as a link to its https address. */
function Host({ url }: { url: string }) {
  return <a href={url}>{new URL(url).host}</a>;
}

export function TestnetPage() {
  const pool = TESTNET_SERVICES.pool;
  return (
    <Page
      path="/testnet"
      lede="The public testnet runs the Lataris software with coins for testing. Join it with the desktop app or a node of your own, get coins from the faucet, and mine."
      note={
        <Note tone="warn">
          <p>
            Testnet coins are for testing. The testnet <strong>can be reset at any time</strong>: a change of its
            parameters or genesis block starts a new chain, and every balance on the old one is gone. Use a password and
            recovery words that you use nowhere else.
          </p>
        </Note>
      }
    >
      <Section id="services" title="Public services">
        <Terms
          label="The testnet’s public services"
          items={[
            { label: "Seed nodes", value: TESTNET_SERVICES.seeds.join(", ") },
            { label: "Explorer", value: <Host url={TESTNET_SERVICES.explorer} /> },
            { label: "Faucet", value: <Host url={TESTNET_SERVICES.faucet} /> },
            {
              label: "Mining pool",
              value: (
                <>
                  <code>
                    {pool.host}:{pool.port}
                  </code>
                  , for <Link to="/mining#pool">ltr-miner --pool</Link>
                </>
              ),
            },
            {
              label: "Status",
              value: <Link to="/status">Service status</Link>,
            },
          ]}
        />
      </Section>

      <Section id="join" title="Join">
        <p>
          The <Link to="/run-a-node#desktop">desktop app</Link> joins the testnet by default. From the command line, the
          join script starts a testnet node that finds its peers through the seeds:
        </p>
        <Block wide>{`scripts/join-testnet.sh --build
target/release/ltr-walletd --network testnet &
target/release/ltr-wallet-cli --network testnet call createwallet -   # type the password, Enter, Ctrl-D; 24 words, once
target/release/ltr-wallet-cli --network testnet call getnewaddress
target/release/lataris-cli --network testnet stop`}</Block>
        <ul>
          <li>
            <code>createwallet -</code> reads the password from standard input: type a long password of your own (with
            letters in it: one made only of digits is read as a number), then Enter and Ctrl-D. That keeps it out of
            your shell history and the process list. It prints the 24 recovery words once. Write them down.
          </li>
          <li>
            <code className="nowrap">--build</code> compiles <code>latarisd</code> and <code>ltr-walletd</code>. Later
            runs can leave it out. The node runs in the background with its data in <code>~/.lataris/devnet</code>{" "}
            (<code className="nowrap">--datadir</code> moves it).
          </li>
          <li>
            <code className="nowrap">--addnode &lt;host&gt;:{DEV.p2pPort}</code> adds a peer you know, and repeats.{" "}
            <code className="nowrap">--listen</code> accepts inbound peers on every address (the default is loopback
            only). <code className="nowrap">--foreground</code> keeps the node in the terminal.
          </li>
          <li>
            Peers can also go in <code>~/.lataris/lataris.toml</code>, in a <code>[testnet]</code> table, so a plain{" "}
            <code>latarisd --network testnet</code> finds them.
          </li>
          <li>
            The desktop app takes extra peers in its settings, as IP addresses only (<code>ip</code> or{" "}
            <code>ip:port</code>, not a host name).
          </li>
        </ul>
      </Section>

      <Section id="parameters" title="Parameters">
        <div className="stacked">
          <Table caption="The testnet’s parameters" columns={PARAM_COLUMNS} rows={PARAMS} rowKey={(p) => p.what} />
        </div>
      </Section>

      <Section id="faucet" title="The faucet">
        <p>
          The faucet at <Host url={TESTNET_SERVICES.faucet} /> pays {F.amountLtr} LTR to the address you give. There is
          no account and no email. Three things protect it instead.
        </p>
        <ol>
          <li>
            <strong>A proof-of-work stamp.</strong> Your browser finds a nonce whose hash with the faucet’s challenge and
            your address starts with {F.powBits} zero bits while the faucet is quiet: about four million hashes on
            average, in a Web Worker. The difficulty rises as the hour’s claims use up the faucet’s budget. A challenge
            pays once and expires after 10 minutes. How long a stamp takes depends on the device.
          </li>
          <li>
            <strong>Limits</strong>, kept on disk so a restart does not reset them: {F.perAddress} claim per address and{" "}
            {F.perNetwork} per client network (an IPv4 address, or an IPv6 /64) per 24 hours, and at most{" "}
            {F.hourlyBudgetLtr} LTR an hour for everyone together. These bound what the faucet can lose.
          </li>
          <li>
            <strong>Batched payouts.</strong> Once a minute one transaction pays every queued claim, up to {F.batchMax}.
            The next is built only once a block holds the previous one.
          </li>
        </ol>
        <p>
          A claim shows as <em>queued</em>, then <em>sending</em> with its transaction id once the faucet has signed and
          recorded the transaction, then <em>paid</em> once a block holds it. <em>Sending</em> means signed and being
          broadcast, with no block holding it yet: it does not mean that a node has accepted it. A claim is paid at most
          once: the signed transaction is recorded before it is broadcast, a dropped one is broadcast again unchanged,
          and a replacement spends every coin of the version before it, so only one version can ever confirm.
        </p>
      </Section>

      <Section id="deploy" title="Run the services yourself">
        <p>
          The deploy kit runs a testnet node with a faucet and an explorer for others, with Docker Compose or systemd.
          The faucet pays from a wallet of its own, refuses to start on main, and listens on loopback unless told
          otherwise.
        </p>
        <ul>
          <li>
            <strong>Docker Compose:</strong> a testnet node, a wallet service for the faucet, the faucet and the
            explorer, from an image built from source. The programs run as an unprivileged user with a read-only root
            file system and no capabilities. The explorer and the faucet are published on 127.0.0.1 only, for a reverse
            proxy with TLS. P2P ({DEV.p2pPort}) is published on 127.0.0.1 too, unless <code>LTR_P2P_BIND=0.0.0.0</code>{" "}
            lets other nodes connect. The node’s RPC and the wallet service are never published.
          </li>
          <li>
            The faucet’s wallet is made on first start by the one-shot service <code>faucet-init</code>. Its random
            password goes to the <code>secrets</code> volume, the only secret the faucet container mounts. The 24 words
            go to the <code>recovery</code> volume, which only <code>faucet-init</code> mounts, so a compromise of the
            internet-facing faucet does not give them away. Whoever can read either volume can spend the faucet’s coins.
            Copy the words somewhere safe, and keep both volumes to yourself.
          </li>
          <li>
            <strong>systemd:</strong> a unit per program, each as its own unprivileged system user, hardened (
            <code>ProtectSystem=strict</code>, no capabilities, a system-call filter). The faucet gets its wallet password
            as a systemd credential, never in its environment or on its command line.
          </li>
        </ul>
        <Side>
          <Block>{`cp contrib/deploy/lataris.toml my-testnet.toml
LTR_NODE_CONF=$PWD/my-testnet.toml docker compose -f contrib/deploy/docker-compose.yml up -d --build`}</Block>
        </Side>
        <More doc="testnet">The testnet guide</More>
      </Section>
    </Page>
  );
}

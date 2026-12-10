import { type Column, formatNumber, Table } from "@ltr/ui-kit";
import { Link } from "react-router";
import { Block, More, Page, Section } from "../components";
import { RatesDrawing } from "../drawings";
import { HASH_RATES, type HashRate, MINING_MACHINE } from "../facts";
import { TESTNET_SERVICES } from "../links";
import { daysFor, hoursFor, MAIN } from "../monetary";
import { net } from "../networks";

const RATE_COLUMNS: Column<HashRate>[] = [
  { header: "Device", cell: (r) => r.device, rowHeader: true },
  { header: "Driver", cell: (r) => (r.driver === "–" ? "none" : r.driver) },
  { header: "Hash rate", cell: (r) => r.rate, align: "end" },
  { header: "Command", cell: (r) => <code>ltr-miner {r.command}</code> },
];

export function MiningPage() {
  return (
    <Page
      path="/mining"
      aside={<RatesDrawing rates={HASH_RATES} />}
      lede="Lataris is mined on CPUs and GPUs, solo or through a pool. Its 120-byte header keeps mining open to ordinary hardware."
    >
      <Section id="asics" title="Today’s SHA-256 ASICs cannot mine Lataris">
        <p>
          The proof of work is double SHA-256 over a 120-byte header, with a 64-bit time and nonce and a witness root.
          SHA-256 mining chips sold today are built for an 80-byte header with a 32-bit nonce at a fixed place, and
          Stratum v1 jobs describe exactly that header. So no SHA-256 ASIC sold today can mine Lataris, and a Stratum
          v1 proxy would not work. CPUs and GPUs mine it.
        </p>
        <p>
          The header stays at 120 bytes on purpose: it keeps mining open to ordinary hardware at launch, and keeps the
          large fleet of rentable SHA-256 hash power from being pointed at a young chain. For the same reason Lataris
          has no merged mining.
        </p>
      </Section>

      <Section id="software" title="The software">
        <ul>
          <li>
            <strong>
              <code>ltr-miner</code> on CPUs.
            </strong>{" "}
            It long-polls the node for new work, gives each thread its own extranonce, and hashes the header from a
            precomputed midstate.
          </li>
          <li>
            <strong>On GPUs, through Vulkan.</strong> Build with the cargo feature <code>gpu</code> (wgpu, off by
            default). Every nonce a GPU reports is hashed again on the CPU before it becomes a share or a block, so a
            driver bug can waste time but not send a wrong result. <code className="nowrap">--gpu-verify</code>{" "}
            compares a GPU with the CPU on a new machine or driver.
          </li>
          <li>
            <strong>The pool protocol, version 1, and the reference pool</strong> <code>ltr-pool</code>. Its jobs carry
            the 120-byte header, with PPLNS shares and per-connection difficulty, for CPU and GPU miners alike (
            <code>ltr-miner --pool</code>).
          </li>
          <li>
            <strong>The node’s mining API:</strong> <code>getblocktemplate</code> with long-poll, and{" "}
            <code>submitblock</code>.
          </li>
        </ul>
        <Block wide>{`target/release/ltr-miner --network testnet --address <a ${net("devnet").hrp}1... address> --threads 6        # solo, CPU
target/release/ltr-miner --gpu-verify 64                    # build with --features gpu; check every GPU first
target/release/ltr-miner --network testnet --address <a ${net("devnet").hrp}1... address> --gpu          # solo, every GPU
target/release/ltr-miner --network testnet --pool ${TESTNET_SERVICES.pool.host}:${TESTNET_SERVICES.pool.port} --user <your ${net("devnet").hrp}1... address> --worker rig1`}</Block>
      </Section>

      <Section id="hash-rates" title="Measured hash rates">
        <p>
          Measured on one machine, {MINING_MACHINE.machine}, on {MINING_MACHINE.date}, with one run per row. Read them
          as indications for that machine, not as figures for any other. The rows do not add up: on a laptop the CPU
          and the GPUs share one power and heat budget.
        </p>
        <div className="stacked">
          <Table
            caption={`ltr-miner hash rates on one laptop (${MINING_MACHINE.date})`}
            columns={RATE_COLUMNS}
            rows={[...HASH_RATES]}
            rowKey={(r) => r.device}
          />
        </div>
        <p>
          The GPU kernel has no device-specific tuning. How long a block takes depends on the network’s total hash
          rate, which the difficulty follows.
        </p>
        <More doc="mining">The mining guide</More>
      </Section>

      <Section id="pool" title="Pools">
        <p>
          A miner keeps one TCP connection to the pool and exchanges one JSON message per line. It subscribes, names
          its payout address (the address is the account, and there is no password), and receives jobs built from the
          pool node’s block template, each with a share target the pool tunes for about one share every ten seconds.
          The miner may choose only the extra nonce, the time within a window and the nonce. The pool rebuilds and
          checks every share, and submits a block to its node when a share also meets the block target.
        </p>
        <p>
          On the testnet the project runs a pool at <code>{TESTNET_SERVICES.pool.host}</code> on port{" "}
          {TESTNET_SERVICES.pool.port}.
        </p>
        <ul>
          <li>
            <strong>Pay per last N shares (PPLNS).</strong> A block’s reward, less the pool’s fee, is
            split over the most recent shares worth two blocks’ work by default. The split adds up to the reward
            exactly, in integers.
          </li>
          <li>
            <strong>The operator holds the coins.</strong> Every block pays the pool’s address. The operator pays
            miners from the pool’s wallet: <code>ltr-pool --balances</code> prints what each address earned from
            blocks still in the chain and mature, not what is still owed, so the operator keeps a record of what was
            paid and subtracts it. Choose a pool operator you trust.
          </li>
          <li>
            <strong>Plain TCP, with no miner authentication.</strong> Over an untrusted network, run the connection
            inside a tunnel (WireGuard, SSH). One pool follows one node.
          </li>
        </ul>
        <More doc="pool">The pool protocol</More>
      </Section>

      <Section id="launch" title="The launch, for miners">
        <ul>
          <li>
            The first {formatNumber(MAIN.launchFreeBlocks)} blocks (about {Math.round(daysFor(MAIN.launchFreeBlocks))}{" "}
            days) pay no subsidy, only fees. There is no reward for racing the difficulty at the start.
          </li>
          <li>
            For the first {formatNumber(MAIN.launchUntil)} blocks (about {Math.round(daysFor(MAIN.launchUntil))} days) the
            difficulty half-life is one hour, so a large miner who arrives gains little more than its share.
          </li>
          <li>
            A mined coin can be spent after {formatNumber(MAIN.coinbaseMaturity)} blocks (about{" "}
            {hoursFor(MAIN.coinbaseMaturity).toFixed(1)} hours).
          </li>
        </ul>
        <p>
          See <Link to="/monetary-policy">Monetary policy</Link> for the full schedule.
        </p>
      </Section>
    </Page>
  );
}

import { type Column, formatCoins, formatNumber, NamePlate, Table } from "@ltr/ui-kit";
import { Link } from "react-router";
import { More, Page, Section, Terms } from "../components";
import { SupplyDrawing } from "../drawings";
import { capacity, feeParity, p2pqhPayment } from "../economics";
import {
  COIN,
  daysFor,
  type Era,
  eras,
  hoursFor,
  MAIN,
  MAX_MONEY,
  oddAfterHalvings,
  subsidy,
  totalSupply,
  yearsFor,
} from "../monetary";
import { net } from "../networks";

const ERA_COLUMNS: Column<Era>[] = [
  { header: "Era", cell: (e) => e.index, rowHeader: true },
  { header: "Heights", cell: (e) => `${formatNumber(e.firstHeight)} – ${formatNumber(e.lastHeight)}` },
  { header: "Starts after", cell: (e) => (e.index === 0 ? "launch" : `about ${Math.round(yearsFor(e.firstHeight))} years`) },
  { header: "Subsidy per block", cell: (e) => `${formatCoins(e.subsidy)} LTR`, align: "end" },
];

export function MonetaryPolicyPage() {
  const all = eras();
  const last = all[all.length - 1];
  const total = totalSupply();
  const devnet = net("devnet").params;
  const regtest = net("regtest").params;
  const freeLtr = MAIN.launchFreeBlocks * MAIN.initialSubsidy;
  const pay = p2pqhPayment();
  const cap = capacity();
  const parity = feeParity()[0];
  return (
    <Page
      path="/monetary-policy"
      lede="Every coin is mined, on a schedule fixed in the consensus rules. Every figure here is computed exactly, in integers, from those rules."
      aside={
        <>
          <p className="side-label">The schedule</p>
          <Terms
            label="The schedule"
            items={[
              { label: "Unit", value: `1 LTR = ${formatNumber(COIN)} base units` },
              { label: "Subsidy", value: `${formatCoins(MAIN.initialSubsidy)} LTR per block in the first era` },
              {
                label: "Halving interval",
                value: `every ${formatNumber(MAIN.halvingInterval)} blocks (about ${yearsFor(MAIN.halvingInterval).toFixed(1)} years at one block a minute)`,
              },
              {
                label: "Last subsidy",
                value: last
                  ? `era ${last.index} pays ${formatCoins(last.subsidy)} LTR (${formatNumber(last.subsidy)} base unit) a block and ends at height ${formatNumber(last.lastHeight + 1n)}, after about ${Math.round(yearsFor(last.lastHeight + 1n))} years. After that, miners earn fees only`
                  : "none",
              },
              {
                label: "Coinbase maturity",
                value: `${formatNumber(MAIN.coinbaseMaturity)} blocks (about ${hoursFor(MAIN.coinbaseMaturity).toFixed(1)} hours) before a mined coin can be spent`,
              },
              { label: "What a miner may claim", value: "at most the subsidy plus the block’s fees" },
            ]}
          />
        </>
      }
      note={
        <NamePlate
          as="h2"
          label="The total supply, at most"
          units={total}
          source="The sum of the subsidy over every era, less the launch’s free blocks."
        />
      }
    >
      <Section id="schedule" title="The subsidy and the halvings">
        <p>
          The subsidy at height <code>h</code> is{" "}
          <code>
            {formatNumber(MAIN.initialSubsidy)} &gt;&gt; (h / {formatNumber(MAIN.halvingInterval)})
          </code>{" "}
          base units, a right shift in integers. Because {formatNumber(MAIN.initialSubsidy)} becomes odd after{" "}
          {oddAfterHalvings()} halvings, later halvings round down.
        </p>
        <details>
          <summary>All {all.length} eras with a subsidy</summary>
          <div className="stacked">
            <Table
              caption="The subsidy, era by era (main)"
              columns={ERA_COLUMNS}
              rows={all}
              rowKey={(e) => String(e.index)}
            />
          </div>
          <p>
            Era {all[0]?.index ?? 0} starts at height {formatNumber(all[0]?.firstHeight ?? 1n)}: height 0 is the genesis
            block, which pays nothing. Heights 1 to {formatNumber(MAIN.launchFreeBlocks)} pay nothing either (the launch
            period below). The rest of the era pays {formatCoins(MAIN.initialSubsidy)} LTR a block.
          </p>
        </details>
      </Section>

      <Section id="launch" title="The launch period">
        <p>
          A new chain starts at its easiest difficulty. Without a rule against it, whoever arrived first with a lot of
          hash rate would mine many blocks quickly and cheaply before the difficulty caught up. Two rules prevent it.
        </p>
        <ul>
          <li>
            Blocks 1 to {formatNumber(MAIN.launchFreeBlocks)} (about {Math.round(daysFor(MAIN.launchFreeBlocks))} days)
            pay <strong>no subsidy</strong>, only fees. There is nothing to win by racing the difficulty.
          </li>
          <li>
            Until block {formatNumber(MAIN.launchUntil)} (about {Math.round(daysFor(MAIN.launchUntil))} days) the
            difficulty half-life is one hour ({formatNumber(MAIN.launchHalfLife)} s), not two days, so a jump in hash
            rate is absorbed {Math.round(MAIN.asertHalfLife / MAIN.launchHalfLife)} times faster. Then ASERT re-anchors on
            that block and continues smoothly.
          </li>
        </ul>
        <p>
          In a simulation of the launch, a miner with 1 EH/s gains about 0.03–0.06% of the supply above its fair share,
          against 1–3% without these rules.
        </p>
        <p>
          The free blocks issue nothing, so the supply is {formatCoins(freeLtr)} LTR lower than the plain schedule.
          The halving heights do not move.
        </p>
      </Section>

      <Section id="supply" title="The total supply">
        <SupplyDrawing eras={all} total={total} free={MAIN.launchFreeBlocks} yearsPerEra={yearsFor(MAIN.halvingInterval)} />
        <Terms
          label="The total supply"
          items={[
            {
              label: "The total supply",
              value: (
                <>
                  at most {formatCoins(total)} LTR (<code>{formatNumber(total)}</code> base units)
                </>
              ),
            },
            {
              label: "The cap any amount must respect",
              value: `${formatCoins(MAX_MONEY)} LTR (${formatNumber(MAX_MONEY)} base units)`,
            },
          ]}
        />
        <p>
          The figure is the sum of the subsidy over every era, less the {formatNumber(MAIN.launchFreeBlocks)} free
          blocks and less height 0, the genesis block, whose only output is worth 0. The node and an independent
          reference implementation both sum the schedule and reach the same figure.
        </p>
        <p>
          It is a ceiling. A miner may claim less than the subsidy, and what it does not claim is never issued.
        </p>
        <p>
          Three figures to check by hand. The subsidy at height 1 is {formatCoins(subsidy(1n))} LTR, at height{" "}
          {formatNumber(MAIN.launchFreeBlocks + 1n)} it is {formatCoins(subsidy(MAIN.launchFreeBlocks + 1n))} LTR, and at
          height {formatNumber(MAIN.halvingInterval)} it is {formatCoins(subsidy(MAIN.halvingInterval))} LTR.
        </p>
      </Section>

      <Section id="fees" title="What a payment weighs and pays">
        <p>
          Miners earn the subsidy and the fees. The subsidy halves every era, so over time the fees take its place. An
          ordinary payment, one input to two outputs, weighs {formatNumber(pay.weight)} weight units, most of it the
          ML-DSA-65 public key and signature, and pays its fee per virtual byte ({formatNumber(pay.vsize)} vB).
        </p>
        <Terms
          label="Payments and fees"
          items={[
            {
              label: "Payments in a full block",
              value: `${cap.paymentsPerBlock}, as the node builds it, about ${formatNumber(cap.paymentsPerDay)} a day`,
            },
            { label: "Lowest fee rate relayed", value: "1 base unit per vB" },
            {
              label: "Fees that match the first era’s subsidy",
              value: parity
                ? `${formatNumber(parity.rate)} base units per vB, with every block full of ordinary payments`
                : "none",
            },
          ]}
        />
        <p>
          Raising the block weight limit later is a hard fork and lowering it a soft fork, so main starts at the lower
          limit.
        </p>
        <More doc="economics">The economics paper, with every formula</More>
      </Section>

      <Section id="no-premine" title="No premine">
        <ul>
          <li>
            The genesis block’s only transaction has one output, worth 0. It is a data carrier, which cannot be spent
            and adds nothing to the UTXO set.
          </li>
          <li>
            No founder reward, no token sale, no allocation of any kind. Every coin is mined, and the coinbase rule
            allows only the subsidy plus fees.
          </li>
          <li>No admin key, alert key or kill switch, and no remotely changeable checkpoints.</li>
        </ul>
        <p>
          The main network’s genesis block is mined at a public ceremony, with a headline of that day in its coinbase,
          so nobody can have mined the chain in secret beforehand.
        </p>
        <More doc="launch">The launch principles</More>
      </Section>

      <Section id="other-networks" title="Other networks">
        <p>
          The testnet takes main’s subsidy and halving with {devnet.targetSpacing}-second blocks, a maturity of{" "}
          {formatNumber(devnet.coinbaseMaturity)} blocks and no launch period. Regtest pays{" "}
          {formatCoins(regtest.initialSubsidy)} LTR a block and halves every {formatNumber(regtest.halvingInterval)}{" "}
          blocks, so tests reach spendable coins after {formatNumber(regtest.coinbaseMaturity + 1)} blocks.{" "}
          <Link to="/run-a-node">Run a node</Link> shows how to start them.
        </p>
      </Section>
    </Page>
  );
}

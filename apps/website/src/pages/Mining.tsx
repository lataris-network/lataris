import { type Column, Table } from "@ltr/ui-kit";
import { cloneElement, isValidElement, type ReactElement, type ReactNode } from "react";
import { Block, More, Page, Section } from "../components";
import { RatesDrawing } from "../drawings";
import { HASH_RATES, type HashRate, MINING_MACHINE } from "../facts";
import { type I18n, useI18n } from "../i18n/use";
import { TESTNET_SERVICES } from "../links";
import { daysFor, hoursFor, MAIN } from "../monetary";
import { net } from "../networks";

function rateColumns(x: I18n): Column<HashRate>[] {
  return [
    { header: x.t("mining.rates.col.device"), cell: (r) => r.device, rowHeader: true },
    { header: x.t("mining.rates.col.driver"), cell: (r) => (r.driver === "–" ? x.t("mining.rates.no_driver") : r.driver) },
    { header: x.t("mining.rates.col.rate"), cell: (r) => r.rate, align: "end" },
    { header: x.t("mining.rates.col.command"), cell: (r) => <code>ltr-miner {r.command}</code> },
  ];
}

/** A rich text with the inline codes named in `codes` kept on one line (`class="nowrap"`). */
function nowrap(nodes: ReactNode, ...codes: string[]): ReactNode {
  if (!Array.isArray(nodes)) return nodes;
  return nodes.map((n: ReactNode) => {
    if (!isValidElement(n) || n.type !== "code") return n;
    const el = n as ReactElement<{ children?: ReactNode; className?: string }>;
    return typeof el.props.children === "string" && codes.includes(el.props.children) ? cloneElement(el, { className: "nowrap" }) : el;
  });
}

export function MiningPage() {
  const x = useI18n();
  const hrp = net("devnet").hrp;
  const address = x.t("mining.cli.address", { hrp });
  const freeDays = Math.round(daysFor(MAIN.launchFreeBlocks));
  const launchDays = Math.round(daysFor(MAIN.launchUntil));
  const maturityHours = hoursFor(MAIN.coinbaseMaturity);
  return (
    <Page path="/mining" aside={<RatesDrawing rates={HASH_RATES} />} lede={x.t("mining.lede")}>
      <Section id="asics" title={x.t("mining.asics.title")}>
        <p>{x.t("mining.asics.p1")}</p>
        <p>{x.t("mining.asics.p2")}</p>
      </Section>

      <Section id="software" title={x.t("mining.software.title")}>
        <ul>
          <li>{x.rich("mining.software.cpu")}</li>
          <li>{nowrap(x.rich("mining.software.gpu"), "--gpu-verify")}</li>
          <li>{x.rich("mining.software.pool")}</li>
          <li>{x.rich("mining.software.api")}</li>
        </ul>
        <Block wide>{`target/release/ltr-miner --network testnet --address ${address} --threads 6        # ${x.t("mining.cli.solo_cpu")}
target/release/ltr-miner --gpu-verify 64                    # ${x.t("mining.cli.verify")}
target/release/ltr-miner --network testnet --address ${address} --gpu          # ${x.t("mining.cli.solo_gpu")}
target/release/ltr-miner --network testnet --pool ${TESTNET_SERVICES.pool.host}:${TESTNET_SERVICES.pool.port} --user ${x.t("mining.cli.your_address", { hrp })} --worker rig1`}</Block>
      </Section>

      <Section id="hash-rates" title={x.t("mining.rates.title")}>
        <p>{x.t("mining.rates.p1", { machine: MINING_MACHINE.machine, date: MINING_MACHINE.date })}</p>
        <div className="stacked">
          <Table
            caption={x.t("mining.rates.caption", { date: MINING_MACHINE.date })}
            columns={rateColumns(x)}
            rows={[...HASH_RATES]}
            rowKey={(r) => r.device}
          />
        </div>
        <p>{x.t("mining.rates.p2")}</p>
        <More doc="mining">{x.t("mining.rates.more")}</More>
      </Section>

      <Section id="pool" title={x.t("mining.pool.title")}>
        <p>{x.t("mining.pool.p1")}</p>
        <p>{x.rich("mining.pool.p2", { host: TESTNET_SERVICES.pool.host, port: TESTNET_SERVICES.pool.port })}</p>
        <ul>
          <li>{x.rich("mining.pool.pplns")}</li>
          <li>{x.rich("mining.pool.operator")}</li>
          <li>{x.rich("mining.pool.tcp")}</li>
        </ul>
        <More doc="pool">{x.t("mining.pool.more")}</More>
      </Section>

      <Section id="launch" title={x.t("mining.launch.title")}>
        <ul>
          <li>{x.t("mining.launch.free", { count: freeDays, blocks: x.n(MAIN.launchFreeBlocks), days: x.n(freeDays) })}</li>
          <li>
            {x.t("mining.launch.halflife", { count: launchDays, blocks: x.n(MAIN.launchUntil), days: x.n(launchDays) })}
          </li>
          <li>
            {x.t("mining.launch.maturity", {
              count: maturityHours,
              blocks: x.n(MAIN.coinbaseMaturity),
              hours: x.dec(maturityHours, 1),
            })}
          </li>
        </ul>
        <p>{x.rich("mining.launch.schedule")}</p>
      </Section>
    </Page>
  );
}

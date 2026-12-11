import { type Column, Table } from "@ltr/ui-kit";
import { cloneElement, isValidElement, type ReactElement, type ReactNode } from "react";
import { Block, More, Note, Page, Section, Side, Terms } from "../components";
import { TESTNET } from "../facts";
import { type I18n, useI18n } from "../i18n/use";
import { TESTNET_SERVICES } from "../links";
import { DEVNET } from "../monetary";
import { net } from "../networks";

const DEV = net("devnet");

interface Param {
  what: string;
  value: ReactNode;
}

function params(x: I18n): Param[] {
  return [
    {
      what: x.t("testnet.params.time"),
      value: x.t("testnet.params.time.value", { spacing: x.n(DEVNET.targetSpacing), halfLife: x.n(DEVNET.asertHalfLife) }),
    },
    {
      what: x.t("testnet.params.subsidy"),
      value: x.t("testnet.params.subsidy.value", { subsidy: x.coins(DEVNET.initialSubsidy), maturity: x.n(DEVNET.coinbaseMaturity) }),
    },
    { what: x.t("testnet.params.addresses"), value: x.rich("testnet.params.addresses.value", { prefix: `${DEV.hrp}1` }) },
    {
      what: x.t("testnet.params.ports"),
      // Port numbers are identifiers: written as they are typed, without grouping.
      value: x.t("testnet.params.ports.value", {
        p2p: String(DEV.p2pPort),
        rpc: String(DEV.rpcPort),
        wallet: String(TESTNET.walletPort),
        explorer: String(TESTNET.explorerPort),
        faucet: String(TESTNET.faucetPort),
      }),
    },
    { what: x.t("testnet.params.genesis"), value: <code>{TESTNET.genesis}</code> },
  ];
}

function paramColumns(x: I18n): Column<Param>[] {
  return [
    { header: x.t("testnet.params.parameter"), cell: (p) => p.what, rowHeader: true },
    { header: x.t("testnet.params.testnet"), cell: (p) => p.value },
  ];
}

const F = TESTNET.faucet;

/** A host name as a link to its https address. */
function Host({ url }: { url: string }) {
  return <a href={url}>{new URL(url).host}</a>;
}

/** A command-line flag (`--build`) is never broken across lines: its code gets the `nowrap` class. */
function nowrapFlags(nodes: ReactNode): ReactNode {
  if (!Array.isArray(nodes)) return nodes;
  return nodes.map((n) => {
    if (!isValidElement<{ children?: unknown; className?: string }>(n) || n.type !== "code") return n;
    const text = n.props.children;
    return typeof text === "string" && text.startsWith("--") ? cloneElement(n as ReactElement<{ className?: string }>, { className: "nowrap" }) : n;
  });
}

/** A catalogue text with one element where its `{name}` placeholder stands. */
function around(text: string, node: ReactNode): ReactNode {
  const [before, after] = text.split("\u0000");
  return (
    <>
      {before}
      {node}
      {after}
    </>
  );
}

export function TestnetPage() {
  const x = useI18n();
  const pool = TESTNET_SERVICES.pool;
  return (
    <Page
      path="/testnet"
      lede={x.t("testnet.lede")}
      note={
        <Note tone="warn">
          <p>{x.rich("testnet.warn")}</p>
        </Note>
      }
    >
      <Section id="services" title={x.t("testnet.services.title")}>
        <Terms
          label={x.t("testnet.services.label")}
          items={[
            { label: x.t("testnet.services.seeds"), value: TESTNET_SERVICES.seeds.join(", ") },
            { label: x.t("testnet.services.explorer"), value: <Host url={TESTNET_SERVICES.explorer} /> },
            { label: x.t("testnet.services.faucet"), value: <Host url={TESTNET_SERVICES.faucet} /> },
            {
              label: x.t("testnet.services.pool"),
              value: x.rich("testnet.services.pool.value", { pool: `${pool.host}:${pool.port}` }),
            },
            {
              label: x.t("testnet.services.status"),
              value: x.rich("testnet.services.status.value"),
            },
          ]}
        />
      </Section>

      <Section id="join" title={x.t("testnet.join.title")}>
        <p>{x.rich("testnet.join.p1")}</p>
        <Block wide>{`scripts/join-testnet.sh --build
target/release/ltr-walletd --network testnet &
target/release/ltr-wallet-cli --network testnet call createwallet -   # ${x.t("testnet.join.cmd.createwallet")}
target/release/ltr-wallet-cli --network testnet call getnewaddress
target/release/lataris-cli --network testnet stop`}</Block>
        <ul>
          <li>{x.rich("testnet.join.password")}</li>
          <li>{nowrapFlags(x.rich("testnet.join.build"))}</li>
          <li>{nowrapFlags(x.rich("testnet.join.peers", { port: String(DEV.p2pPort) }))}</li>
          <li>{x.rich("testnet.join.config")}</li>
          <li>{x.rich("testnet.join.desktop")}</li>
        </ul>
      </Section>

      <Section id="parameters" title={x.t("testnet.params.title")}>
        <div className="stacked">
          <Table caption={x.t("testnet.params.caption")} columns={paramColumns(x)} rows={params(x)} rowKey={(p) => p.what} />
        </div>
      </Section>

      <Section id="faucet" title={x.t("testnet.faucet.title")}>
        <p>{around(x.t("testnet.faucet.p1", { host: "\u0000", amount: F.amountLtr }), <Host url={TESTNET_SERVICES.faucet} />)}</p>
        <ol>
          <li>{x.rich("testnet.faucet.pow", { bits: x.n(F.powBits) })}</li>
          <li>
            {x.rich("testnet.faucet.limits", { perAddress: x.n(F.perAddress), perNetwork: x.n(F.perNetwork), hourly: F.hourlyBudgetLtr })}
          </li>
          <li>{x.rich("testnet.faucet.batched", { max: x.n(F.batchMax) })}</li>
        </ol>
        <p>{x.rich("testnet.faucet.states")}</p>
      </Section>

      <Section id="deploy" title={x.t("testnet.deploy.title")}>
        <p>{x.t("testnet.deploy.p1")}</p>
        <ul>
          <li>{x.rich("testnet.deploy.docker", { p2p: String(DEV.p2pPort) })}</li>
          <li>{x.rich("testnet.deploy.wallet")}</li>
          <li>{x.rich("testnet.deploy.systemd")}</li>
        </ul>
        <Side>
          <Block>{`cp contrib/deploy/lataris.toml my-testnet.toml
LTR_NODE_CONF=$PWD/my-testnet.toml docker compose -f contrib/deploy/docker-compose.yml up -d --build`}</Block>
        </Side>
        <More doc="testnet">{x.t("testnet.deploy.more")}</More>
      </Section>
    </Page>
  );
}

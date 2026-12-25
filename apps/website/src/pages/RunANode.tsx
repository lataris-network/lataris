import { type Column, Table } from "@ltr/ui-kit";
import { cloneElement, isValidElement, type ReactElement, type ReactNode } from "react";
import { Block, DesktopDownload, More, Page, Section } from "../components";
import { type I18n, useI18n } from "../i18n/use";
import { SEEDS } from "../links";
import { FULL_BLOCK_ESTIMATE } from "../monetary";
import { type Net, net } from "../networks";

interface Row {
  net: Net;
  name: string;
  use: string;
}

/** The networks in the order a reader meets them: main first, then the testnet, then regtest. */
function shown(x: I18n): Row[] {
  return [
    { net: net("main"), name: x.t("node.networks.main"), use: x.t("node.networks.main.use") },
    { net: net("devnet"), name: x.t("node.networks.testnet"), use: x.t("node.networks.testnet.use") },
    { net: net("regtest"), name: x.t("node.networks.regtest"), use: x.t("node.networks.regtest.use") },
  ];
}

function blocks(x: I18n, n: Net): string {
  if (n.minedOnDemand) return x.t("node.networks.blocks.on_demand");
  return x.t(n.name === "main" ? "node.networks.blocks.target" : "node.networks.blocks.spacing", { seconds: n.params.targetSpacing });
}

function netColumns(x: I18n): Column<Row>[] {
  return [
    { header: x.t("node.networks.col.network"), cell: (r) => r.name, rowHeader: true },
    { header: x.t("node.networks.col.blocks"), cell: (r) => blocks(x, r.net) },
    { header: x.t("node.networks.col.addresses"), cell: (r) => <code>{r.net.hrp}1…</code> },
    { header: x.t("node.networks.col.p2p"), cell: (r) => r.net.p2pPort, align: "end" },
    { header: x.t("node.networks.col.rpc"), cell: (r) => r.net.rpcPort, align: "end" },
    { header: x.t("node.networks.col.use"), cell: (r) => r.use },
  ];
}

/** A rich text with the inline codes named in `codes` kept on one line (`class="nowrap"`): the flags the
 * line must not break inside. */
function nowrap(nodes: ReactNode, ...codes: string[]): ReactNode {
  if (!Array.isArray(nodes)) return nodes;
  return nodes.map((n: ReactNode) => {
    if (!isValidElement(n) || n.type !== "code") return n;
    const el = n as ReactElement<{ children?: ReactNode; className?: string }>;
    return typeof el.props.children === "string" && codes.includes(el.props.children) ? cloneElement(el, { className: "nowrap" }) : el;
  });
}

export function RunANodePage() {
  const x = useI18n();
  const seeds = SEEDS;
  const rows = shown(x);
  return (
    <Page path="/run-a-node" lede={x.t("node.lede")}>
      <DesktopDownload title={x.t("node.desktop.title")} item={x.rich("node.desktop.tor")} />

      <Section id="networks" title={x.t("node.networks.title")}>
        <div className="stacked">
          <Table caption={x.t("node.networks.caption")} columns={netColumns(x)} rows={rows} rowKey={(r) => r.name} />
        </div>
      </Section>

      <Section id="build" title={x.t("node.build.title")}>
        <p>{x.t("node.build.p1")}</p>
        <Block>{`cargo build --release --locked --bins`}</Block>
        <ul>
          <li>{x.rich("node.build.linux")}</li>
          <li>{x.rich("node.build.macos")}</li>
          <li>{x.rich("node.build.windows")}</li>
        </ul>
        <More doc="docs">{x.t("node.build.more")}</More>
      </Section>

      <Section id="start" title={x.t("node.start.title")}>
        <p>{nowrap(x.rich("node.start.p1", { seeds: seeds.join(", ") }), "--network", "--network testnet")}</p>
        <p>{nowrap(x.rich("node.start.p2"), "--addnode <host>", "--noseeds", "--network regtest")}</p>
        <Block>{`target/release/latarisd &
ltcli() { target/release/lataris-cli --rpcwait 30 "$@"; }
ltcli getblockchaininfo
ltcli getpeerinfo
ltcli stop`}</Block>
        <p>{x.t("node.start.p3")}</p>
        <Block>{`devnet/up.sh --build
devnet/down.sh`}</Block>
        <More doc="node">{x.t("node.start.more")}</More>
      </Section>

      <Section id="features" title={x.t("node.features.title")}>
        <ul>
          <li>{x.t("node.features.li1")}</li>
          <li>{x.rich("node.features.li2")}</li>
          <li>{x.t("node.features.li3")}</li>
          <li>{nowrap(x.rich("node.features.li4"), "--blockfilterindex", "--txindex")}</li>
          <li>{x.rich("node.features.li5")}</li>
        </ul>
      </Section>

      <Section id="data" title={x.t("node.data.title")}>
        <p>{x.rich("node.data.p1")}</p>
        <p>{x.rich("node.data.p2")}</p>
        <p>{x.rich("node.data.p3")}</p>
      </Section>

      <Section id="pruning" title={x.t("node.pruning.title")}>
        <p>
          {x.rich("node.pruning.p1", { gb: x.n(FULL_BLOCK_ESTIMATE.gbPerYear), least: x.n(3072), kept: x.n(2880) })}
        </p>
        <ul>
          <li>{nowrap(x.rich("node.pruning.li1"), "--txindex", "--blockfilterindex")}</li>
          <li>{x.t("node.pruning.li2")}</li>
          <li>{x.t("node.pruning.li3")}</li>
          <li>{x.rich("node.pruning.li4")}</li>
        </ul>
      </Section>

      <Section id="privacy" title={x.t("node.privacy.title")}>
        <ul>
          <li>{nowrap(x.rich("node.privacy.proxy"), "--listen", "--onionbind", "--torcontrol")}</li>
          <li>{nowrap(x.rich("node.privacy.names"), "--onion", "--i2pproxy")}</li>
          <li>{x.rich("node.privacy.inbound")}</li>
          <li>{nowrap(x.rich("node.privacy.torcontrol"), "--torcontrol 127.0.0.1:9051")}</li>
          <li>{nowrap(x.rich("node.privacy.onlynet"), "--addnode", "--tor-only", "--connect", "--i2p-only")}</li>
          <li>{x.rich("node.privacy.asmap")}</li>
        </ul>
        <p>{x.rich("node.privacy.deploy")}</p>
      </Section>
    </Page>
  );
}

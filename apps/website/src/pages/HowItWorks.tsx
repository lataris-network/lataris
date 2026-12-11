import { type Column, Table } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { Block, More, Page, Section } from "../components";
import { daysFor, FULL_BLOCK_ESTIMATE, hoursFor, MAIN } from "../monetary";
import { HeaderDrawing } from "../drawings";
import { type I18n, useI18n } from "../i18n/use";
import { net } from "../networks";

interface Version {
  version: string;
  name: string;
  program: ReactNode;
  spend: ReactNode;
  active: string;
}

function versions(x: I18n): Version[] {
  return [
    {
      version: "0x00",
      name: x.t("how.versions.v0.name"),
      program: x.t("how.versions.v0.program"),
      spend: x.t("how.versions.v0.spend"),
      active: x.t("how.versions.active.every"),
    },
    {
      version: "0x01",
      name: x.t("how.versions.v1.name"),
      program: x.t("how.versions.v1.program"),
      spend: x.t("how.versions.v1.spend", { key: x.n(1952), signature: x.n(3309) }),
      active: x.t("how.versions.active.every"),
    },
    {
      version: "0x02",
      name: x.t("how.versions.v2.name"),
      program: x.t("how.versions.v2.program"),
      spend: x.t("how.versions.v2.spend"),
      active: x.t("how.versions.active.every"),
    },
    {
      version: "0x03",
      name: x.t("how.versions.v3.name"),
      program: x.t("how.versions.v3.program"),
      spend: x.t("how.versions.v3.spend", { signature: x.n(7856) }),
      active: x.t("how.versions.active.regtest"),
    },
    {
      version: "0x04",
      name: x.t("how.versions.v4.name"),
      program: x.t("how.versions.v4.program"),
      spend: x.t("how.versions.v4.spend"),
      active: x.t("how.versions.active.regtest"),
    },
    {
      version: "0x05–0xFF",
      name: x.t("how.versions.reserved.name"),
      program: x.t("how.versions.reserved.program"),
      spend: x.t("how.versions.reserved.spend"),
      active: x.t("how.versions.active.none"),
    },
  ];
}

function versionColumns(x: I18n): Column<Version>[] {
  return [
    { header: x.t("how.versions.col.version"), cell: (v) => <code>{v.version}</code>, rowHeader: true },
    { header: x.t("how.versions.col.name"), cell: (v) => v.name },
    { header: x.t("how.versions.col.program"), cell: (v) => v.program },
    { header: x.t("how.versions.col.spend"), cell: (v) => v.spend },
    { header: x.t("how.versions.col.active"), cell: (v) => v.active },
  ];
}

interface Conf {
  n: string;
  time: string;
  fit: string;
}

function confs(x: I18n): Conf[] {
  return [
    { n: x.n(1), time: x.t("how.confs.1.time"), fit: x.t("how.confs.1.fit") },
    { n: x.n(10), time: x.t("how.confs.10.time"), fit: x.t("how.confs.10.fit") },
    { n: x.n(60), time: x.t("how.confs.60.time"), fit: x.t("how.confs.60.fit") },
  ];
}

function confColumns(x: I18n): Column<Conf>[] {
  return [
    { header: x.t("how.confs.col.n"), cell: (c) => c.n, rowHeader: true },
    { header: x.t("how.confs.col.time"), cell: (c) => c.time },
    { header: x.t("how.confs.col.fit"), cell: (c) => c.fit },
  ];
}

export function HowItWorksPage() {
  const x = useI18n();
  return (
    <Page path="/how-it-works" aside={<HeaderDrawing />} lede={x.t("how.lede")}>
      <Section id="utxo" title={x.t("how.utxo.title")}>
        <p>{x.t("how.utxo.p1")}</p>
        <p>{x.t("how.utxo.p2")}</p>
      </Section>

      <Section id="outputs" title={x.t("how.outputs.title")}>
        <p>{x.t("how.outputs.p1")}</p>
        <Block wide>{`program = TaggedHash("LTR/p2pqh", public key)          32 bytes
witness = [public key (${x.n(1952)} bytes), signature (${x.n(3309)} bytes)]`}</Block>
        <p>{x.rich("how.outputs.p2")}</p>
        <p>{x.t("how.outputs.p3", { weight: x.n(5800) })}</p>
      </Section>

      <Section id="versions" title={x.t("how.versions.title")}>
        <p>{x.t("how.versions.p1")}</p>
        <div className="stacked">
          <Table caption={x.t("how.versions.caption")} columns={versionColumns(x)} rows={versions(x)} rowKey={(v) => v.version} />
        </div>
        <p>{x.t("how.versions.p2")}</p>
      </Section>

      <Section id="blocks" title={x.t("how.blocks.title")}>
        <p>{x.t("how.blocks.p1")}</p>
        <p>{x.t("how.blocks.p2")}</p>
        <p>{x.t("how.blocks.p3", { weight: x.n(MAIN.maxBlockWeight), payments: x.n(FULL_BLOCK_ESTIMATE.payments) })}</p>
        <p>{x.rich("how.blocks.p4")}</p>
      </Section>

      <Section id="one-minute" title={x.t("how.minute.title")}>
        <p>
          {x.t("how.minute.p1", {
            spacing: x.n(MAIN.targetSpacing),
            maturity: x.n(MAIN.coinbaseMaturity),
            hours: x.dec(hoursFor(MAIN.coinbaseMaturity), 1),
          })}
        </p>
        <p>{x.t("how.minute.p2")}</p>
        <Table caption={x.t("how.confs.caption")} columns={confColumns(x)} rows={confs(x)} rowKey={(c) => c.n} />
      </Section>

      <Section id="asert" title={x.t("how.asert.title")}>
        <p>{x.t("how.asert.p1", { halflife: x.n(MAIN.asertHalfLife) })}</p>
        <p>{x.rich("how.asert.p2", { height: x.n(MAIN.launchUntil), days: x.n(Math.round(daysFor(MAIN.launchUntil))) })}</p>
      </Section>

      <Section id="addresses" title={x.t("how.addresses.title")}>
        <p>{x.rich("how.addresses.p1", { main: net("main").hrp, testnet: net("devnet").hrp, regtest: net("regtest").hrp })}</p>
      </Section>

      <Section id="network" title={x.t("how.network.title")}>
        <p>{x.t("how.network.p1")}</p>
        <More doc="spec">{x.t("how.network.more")}</More>
      </Section>
    </Page>
  );
}

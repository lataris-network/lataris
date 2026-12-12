import { type Column, NamePlate, Table } from "@ltr/ui-kit";
import { More, Page, Section, Terms } from "../components";
import { SupplyDrawing } from "../drawings";
import { capacity, feeParity, p2pqhPayment } from "../economics";
import { type I18n, useI18n } from "../i18n/use";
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

function eraColumns(x: I18n): Column<Era>[] {
  return [
    { header: x.t("monetary.eras.col.era"), cell: (e) => e.index, rowHeader: true },
    { header: x.t("monetary.eras.col.heights"), cell: (e) => x.t("monetary.eras.heights", { from: x.n(e.firstHeight), to: x.n(e.lastHeight) }) },
    {
      header: x.t("monetary.eras.col.starts"),
      cell: (e) =>
        e.index === 0 ? x.t("monetary.eras.starts.launch") : x.t("monetary.eras.starts.years", { years: x.n(Math.round(yearsFor(e.firstHeight))) }),
    },
    { header: x.t("monetary.eras.col.subsidy"), cell: (e) => x.t("monetary.eras.subsidy", { coins: x.coins(e.subsidy) }), align: "end" },
  ];
}

export function MonetaryPolicyPage() {
  const x = useI18n();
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
      lede={x.t("monetary.lede")}
      aside={
        <>
          <p className="side-label">{x.t("monetary.side.title")}</p>
          <Terms
            label={x.t("monetary.side.title")}
            items={[
              { label: x.t("monetary.side.unit"), value: x.t("monetary.side.unit.value", { units: x.n(COIN) }) },
              { label: x.t("monetary.side.subsidy"), value: x.t("monetary.side.subsidy.value", { coins: x.coins(MAIN.initialSubsidy) }) },
              {
                label: x.t("monetary.side.halving"),
                value: x.t("monetary.side.halving.value", {
                  blocks: x.n(MAIN.halvingInterval),
                  years: x.dec(yearsFor(MAIN.halvingInterval), 1),
                }),
              },
              {
                label: x.t("monetary.side.last"),
                value: last
                  ? x.t("monetary.side.last.value", {
                      era: x.n(last.index),
                      coins: x.coins(last.subsidy),
                      units: x.n(last.subsidy),
                      height: x.n(last.lastHeight + 1n),
                      years: x.n(Math.round(yearsFor(last.lastHeight + 1n))),
                    })
                  : x.t("monetary.none"),
              },
              {
                label: x.t("monetary.side.maturity"),
                value: x.t("monetary.side.maturity.value", {
                  blocks: x.n(MAIN.coinbaseMaturity),
                  hours: x.dec(hoursFor(MAIN.coinbaseMaturity), 1),
                }),
              },
              { label: x.t("monetary.side.claim"), value: x.t("monetary.side.claim.value") },
            ]}
          />
        </>
      }
      note={<NamePlate as="h2" label={x.t("monetary.plate.label")} units={total} source={x.t("monetary.plate.source")} />}
    >
      <Section id="schedule" title={x.t("monetary.schedule.title")}>
        <p>
          {x.rich("monetary.schedule.p1", {
            initial: x.n(MAIN.initialSubsidy),
            interval: x.n(MAIN.halvingInterval),
            halvings: x.n(oddAfterHalvings()),
          })}
        </p>
        <details>
          <summary>{x.t("monetary.eras.summary", { eras: x.n(all.length) })}</summary>
          <div className="stacked">
            <Table caption={x.t("monetary.eras.caption")} columns={eraColumns(x)} rows={all} rowKey={(e) => String(e.index)} />
          </div>
          <p>
            {x.t("monetary.eras.p1", {
              era: x.n(all[0]?.index ?? 0),
              height: x.n(all[0]?.firstHeight ?? 1n),
              free: x.n(MAIN.launchFreeBlocks),
              coins: x.coins(MAIN.initialSubsidy),
            })}
          </p>
        </details>
      </Section>

      <Section id="launch" title={x.t("monetary.launch.title")}>
        <p>{x.t("monetary.launch.p1")}</p>
        <ul>
          <li>
            {x.rich("monetary.launch.li1", {
              free: x.n(MAIN.launchFreeBlocks),
              days: x.n(Math.round(daysFor(MAIN.launchFreeBlocks))),
            })}
          </li>
          <li>
            {x.t("monetary.launch.li2", {
              height: x.n(MAIN.launchUntil),
              days: x.n(Math.round(daysFor(MAIN.launchUntil))),
              halflife: x.n(MAIN.launchHalfLife),
              times: x.n(Math.round(MAIN.asertHalfLife / MAIN.launchHalfLife)),
            })}
          </li>
        </ul>
        <p>{x.t("monetary.launch.p2")}</p>
        <p>{x.t("monetary.launch.p3", { coins: x.coins(freeLtr) })}</p>
      </Section>

      <Section id="supply" title={x.t("monetary.supply.title")}>
        <SupplyDrawing eras={all} total={total} free={MAIN.launchFreeBlocks} yearsPerEra={yearsFor(MAIN.halvingInterval)} />
        <Terms
          label={x.t("monetary.supply.title")}
          items={[
            {
              label: x.t("monetary.supply.title"),
              value: <>{x.rich("monetary.supply.total.value", { coins: x.coins(total), units: x.n(total) })}</>,
            },
            {
              label: x.t("monetary.supply.cap"),
              value: x.t("monetary.supply.cap.value", { coins: x.coins(MAX_MONEY), units: x.n(MAX_MONEY) }),
            },
          ]}
        />
        <p>{x.t("monetary.supply.p1", { free: x.n(MAIN.launchFreeBlocks) })}</p>
        <p>{x.t("monetary.supply.p2")}</p>
        <p>
          {x.t("monetary.supply.p3", {
            first: x.coins(subsidy(1n)),
            height2: x.n(MAIN.launchFreeBlocks + 1n),
            second: x.coins(subsidy(MAIN.launchFreeBlocks + 1n)),
            height3: x.n(MAIN.halvingInterval),
            third: x.coins(subsidy(MAIN.halvingInterval)),
          })}
        </p>
      </Section>

      <Section id="fees" title={x.t("monetary.fees.title")}>
        <p>{x.t("monetary.fees.p1", { weight: x.n(pay.weight), vsize: x.n(pay.vsize) })}</p>
        <Terms
          label={x.t("monetary.fees.label")}
          items={[
            {
              label: x.t("monetary.fees.block"),
              value: x.t("monetary.fees.block.value", { payments: x.n(cap.paymentsPerBlock), perDay: x.n(cap.paymentsPerDay) }),
            },
            { label: x.t("monetary.fees.lowest"), value: x.t("monetary.fees.lowest.value") },
            {
              label: x.t("monetary.fees.parity"),
              value: parity ? x.t("monetary.fees.parity.value", { rate: x.n(parity.rate) }) : x.t("monetary.none"),
            },
          ]}
        />
        <p>{x.t("monetary.fees.p2")}</p>
        <More doc="economics">{x.t("monetary.fees.more")}</More>
      </Section>

      <Section id="no-premine" title={x.t("monetary.premine.title")}>
        <ul>
          <li>{x.t("monetary.premine.li1")}</li>
          <li>{x.t("monetary.premine.li2")}</li>
          <li>{x.t("monetary.premine.li3")}</li>
        </ul>
        <p>{x.t("monetary.premine.p1", { date: x.date(net("main").genesisTime) })}</p>
        <More doc="launch">{x.t("monetary.premine.more")}</More>
      </Section>

      <Section id="other-networks" title={x.t("monetary.other.title")}>
        <p>
          {x.rich("monetary.other.p1", {
            spacing: x.n(devnet.targetSpacing),
            maturity: x.n(devnet.coinbaseMaturity),
            coins: x.coins(regtest.initialSubsidy),
            interval: x.n(regtest.halvingInterval),
            blocks: x.n(regtest.coinbaseMaturity + 1),
          })}
        </p>
      </Section>
    </Page>
  );
}

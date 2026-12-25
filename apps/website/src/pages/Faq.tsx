import { BoxNumber } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { boxNumber, Page } from "../components";
import { type I18n, useI18n } from "../i18n/use";
import { MAIN_GENESIS } from "../facts";
import { MAIN, subsidy } from "../monetary";
import { net } from "../networks";

interface Qa {
  id: string;
  q: string;
  a: ReactNode;
}

/** The questions and their answers, in the reader's language. */
export const qas = (x: I18n): Qa[] => [
  { id: "what", q: x.t("faq.what.q"), a: <p>{x.rich("faq.what.a")}</p> },
  { id: "get", q: x.t("faq.get.q"), a: <p>{x.rich("faq.get.a")}</p> },
  { id: "ltr", q: x.t("faq.ltr.q"), a: <p>{x.rich("faq.ltr.a")}</p> },
  {
    id: "live",
    q: x.t("faq.live.q"),
    a: (
      <p>
        {/* Until the launch ceremony the start time is not known (params.rs MAIN_GENESIS_PROVISIONAL). */}
        {MAIN_GENESIS.provisional
          ? x.rich("faq.live.provisional", { blocks: x.n(MAIN.launchFreeBlocks) })
          : x.rich("faq.live.a", {
              date: x.date(net("main").genesisTime),
              blocks: x.n(MAIN.launchFreeBlocks),
              first: x.n(MAIN.launchFreeBlocks + 1n),
              coins: x.coins(subsidy(MAIN.launchFreeBlocks + 1n)),
            })}
      </p>
    ),
  },
  // The genesis block's time, message and hash are the ceremony's: no answer shows them before it.
  ...(MAIN_GENESIS.provisional
    ? []
    : [
        {
          id: "genesis",
          q: x.t("faq.genesis.q"),
          a: (
            <p>
              {x.rich("faq.genesis.a", {
                date: x.date(MAIN_GENESIS.time),
                message: MAIN_GENESIS.message,
                hash: MAIN_GENESIS.hash,
                command: MAIN_GENESIS.command,
              })}
            </p>
          ),
        },
      ]),
  { id: "networks", q: x.t("faq.networks.q"), a: <p>{x.rich("faq.networks.a", { main: net("main").hrp, testnet: net("devnet").hrp })}</p> },
  { id: "quantum", q: x.t("faq.quantum.q"), a: <p>{x.rich("faq.quantum.a")}</p> },
  { id: "mine", q: x.t("faq.mine.q"), a: <p>{x.rich("faq.mine.a")}</p> },
  {
    id: "no-peers",
    q: x.t("faq.no-peers.q"),
    a: (
      <>
        <p>{x.t("faq.no-peers.a1", { main: net("main").p2pPort, testnet: net("devnet").p2pPort })}</p>
        <p>{x.rich("faq.no-peers.a2")}</p>
      </>
    ),
  },
  { id: "slow-sync", q: x.t("faq.slow-sync.q"), a: <p>{x.t("faq.slow-sync.a")}</p> },
  { id: "password", q: x.t("faq.password.q"), a: <p>{x.rich("faq.password.a")}</p> },
  { id: "reset", q: x.t("faq.reset.q"), a: <p>{x.rich("faq.reset.a")}</p> },
  {
    id: "keeps",
    q: x.t("faq.keeps.q"),
    a: (
      <>
        <p>{x.t("faq.keeps.intro")}</p>
        <ul>
          <li>{x.rich("faq.keeps.faucet")}</li>
          <li>{x.rich("faq.keeps.wallet")}</li>
          <li>{x.rich("faq.keeps.language")}</li>
        </ul>
      </>
    ),
  },
  { id: "ip", q: x.t("faq.ip.q"), a: <p>{x.rich("faq.ip.a")}</p> },
  { id: "updates", q: x.t("faq.updates.q"), a: <p>{x.rich("faq.updates.a")}</p> },
  { id: "report", q: x.t("faq.report.q"), a: <p>{x.rich("faq.report.a")}</p> },
  { id: "code", q: x.t("faq.code.q"), a: <p>{x.rich("faq.code.a")}</p> },
];

/**
 * The questions as box doors: each question by its box number at the left, its answer at the right. The
 * masthead's directory lists the questions by the same numbers, so a reader finds theirs before scrolling.
 */
export function FaqPage() {
  const x = useI18n();
  const list = qas(x);
  return (
    <Page
      path="/faq"
      lede={x.t("faq.lede")}
      directory={{ label: x.t("faq.directory"), items: list.map((qa) => ({ id: qa.id, title: qa.q })) }}
    >
      <dl className="faq">
        {list.map((qa, i) => (
          <div key={qa.id} id={qa.id} className="faq-pair">
            <dt>
              <BoxNumber value={boxNumber(i)} />
              <span className="faq-q">{qa.q}</span>
            </dt>
            <dd>{qa.a}</dd>
          </div>
        ))}
      </dl>
    </Page>
  );
}

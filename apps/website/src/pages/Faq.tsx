import { BoxNumber } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { boxNumber, Page } from "../components";
import { type I18n, useI18n } from "../i18n/use";
import { net } from "../networks";

interface Qa {
  id: string;
  q: string;
  a: ReactNode;
}

/** The questions and their answers, in the reader's language. */
const qas = (x: I18n): Qa[] => [
  { id: "what", q: x.t("faq.what.q"), a: <p>{x.rich("faq.what.a")}</p> },
  { id: "get", q: x.t("faq.get.q"), a: <p>{x.rich("faq.get.a")}</p> },
  { id: "live", q: x.t("faq.live.q"), a: <p>{x.rich("faq.live.a", { date: x.date(net("main").genesisTime) })}</p> },
  { id: "quantum", q: x.t("faq.quantum.q"), a: <p>{x.rich("faq.quantum.a")}</p> },
  { id: "mine", q: x.t("faq.mine.q"), a: <p>{x.rich("faq.mine.a")}</p> },
  {
    id: "no-peers",
    q: x.t("faq.no-peers.q"),
    a: (
      <>
        <p>{x.t("faq.no-peers.a1", { port: net("devnet").p2pPort })}</p>
        <p>{x.rich("faq.no-peers.a2")}</p>
      </>
    ),
  },
  { id: "slow-sync", q: x.t("faq.slow-sync.q"), a: <p>{x.t("faq.slow-sync.a")}</p> },
  { id: "password", q: x.t("faq.password.q"), a: <p>{x.t("faq.password.a")}</p> },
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

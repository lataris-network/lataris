import { BoxNumber } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { Link } from "react-router";
import { boxNumber, Page } from "../components";
import { REPO_URL, REPORT_VULNERABILITY_URL } from "../links";

interface Qa {
  id: string;
  q: string;
  a: ReactNode;
}

const QAS: Qa[] = [
  {
    id: "what",
    q: "What is Lataris?",
    a: (
      <p>
        Proof-of-work money whose coins are guarded by post-quantum signatures (NIST ML-DSA) from the first block. Its
        supply is fixed in the rules, every coin is mined, and there is no premine, token sale or admin key. See{" "}
        <Link to="/how-it-works">How it works</Link>.
      </p>
    ),
  },
  {
    id: "get",
    q: "How do I get it?",
    a: (
      <p>
        Download the <Link to="/run-a-node#desktop">desktop app</Link>: it runs a node and a wallet on your computer
        and joins the public testnet, where the faucet gives test coins. The project sells no LTR: every coin is
        mined.
      </p>
    ),
  },
  {
    id: "live",
    q: "Is the main network live?",
    a: (
      <p>
        No. The public <Link to="/testnet">testnet</Link> runs today. The main network launches after an independent
        security audit and a public genesis ceremony.
      </p>
    ),
  },
  {
    id: "quantum",
    q: "How is it post-quantum?",
    a: (
      <p>
        Every spend is signed with ML-DSA-65 (FIPS 204), designed to resist known quantum attacks on signatures. Until
        a coin is spent, only a hash of its public key is on the chain, and peer connections are encrypted with a
        post-quantum key exchange. See <Link to="/why">Why Lataris</Link>.
      </p>
    ),
  },
  {
    id: "mine",
    q: "How do I mine?",
    a: (
      <p>
        With <code>ltr-miner</code>, on a CPU or a GPU, solo against your own node or through a pool. Today’s SHA-256
        ASICs cannot mine Lataris: its block header is 120 bytes. See <Link to="/mining">Mining</Link>.
      </p>
    ),
  },
  {
    id: "report",
    q: "How do I report a security issue?",
    a: (
      <p>
        Privately, through <a href={REPORT_VULNERABILITY_URL}>GitHub’s private vulnerability reporting</a>, never in a
        public issue. See <Link to="/security#report">Security</Link> for what to include.
      </p>
    ),
  },
  {
    id: "code",
    q: "Where is the code?",
    a: (
      <p>
        On GitHub, at <a href={REPO_URL}>github.com/lataris-network/lataris</a>, under the MIT licence. See{" "}
        <Link to="/developers">Developers</Link>.
      </p>
    ),
  },
];

/**
 * The questions as box doors: each question by its box number at the left, its answer at the right. The
 * masthead's directory lists the questions by the same numbers, so a reader finds theirs before scrolling.
 */
export function FaqPage() {
  return (
    <Page
      path="/faq"
      lede="Short answers to the questions people ask first."
      directory={{ label: "The questions", items: QAS.map((x) => ({ id: x.id, title: x.q })) }}
    >
      <dl className="faq">
        {QAS.map((x, i) => (
          <div key={x.id} id={x.id} className="faq-pair">
            <dt>
              <BoxNumber value={boxNumber(i)} />
              <span className="faq-q">{x.q}</span>
            </dt>
            <dd>{x.a}</dd>
          </div>
        ))}
      </dl>
    </Page>
  );
}

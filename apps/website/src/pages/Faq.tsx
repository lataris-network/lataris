import { BoxNumber } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { Link } from "react-router";
import { boxNumber, Page } from "../components";
import { REPO_URL, REPORT_VULNERABILITY_URL, WEB_WALLET_URL } from "../links";
import { net } from "../networks";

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
        Download the <Link to="/download">desktop app</Link> for Windows, macOS or Linux: it runs a node and a wallet on your computer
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
    id: "no-peers",
    q: "The app shows no peers. What now?",
    a: (
      <>
        <p>
          A new node finds its first peers through the testnet’s three DNS seeds, and the app says “No peers yet” until
          one answers. Check that the computer is online and that its firewall or router lets outgoing connections to
          port {net("devnet").p2pPort} through.
        </p>
        <p>
          To add a peer of your own, enter its address (<code>ip</code> or <code>ip:port</code>) in the app’s
          settings; a node started from the command line takes <code>--addnode</code>.
        </p>
      </>
    ),
  },
  {
    id: "slow-sync",
    q: "Why is syncing slow?",
    a: (
      <p>
        A new node downloads and checks every block from the first one, so the first start takes as long as the chain
        is long, and the app shows how far it has got. A pruned node checks as much as a full one and keeps less on
        disk, so pruning does not shorten the wait. If the count stops moving, look at the peers: with none, see the
        question above.
      </p>
    ),
  },
  {
    id: "password",
    q: "I forgot my wallet password.",
    a: (
      <p>
        The password only unlocks the wallet file on your computer, and nobody can reset it. Restore the wallet from
        its 24 recovery words: choose to restore a wallet in the app and type the words, or in the web wallet choose
        “Restore with your recovery words” under the password field. Without the words the coins cannot be recovered.
      </p>
    ),
  },
  {
    id: "reset",
    q: "What happens when the testnet is reset?",
    a: (
      <p>
        A reset starts a new chain: the blocks, balances and history of the old one are gone, and the coins with them.
        Your recovery words still give you the same addresses on the new chain, where they start empty. Install the
        newest release, start the app with a new data folder, restore your wallet from its words, and get test coins
        from the faucet again. See <Link to="/testnet">Testnet</Link>.
      </p>
    ),
  },
  {
    id: "keeps",
    q: "What do the services keep about me?",
    a: (
      <>
        <p>This website sets no cookies and has no analytics. The services behind it keep this much:</p>
        <ul>
          <li>
            <strong>The faucet</strong> keeps a count of claims for each address and each client network (an IPv4
            address or an IPv6 /64) over 24 hours, to apply its limits.
          </li>
          <li>
            <strong>The wallet service</strong> behind <a href={WEB_WALLET_URL}>wallet.lataris.com</a> sees the
            addresses a web wallet asks about, to answer with their coins and history. It keeps no logs of those
            requests.
          </li>
          <li>
            <strong>The language hint</strong> looks up the country of a visitor’s address in a local file and keeps
            nothing. IP to country data by <a href="https://db-ip.com">DB-IP</a>, CC BY 4.0.
          </li>
        </ul>
      </>
    ),
  },
  {
    id: "updates",
    q: "Does the desktop app check for updates?",
    a: (
      <p>
        Once a day it asks lataris.com for a small signed file that names the newest version. The request carries no
        cookie and a generic User-Agent, and nothing of yours: no address, key or identifier. When a newer version
        exists, the app shows a notice that links to the <Link to="/download">Download page</Link>; it never installs
        anything itself. Switch the check off in the app’s Settings.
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

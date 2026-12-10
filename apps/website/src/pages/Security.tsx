import { More, Page, Section, Side, Terms } from "../components";
import { REPORT_VULNERABILITY_URL } from "../links";

export function SecurityPage() {
  return (
    <Page
      path="/security"
      lede="Security in Lataris rests on open, numbered rules and standardised post-quantum cryptography. Here is what they protect, what they do not, and how to report a problem."
      aside={
        <>
          <p className="side-label">Reporting a vulnerability</p>
          <Terms
            label="Reporting a vulnerability"
            items={[
              { label: "How", value: "Privately, through GitHub. Never in a public issue" },
              { label: "Acknowledged", value: "Within 48 hours" },
              { label: "First assessment", value: "Within 7 days" },
              { label: "Disclosure", value: "After a fix, normally within 90 days" },
            ]}
          />
        </>
      }
    >
      <Section id="audit" title="Audit">
        <p>
          The main network launches after an independent security audit, with its findings fixed or published.
        </p>
        <p>
          The audit covers, in order of priority, consensus, the cryptography and its use, the wallet, denial of service
          between peers, and the local interfaces.
        </p>
        <More doc="audit">The audit package</More>
      </Section>

      <Section id="protects" title="What the cryptography protects">
        <ul>
          <li>
            <strong>Spending.</strong> Every spend is signed with ML-DSA-65, designed to resist known quantum attacks on
            signatures.
          </li>
          <li>
            <strong>Coins not yet spent.</strong> An output holds only a hash of its public key, so the key is not on the
            chain until the coin moves.
          </li>
          <li>
            <strong>Peer traffic.</strong> Connections are encrypted with ML-KEM-768 and X25519 together, so recorded
            traffic stays secret while either holds.
          </li>
          <li>
            <strong>Your wallet file.</strong> It is encrypted with Argon2id and XChaCha20-Poly1305 under your password.
          </li>
        </ul>
      </Section>

      <Section id="limits" title="What it does not protect">
        <ul className="gaps">
          <li>
            A coin whose key is already visible: one at a reused address, or one being spent while it waits to be mined.
          </li>
          <li>
            Coins against a break of ML-DSA itself. The hash-based fallbacks are active on regtest only, and the rescue
            rule is a draft.
          </li>
          <li>
            An ordinary peer connection against an attacker in its path from the start. It is encrypted but not
            authenticated, unless the operator pins the peer.
          </li>
          <li>Recovery words that are lost or stolen.</li>
          <li>
            The web wallet’s sign-in link. Until it is used, it works for whoever opens it first, within 10 minutes.
          </li>
          <li>Copies of keys left in memory or swap. Secrets are wiped after use, but not every copy.</li>
        </ul>
        <More doc="threatModel">The threat model</More>
      </Section>

      <Section id="report" title="Report a vulnerability">
        <p>
          Report a vulnerability privately, through GitHub’s private vulnerability reporting. Do not open a public
          issue, pull request or discussion.
        </p>
        <ul>
          <li>
            Include the affected component and its version or commit, the specification rule involved, what an attacker
            can do, and a reproduction: a test, a vector or a script, preferably on regtest.
          </li>
          <li>Test only against nodes and services you run yourself, and never in a way that degrades the testnet.</li>
        </ul>
        <Side>
          <p className="captioned">
            <a className="button button-secondary" href={REPORT_VULNERABILITY_URL}>
              Open a private report
            </a>
            <span className="caption">On GitHub, read only by the maintainers.</span>
          </p>
        </Side>
        <More doc="security">The security policy</More>
      </Section>
    </Page>
  );
}

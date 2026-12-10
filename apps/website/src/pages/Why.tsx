import { formatNumber } from "@ltr/ui-kit";
import { Link } from "react-router";
import { More, Note, Page, Section } from "../components";
import { ENCODING, p2pqhPayment } from "../economics";

const PAYMENT = p2pqhPayment();

/** The page in one object: what Shor's algorithm breaks against what Grover's only weakens, in the words of
 * the two sections below. */
function TwoSides() {
  return (
    <div className="two-sides" role="group" aria-label="What a quantum computer would and would not break">
      <div>
        <h2 className="side-label">Would break</h2>
        <ul>
          <li>ECDSA and Schnorr signatures</li>
          <li>RSA</li>
          <li>Elliptic-curve Diffie-Hellman</li>
        </ul>
        <p className="two-sides-why">Shor’s algorithm recovers the private key from the public key.</p>
      </div>
      <div>
        <h2 className="side-label">Would not break</h2>
        <ul>
          <li>SHA-256 hashes</li>
          <li>Proof of work</li>
          <li>Recovery words</li>
        </ul>
        <p className="two-sides-why">Grover’s algorithm only speeds up a search by a square root.</p>
      </div>
    </div>
  );
}

export function WhyPage() {
  return (
    <Page
      path="/why"
      lede="A large enough quantum computer would break the signatures that guard most coins today. It would not break everything, and nobody knows when, or whether, one will exist."
      aside={<TwoSides />}
    >
      <Section id="what-breaks" title="What a quantum computer would break">
        <p>
          Shor’s algorithm, run on a large, error-corrected quantum computer, recovers a private key from its public
          key for the schemes in wide use: ECDSA and Schnorr signatures on elliptic curves, RSA, and elliptic-curve
          Diffie-Hellman key exchange. Most coins in use today are signed with one of these.
        </p>
        <p>On a chain signed with those schemes, a capable attacker could spend two kinds of coin.</p>
        <ul>
          <li>Any coin whose public key is already visible, at an address that was reused or spent from before.</li>
          <li>
            Any coin at the moment its owner spends it, while the transaction, and with it the public key, waits to be
            mined.
          </li>
        </ul>
        <p>The second case is why hiding keys behind hashes is not enough on its own. Every coin shows its key when it moves.</p>
      </Section>

      <Section id="what-does-not" title="What it would not break">
        <ul>
          <li>
            <strong>Hash functions.</strong> Grover’s algorithm speeds up a search by a square root. A 256-bit SHA-256
            output keeps about 128-bit security against finding a preimage, which is what addresses, transaction ids
            and merkle trees rely on.
          </li>
          <li>
            <strong>Proof of work.</strong> A quadratic speed-up in mining would be a change in hash rate, and the
            difficulty adjustment absorbs it.
          </li>
          <li>
            <strong>Recovery words.</strong> 24 words carry 256 bits of entropy, which leaves 128 bits against
            Grover’s search.
          </li>
        </ul>
      </Section>

      <Section id="when" title="When: nobody knows">
        <p>
          Whether a quantum computer large enough to run Shor’s algorithm against these curves will be built, and when,
          is uncertain. Published estimates differ widely.
        </p>
        <p>
          Two things do not depend on the date. Changing the signature scheme of a chain in use needs every holder to
          move their coins, while a new chain can choose its scheme from the start. And traffic recorded today can be
          decrypted later by whoever builds such a machine (“harvest now, decrypt later”). That is why Lataris also
          encrypts its peer connections with a post-quantum key exchange.
        </p>
      </Section>

      <Section id="what-lataris-does" title="What Lataris does about it">
        <ul>
          <li>
            Every spend is signed with <strong>ML-DSA-65</strong>, NIST’s primary standardised post-quantum signature
            (FIPS 204), at security category 3. It is designed to resist known quantum attacks on signatures.
          </li>
          <li>Public keys stay behind a 256-bit hash until a coin is spent.</li>
          <li>
            Peer connections use a hybrid key exchange, ML-KEM-768 together with X25519. The session keys stay secret
            while either holds.
          </li>
          <li>Outputs carry a version number, so a new signature scheme can be added later by a soft fork.</li>
          <li>
            For a break of ML-DSA itself there are two fallbacks: hash-based SLH-DSA and hybrid outputs, which run on
            regtest, and a drafted hash-preimage rescue rule. See <Link to="/cryptography">Cryptography</Link>.
          </li>
        </ul>
      </Section>

      <Section id="limits" title="The limits">
        <Note tone="warn">
          <p>
            Post-quantum signatures are not a guarantee. ML-DSA is far younger than ECDSA. Its security rests on the
            hardness of lattice problems (Module-LWE and Module-SIS), which may yet be attacked by quantum or classical
            means.
          </p>
        </Note>
        <p>
          Post-quantum signatures also cost space. A public key is {formatNumber(ENCODING.mldsaPublicKeyBytes)} bytes
          and a signature {formatNumber(ENCODING.mldsaSignatureBytes)} bytes, so a simple payment takes{" "}
          {formatNumber(PAYMENT.baseBytes + PAYMENT.witnessBytes)} bytes. See{" "}
          <Link to="/monetary-policy#fees">what a payment weighs and pays</Link>.
        </p>
        <More doc="threatModel">The threat model</More>
      </Section>
    </Page>
  );
}

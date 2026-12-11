import { type Column, formatCoins, formatNumber, Table } from "@ltr/ui-kit";
import type { CSSProperties, ReactNode } from "react";
import { Link } from "react-router";
import { LocksDrawing } from "../drawings";
import { usePageTitle } from "../components";
import { EXPLORER_URL } from "../links";
import { MAIN, totalSupply, yearsFor } from "../monetary";
import { route } from "../routes";
import { HomeWall } from "./HomeWall";
import boxPlateUrl from "../../assets/plates/box-plate.webp";
import doorsLowerUrl from "../../assets/plates/doors-lower.webp";
import hingeStripUrl from "../../assets/plates/hinge-strip.webp";
import seamUrl from "../../assets/plates/seam.webp";
import steelTextureUrl from "../../assets/plates/steel-texture.webp";
import "./home.css";

interface RuleRow {
  what: string;
  lataris: ReactNode;
}

const RULES: RuleRow[] = [
  { what: "Ledger", lataris: "Unspent transaction outputs (UTXO)" },
  { what: "Proof of work", lataris: "Double SHA-256 of a 120-byte block header" },
  { what: "Which chain wins", lataris: "The valid chain with the most work. A tie goes to the chain seen first." },
  {
    what: "Supply",
    lataris: `At most ${formatCoins(totalSupply())} LTR, halving about every ${Math.round(yearsFor(MAIN.halvingInterval))} years`,
  },
  { what: "Signatures", lataris: "ML-DSA-65 (NIST FIPS 204)" },
  {
    what: "Spending conditions",
    lataris: "Typed, versioned outputs for a single key, M-of-N multisig or data. Time locks are fields of the transaction.",
  },
  { what: "Difficulty", lataris: "ASERT, adjusted at every block" },
  { what: "Block interval", lataris: "1 minute (target)" },
  { what: "Peer connections", lataris: "Encrypted with ML-KEM-768 and X25519 together" },
];

const RULE_COLUMNS: Column<RuleRow>[] = [
  { header: "What", cell: (r) => r.what, rowHeader: true },
  { header: "Lataris", cell: (r) => r.lataris },
];

/** A box of the wall below the first screen, cut like the doors above it: its number engraved on the door
 * frame at the top left (as the first screen's doors carry theirs), the hinge strip down its right edge
 * and the seam below it (raster, from the doors plate), and its contents on one inner plate (the raster
 * 9-slice of the open box's plate: recessed frame, four corner screws). The numbers continue the wall's
 * sequence (1027 to 1038 are the doors of the first screen). */
function Box({ id, n, title, children, className }: { id: string; n: number; title: string; children: ReactNode; className?: string }) {
  return (
    <section className={className ? `hb ${className}` : "hb"} aria-labelledby={`${id}-h`} id={id}>
      <span className="hb-number" aria-hidden="true">
        {n}
      </span>
      <div className="hb-plate">
        <h2 id={`${id}-h`} className="hb-title">
          {title}
        </h2>
        {children}
      </div>
    </section>
  );
}

/** A link to a page of the site, or to an address outside it (the explorer). */
function To({ to, children }: { to: string; children: ReactNode }) {
  return to.startsWith("/") ? <Link to={to}>{children}</Link> : <a href={to}>{children}</a>;
}

/** The programs, one closed door each: its name plate and one line, linked to its page where it has one. */
const BUILT: { name: string; text: ReactNode }[] = [
  {
    name: "Node",
    text: (
      <>
        A full node that checks every rule and relays blocks over encrypted connections. See{" "}
        <Link to="/run-a-node">Run a node</Link>.
      </>
    ),
  },
  {
    name: "Wallet",
    text: (
      <>
        A wallet service on your own computer, with a web wallet and a command line. See{" "}
        <Link to="/wallets">Wallets</Link>.
      </>
    ),
  },
  {
    name: "Desktop app",
    text: (
      <>
        Runs a node and the wallet together on Windows, macOS and Linux. <Link to="/download">Download it</Link>.
      </>
    ),
  },
  {
    name: "Explorer",
    text: (
      <>
        Blocks, payments, addresses, the mempool and the supply. <To to={EXPLORER_URL}>Open the explorer</To>.
      </>
    ),
  },
  {
    name: "Miner",
    text: (
      <>
        Mines on CPUs and GPUs, solo or through a pool. See <Link to="/mining">Mining</Link>.
      </>
    ),
  },
  {
    name: "Point of sale",
    text: (
      <>
        A till for a shop counter: it asks for a payment and shows when it is paid. Built on the{" "}
        <Link to="/developers#sdks">TypeScript SDK</Link>.
      </>
    ),
  },
];

/** The wall below the first screen: its plates as custom properties for home.css. */
const BELOW_PLATES = {
  "--below-steel": `url(${steelTextureUrl})`,
  "--below-box-plate": `url(${boxPlateUrl})`,
  "--below-hinge": `url(${hingeStripUrl})`,
  "--below-seam": `url(${seamUrl})`,
  "--below-doors-lower": `url(${doorsLowerUrl})`,
} as CSSProperties;

export function HomePage() {
  const r = route("/");
  usePageTitle(r.title);
  return (
    <article className="home">
      <HomeWall h1={r.h1} />

      <div className="home-wall-below" style={BELOW_PLATES}>
        {/* The rest of doors 1035 to 1038, whose tops close the first screen. */}
        <div className="hb-rest" aria-hidden="true" />

        <Box id="two-locks" n={1039} title="Two locks on every coin">
          <p className="hb-lead">
            A coin is not guarded by a signature alone. A standard output stores a 32-byte hash of its owner’s public
            key, never the key itself.
          </p>
          <div className="hb-locks">
            <LocksDrawing />
            <ol className="hb-lock-list">
              <li className="hb-lock">
                <h3>A hash</h3>
                <p>
                  The output holds a hash of the public key. Until the coin is spent, the key is not on the chain. A
                  quantum attack on signatures needs the public key, so an attacker has only a 256-bit hash to work from.
                </p>
              </li>
              <li className="hb-lock">
                <h3>A post-quantum signature</h3>
                <p>
                  To spend it, the owner reveals the {formatNumber(1952)}-byte ML-DSA-65 public key behind the hash and
                  signs the transaction. The {formatNumber(3309)}-byte signature covers the network and every amount
                  spent.
                </p>
              </li>
            </ol>
          </div>
          <p className="hb-after">
            Spending reveals the key, so wallets use a fresh address for every payment. If ML-DSA itself ever fails,
            the drafted <Link to="/cryptography#rescue">rescue rule</Link> would let owners prove ownership a third
            way, through the secret behind their key.
          </p>
        </Box>

        <Box id="kept" n={1040} title="The rules">
          <Table caption="Lataris, rule by rule" captionHidden columns={RULE_COLUMNS} rows={RULES} rowKey={(x) => x.what} />
        </Box>

        <Box id="built" n={1041} title="The software">
          <p className="hb-lead">Every program follows the same numbered specification.</p>
          <dl className="hb-built">
            {BUILT.map((b) => (
              <div key={b.name} className="hb-built-row">
                <dt>{b.name}</dt>
                <dd>{b.text}</dd>
              </div>
            ))}
          </dl>
        </Box>

        <Box id="join" n={1042} title="Join the testnet" className="hb-close">
          <p className="hb-close-text">
            The public testnet runs the same software. Download the desktop app, get test coins from the faucet, and
            mine on your own computer.
          </p>
          <p className="hb-close-link-p">
            <Link className="hb-close-link" to="/testnet">
              Join the testnet
            </Link>
          </p>
        </Box>
      </div>
    </article>
  );
}

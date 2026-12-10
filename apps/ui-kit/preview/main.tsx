// The kit's living style guide: the mark, the tokens, the type and every component, in the scheme the
// system asks for, with both schemes side by side at the end. Not shipped.
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import "../src/styles.css";
import "./preview.css";
import {
  Amount,
  Announcer,
  Badge,
  BoxNumber,
  Card,
  type Column,
  CopyButton,
  Digits,
  EmptyState,
  ErrorMessage,
  Facts,
  Field,
  Figure,
  formatRange,
  Hash,
  Icon,
  type IconName,
  ICONS,
  KeyTagButton,
  Ledger,
  Loading,
  Logo,
  NamePlate,
  NetworkMark,
  Notice,
  Pager,
  Panel,
  Sheet,
  SkipLink,
  Status,
  Table,
  TableWrap,
  Time,
  VisuallyHidden,
  Work,
} from "../src/index";

const HASH = "7b4d2f06a1c95e3f541f7b48566f64954b4a5ccfa77d9f45d8245bd691c3e0a8";
const ADDRESS = "rlt1qhyb7x3k9w2m5n8p4r6t0v2y4z6a8c0e2g4j6l8n0q2";
const NOW = Math.floor(Date.now() / 1000);

interface Payment {
  txid: string;
  when: number;
  to: string;
  state: "done" | "pending";
  units: bigint;
}
const PAYMENTS: Payment[] = [
  { txid: HASH, when: NOW - 600, to: ADDRESS, state: "done", units: 125_000_000n },
  { txid: "0e11a7c4b3f2d1e0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a1b05d02b7f1", when: NOW - 7_200, to: ADDRESS, state: "pending", units: -4_950_000_157_11n },
  { txid: "a03f9d18e7c6b5a4f3e2d1c0b9a8f7e6d5c4b3a2f1e0d9c8b7a6f5e4c47e6b20", when: NOW - 3 * 86_400, to: ADDRESS, state: "done", units: -250_000_000n },
];
const PAY_COLUMNS: Column<Payment>[] = [
  { header: "Transaction", rowHeader: true, cell: (r) => <Hash value={r.txid} /> },
  { header: "When", cell: (r) => <Time unix={r.when} />, hideNarrow: true },
  { header: "To", cell: (r) => <Hash value={r.to} keep={6} />, hideNarrow: true },
  { header: "State", cell: (r) => <Status kind={r.state}>{r.state === "done" ? "Confirmed" : "Waiting"}</Status> },
  { header: "Amount", align: "end", cell: (r) => <Amount units={r.units} mode="ledger" signed /> },
];

interface Block {
  height: number;
  hash: string;
  txs: number;
  weight: number;
  time: number;
}
const BLOCKS: Block[] = [
  { height: 1_284_902, hash: HASH, txs: 9, weight: 1_549_006, time: NOW - 42 },
  { height: 1_284_901, hash: "0e11a7c4b3f2d1e0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a1b05d02b7f1", txs: 1, weight: 812, time: NOW - 101 },
  { height: 1_284_900, hash: "a03f9d18e7c6b5a4f3e2d1c0b9a8f7e6d5c4b3a2f1e0d9c8b7a6f5e4c47e6b20", txs: 266, weight: 1_598_410, time: NOW - 160 },
];
const BLOCK_COLUMNS: Column<Block>[] = [
  { header: "Height", rowHeader: true, cell: (b) => <Digits value={b.height} />, sort: "descending" },
  { header: "Block", cell: (b) => <Hash value={b.hash} /> },
  { header: "Mined", cell: (b) => <Time unix={b.time} />, hideNarrow: true },
  { header: "Transactions", align: "end", cell: (b) => <Digits value={b.txs} /> },
  { header: "Weight", align: "end", cell: (b) => <Digits value={b.weight} />, hideNarrow: true },
];
const FEES = [
  { band: "Next block", rate: "12.000", txs: 214, weight: 1_598_410, wait: "about 1 min" },
  { band: "Within 10 blocks", rate: "4.250", txs: 1_032, weight: 7_740_002, wait: "about 10 min" },
  { band: "Whenever", rate: "1.000", txs: 12_887, weight: 96_118_330, wait: "hours; it may be dropped" },
];

const SURFACES: [string, string][] = [
  ["c-ground", "The wall: the app's ground"],
  ["c-rail", "The header rail (with the grain)"],
  ["c-plate", "A raised plate: panels, secondary buttons"],
  ["c-plate-hi", "The name plate, notices, badges"],
  ["c-sheet", "The recessed sheet: inputs, tables"],
  ["c-seam", "Seams between plates"],
  ["c-outline", "Outlines that carry meaning (3:1)"],
];
const INKS: [string, string][] = [
  ["c-text", "Engraving ink"],
  ["c-text-2", "Secondary text"],
  ["c-red", "The key tag: the primary action only"],
  ["c-ok", "Done"],
  ["c-warn", "Waiting"],
  ["c-danger", "Failed, destructive"],
];

/** A swatch that prints the value the browser computed, so the guide never disagrees with the CSS. */
function Swatch({ token, role }: { token: string; role: string }) {
  const [value, setValue] = useState("");
  useEffect(() => {
    const probe = document.createElement("span");
    probe.style.color = `var(--${token})`;
    document.body.append(probe);
    const rgb = getComputedStyle(probe).color.match(/\d+/g)?.slice(0, 3).map(Number) ?? [];
    probe.remove();
    setValue(rgb.length === 3 ? `#${rgb.map((n) => n.toString(16).padStart(2, "0")).join("")}` : "");
  }, [token]);
  return (
    <li className="pv-swatch">
      <span className="pv-chip" style={{ background: `var(--${token})` }} />
      <span>
        <code>--{token}</code>
        <span className="pv-hex">{value}</span>
        <span className="pv-role">{role}</span>
      </span>
    </li>
  );
}

/** A wallet's overview, as the apps will draw it: the system at work before the parts. */
function InUse() {
  return (
    <div className="pv-inuse">
      <div className="pv-inuse-main">
        <NamePlate label="Available" units={495_000_015_711n} source="Confirmed by 14 blocks of network work." />
        <div className="actions">
          <KeyTagButton>Send</KeyTagButton>
          <button type="button" className="button-secondary">
            <Icon name="receive" size={18} /> Receive
          </button>
          <a className="button button-quiet" href="#components">
            Payment history
          </a>
        </div>
      </div>
      <Ledger
        label="Balance"
        rows={[
          { label: "Waiting", value: <Amount units={150_000_000} mode="ledger" /> },
          { label: "Maturing", value: <Amount units={495_000_000_000} mode="ledger" /> },
          { label: "Fee rate", value: "1.25 unit/vB" },
        ]}
        total={{ label: "Total", value: <Amount units={990_150_015_711n} mode="ledger" /> }}
      />
    </div>
  );
}

function Preview() {
  const [amount, setAmount] = useState("12.5");
  const bad = !/^\d+(\.\d{1,8})?$/.test(amount);
  return (
    <div className="shell">
      <SkipLink />
      <header className="topbar">
        <div className="topbar-inner">
          <a className="brand" href="#main">
            <Logo />
            <VisuallyHidden>Lataris</VisuallyHidden>
            <span className="brand-sub">ui-kit</span>
          </a>
          <NetworkMark network="regtest" />
          <nav className="nav" aria-label="Sections">
            <a href="#in-use" aria-current="page">
              In use
            </a>
            <a href="#mark">Mark</a>
            <a href="#colour">Colour</a>
            <a href="#type">Type</a>
            <a href="#components">Components</a>
            <a href="#icons">Icons</a>
            <a href="#schemes">Schemes</a>
          </nav>
        </div>
      </header>
      <main id="main" className="page pv-page" tabIndex={-1}>
        <div className="page-head">
          <h1>The Deposit Room</h1>
          <p className="lede measure">
            The shared kit of the six Lataris apps: brushed steel, engraved type, tabular figures, and one red key tag for the one
            thing to do next.
          </p>
        </div>

        <section id="in-use" aria-labelledby="in-use-h" className="pv-section">
          <h2 className="section-label" id="in-use-h">
            In use: a wallet overview
          </h2>
          <InUse />
          <Table caption="Recent payments" columns={PAY_COLUMNS} rows={PAYMENTS} rowKey={(r) => r.txid} reflow={false} />
        </section>

        <div className="pv-grid">
          <Card title="Mark" id="mark" number="01">
            <div className="pv-mark-row">
              <Logo size={40} />
              <Logo size={28} />
              <Logo size={20} />
            </div>
            <div className="pv-mark-row">
              {[16, 24, 32, 64].map((s) => (
                <Logo key={s} size={s} variant="mark" />
              ))}
              <span className="pv-red-mark">
                <Logo size={32} variant="mark" />
              </span>
              <Logo size={64} tone="full" />
            </div>
            <p className="hint measure">
              The box door: a steel plate with a keyhole whose slot turns into an L. Lockup, mark at 16 to 64 px, the mark in the key
              tag's red, the app icon. Generated by brand/tools/make_marks.py.
            </p>
          </Card>

          <Card title="Colour" id="colour" number="02">
            <ul className="pv-swatches">
              {SURFACES.map(([t, r]) => (
                <Swatch key={t} token={t} role={r} />
              ))}
            </ul>
            <ul className="pv-swatches">
              {INKS.map(([t, r]) => (
                <Swatch key={t} token={t} role={r} />
              ))}
            </ul>
          </Card>
        </div>

        <Card title="Type" id="type" number="03">
          <div className="pv-type">
            <Figure label="Display figure · Archivo 650, tabular" value={<Digits value={1_284_902} />} />
            <h1>h1 · Money that outlasts the machine.</h1>
            <h2>h2 · Your keys stay with you</h2>
            <h3>h3 · Signatures built on lattice mathematics</h3>
            <p className="lead measure">Lead · The first paragraph of a page, set larger.</p>
            <p className="measure">
              Body · Archivo at 16 px with a 62–72 character measure. Figures in running text are proportional; columns are tabular: 1 186
              blocks, 14 min, 20 978 394.727 LTR at most. “Curly quotes”, en dashes in ranges ({formatRange(1, 5)}) and an ellipsis…
            </p>
            <p>
              <small>Small · Notes, sources, table heads.</small>
            </p>
            <p className="label">Label · the name of a value, engraved</p>
            <p className="pv-boxnums">
              <BoxNumber value="1027" /> <BoxNumber value="1028" /> <BoxNumber value="01" />
              <span className="hint">Box numbers · Archivo Expanded, a panel's index</span>
            </p>
            <p>
              <code>Martian Mono · hashes, addresses, code · 0O 1lI 7b4d2f06 … 91c3e0a8</code>
            </p>
          </div>
        </Card>

        <h2 className="section-label" id="components">
          Components
        </h2>
        <div className="pv-grid">
          <Card title="Buttons" number="04">
            <div className="actions">
              <KeyTagButton>Open your wallet</KeyTagButton>
              <button type="button" className="button-secondary">
                Review
              </button>
              <button type="button" className="button-quiet">
                Cancel
              </button>
            </div>
            <div className="actions pv-gap">
              <button type="button" className="button-danger">
                Forget this wallet
              </button>
              <KeyTagButton disabled>Enter an amount</KeyTagButton>
              <button type="button" className="button-secondary" aria-busy="true">
                Sending…
              </button>
            </div>
            <p className="hint measure pv-gap">
              The key tag is the primary action, one per view. Secondary: a raised plate. Tertiary: an underlined link. Destructive:
              outlined in ink, danger words and glyph.
            </p>
          </Card>

          <Card title="Fields" number="05">
            <form className="form" onSubmit={(e) => e.preventDefault()}>
              <Field id="pv-amount" label="Amount (LTR)" hint="Up to 8 decimals." error={bad ? "Write the amount as digits, with up to 8 decimals." : null}>
                {(c) => <input {...c} type="text" inputMode="decimal" value={amount} onChange={(e) => setAmount(e.target.value)} />}
              </Field>
              <Field id="pv-to" label="Pay to" hint="A Lataris address, rlt1… on regtest.">
                {(c) => <input {...c} type="text" defaultValue={ADDRESS} spellCheck={false} className="mono" />}
              </Field>
              <Field id="pv-net" label="Fee">
                {(c) => (
                  <select {...c} defaultValue="normal">
                    <option value="fast">Next block</option>
                    <option value="normal">Within 10 blocks</option>
                    <option value="low">Whenever</option>
                  </select>
                )}
              </Field>
              <Field id="pv-memo" label="Note to yourself">
                {(c) => <textarea {...c} defaultValue="Rent, December." />}
              </Field>
              <fieldset>
                <legend>Speed</legend>
                <div className="choices">
                  <label className="choice">
                    <input type="radio" name="fee" defaultChecked />
                    <span>
                      Normal<small>about 10 min</small>
                    </span>
                  </label>
                  <label className="choice">
                    <input type="radio" name="fee" />
                    <span>
                      Low<small>about 1 h</small>
                    </span>
                  </label>
                </div>
              </fieldset>
              <label className="check">
                <input type="checkbox" defaultChecked /> <span>Ask before sending more than 100 LTR</span>
              </label>
              <Field id="pv-locked" label="Fee rate" hint="Disabled: a dashed outline, readable words.">
                {(c) => <input {...c} type="text" defaultValue="1.25 unit/vB" disabled />}
              </Field>
            </form>
          </Card>
        </div>

        <div className="pv-grid">
          <Card title="Name plates and figures" number="06">
            <div className="stack">
              <NamePlate as="h3" label="Block" value={<Digits value={1_284_902} />} source={<>Found <Time unix={NOW - 42} />.</>} />
              <NamePlate label="Amount due" units={1_250_000_000n} />
              <Figure label="Sent" units={-250_000_000n} source="An ink figure, off the plate: a negative amount takes a real minus." />
            </div>
          </Card>

          <Card title="Ledgers and facts" number="07">
            <Ledger
              rows={[
                { label: "Prose", value: <Amount units={1_250_000_000} /> },
                { label: "Ledger", value: <Amount units={495_000_015_711n} mode="ledger" /> },
                { label: "Received", value: <Amount units={150_000_000} signed /> },
                { label: "Sent", value: <Amount units={-25_000_000} signed /> },
                { label: "Height", value: <Digits value={1_284_902} /> },
                { label: "Block hash", value: <Hash value={HASH} copy /> },
                { label: "Difficulty", value: <Work hashes={18_000_000} sinceGenesis={1} />, sub: "difficulty 1.07288" },
                { label: "Size", value: "1.55 MB", sub: <><Digits value={1_549_006} /> bytes</> },
              ]}
              total={{ label: "Total", value: <Amount units={990_150_015_711n} mode="ledger" /> }}
            />
            <div className="pv-gap">
              <Facts
                items={[
                  { label: "Network", value: "Regtest" },
                  { label: "Signature", value: "ML-DSA-65, 3 309 bytes" },
                  { label: "Block time", value: "1 minute" },
                ]}
              />
            </div>
          </Card>
        </div>

        <Card title="Tables" number="08">
          <div className="stack">
            <Table caption="Latest blocks" columns={BLOCK_COLUMNS} rows={BLOCKS} rowKey={(b) => String(b.height)} reflow={false} />
            <div className="pv-narrow">
              <TableWrap caption="Fee bands">
                <table className="table table-keep pv-wide">
                  <caption>Fee bands</caption>
                  <thead>
                    <tr>
                      <th scope="col">Band</th>
                      <th scope="col" className="num">
                        Rate (unit/vB)
                      </th>
                      <th scope="col" className="num">
                        Transactions waiting
                      </th>
                      <th scope="col" className="num">
                        Weight waiting (WU)
                      </th>
                      <th scope="col">Expected wait at this rate</th>
                    </tr>
                  </thead>
                  <tbody>
                    {FEES.map((f) => (
                      <tr key={f.band}>
                        <th scope="row">{f.band}</th>
                        <td className="num">{f.rate}</td>
                        <td className="num">
                          <Digits value={f.txs} />
                        </td>
                        <td className="num">
                          <Digits value={f.weight} />
                        </td>
                        <td>{f.wait}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </TableWrap>
              <p className="hint">A table wider than its column scrolls as a named region, with the cue under its edge.</p>
            </div>
            <Pager
              label="Blocks"
              position="1 284 900 – 1 284 902"
              prev={null}
              next="#components"
              renderLink={(to, text, rel) => (
                <a href={to} rel={rel}>
                  {text}
                </a>
              )}
            />
          </div>
        </Card>

        <div className="pv-grid">
          <Card title="Status and notices" number="09">
            <p className="actions">
              <Status kind="done">Confirmed</Status>
              <Status kind="pending">Waiting for a block</Status>
              <Status kind="failed">Rejected</Status>
            </p>
            <p className="actions">
              <Badge tone="ok">Synced</Badge>
              <Badge tone="warn">Catching up</Badge>
              <Badge tone="danger">Stopped</Badge>
              <Badge tone="muted">Idle</Badge>
              <span>
                <span className="live-dot on" aria-hidden="true" />
                Live
              </span>
            </p>
            <div className="stack">
              <Notice reviewed="7 December 2026" dateTime="2026-12-07" reviewedLabel="Last checked">
                Your recovery words are written down.
              </Notice>
              <div className="notice notice-warn">
                <p>The node is 12 blocks behind. Balances may change as it catches up.</p>
              </div>
              <ErrorMessage title="The node did not answer within 10 s." detail="It may still be starting; try again in a minute." />
            </div>
          </Card>

          <Card
            title="States"
            number="10"
            actions={
              <>
                <a href="#components">All payments</a>
                <CopyButton text={HASH} label="Copy the hash" />
              </>
            }
          >
            <div className="stack">
              <Loading what="the chain" />
              <EmptyState action={<a className="button button-quiet" href="#components">Open the Receive page</a>}>
                No payments yet. Your first receiving address is on the Receive page.
              </EmptyState>
              <p>
                A hash inside a link carries the link’s underline:{" "}
                <a href="#components">
                  <Hash value={HASH} />
                </a>
              </p>
              <p className="pv-hash-full">
                Full address, by 4: <Hash value={ADDRESS} full group={4} copy />
              </p>
              <ol className="words" aria-label="Recovery words (sample)">
                {["steel", "harbour", "quiet", "orbit", "lantern", "maple"].map((w) => (
                  <li key={w}>{w}</li>
                ))}
              </ol>
              <details className="pv-details">
                <summary>
                  How the fee is set <Icon name="disclosure" size={20} />
                </summary>
                <p className="measure">The wallet asks the node for the rate that would have been enough in the last six blocks.</p>
              </details>
            </div>
          </Card>
        </div>

        <Card title="Icons" id="icons" number="11">
          <ul className="pv-icons">
            {(Object.keys(ICONS) as IconName[]).map((n) => (
              <li key={n}>
                <span className="pv-icon-sizes">
                  <Icon name={n} size={16} />
                  <Icon name={n} size={24} />
                  <Icon name={n} size={40} />
                </span>
                <code>{n}</code>
              </li>
            ))}
          </ul>
          <p className="hint">2 px strokes on a 24 px grid, square caps, mitred joins. Generated by brand/tools/make_icons.py.</p>
        </Card>

        <section id="schemes" aria-labelledby="schemes-h" className="pv-section">
          <h2 className="section-label" id="schemes-h">
            Both schemes: steel and blackened steel
          </h2>
          <div className="pv-schemes">
            {(["scheme-light", "scheme-dark"] as const).map((s) => (
              <div key={s} className={`${s} pv-scheme`}>
                <Panel number={s === "scheme-light" ? "12" : "13"}>
                  <div className="stack">
                    <NamePlate label="Balance" units={2_097_839_472_700n} />
                    <Field id={`pv-${s}-amount`} label="Amount (LTR)" hint="Up to 8 decimals.">
                      {(c) => <input {...c} type="text" inputMode="decimal" defaultValue="250" />}
                    </Field>
                    <div className="actions">
                      <KeyTagButton>Send</KeyTagButton>
                      <button type="button" className="button-secondary">
                        Review
                      </button>
                      <Status kind="done">Confirmed</Status>
                    </div>
                    <Sheet>
                      <Ledger
                        rows={[
                          { label: "Block time", value: "1 minute" },
                          { label: "Signature", value: "3 309 bytes" },
                        ]}
                      />
                    </Sheet>
                  </div>
                </Panel>
              </div>
            ))}
          </div>
        </section>
      </main>
      <footer className="footer">
        <div className="footer-inner">
          <span>Lataris ui-kit · the living style guide</span>
          <span>apps/ui-kit/preview</span>
        </div>
      </footer>
    </div>
  );
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <Announcer>
        <Preview />
      </Announcer>
    </StrictMode>,
  );
}

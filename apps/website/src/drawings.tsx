// Drawings the pages share: each draws figures to scale as engraved line work on steel, in ink and seams
// only: a bar is a slot cut into the plate, filled in ink (what is on the chain, what varies) or outlined in
// ink (the rest). Its text carries every value, so the bars themselves are decorative.

import { Digits } from "@ltr/ui-kit";
import type { ReactNode } from "react";
import { ENCODING, ratioX10000 } from "./economics";
import { type SiteKey, useI18n } from "./i18n/use";
import type { Era } from "./monetary";

/** A catalogue sentence with `node` drawn where its `{n}` placeholder stands (a number the kit draws). */
function around(text: (n: string) => string, node: ReactNode): ReactNode {
  const [before = "", after = ""] = text("\u0000").split("\u0000");
  return (
    <>
      {before}
      {node}
      {after}
    </>
  );
}

/** A size in bytes, its digits grouped by the kit. */
export function Bytes({ n }: { n: number }) {
  const x = useI18n();
  return around((v) => x.t("draw.bytes", { n: v }), <Digits value={n} />);
}

/**
 * The two locks, drawn to scale: what the output holds until the coin is spent (a 32-byte hash, filled in
 * ink) beside what the owner reveals to spend it (the public key that hashes to it, and the signature,
 * outlined). The text carries every value, so the bars are decorative.
 */
export function LocksDrawing() {
  const x = useI18n();
  const max = ENCODING.mldsaSignatureBytes;
  const bar = (n: number, solid = false) => (
    <span className="bytes-bar" aria-hidden="true">
      <span className={solid ? "bytes-fill solid" : "bytes-fill"} style={{ width: `${(n / max) * 100}%` }} />
    </span>
  );
  return (
    <figure className="bytes" aria-labelledby="bytes-cap">
      <figcaption id="bytes-cap" className="label">
        {x.t("draw.locks.caption")}
      </figcaption>
      <p className="bytes-head bytes-r2">{x.t("draw.locks.until")}</p>
      <p className="bytes-row bytes-r3">
        {bar(ENCODING.p2pqhProgramBytes, true)}
        <span className="bytes-name">{x.t("draw.locks.output")}</span>
        <span className="bytes-n">
          <Bytes n={ENCODING.p2pqhProgramBytes} />
        </span>
      </p>
      {/* The key hashes to the output's hash: a bracket from the key's bar up into the hash's. */}
      <span className="bytes-connector" aria-hidden="true" />
      <p className="bytes-link bytes-r4">
        <code>TaggedHash("LTR/p2pqh", public key)</code>
      </p>
      <p className="bytes-head bytes-r5">{x.t("draw.locks.reveals")}</p>
      <p className="bytes-row bytes-r6">
        {bar(ENCODING.mldsaPublicKeyBytes)}
        <span className="bytes-name">{x.t("draw.locks.key")}</span>
        <span className="bytes-n">
          <Bytes n={ENCODING.mldsaPublicKeyBytes} />
        </span>
      </p>
      <p className="bytes-row bytes-r7">
        {bar(ENCODING.mldsaSignatureBytes)}
        <span className="bytes-name">{x.t("draw.locks.signature")}</span>
        <span className="bytes-n">
          <Bytes n={ENCODING.mldsaSignatureBytes} />
        </span>
      </p>
    </figure>
  );
}


/** The block header's fields in order, with their sizes in bytes (SPEC §6, "BlockHeader (120 bytes)"). */
export const HEADER_FIELDS: readonly { name: string; bytes: number; what: SiteKey; varies?: boolean }[] = [
  { name: "version", bytes: 4, what: "draw.header.version" },
  { name: "prev_hash", bytes: 32, what: "draw.header.prev_hash" },
  { name: "merkle_root", bytes: 32, what: "draw.header.merkle_root" },
  { name: "witness_root", bytes: 32, what: "draw.header.witness_root" },
  { name: "time", bytes: 8, what: "draw.header.time", varies: true },
  { name: "bits", bytes: 4, what: "draw.header.bits" },
  { name: "nonce", bytes: 8, what: "draw.header.nonce", varies: true },
];

/**
 * The 120-byte header drawn to scale: one slot, a cell per field as wide as its bytes, outlined in ink;
 * the fields a miner varies while searching (time and nonce) are filled. Under it, the same fields as a
 * ruled list, each by the number its cell carries, which is what a reader and a screen reader read.
 */
export function HeaderDrawing() {
  const x = useI18n();
  const total = HEADER_FIELDS.reduce((n, f) => n + f.bytes, 0);
  let offset = 0;
  const rows = HEADER_FIELDS.map((f) => {
    const r = { ...f, from: offset, to: offset + f.bytes - 1 };
    offset += f.bytes;
    return r;
  });
  return (
    <figure className="header-drawing wide" aria-labelledby="header-cap">
      <figcaption id="header-cap" className="label">
        {around((v) => x.t("draw.header.caption", { n: v }), <Digits value={total} />)}
      </figcaption>
      <div className="header-bar" aria-hidden="true">
        {rows.map((f, i) => (
          <span
            key={f.name}
            className={f.varies ? "header-cell solid" : "header-cell"}
            style={{ flexGrow: f.bytes }}
            data-n={i + 1}
          />
        ))}
      </div>
      <ol className="header-fields">
        {rows.map((f, i) => (
          <li key={f.name}>
            <span className="header-n box-number" aria-hidden="true">
              {i + 1}
            </span>
            <code>{f.name}</code>
            <span className="header-what">{x.t(f.what)}</span>
            <span className="header-bytes">
              <Bytes n={f.bytes} />
            </span>
          </li>
        ))}
      </ol>
      <p className="header-source">
        {x.t("draw.header.source")}
      </p>
    </figure>
  );
}

/**
 * The supply, era by era, drawn to scale: a stepped line in ink of what has been issued by the end of each
 * era (height 0 and the launch's free blocks issue nothing), over a field cut to the sheet's colour, against
 * the ceiling as a dashed line. The steps flatten as the halvings take hold. The figcaption's sentence
 * carries the values; the era table on the page carries every one.
 */
export function SupplyDrawing({ eras, total, free, yearsPerEra }: { eras: Era[]; total: bigint; free: bigint; yearsPerEra: number }) {
  const t = useI18n();
  const W = 640;
  const H = 200;
  const pad = { l: 52, r: 12, t: 12, b: 30 };
  const cum: bigint[] = [];
  let sum = 0n;
  for (const e of eras) {
    const blocks = e.lastHeight - e.firstHeight + 1n - (e.index === 0 ? free : 0n);
    sum += blocks * e.subsidy;
    cum.push(sum);
  }
  const n = eras.length;
  const x = (i: number) => pad.l + ((W - pad.l - pad.r) * i) / n;
  const y = (v: bigint) => pad.t + (H - pad.t - pad.b) * (1 - Number((v * 10_000n) / total) / 10_000);
  let d = `M${x(0)} ${y(0n)}`;
  cum.forEach((v, i) => {
    d += `L${x(i + 1).toFixed(1)} ${y(v).toFixed(1)}`;
  });
  const area = `${d}L${x(n)} ${y(0n)}Z`;
  const half = cum[0] ?? 0n;
  // As the Economics page gives them: hundredths of a per cent, rounded half up.
  const pct = (v: bigint) => t.dec(Number(ratioX10000(v, total)) / 100, 2);
  const ticks = [0, 4, 8, 16, n].filter((t, i, a) => t <= n && a.indexOf(t) === i);
  return (
    <figure className="supply-drawing wide" aria-labelledby="supply-cap">
      <figcaption id="supply-cap">
        <span className="label">{t.t("draw.supply.label")}</span>
        <span className="supply-sentence">
          {t.t("draw.supply.sentence", {
            first: pct(half),
            years: t.n(Math.round(yearsPerEra)),
            second: pct(cum[1] ?? 0n),
            fourth: pct(cum[3] ?? 0n),
            rest: t.n(n - 4),
          })}
        </span>
      </figcaption>
      <svg viewBox={`0 0 ${W} ${H}`} width="100%" role="presentation" aria-hidden="true" focusable="false" preserveAspectRatio="xMinYMin meet">
        <line className="supply-cap-line" x1={pad.l} x2={W - pad.r} y1={y(total)} y2={y(total)} />
        <path className="supply-area" d={area} />
        <path className="supply-line" d={d} />
        <line className="supply-axis" x1={pad.l} x2={W - pad.r} y1={y(0n)} y2={y(0n)} />
        {[0, 50, 100].map((p) => (
          <text key={p} className="supply-tick" x={pad.l - 8} y={y((total * BigInt(p)) / 100n) + 4} textAnchor="end">
            {t.t("draw.supply.tick.pct", { p: t.n(p) })}
          </text>
        ))}
        {ticks.map((tick) => (
          <text key={tick} className="supply-tick" x={x(tick)} y={H - 8} textAnchor={tick === n ? "end" : "middle"}>
            {tick === 0 ? t.t("draw.supply.tick.launch") : t.t("draw.supply.tick.years", { years: t.n(Math.round(tick * yearsPerEra)) })}
          </text>
        ))}
      </svg>
    </figure>
  );
}

/**
 * Keys and signatures to scale, drawn as the two locks are: what a spend carries for each signature
 * scheme the chain knows, against the 32-byte hash the output holds (filled). One scale for every bar (the
 * largest, SLH-DSA's signature, is the full width), so the difference reads at a glance.
 */
export function SizesDrawing({ slhSignatureBytes }: { slhSignatureBytes: number }) {
  const x = useI18n();
  const max = slhSignatureBytes;
  const rows: { name: SiteKey; n: number; solid?: boolean }[] = [
    { name: "draw.locks.output", n: ENCODING.p2pqhProgramBytes, solid: true },
    { name: "draw.sizes.mldsa_key", n: ENCODING.mldsaPublicKeyBytes },
    { name: "draw.sizes.mldsa_sig", n: ENCODING.mldsaSignatureBytes },
    { name: "draw.sizes.slh_key", n: 32 },
    { name: "draw.sizes.slh_sig", n: slhSignatureBytes },
  ];
  return (
    <figure className="bytes sizes" aria-labelledby="sizes-cap">
      <figcaption id="sizes-cap" className="label">
        {x.t("draw.sizes.caption")}
      </figcaption>
      {rows.map((r) => (
        <p className="bytes-row" key={r.name}>
          <span className="bytes-bar" aria-hidden="true">
            <span className={r.solid ? "bytes-fill solid" : "bytes-fill"} style={{ width: `${(r.n / max) * 100}%` }} />
          </span>
          <span className="bytes-name">{x.t(r.name)}</span>
          <span className="bytes-n">
            <Bytes n={r.n} />
          </span>
        </p>
      ))}
    </figure>
  );
}

/** The leading figure of a measured rate ("80.39 MH/s (6.69 MH/s per thread)" → 80.39), for the bar only. */
function leadingFigure(rate: string): number {
  const n = Number.parseFloat(rate);
  return Number.isFinite(n) ? n : 0;
}

/**
 * The measured hash rates to scale, drawn as the two locks are: one bar per row of the table beside it,
 * the GPUs filled. Every rate is the table's own text; the bars are decorative.
 */
export function RatesDrawing({ rates }: { rates: readonly { device: string; rate: string; command: string }[] }) {
  const x = useI18n();
  const max = Math.max(...rates.map((r) => leadingFigure(r.rate)));
  return (
    <figure className="bytes sizes" aria-labelledby="rates-cap">
      <figcaption id="rates-cap" className="label">
        {x.t("draw.rates.caption")}
      </figcaption>
      {rates.map((r) => (
        <p className="bytes-row" key={r.device}>
          <span className="bytes-bar" aria-hidden="true">
            <span
              className={r.command.includes("gpu") ? "bytes-fill solid" : "bytes-fill"}
              style={{ width: `${(leadingFigure(r.rate) / max) * 100}%` }}
            />
          </span>
          <span className="bytes-name">{r.device}</span>
          <span className="bytes-n">{r.rate.split(" (")[0]}</span>
        </p>
      ))}
    </figure>
  );
}

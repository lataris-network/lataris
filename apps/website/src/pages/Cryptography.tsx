import { type Column, Digits, Table } from "@ltr/ui-kit";
import { Block, More, Note, Page, Section } from "../components";
import { BENCH_MACHINE, RAW_VERIFY, WORST_CASE, type WorstCase } from "../facts";
import { SizesDrawing } from "../drawings";
import { MAIN } from "../monetary";
import { type I18n, useI18n } from "../i18n/use";

const ASSETS = ["spend", "unspent", "tx", "agreement", "traffic", "pinned", "wallet", "words", "pow", "break"] as const;
type Asset = (typeof ASSETS)[number];

function columns(x: I18n): Column<Asset>[] {
  return [
    { header: x.t("crypto.assurance.col.asset"), cell: (a) => x.t(`crypto.assurance.${a}.asset`), rowHeader: true },
    { header: x.t("crypto.assurance.col.threat"), cell: (a) => x.t(`crypto.assurance.${a}.threat`) },
    { header: x.t("crypto.assurance.col.protection"), cell: (a) => x.rich(`crypto.assurance.${a}.protection`) },
    { header: x.t("crypto.assurance.col.assumption"), cell: (a) => x.t(`crypto.assurance.${a}.assumption`) },
    { header: x.t("crypto.assurance.col.risk"), cell: (a) => x.t(`crypto.assurance.${a}.risk`) },
  ];
}

interface Primitive {
  name: string;
  use: string;
  sizes: string;
}

function primitives(x: I18n): Primitive[] {
  return [
    {
      name: "ML-DSA-65 (FIPS 204)",
      use: x.t("crypto.primitives.mldsa.use"),
      sizes: x.t("crypto.primitives.mldsa.sizes", { key: x.n(1952), signature: x.n(3309) }),
    },
    {
      name: "SLH-DSA-SHA2-128s (FIPS 205)",
      use: x.t("crypto.primitives.slhdsa.use"),
      sizes: x.t("crypto.primitives.slhdsa.sizes", { signature: x.n(7856) }),
    },
    {
      name: "ML-KEM-768",
      use: x.t("crypto.primitives.mlkem.use"),
      sizes: x.t("crypto.primitives.mlkem.sizes", { key: x.n(1184), ciphertext: x.n(1088) }),
    },
    { name: "RandomX", use: x.t("crypto.primitives.randomx.use"), sizes: x.t("crypto.primitives.randomx.sizes") },
    { name: x.t("crypto.primitives.tagged"), use: x.t("crypto.primitives.sha.use"), sizes: "32 B" },
    { name: "HMAC-SHA512, BIP39", use: x.t("crypto.primitives.hmac.use"), sizes: x.t("crypto.primitives.hmac.sizes") },
    { name: "Argon2id, XChaCha20-Poly1305", use: x.t("crypto.primitives.argon.use"), sizes: x.t("crypto.primitives.argon.sizes") },
    { name: "HKDF-SHA256, ChaCha20-Poly1305", use: x.t("crypto.primitives.hkdf.use"), sizes: x.t("crypto.primitives.hkdf.sizes") },
  ];
}

function primitiveColumns(x: I18n): Column<Primitive>[] {
  return [
    { header: x.t("crypto.primitives.col.name"), cell: (p) => p.name, rowHeader: true },
    { header: x.t("crypto.primitives.col.use"), cell: (p) => p.use },
    { header: x.t("crypto.primitives.col.sizes"), cell: (p) => p.sizes },
  ];
}

/** A time in milliseconds or microseconds from facts.ts (a one-decimal string), in the reader's language. */
function ms(x: I18n, value: string): string {
  return x.dec(Number(value), 1);
}

function benchColumns(x: I18n): Column<WorstCase>[] {
  return [
    { header: x.t("crypto.bench.col.block"), cell: (r) => r.label, rowHeader: true },
    // Right-aligned where the head is one or two words: the kit sets a numeric column's head on one line
    // (.num, white-space: nowrap), and the long heads below would push the table past a 1280 px page.
    { header: x.t("crypto.bench.col.weight"), cell: (r) => <Digits value={r.weight} />, align: "end" },
    { header: x.t("crypto.bench.col.signatures"), cell: (r) => `${x.n(r.mlDsa)}, ${x.n(r.slhDsa)}` },
    { header: x.t("crypto.bench.col.cold"), cell: (r) => ms(x, r.cold), align: "end" },
    { header: x.t("crypto.bench.col.cores"), cell: (r) => ms(x, r.allCores) },
    { header: x.t("crypto.bench.col.soft"), cell: (r) => ms(x, r.softCold) },
    { header: x.t("crypto.bench.col.warm"), cell: (r) => ms(x, r.warm) },
  ];
}

/** The output versions compared, one per line. The gaps between the columns are as they were in English. */
function outputsBlock(x: I18n): string {
  const kwu = (v: number) => x.t("crypto.slh.block.weight", { kwu: x.dec(v, 1) });
  return [
    `0x03  P2SLH   ${x.t("crypto.slh.block.p2slh", { signature: x.n(7856) })}    ${kwu(7.9)}`,
    `0x04  ${x.t("crypto.slh.block.hybrid").padEnd(6)}  ${x.t("crypto.slh.block.both")}      ${kwu(13.2)}`,
    `0x01  P2PQH   ${x.t("crypto.slh.block.p2pqh")}    ${kwu(5.3)}`,
  ].join("\n");
}

function slowest(key: "cold" | "softCold"): WorstCase {
  return WORST_CASE.reduce((a, b) => (Number(b[key]) > Number(a[key]) ? b : a));
}
const maxCold = () => slowest("cold");
const maxSoft = () => slowest("softCold");

export function CryptographyPage() {
  const x = useI18n();
  return (
    <Page path="/cryptography" aside={<SizesDrawing slhSignatureBytes={7856} />} lede={x.t("crypto.lede")}>
      <Section id="assurance" title={x.t("crypto.assurance.title")}>
        <div className="stacked stacked-wide">
          <Table caption={x.t("crypto.assurance.caption")} columns={columns(x)} rows={[...ASSETS]} rowKey={(a) => a} />
        </div>
        <More doc="threatModel">{x.t("crypto.assurance.more")}</More>
      </Section>

      <Section id="primitives" title={x.t("crypto.primitives.title")}>
        <div className="stacked">
          <Table
            caption={x.t("crypto.primitives.caption")}
            columns={primitiveColumns(x)}
            rows={primitives(x)}
            rowKey={(p) => p.name}
          />
        </div>
        <p>{x.t("crypto.primitives.library")}</p>
      </Section>

      <Section id="rescue" title={x.t("crypto.rescue.title")}>
        <Note tone="warn">
          <p>{x.rich("crypto.rescue.warn")}</p>
        </Note>
        <p>{x.rich("crypto.rescue.p1")}</p>
        <p>{x.t("crypto.rescue.steps")}</p>
        <ol>
          <li>{x.rich("crypto.rescue.commit")}</li>
          <li>{x.rich("crypto.rescue.wait", { blocks: x.n(1440) })}</li>
          <li>{x.rich("crypto.rescue.reveal")}</li>
        </ol>
        <p>{x.t("crypto.rescue.frozen")}</p>
        <p>{x.t("crypto.rescue.every")}</p>
        <More doc="rescue">{x.t("crypto.rescue.more")}</More>
      </Section>

      <Section id="slh-dsa" title={x.t("crypto.slh.title")}>
        <p>{x.rich("crypto.slh.p1")}</p>
        <Block wide>{outputsBlock(x)}</Block>
        <p>{x.t("crypto.slh.p2")}</p>
      </Section>

      <Section id="benchmarks" title={x.t("crypto.bench.title")}>
        <p>{x.t("crypto.bench.p1", { weight: x.n(MAIN.maxBlockWeight) })}</p>
        <div className="stacked">
          <Table
            caption={x.t("crypto.bench.caption", { date: BENCH_MACHINE.date })}
            columns={benchColumns(x)}
            rows={[...WORST_CASE]}
            rowKey={(r) => r.label}
          />
        </div>
        <ul>
          <li>
            {x.t("crypto.bench.slowest", {
              cold: ms(x, maxCold().cold),
              label: maxCold().label,
              soft: ms(x, maxSoft().softCold),
              softLabel: maxSoft().label,
            })}
          </li>
          <li>
            {x.t("crypto.bench.raw", {
              mldsa: ms(x, RAW_VERIFY.mlDsa.sha),
              slhSha: ms(x, RAW_VERIFY.slhDsa.sha),
              slhSoft: ms(x, RAW_VERIFY.slhDsa.soft),
            })}
          </li>
          <li>{x.t("crypto.bench.machine", { machine: BENCH_MACHINE.machine })}</li>
        </ul>
        <More doc="benchmarks">{x.t("crypto.bench.more")}</More>
      </Section>
    </Page>
  );
}

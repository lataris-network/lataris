import { type Column, Table } from "@ltr/ui-kit";
import type { CSSProperties, ReactNode } from "react";
import { LocksDrawing } from "../drawings";
import { usePageTitle } from "../components";
import { type I18n, LLink, useI18n } from "../i18n/use";
import { EXPLORER_URL } from "../links";
import { MAIN, totalSupply, yearsFor } from "../monetary";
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

function rules(x: I18n): RuleRow[] {
  return [
    { what: x.t("home.rules.ledger"), lataris: x.t("home.rules.ledger.value") },
    { what: x.t("home.rules.pow"), lataris: x.t("home.rules.pow.value") },
    { what: x.t("home.rules.chain"), lataris: x.t("home.rules.chain.value") },
    {
      what: x.t("home.rules.supply"),
      lataris: x.t("home.rules.supply.value", { supply: x.coins(totalSupply()), years: x.n(Math.round(yearsFor(MAIN.halvingInterval))) }),
    },
    { what: x.t("home.rules.signatures"), lataris: x.t("home.rules.signatures.value") },
    { what: x.t("home.rules.spending"), lataris: x.t("home.rules.spending.value") },
    { what: x.t("home.rules.difficulty"), lataris: x.t("home.rules.difficulty.value") },
    { what: x.t("home.rules.interval"), lataris: x.t("home.rules.interval.value") },
    { what: x.t("home.rules.peers"), lataris: x.t("home.rules.peers.value") },
  ];
}

function ruleColumns(x: I18n): Column<RuleRow>[] {
  return [
    { header: x.t("home.rules.col.what"), cell: (r) => r.what, rowHeader: true },
    { header: x.t("home.rules.col.lataris"), cell: (r) => r.lataris },
  ];
}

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
  return to.startsWith("/") ? <LLink to={to}>{children}</LLink> : <a href={to}>{children}</a>;
}

/** A catalogue sentence with `node` drawn where its `{link}` placeholder stands. */
function around(text: (link: string) => string, node: ReactNode): ReactNode {
  const [before = "", after = ""] = text("\u0000").split("\u0000");
  return (
    <>
      {before}
      {node}
      {after}
    </>
  );
}

/** The programs, one closed door each: its name plate and one line, linked to its page where it has one. */
function built(x: I18n): { name: string; text: ReactNode }[] {
  return [
    { name: x.t("home.built.node"), text: x.rich("home.built.node.text") },
    { name: x.t("home.built.wallet"), text: x.rich("home.built.wallet.text") },
    { name: x.t("home.built.desktop"), text: x.rich("home.built.desktop.text") },
    {
      name: x.t("home.built.explorer"),
      text: around(
        (link) => x.t("home.built.explorer.text", { link }),
        <To to={EXPLORER_URL}>{x.t("home.built.explorer.link")}</To>,
      ),
    },
    { name: x.t("home.built.miner"), text: x.rich("home.built.miner.text") },
    { name: x.t("home.built.pos"), text: x.rich("home.built.pos.text") },
  ];
}

/** The wall below the first screen: its plates as custom properties for home.css. */
const BELOW_PLATES = {
  "--below-steel": `url(${steelTextureUrl})`,
  "--below-box-plate": `url(${boxPlateUrl})`,
  "--below-hinge": `url(${hingeStripUrl})`,
  "--below-seam": `url(${seamUrl})`,
  "--below-doors-lower": `url(${doorsLowerUrl})`,
} as CSSProperties;

export function HomePage() {
  const x = useI18n();
  const r = x.route("/");
  usePageTitle(r.title);
  return (
    <article className="home">
      <HomeWall h1={r.h1} />

      <div className="home-wall-below" style={BELOW_PLATES}>
        {/* The rest of doors 1035 to 1038, whose tops close the first screen. */}
        <div className="hb-rest" aria-hidden="true" />

        <Box id="two-locks" n={1039} title={x.t("home.locks.title")}>
          <p className="hb-lead">{x.t("home.locks.lead")}</p>
          <div className="hb-locks">
            <LocksDrawing />
            <ol className="hb-lock-list">
              <li className="hb-lock">
                <h3>{x.t("home.locks.hash.title")}</h3>
                <p>{x.t("home.locks.hash.text")}</p>
              </li>
              <li className="hb-lock">
                <h3>{x.t("home.locks.sig.title")}</h3>
                <p>{x.t("home.locks.sig.text", { key: x.n(1952), signature: x.n(3309) })}</p>
              </li>
            </ol>
          </div>
          <p className="hb-after">{x.rich("home.locks.after")}</p>
        </Box>

        <Box id="kept" n={1040} title={x.t("home.rules.title")}>
          <Table caption={x.t("home.rules.caption")} captionHidden columns={ruleColumns(x)} rows={rules(x)} rowKey={(row) => row.what} />
        </Box>

        <Box id="built" n={1041} title={x.t("home.built.title")}>
          <p className="hb-lead">{x.t("home.built.lead")}</p>
          <dl className="hb-built">
            {built(x).map((b) => (
              <div key={b.name} className="hb-built-row">
                <dt>{b.name}</dt>
                <dd>{b.text}</dd>
              </div>
            ))}
          </dl>
        </Box>

        <Box id="join" n={1042} title={x.t("home.join.title")} className="hb-close">
          <p className="hb-close-text">{x.t("home.join.text")}</p>
          <p className="hb-close-link-p">
            <LLink className="hb-close-link" to="/testnet">
              {x.t("home.join.link")}
            </LLink>
          </p>
        </Box>
      </div>
    </article>
  );
}

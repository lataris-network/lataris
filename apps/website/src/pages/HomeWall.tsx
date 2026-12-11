import type { CSSProperties } from "react";
import boxPlateUrl from "../../assets/plates/box-plate.webp";
import doorUrl from "../../assets/plates/door.webp";
import doorsLowerUrl from "../../assets/plates/doors-lower.webp";
import doorsLowerPngUrl from "../../assets/plates/doors-lower.png";
import doorsUpperUrl from "../../assets/plates/doors-upper.webp";
import doorsUpperPngUrl from "../../assets/plates/doors-upper.png";
import keyAndTagUrl from "../../assets/plates/key-and-tag.webp";
import keyAndTagPngUrl from "../../assets/plates/key-and-tag.png";
import openBoxPlateUrl from "../../assets/plates/open-box-plate.webp";
import openBoxPlatePngUrl from "../../assets/plates/open-box-plate.png";
import openDoorUrl from "../../assets/plates/open-door.webp";
import openDoorPngUrl from "../../assets/plates/open-door.png";
import steelTextureUrl from "../../assets/plates/steel-texture.webp";
import steelTexturePngUrl from "../../assets/plates/steel-texture.png";
import topRailUrl from "../../assets/plates/top-rail.webp";
import topRailPngUrl from "../../assets/plates/top-rail.png";
import { ENCODING } from "../economics";
import { type I18n, LLink, useI18n } from "../i18n/use";
import { WEB_WALLET_URL } from "../links";
import { MAIN, totalSupply } from "../monetary";
import "./home-wall.css";

/** The four closed doors beside the open box, and the figure engraved on each one's name plate. */
function figures(x: I18n): readonly { door: number; id: string; term: string; value: string }[] {
  return [
    { door: 1027, id: "supply", term: x.t("home.wall.supply.term"), value: x.t("home.wall.supply.value", { supply: x.coins(totalSupply()) }) },
    {
      door: 1028,
      id: "signature",
      term: x.t("home.wall.signature.term"),
      value: x.t("home.wall.signature.value", { bytes: x.n(ENCODING.mldsaSignatureBytes) }),
    },
    { door: 1029, id: "blocktime", term: x.t("home.wall.blocktime.term"), value: x.t("home.wall.blocktime.value", { minutes: MAIN.targetSpacing / 60 }) },
    { door: 1030, id: "block", term: x.t("home.wall.key.term"), value: x.t("home.wall.key.value", { bytes: x.n(ENCODING.mldsaPublicKeyBytes) }) },
  ];
}

const LOWER_DOORS = [1031, 1032, 1033, 1034, 1035, 1036, 1037, 1038] as const;

/**
 * The home page's first viewport: the wall of a private safe-deposit room. One box stands open and holds
 * the promise and the key-tag action; the closed doors carry the figures on their name plates. Steel,
 * doors, the open box, the key and its red tag are raster plates; every word, number and link is text.
 * On a wide screen the plates sit at the approved comp's measured boxes; the site header (the page's one
 * banner, rendered by the layout) lays its logo and the site's own navigation, the same as on every other
 * page, on the rail, engraved in the wall's ink. On a phone that header is the rail itself (logo and
 * Menu), and the wall reflows: the open door beside its inner plate, then the four doors one by one.
 */
export function HomeWall({ h1 }: { h1: string }) {
  const x = useI18n();
  // Plates as custom properties: each layout loads only the plates it draws (the phone never fetches the
  // wide wall, the wide screen never fetches the phone's door and plate frame).
  const plates = {
    // WebP where supported; the PNG master is the fallback.
    "--wall-steel": `image-set(url(${steelTextureUrl}) type("image/webp"), url(${steelTexturePngUrl}) type("image/png"))`,
    "--wall-rail": `image-set(url(${topRailUrl}) type("image/webp"), url(${topRailPngUrl}) type("image/png"))`,
    "--wall-doors-upper": `image-set(url(${doorsUpperUrl}) type("image/webp"), url(${doorsUpperPngUrl}) type("image/png"))`,
    "--wall-doors-lower": `image-set(url(${doorsLowerUrl}) type("image/webp"), url(${doorsLowerPngUrl}) type("image/png"))`,
    "--wall-open-box": `image-set(url(${openBoxPlateUrl}) type("image/webp"), url(${openBoxPlatePngUrl}) type("image/png"))`,
    "--wall-door": `url(${doorUrl})`,
    "--wall-box-plate": `url(${boxPlateUrl})`,
  } as CSSProperties;

  return (
    <section className="wall" aria-labelledby="wall-h" style={plates}>
      <div className="wall-frame">
        <div className="wall-rail" aria-hidden="true" />
        <div className="wall-rail-seam" aria-hidden="true" />
        <div className="wall-plate w-doors-upper" aria-hidden="true" />
        <div className="wall-plate w-doors-lower" aria-hidden="true" />
        <div className="wall-plate w-open-box" aria-hidden="true" />
        {/* The rail's words come from the page's banner (the site header, outside <main>, where a banner
            landmark must stand): its logo at the comp's wordmark place and the site's navigation at the
            comp's link place, see home-wall.css. */}

        <div className="wall-box">
          {/* The box's door, swung open on its hinges: inside the box so that on a phone it hangs on the
              box's own frame at any height (on a wide screen the box is only a layout wrapper). */}
          <picture className="wall-door-pic">
            <source srcSet={openDoorUrl} type="image/webp" />
            <img className="w-open-door" src={openDoorPngUrl} alt="" />
          </picture>
          <h1 id="wall-h" className="wall-headline">
            {h1}
          </h1>
          <p className="wall-subline">{x.t("home.wall.subline")}</p>
          <div className="wall-actions">
            {/* The key in its lock, the ring through the tag's grommet: the tag is the control. */}
            <a href={WEB_WALLET_URL} className="wall-cta">
              <picture>
                <source srcSet={keyAndTagUrl} type="image/webp" />
                <img className="wall-cta-key" src={keyAndTagPngUrl} alt="" />
              </picture>
              <span className="wall-cta-label">{x.t("home.wall.cta")}</span>
            </a>
            <LLink to="/how-it-works" className="wall-how">
              {x.t("home.wall.how")}
            </LLink>
          </div>
        </div>

        <div className="wall-doors">
          {figures(x).map((f) => (
            <div key={f.door} className={`wall-door w-fig-${f.id}`}>
              <span className={`wall-door-number w-door-${f.door}`} aria-hidden="true">
                {f.door}
              </span>
              <dl className={`wall-nameplate w-plate-${f.id}`}>
                <dt>{f.term}</dt>
                <dd>{f.value}</dd>
              </dl>
            </div>
          ))}
        </div>
        {LOWER_DOORS.map((n) => (
          <span key={n} className={`wall-door-number wall-door-lower w-door-${n}`} aria-hidden="true">
            {n}
          </span>
        ))}
      </div>
    </section>
  );
}

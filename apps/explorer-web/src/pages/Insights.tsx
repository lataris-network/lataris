import { BoxNumber } from "@ltr/ui-kit";
import { Link, NavLink } from "react-router";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";

/** The insight pages, for the hub and the links between them. Their words are in the catalogue as `insights.<id>.name`, `.go`, `.about`. */
export const INSIGHT_PAGES = [
  { to: "/supply", id: "supply" },
  { to: "/mining", id: "mining" },
  { to: "/network", id: "network" },
  { to: "/outputs", id: "outputs" },
] as const;

/** Links between the insight pages. */
export function InsightsNav() {
  const { t } = useTexts();
  return (
    <nav className="insights-nav" aria-label={t("nav.insights")}>
      {INSIGHT_PAGES.map((p) => (
        <NavLink key={p.to} to={p.to}>
          {t(`insights.${p.id}.name`)}
        </NavLink>
      ))}
    </nav>
  );
}

export function InsightsPage() {
  const { t } = useTexts();
  usePageTitle(t("nav.insights"));
  return (
    <>
      <div className="page-head">
        <h1>{t("nav.insights")}</h1>
        <p className="lede">{t("insights.lede")}</p>
      </div>
      {/* The pages as an index on a recessed sheet: each one's box number, its title, what it answers,
          the way in. */}
      <ol className="contents sheet">
        {INSIGHT_PAGES.map((p, i) => (
          <li key={p.to}>
            <section className="contents-entry" aria-labelledby={`insight-${i}`}>
              <span className="contents-n">
                <BoxNumber value={String(i + 1).padStart(2, "0")} />
              </span>
              <h2 className="contents-title" id={`insight-${i}`}>
                {t(`insights.${p.id}.name`)}
              </h2>
              <p className="contents-about">{t(`insights.${p.id}.about`)}</p>
              <p className="contents-go">
                <Link to={p.to}>{t(`insights.${p.id}.go`)}</Link>
              </p>
            </section>
          </li>
        ))}
      </ol>
      <p className="contents-note">{t("insights.note")}</p>
    </>
  );
}

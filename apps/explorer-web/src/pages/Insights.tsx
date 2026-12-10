import { BoxNumber } from "@ltr/ui-kit";
import { Link, NavLink } from "react-router";
import { usePageTitle } from "../layout";

/** The insight pages, for the hub and the links between them. */
export const INSIGHT_PAGES = [
  {
    to: "/supply",
    name: "Supply check",
    go: "Open the supply check",
    about: "Every coin issued so far, checked against the unspent outputs and against the node’s own count.",
  },
  {
    to: "/mining",
    name: "Mining and security",
    go: "Open the mining and security page",
    about: "Hash rate, difficulty, block intervals, reorganisations, and the work behind a confirmation.",
  },
  {
    to: "/outputs",
    name: "Outputs and signatures",
    go: "Open the outputs and signatures page",
    about: "Outputs by type, and the signatures in each block.",
  },
] as const;

/** Links between the insight pages. */
export function InsightsNav() {
  return (
    <nav className="insights-nav" aria-label="Insights">
      {INSIGHT_PAGES.map((p) => (
        <NavLink key={p.to} to={p.to}>
          {p.name}
        </NavLink>
      ))}
    </nav>
  );
}

export function InsightsPage() {
  usePageTitle("Insights");
  return (
    <>
      <div className="page-head">
        <h1>Insights</h1>
        <p className="lede">Figures for the whole chain, worked out from every block.</p>
      </div>
      {/* The three pages as an index on a recessed sheet: each one's box number, its title, what it answers,
          the way in. */}
      <ol className="contents sheet">
        {INSIGHT_PAGES.map((p, i) => (
          <li key={p.to}>
            <section className="contents-entry" aria-labelledby={`insight-${i}`}>
              <span className="contents-n">
                <BoxNumber value={String(i + 1).padStart(2, "0")} />
              </span>
              <h2 className="contents-title" id={`insight-${i}`}>
                {p.name}
              </h2>
              <p className="contents-about">{p.about}</p>
              <p className="contents-go">
                <Link to={p.to}>{p.go}</Link>
              </p>
            </section>
          </li>
        ))}
      </ol>
      <p className="contents-note">
        Every figure here is one node&rsquo;s view of the chain. Estimates are marked as such.
      </p>
    </>
  );
}

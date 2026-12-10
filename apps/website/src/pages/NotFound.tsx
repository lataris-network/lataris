import { EmptyState } from "@ltr/ui-kit";
import { Link } from "react-router";
import { DocLink, Masthead, usePageTitle } from "../components";
import { NOT_FOUND } from "../routes";

/** The site's 404: an empty box door, what happened, the way back as the view's one key tag, then where the
 * answers are. */
export function NotFoundPage() {
  usePageTitle(NOT_FOUND.title);
  return (
    <article className="article not-found">
      <Masthead h1={NOT_FOUND.h1} />
      <div className="door not-found-door">
        <div className="not-found-body">
          <EmptyState
            action={
              <Link className="button button-primary" to="/">
                The home page
              </Link>
            }
          >
            There is no page at this address.
          </EmptyState>
          <ul className="not-found-links" aria-label="Where to go instead">
            <li>
              <Link to="/how-it-works">How it works</Link>
            </li>
            <li>
              <Link to="/faq">Frequently asked questions</Link>
            </li>
            <li>
              <DocLink doc="spec">The specification</DocLink>
            </li>
          </ul>
        </div>
      </div>
    </article>
  );
}

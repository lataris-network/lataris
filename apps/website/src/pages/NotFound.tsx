import { EmptyState } from "@ltr/ui-kit";
import { DocLink, Masthead, usePageTitle } from "../components";
import { LLink, useI18n } from "../i18n/use";

/** The site's 404: an empty box door, what happened, the way back as the view's one key tag, then where the
 * answers are. */
export function NotFoundPage() {
  const x = useI18n();
  usePageTitle(x.t("route.notfound.title"));
  return (
    <article className="article not-found">
      <Masthead h1={x.t("route.notfound.h1")} />
      <div className="door not-found-door">
        <div className="not-found-body">
          <EmptyState
            action={
              <LLink className="button button-primary" to="/">
                {x.t("notfound.home")}
              </LLink>
            }
          >
            {x.t("notfound.text")}
          </EmptyState>
          <ul className="not-found-links" aria-label={x.t("notfound.links.label")}>
            <li>
              <LLink to="/how-it-works">{x.t("notfound.links.how")}</LLink>
            </li>
            <li>
              <LLink to="/faq">{x.t("notfound.links.faq")}</LLink>
            </li>
            <li>
              <DocLink doc="spec">{x.t("notfound.links.spec")}</DocLink>
            </li>
          </ul>
        </div>
      </div>
    </article>
  );
}

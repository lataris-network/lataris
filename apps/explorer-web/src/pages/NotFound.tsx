import { EmptyState } from "@ltr/ui-kit";
import { Link } from "react-router";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";

export function NotFoundPage() {
  const { t } = useTexts();
  usePageTitle(t("notfound.title"));
  return (
    <div className="not-found">
      <div className="page-head">
        <h1>{t("notfound.title")}</h1>
      </div>
      <div className="sheet empty-sheet">
        <EmptyState action={<Link className="button button-quiet" to="/">{t("notfound.back")}</Link>}>
          {t("notfound.text")}
        </EmptyState>
      </div>
    </div>
  );
}

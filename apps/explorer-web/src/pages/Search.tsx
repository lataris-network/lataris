import { EmptyState, ErrorMessage, IosInstallHint, Loading, usePwa } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { useEffect } from "react";
import { Link, useNavigate, useSearchParams } from "react-router";
import { ApiError, api, errorText, resultPath } from "../api";
import { slotView } from "../connection";
import { rich } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";

export function SearchPage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("search.button"));
  const [params] = useSearchParams();
  const q = (params.get("q") ?? "").trim();
  const navigate = useNavigate();
  const result = useQuery({ queryKey: ["search", q], queryFn: () => api.search(q), enabled: q !== "" });
  const summary = useQuery({ queryKey: ["summary"], queryFn: api.summary });

  useEffect(() => {
    if (result.data) void navigate(resultPath(result.data), { replace: true });
  }, [result.data, navigate]);

  const missing =
    result.error instanceof ApiError && (result.error.status === 404 || result.error.status === 400)
      ? result.error
      : null;
  // Without a connection a search waits for it, then goes on (../connection.ts).
  const { online } = usePwa();
  const view = slotView(result, online);
  // A height above the tip: say where the chain ends.
  const tip = summary.data?.tip?.height;
  const above = /^\d{1,15}$/.test(q) && tip !== undefined && Number(q) > tip ? Number(q) : null;
  return (
    <div className="not-found">
      <div className="page-head">
        <h1>{t("search.button")}</h1>
      </div>
      {q === "" && (
        <div className="sheet empty-sheet">
          <EmptyState>{t("search.empty")}</EmptyState>
          <IosInstallHint>{t("search.ios")}</IosInstallHint>
        </div>
      )}
      {q !== "" && view === "waiting" && (
        <div className="sheet empty-sheet">
          <EmptyState>{t("search.waiting", { q: x.iso(q) })}</EmptyState>
        </div>
      )}
      {q !== "" && view === "loading" && <Loading what="" text={t("search.loading", { q: x.iso(q) })} />}
      {missing && (
        <div className="sheet empty-sheet">
        <EmptyState action={<Link className="button button-quiet" to="/blocks">{t("search.latest")}</Link>}>
          <span role="status" className="search-miss">
            {rich(x, "search.nothing", { q: <code>{q}</code> })}
          </span>{" "}
          {above !== null && tip !== undefined
            ? t("search.above", { height: x.count(above), tip: x.count(tip) })
            : /^nothing matches/i.test(missing.message)
              ? t("search.try")
              : errorText(missing.message, t)}
        </EmptyState>
        </div>
      )}
      {view === "failed" && result.error && <ErrorMessage title={t("search.failed")} detail={errorText(result.error.message, t)} />}
    </div>
  );
}

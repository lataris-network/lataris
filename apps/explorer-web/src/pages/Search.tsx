import { EmptyState, ErrorMessage, formatNumber, IosInstallHint, Loading, usePwa } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { useEffect } from "react";
import { Link, useNavigate, useSearchParams } from "react-router";
import { ApiError, api, errorText, resultPath } from "../api";
import { slotView } from "../connection";
import { usePageTitle } from "../layout";

export function SearchPage() {
  usePageTitle("Search");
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
        <h1>Search</h1>
      </div>
      {q === "" && (
        <div className="sheet empty-sheet">
          <EmptyState>Search above for a block height, block hash, transaction id or address.</EmptyState>
          <IosInstallHint>
            On an iPhone or iPad, tap Share, then Add to Home Screen, to keep the explorer one tap away.
          </IosInstallHint>
        </div>
      )}
      {q !== "" && view === "waiting" && (
        <div className="sheet empty-sheet">
          <EmptyState>The results for “{q}” will appear when the connection returns.</EmptyState>
        </div>
      )}
      {q !== "" && view === "loading" && <Loading what={`results for “${q}”`} />}
      {missing && (
        <div className="sheet empty-sheet">
        <EmptyState action={<Link className="button button-quiet" to="/blocks">See the latest blocks</Link>}>
          <span role="status" className="search-miss">
            Nothing matches <code>{q}</code>.
          </span>{" "}
          {above !== null && tip !== undefined
            ? `There is no block ${formatNumber(above)} yet. The latest is block ${formatNumber(tip)}.`
            : /^nothing matches/i.test(missing.message)
              ? "Try a block height, block hash, transaction id or address on this network."
              : errorText(missing.message)}
        </EmptyState>
        </div>
      )}
      {view === "failed" && result.error && <ErrorMessage title="The search failed" detail={errorText(result.error.message)} />}
    </div>
  );
}

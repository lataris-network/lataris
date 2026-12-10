import { EmptyState } from "@ltr/ui-kit";
import { Link } from "react-router";
import { usePageTitle } from "../layout";

export function NotFoundPage() {
  usePageTitle("Page not found");
  return (
    <div className="not-found">
      <div className="page-head">
        <h1>Page not found</h1>
      </div>
      <div className="sheet empty-sheet">
        <EmptyState action={<Link className="button button-quiet" to="/">Back to the overview</Link>}>
          Nothing is here. Search above for a block, a transaction or an address.
        </EmptyState>
      </div>
    </div>
  );
}

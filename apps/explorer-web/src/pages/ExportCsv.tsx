import { formatNumber, Icon } from "@ltr/ui-kit";
import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { csvFileName, historyCsv } from "../csv";
import { Cancelled, CSV_ROW_LIMIT, collectHistory, saveText } from "../history";

/** Every word of the download, in one place. */
const TEXT = {
  button: "Download CSV",
  cancel: "Cancel",
  starting: "Collecting the transactions.",
  progress: (rows: number, total: number) =>
    `${formatNumber(rows)} of ${formatNumber(total)} transactions collected.`,
  done: (rows: number) => `Downloaded ${formatNumber(rows)} ${rows === 1 ? "transaction" : "transactions"}.`,
  capped: (rows: number, total: number) =>
    `The file holds the newest ${formatNumber(rows)} of ${formatNumber(total)} transactions. Older ones are not in it.`,
  cancelled: "Cancelled. Nothing was downloaded.",
  failed: (why: string) => `The download failed: ${why}`,
};

type State =
  | { kind: "idle" }
  | { kind: "running"; rows: number }
  | { kind: "ended"; message: string };

/** "Download CSV" for an address: reads its whole history through the explorer's API, a page at a time and
 * newest first, up to CSV_ROW_LIMIT transactions, and saves it as one file. Nothing is sent anywhere else. */
export function ExportCsv({ address, total }: { address: string; total: number }) {
  const [state, setState] = useState<State>({ kind: "idle" });
  const job = useRef<AbortController | null>(null);
  const expected = Math.min(total, CSV_ROW_LIMIT);

  // Leaving the page (or another address) ends a download in progress.
  useEffect(() => () => job.current?.abort(), []);

  const start = async () => {
    const control = new AbortController();
    job.current = control;
    setState({ kind: "running", rows: 0 });
    try {
      const got = await collectHistory((at) => api.address(address, at), {
        signal: control.signal,
        onProgress: (rows) => setState({ kind: "running", rows }),
      });
      saveText(csvFileName(address), historyCsv(got.rows));
      setState({
        kind: "ended",
        message: got.capped ? TEXT.capped(got.rows.length, total) : TEXT.done(got.rows.length),
      });
    } catch (e) {
      if (control.signal.aborted && e instanceof Cancelled) {
        setState({ kind: "ended", message: TEXT.cancelled });
      } else {
        setState({ kind: "ended", message: TEXT.failed(e instanceof Error ? e.message : String(e)) });
      }
    } finally {
      if (job.current === control) job.current = null;
    }
  };

  const running = state.kind === "running";
  return (
    <div className="csv-export">
      {running ? (
        <>
          <button type="button" className="button-secondary" onClick={() => job.current?.abort()}>
            {TEXT.cancel}
          </button>
          <p className="section-note csv-progress">
            {state.rows === 0 ? TEXT.starting : TEXT.progress(state.rows, Math.max(expected, state.rows))}
          </p>
        </>
      ) : (
        <button type="button" className="button-secondary" onClick={() => void start()}>
          <Icon name="receive" size={18} />
          {TEXT.button}
        </button>
      )}
      {/* Spoken once, when the download ends (not for every page of progress). */}
      <p role="status" className="section-note csv-result">
        {state.kind === "ended" ? state.message : ""}
      </p>
    </div>
  );
}

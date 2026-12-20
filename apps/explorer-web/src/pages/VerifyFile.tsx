import { ErrorMessage, Field, Hash, Ledger, Loading, Status } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { type ChangeEvent, useEffect, useRef, useState } from "react";
import { Link } from "react-router";
import { api, errorText } from "../api";
import { rich, TimeText } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { hashFile, verdict } from "../stamp";
import { BlockLink, Figures, TxLink } from "./common";

/** Where the page is with the chosen file: reading it here (the share read), its digest, or a read that failed. */
type Reading =
  | { phase: "idle" }
  | { phase: "reading"; name: string; size: number; share: number }
  | { phase: "read"; name: string; size: number; digest: string }
  | { phase: "failed"; name: string };

/** "Verify a file" (docs/EXPLORER.md, "File stamps"): the browser works out the chosen file's stamp digest
 * (../stamp.ts), reading it in pieces, and asks the explorer only for the digest; the file is never uploaded. */
export function VerifyFilePage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("verify.title"));
  const [reading, setReading] = useState<Reading>({ phase: "idle" });
  const stop = useRef<AbortController | null>(null);
  useEffect(() => () => stop.current?.abort(), []);

  const choose = (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    stop.current?.abort();
    if (!file) {
      setReading({ phase: "idle" });
      return;
    }
    const mine = new AbortController();
    stop.current = mine;
    const { name, size } = file;
    setReading({ phase: "reading", name, size, share: 0 });
    hashFile(file, (share) => !mine.signal.aborted && setReading({ phase: "reading", name, size, share }), mine.signal).then(
      (digest) => !mine.signal.aborted && setReading({ phase: "read", name, size, digest }),
      () => !mine.signal.aborted && setReading({ phase: "failed", name }),
    );
  };

  const digest = reading.phase === "read" ? reading.digest : null;
  const lookup = useQuery({
    queryKey: ["stamp", digest],
    queryFn: () => api.stamp(digest ?? ""),
    enabled: digest !== null,
  });

  return (
    <>
      <div className="page-head">
        <h1>{t("verify.title")}</h1>
      </div>
      <div className="stack verify-file">
        <p className="lede">{t("verify.lede")}</p>
        <Field id="verify-file-input" label={t("verify.choose")} hint={t("verify.private")}>
          {(control) => <input {...control} type="file" onChange={choose} />}
        </Field>
        {reading.phase === "reading" && (
          <Loading what="" text={t("verify.reading", { percent: x.num(reading.share, { style: "percent", maximumFractionDigits: 0 }) })} />
        )}
        {reading.phase === "failed" && <ErrorMessage title={t("verify.read_failed")} detail={x.iso(reading.name)} />}
        {reading.phase === "read" && (
          <Figures id="verify-details" title={t("verify.details")}>
            <Ledger
              rows={[
                { label: t("verify.name"), value: <span className="verify-name">{x.iso(reading.name)}</span> },
                { label: t("col.size"), value: t("unit.bytes", { n: x.count(reading.size) }) },
                { label: t("verify.digest"), value: <Hash value={reading.digest} full copy /> },
              ]}
            />
          </Figures>
        )}
        {digest !== null && (
          <section className="verify-result" aria-labelledby="verify-result-title" aria-live="polite">
            <h2 className="context-label" id="verify-result-title">
              {t("verify.result")}
            </h2>
            {lookup.isPending && <Loading what="" text={t("verify.looking")} />}
            {lookup.isError && <ErrorMessage title={t("verify.lookup_failed")} detail={errorText(lookup.error.message, t)} />}
            {lookup.data && <Result digest={digest} answer={lookup.data} />}
          </section>
        )}
        <p className="hint">{t("verify.how")}</p>
        <p className="hint">{rich(x, "verify.stamp_hint", { command: <code>ltr-wallet-cli stamp</code> })}</p>
      </div>
    </>
  );
}

function Result({ digest, answer }: { digest: string; answer: Parameters<typeof verdict>[0] }) {
  const x = useTexts();
  const { t } = x;
  const v = verdict(answer, digest);
  if (v.kind === "not_found") {
    return (
      <div className="sheet verify-verdict">
        <p>
          <Status kind="failed">{t("verify.not_found")}</Status>
        </p>
        <p>{t("verify.not_found_text")}</p>
      </div>
    );
  }
  const where = rich(x, "verify.in_tx", { tx: <TxLink txid={v.first.txid} />, output: <span className="tn">{v.first.vout}</span> });
  if (v.kind === "pending") {
    return (
      <div className="sheet verify-verdict">
        <p>
          <Status kind="pending">{t("verify.found")}</Status> {x.n("confirmations", 0)}
        </p>
        <p>{rich(x, "verify.found_waiting", { mempool: <Link to="/mempool">{t("tx.mempool")}</Link> })}</p>
        <p>{where}</p>
      </div>
    );
  }
  const s = v.first;
  return (
    <div className="sheet verify-verdict">
      <p>
        <Status kind="done">{t("verify.found")}</Status> {x.n("confirmations", s.confirmations)}
      </p>
      <p>
        {rich(x, "verify.found_block", {
          block: <BlockLink height={s.block_height} hash={s.block_hash} />,
          when: <TimeText x={x} unix={s.block_time} />,
        })}
      </p>
      <p>{where}</p>
      {v.others > 0 && <p className="hint">{t("verify.more")}</p>}
    </div>
  );
}

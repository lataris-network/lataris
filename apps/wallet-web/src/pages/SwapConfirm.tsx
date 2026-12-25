import { formatDate } from "@ltr/ui-kit";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useId, useState } from "react";
import { useLocation } from "react-router";
import { ApiError } from "../api";
import { t } from "../i18n/t";
import { errorText } from "./common";
import { Num, UnlockLink } from "./Swap";
import { assetName, exactAmount, exactParts, needsUnlock, type SwapStatus, swaps } from "./SwapApi";

/** What the panel shows: nothing, the question, that the amount is another than the one shown before, or the result. */
export type ConfirmView = "hidden" | "ask" | "changed" | "done";

/** `seen`: the amount the person was asked about; `confirmed`: the amount the service took. */
export function confirmView(s: Pick<SwapStatus, "can_confirm" | "get">, seen: string | null, confirmed: string | null): ConfirmView {
  // The status read before the confirmation still asks: the same amount is not asked twice.
  if (confirmed !== null && (!s.can_confirm || s.get === confirmed)) return "done";
  if (!s.can_confirm) return "hidden";
  return seen !== null && seen !== s.get ? "changed" : "ask";
}

/**
 * A swap found through the recovery words: the wallet does not know the amount agreed on, so it claims the
 * maker's lock only once the person confirms the amount found there. Shown only while the service asks
 * (`can_confirm`), and after a confirmation for its result.
 */
export function ConfirmAmount({ s }: { s: SwapStatus }) {
  const { pathname } = useLocation();
  const client = useQueryClient();
  const [seen, setSeen] = useState<string | null>(null);
  const [confirmed, setConfirmed] = useState<string | null>(null);
  const refresh = () => void client.invalidateQueries({ queryKey: ["swaps"] });
  const confirm = useMutation({
    mutationFn: (amount: string) => swaps.confirm(s.id, amount),
    onSuccess: (_, amount) => {
      setConfirmed(amount);
      refresh();
    },
    // The service refuses an amount that is no longer the one in the lock: read the swap again.
    onError: refresh,
  });
  const view = confirmView(s, seen, confirmed);
  if (view === "hidden") return null;
  if (view === "ask" && seen === null) setSeen(s.get);
  return (
    <ConfirmPanel
      s={s}
      view={view}
      pending={confirm.isPending}
      error={confirm.error}
      from={pathname}
      onConfirm={(amount) => confirm.mutate(amount)}
      onSeeNew={() => {
        confirm.reset();
        setSeen(s.get);
      }}
    />
  );
}

export function ConfirmPanel({
  s,
  view,
  pending,
  error,
  from,
  onConfirm,
  onSeeNew,
}: {
  s: SwapStatus;
  view: Exclude<ConfirmView, "hidden">;
  pending: boolean;
  error: unknown;
  from: string;
  onConfirm: (amount: string) => void;
  onSeeNew: () => void;
}) {
  const id = useId();
  if (view === "done") {
    return (
      <div className="notice" role="status">
        <p>{t("swap.confirm_done")}</p>
      </div>
    );
  }
  return (
    <section className="panel summary" aria-labelledby={id}>
      <div className="figure figure-plate refund-plate">
        <h2 id={id} className="figure-heading">
          <span className="figure-label">{t("swap.found_in_the_makers_lock")}</span>{" "}
          <span className="figure-value">
            <Num parts={exactParts(s.get)} />
            <abbr className="figure-unit" title={assetName(s.get_asset)}>
              {s.get_asset}
            </abbr>
          </span>
        </h2>
      </div>
      {view === "changed" ? (
        <>
          <p role="alert">{t("swap.confirm_amount_changed")}</p>
          <button type="button" className="button-quiet" onClick={onSeeNew}>
            {t("swap.confirm_show_new")}
          </button>
        </>
      ) : (
        <>
          <p>
            <strong>{t("swap.confirm_question", { amount: exactAmount(s.get, s.get_asset) })}</strong>
          </p>
          <p>{t("swap.confirm_body", { pay: exactAmount(s.pay, s.pay_asset), when: formatDate(s.refund_at) })}</p>
          {s.keys_in_memory ? (
            // Keyed by the amount: a focused button does not stay under the keys when the amount is another.
            <ConfirmButton key={s.get} s={s} pending={pending} onConfirm={onConfirm} />
          ) : (
            <ConfirmUnlock from={from} />
          )}
          {error != null && <ConfirmFailure error={error} from={from} />}
        </>
      )}
    </section>
  );
}

/** Never focused by itself: confirming takes a deliberate press. It passes on `get` exactly as the service wrote it. */
export function ConfirmButton({ s, pending, onConfirm }: { s: SwapStatus; pending: boolean; onConfirm: (amount: string) => void }) {
  return (
    <button type="button" className="button-secondary" onClick={() => onConfirm(s.get)} disabled={pending}>
      {pending ? t("swap.confirming") : t("swap.confirm_button", { amount: exactAmount(s.get, s.get_asset) })}
    </button>
  );
}

function ConfirmUnlock({ from }: { from: string }) {
  return (
    <p>
      {t("swap.unlock_the_wallet_first")} <UnlockLink from={from}>{t("swap.unlock")}</UnlockLink>
    </p>
  );
}

export function ConfirmFailure({ error, from }: { error: unknown; from: string }) {
  const changed = error instanceof ApiError && /not the amount found/i.test(error.message);
  return (
    <p className="field-error" role="alert">
      {needsUnlock(error) ? (
        <>
          {t("swap.unlock_the_wallet_first")} <UnlockLink from={from}>{t("swap.unlock")}</UnlockLink>
        </>
      ) : changed ? (
        t("swap.confirm_amount_changed")
      ) : (
        errorText(error)
      )}
    </p>
  );
}

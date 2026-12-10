import { useId } from "react";
import { CAVEAT, meter, WORK_STEPS, workMeter } from "./confirm";
import { useSession } from "./session";
import { t } from "./i18n/t";

/**
 * How much work is on top of a payment (ADR 0011, ADR 0014); never "final" (R-02). With
 * `workSeconds` (the wallet service's `gettransactionwork`: the chain work on top of it, as
 * seconds of the network's recent rate) the meter shows that work; without it (not in a block,
 * the node did not answer, an invoice) it falls back to counting blocks as time.
 */
export function ConfirmationMeter({
  confirmations,
  workSeconds,
}: {
  confirmations: number;
  workSeconds?: number | null;
}) {
  const { state } = useSession();
  const id = useId();
  const network = state.status === "ready" ? state.network : "main";
  if (confirmations > 0 && typeof workSeconds === "number" && Number.isFinite(workSeconds)) {
    const w = workMeter(workSeconds);
    return (
      <div className="confirm-meter">
        <p className="meter-words" id={id}>
          {w.summary}
        </p>
        <Scale
          value={Math.min(w.seconds, WORK_STEPS.large)}
          steps={[WORK_STEPS.small, WORK_STEPS.everyday, WORK_STEPS.large]}
          label={t("confirmationmeter.work_towards_the_wait_for_large")}
          describedBy={id}
        />
        <p className="hint">{w.waits}</p>
        <p className="hint">{CAVEAT}</p>
      </div>
    );
  }
  const m = meter(network, confirmations);
  return (
    <div className="confirm-meter">
      <p className="meter-words" id={id}>
        {m.summary}
      </p>
      <Scale
        value={Math.min(confirmations, m.large)}
        steps={[m.small, m.everyday, m.large]}
        label={t("confirmationmeter.confirmations_towards_the_wait_for_large")}
        describedBy={id}
      />
      {confirmations > 0 && <p className="hint">{CAVEAT}</p>}
    </div>
  );
}

/**
 * The meter under its words: the native <meter> (its role, value and name for assistive technology) drawn
 * as an ink bar on a hairline, with a tick at each of the three steps (small, everyday, large). The
 * steps are not even: an hour is six times ten minutes, so the ticks say where each one falls.
 */
function Scale({ value, steps, label, describedBy }: { value: number; steps: [number, number, number]; label: string; describedBy: string }) {
  const [small, everyday, large] = steps;
  const at = (n: number) => `${((n / large) * 100).toFixed(2)}%`;
  return (
    <div className="meter-scale">
      <meter
        min={0}
        max={large}
        low={everyday}
        high={large}
        optimum={large}
        value={value}
        aria-label={label}
        aria-describedby={describedBy}
      />
      <span className="meter-ticks" aria-hidden="true">
        {[small, everyday, large].map((n, i) => (
          <span key={i} className="meter-tick" style={{ insetInlineStart: at(n) }} />
        ))}
      </span>
    </div>
  );
}

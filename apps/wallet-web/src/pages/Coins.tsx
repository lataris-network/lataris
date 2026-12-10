import { Amount, Hash, Icon } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useId, useState } from "react";
import { type Coin, wallet } from "../api";
import { displayLabel } from "../text";
import { errorText } from "./common";
import { t } from "../i18n/t";

export interface CoinChoice {
  /** Chosen coins (`<txid>:<vout>`), spent first in this order. */
  inputs: string[];
  /** Add other coins when the chosen ones are not enough. */
  addOthers: boolean;
}

function coinState(c: Coin): string {
  if (c.frozen) return "frozen";
  if (!c.spendable) return c.confirmations === 0 ? t("coins.unconfirmed") : t("coins.not_mature_yet");
  return `${c.confirmations} ${c.confirmations === 1 ? t("coins.confirmation") : t("coins.confirmations")}`;
}

/** The "Choose coins" panel of Send (coin control): tick coins to spend, freeze or unfreeze them.
 * Leaving every box clear lets the wallet choose; it never chooses a frozen coin. */
export function CoinChooser({ choice, onChange }: { choice: CoinChoice; onChange: (c: CoinChoice) => void }) {
  const id = useId();
  const client = useQueryClient();
  const coins = useQuery({ queryKey: ["coins"], queryFn: wallet.coins });
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const list = coins.data ?? [];
  const chosen = new Set(choice.inputs);
  const total = list.filter((c) => chosen.has(c.outpoint)).reduce((s, c) => s + c.amount_units, 0);

  const toggle = (c: Coin, on: boolean) =>
    onChange({
      ...choice,
      inputs: on ? [...choice.inputs, c.outpoint] : choice.inputs.filter((o) => o !== c.outpoint),
    });
  const freeze = async (c: Coin) => {
    setBusy(c.outpoint);
    setError(null);
    try {
      if (c.frozen) await wallet.unfreeze([c.outpoint]);
      else {
        await wallet.freeze([c.outpoint]);
        if (chosen.has(c.outpoint)) toggle(c, false);
      }
      await client.invalidateQueries({ queryKey: ["coins"] });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(null);
    }
  };

  return (
    <details className="coin-chooser">
      <summary>
        <Icon name="disclosure" size={18} />
        {t("coins.choose_coins")}
      </summary>
      {coins.isPending && <p>{t("coins.loading_your_coins")}</p>}
      {coins.isError && <p role="alert">{errorText(coins.error)}</p>}
      {coins.isSuccess && list.length === 0 && <p>{t("coins.this_wallet_has_no_coins_yet")}</p>}
      {list.length > 0 && (
        <fieldset aria-describedby={`${id}-hint`}>
          <legend>{t("coins.coins_to_spend")}</legend>
          <p className="hint" id={`${id}-hint`}>
            {t("coins.leave_every_box_clear_to_let")}
          </p>
          <ul className="plain coin-list">
            {list.map((c) => {
              const box = `${id}-${c.outpoint}`;
              const usable = c.spendable && !c.frozen;
              return (
                <li key={c.outpoint} className="coin">
                  <input
                    type="checkbox"
                    id={box}
                    checked={chosen.has(c.outpoint)}
                    disabled={!usable}
                    onChange={(e) => toggle(c, e.target.checked)}
                    aria-describedby={`${box}-state`}
                  />
                  <label htmlFor={box}>
                    <span className="coin-amount">
                      <Amount units={c.amount_units} mode="ledger" />
                    </span>
                    {displayLabel(c.label) ? ` · ${displayLabel(c.label)}` : ""}
                    {c.kind === "hybrid" || c.kind === "p2slh" ? t("coins.savings_kind", { kind: c.kind }) : ""}
                    <span className="coin-ref">
                      <Hash value={c.outpoint} keep={8} />
                    </span>
                  </label>
                  <span className="hint" id={`${box}-state`}>
                    {coinState(c)}
                  </span>
                  <button
                    type="button"
                    className="button-quiet"
                    onClick={() => void freeze(c)}
                    disabled={busy !== null}
                    aria-label={t("coins.v0_the_coin_of_amount_ltr", { v0: c.frozen ? t("coins.unfreeze") : t("coins.freeze"), amount: c.amount, v2: c.label ? `, ${c.label}` : "" })}
                  >
                    {c.frozen ? t("coins.unfreeze") : t("coins.freeze")}
                  </button>
                </li>
              );
            })}
          </ul>
          <p aria-live="polite">
            {choice.inputs.length === 0 ? (
              t("coins.the_wallet_chooses_the_coins")
            ) : (
              <>
                {choice.inputs.length} {choice.inputs.length === 1 ? t("coins.coin") : t("coins.coins")}{t("coins.chosen")}<Amount units={total} />
              </>
            )}
          </p>
          <label className="check">
            <input
              type="checkbox"
              checked={choice.addOthers}
              onChange={(e) => onChange({ ...choice, addOthers: e.target.checked })}
              disabled={choice.inputs.length === 0}
            />{" "}
            {t("coins.add_other_coins_if_the_chosen")}
          </label>
          {error && (
            <p className="field-error" role="alert">
              {error}
            </p>
          )}
        </fieldset>
      )}
    </details>
  );
}

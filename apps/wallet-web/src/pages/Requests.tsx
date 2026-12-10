// Payment requests (SPEC [WAL-8]): each on an address of its own, with a status the wallet service
// recomputes from its own view of the chain (so a reorganisation or a restart changes it honestly).

import {
  Amount,
  Card,
  EmptyState,
  Field,
  formatTime,
  Hash,
  Ledger,
  Sheet,
  Status,
  Table,
  Time,
  useAnnounce,
  useTick,
} from "@ltr/ui-kit";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { Link, useParams } from "react-router";
import { parseCoins, unitsToCoins } from "../amount";
import { type Invoice, wallet } from "../api";
import { ConfirmationMeter } from "../ConfirmationMeter";
import { statusText } from "../invoice";
import { usePageTitle } from "../layout";
import { displayLabel } from "../text";
import { checkText } from "../uri";
import { AddressBlock, Block, errorText, QueryView, Section } from "./common";
import { kindOf } from "./Overview";
import { t as tr } from "../i18n/t";

/** How long a new request waits for payment. */
export const EXPIRY_CHOICES = [
  [3_600, "1 hour"],
  [86_400, "1 day"],
  [7 * 86_400, "7 days"],
  [30 * 86_400, "30 days"],
] as const;

const REFRESH_MS = 5_000;

function StatusBadge({ invoice }: { invoice: Invoice }) {
  const s = statusText(invoice);
  return (
    <Status kind={kindOf(s.tone)} tone={s.tone}>
      {s.text}
    </Status>
  );
}

/** A request's label as shown (displayLabel), or its number. */
function name(i: Invoice) {
  return displayLabel(i.label) ?? tr("requests.request_id", { id: i.id });
}

export function RequestsPage() {
  usePageTitle(tr("requests.payment_requests"));
  useTick(30_000);
  const list = useQuery({ queryKey: ["invoices"], queryFn: wallet.invoices, refetchInterval: REFRESH_MS });
  return (
    <>
      <div className="page-head">
        <h1>{tr("requests.payment_requests")}</h1>
      </div>
      <div className="stack">
        <NewRequest />
        <Block id="your-requests" title={tr("requests.your_requests")}>
          <QueryView query={list} what={tr("requests.payment_requests_2")}>
            {(rows) =>
              rows.length === 0 ? (
                <Sheet className="empty-sheet">
                  <EmptyState lattice={false}>{tr("requests.no_requests_yet")}</EmptyState>
                </Sheet>
              ) : (
                <Table
                  moreLabel={tr("common.more_columns")}
                  caption={tr("requests.payment_requests_newest_first")}
                  captionHidden
                  reflow={false}
                  rows={rows}
                  rowKey={(r) => String(r.id)}
                  columns={[
                    {
                      header: tr("requests.request_2"),
                      rowHeader: true,
                      cell: (r) => <Link to={`/requests/${r.id}`}>{name(r)}</Link>,
                    },
                    { header: tr("requests.status"), cell: (r) => <StatusBadge invoice={r} /> },
                    { header: tr("requests.made"), hideNarrow: true, cell: (r) => <Time unix={r.created} /> },
                    {
                      header: tr("requests.asked_ltr"),
                      align: "end",
                      cell: (r) => <Amount units={r.amount_units} mode="ledger" ticker={false} />,
                    },
                    {
                      header: tr("requests.received_ltr"),
                      align: "end",
                      hideNarrow: true,
                      cell: (r) => <Amount units={r.received_units} mode="ledger" ticker={false} />,
                    },
                  ]}
                />
              )
            }
          </QueryView>
        </Block>
      </div>
    </>
  );
}

function NewRequest() {
  const client = useQueryClient();
  const announce = useAnnounce();
  const [amount, setAmount] = useState("");
  const [label, setLabel] = useState("");
  const [message, setMessage] = useState("");
  const [expires, setExpires] = useState<number>(EXPIRY_CHOICES[1][0]);
  const [tried, setTried] = useState(false);
  const [made, setMade] = useState<Invoice | null>(null);
  const create = useMutation({
    mutationFn: wallet.createInvoice,
    onSuccess: (inv) => {
      setMade(inv);
      setAmount("");
      setLabel("");
      setMessage("");
      setTried(false);
      announce(tr("requests.request_id_made", { id: inv.id }));
      void client.invalidateQueries({ queryKey: ["invoices"] });
      void client.invalidateQueries({ queryKey: ["addresses"] });
    },
  });
  const parsed = parseCoins(amount);
  const labelCheck = checkText("label", label.trim());
  const messageCheck = checkText("message", message.trim());
  const amountError = parsed.ok ? null : parsed.error;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (!parsed.ok || !labelCheck.ok || !messageCheck.ok) return;
    create.mutate({
      amount: parsed.text,
      label: labelCheck.text,
      message: messageCheck.text,
      expires_in: expires,
    });
  };
  return (
    <Card title={tr("requests.new_request")}>
      <div className="request-new">
      <form className="form" onSubmit={submit} noValidate>
        <Field id="req-amount" label={tr("requests.amount_ltr")} error={tried ? amountError : null}>
          {(p) => (
            <input {...p} type="text" inputMode="decimal" autoComplete="off" value={amount} onChange={(e) => setAmount(e.target.value)} />
          )}
        </Field>
        <Field
          id="req-label"
          label={tr("requests.what_it_is_for_optional")}
          hint={tr("requests.goes_in_the_payment_link_so")}
          error={labelCheck.ok ? null : labelCheck.error}
        >
          {(p) => <input {...p} type="text" autoComplete="off" value={label} onChange={(e) => setLabel(e.target.value)} />}
        </Field>
        <Field id="req-message" label={tr("requests.note_to_the_payer_optional")} error={messageCheck.ok ? null : messageCheck.error}>
          {(p) => <input {...p} type="text" autoComplete="off" value={message} onChange={(e) => setMessage(e.target.value)} />}
        </Field>
        <Field id="req-expires" label={tr("requests.waits_for_payment_for")}>
          {(p) => (
            <select {...p} value={expires} onChange={(e) => setExpires(Number(e.target.value))}>
              {EXPIRY_CHOICES.map(([secs, text]) => (
                <option key={secs} value={secs}>
                  {text}
                </option>
              ))}
            </select>
          )}
        </Field>
        {create.isError && (
          <p className="field-error" role="alert">
            {errorText(create.error)}
          </p>
        )}
        <div className="actions">
          <button type="submit" className="key-tag" disabled={create.isPending} aria-busy={create.isPending || undefined}>
            {create.isPending ? tr("requests.making") : tr("requests.make_request")}
          </button>
        </div>
      </form>
      <p className="marginal">{tr("requests.a_request_asks_for_an_exact")}</p>
      </div>
      {made && (
        <div className="stack made">
          <p className="notice notice-ok" role="status">
            {tr("requests.request")}{made.id}{tr("requests.is_ready_give_the_payer_the")}
          </p>
          <RequestCode invoice={made} />
          <p>
            <Link to={`/requests/${made.id}`}>{tr("requests.follow_request")}{made.id}</Link>
          </p>
        </div>
      )}
    </Card>
  );
}

/** The QR code, the link and the address in full. */
function RequestCode({ invoice }: { invoice: Invoice }) {
  return (
    <AddressBlock
      address={invoice.address}
      uri={invoice.uri}
      qrLabel={tr("requests.qr_code_of_payment_request_id", {
        id: invoice.id,
        v1: unitsToCoins(BigInt(invoice.amount_units)),
        address: invoice.address,
      })}
      linkLabel={tr("requests.payment_link")}
      copyLink={tr("requests.copy_the_payment_link_of_request", { id: invoice.id })}
    >
      <p className="hint">{tr("requests.this_address_is_for_this_request")}</p>
    </AddressBlock>
  );
}

export function RequestPage() {
  const id = Number(useParams().id);
  const valid = Number.isSafeInteger(id) && id > 0;
  usePageTitle(valid ? tr("requests.request_id", { id }) : tr("requests.payment_request"));
  useTick(30_000);
  const q = useQuery({
    queryKey: ["invoices", id],
    queryFn: () => wallet.invoice(id),
    enabled: valid,
    refetchInterval: REFRESH_MS,
  });
  if (!valid) {
    return (
      <div className="narrow">
        <h1>{tr("requests.payment_request")}</h1>
        <p>
          {tr("requests.there_is_no_such_request_see")}<Link to="/requests">{tr("requests.your_requests_2")}</Link>.
        </p>
      </div>
    );
  }
  return (
    <div className="stack">
      <QueryView query={q} what={tr("requests.payment_request_2")}>
        {(inv) => {
          const s = statusText(inv);
          const lateOrDue = inv.status === "expired" || inv.late;
          return (
            <>
              <div className="page-head">
                <h1>{name(inv)}</h1>
              </div>
              <Section title={tr("requests.status")}>
                <p className="request-status" role="status">
                  <Status kind={kindOf(s.tone)} tone={s.tone}>
                    {s.text}
                  </Status>
                </p>
                <Ledger
                  rows={[
                    { label: tr("requests.asked_for"), value: <Amount units={inv.amount_units} mode="ledger" /> },
                    { label: tr("requests.received"), value: <Amount units={inv.received_units} mode="ledger" /> },
                    { label: tr("requests.made"), value: <Time unix={inv.created} /> },
                    {
                      label: lateOrDue ? tr("requests.expired") : tr("requests.waits_until"),
                      value: <time dateTime={new Date(inv.expires * 1000).toISOString()}>{formatTime(inv.expires)}</time>,
                    },
                    ...(displayLabel(inv.message)
                      ? [{ label: tr("requests.note_to_the_payer"), value: <span className="ledger-text">{displayLabel(inv.message)}</span> }]
                      : []),
                    {
                      label: inv.txids.length === 1 ? tr("requests.payment") : tr("requests.payments"),
                      value: inv.txids.length ? (
                        <ul className="plain">
                          {inv.txids.map((t) => (
                            <li key={t}>
                              <Link to={`/tx/${t}`} className="mono-link">
                                <Hash value={t} keep={8} />
                              </Link>
                            </li>
                          ))}
                        </ul>
                      ) : (
                        <span className="ledger-text">{tr("requests.none_yet")}</span>
                      ),
                    },
                  ]}
                />
                {inv.status === "underpaid" && (
                  <p className="hint">
                    {tr("requests.less_than_asked_has_arrived_ask")}
                  </p>
                )}
                {inv.status === "overpaid" && <p className="hint">{tr("requests.more_than_asked_has_arrived")}</p>}
                {inv.late && (
                  <p className="hint">
                    {tr("requests.every_payment_arrived_after_the_request")}
                  </p>
                )}
                {inv.status !== "pending" && inv.unconfirmed_units > 0 && (
                  <p className="hint">
                    {tr("requests.a_further")}<Amount units={inv.unconfirmed_units} />{tr("requests.has_arrived_and_is_not_in")}
                  </p>
                )}
                {inv.txids.length > 0 && <ConfirmationMeter confirmations={inv.confirmations} />}
              </Section>
              <Card title={tr("requests.payment_link_2")}>
                <RequestCode invoice={inv} />
              </Card>
              <p>
                <Link to="/requests">{tr("requests.all_requests")}</Link>
              </p>
            </>
          );
        }}
      </QueryView>
    </div>
  );
}

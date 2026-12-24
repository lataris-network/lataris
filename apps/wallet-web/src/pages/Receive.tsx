import { Amount, Card, Digits, EmptyState, Field, formatNumber, Hash, Sheet, Table } from "@ltr/ui-kit";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { Link } from "react-router";
import { can } from "../backend";
import { parseCoins } from "../amount";
import { wallet } from "../api";
import { usePageTitle } from "../layout";
import { isShared } from "../shared";
import { displayLabel } from "../text";
import { useLoaded } from "../wallet";
import { byteLength, checkText, formatUri, MAX_URI_LEN, uriTooLong } from "../uri";
import { AddressBlock, Block, errorText, QueryView } from "./common";
import { GetTestCoins } from "./GetTestCoins";
import { t } from "../i18n/t";

export function ReceivePage() {
  usePageTitle(t("receive.receive"));
  const client = useQueryClient();
  // Every cosigner's device counts a shared wallet's addresses itself: the page says so, and offers no payment request.
  const shared = isShared(useLoaded());
  const current = useQuery({ queryKey: ["addresses", "current"], queryFn: () => wallet.receiveAddress() });
  const all = useQuery({ queryKey: ["addresses", "all"], queryFn: wallet.receiveAddresses });
  const [amount, setAmount] = useState("");
  const [label, setLabel] = useState("");
  const [linkLabel, setLinkLabel] = useState("");
  const [linkMessage, setLinkMessage] = useState("");
  const fresh = useMutation({
    mutationFn: (l: string) => wallet.newAddress(l),
    onSuccess: (a) => {
      client.setQueryData(["addresses", "current"], a);
      setLabel("");
      void client.invalidateQueries({ queryKey: ["addresses", "all"] });
      void client.invalidateQueries({ queryKey: ["book"] });
    },
  });
  const parsed = amount.trim() ? parseCoins(amount) : null;
  const labelCheck = checkText("label", linkLabel.trim());
  const messageCheck = checkText("message", linkMessage.trim());
  const linkText = {
    label: labelCheck.ok ? labelCheck.text : undefined,
    message: messageCheck.ok ? messageCheck.text : undefined,
  };
  const amountText = parsed?.ok ? parsed.text : undefined;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    fresh.mutate(label.trim());
  };

  return (
    <>
      <div className="page-head">
        <h1>{t("receive.receive")}</h1>
      </div>
      <div className="stack">
        <div className="actions">
          <GetTestCoins />
        </div>
        <QueryView query={current} what={t("receive.address")}>
          {(address) => {
            // A label and a message within 256 characters each can still make a link longer than
            // wallets read (a character can take 9 bytes encoded): then the link leaves them out and
            // says why.
            const full = formatUri({ address, amount: amountText, ...linkText });
            const long = uriTooLong(full);
            const uri = long ? formatUri({ address, amount: amountText }) : full;
            const longError = long
              ? t("receive.the_label_and_message_make_the", { count: byteLength(full), max: formatNumber(MAX_URI_LEN) })
              : null;
            const longOn = long ? (linkText.message ? "message" : "label") : null;
            return (
              <Card title={t("receive.your_address")}>
                <AddressBlock
                  address={address}
                  uri={uri}
                  qrLabel={
                    parsed?.ok
                      ? t("receive.qr_code_of_the_payment_request_for", { amount: parsed.text, address })
                      : t("receive.qr_code_of_the_payment_request", { address })
                  }
                  linkLabel={t("receive.payment_link")}
                  copyLink={t("receive.copy_the_payment_link")}
                >
                  <p className="address-hint">{t("receive.give_this_address_to_whoever_pays")}</p>
                  <div className="form link-fields">
                    <Field
                      id="request-amount"
                      label={t("receive.ask_for_an_amount_optional")}
                      hint={t("receive.puts_the_amount_in_the_qr")}
                      error={parsed && !parsed.ok ? parsed.error : null}
                    >
                      {(p) => (
                        <input
                          {...p}
                          type="text"
                          inputMode="decimal"
                          autoComplete="off"
                          value={amount}
                          onChange={(e) => setAmount(e.target.value)}
                        />
                      )}
                    </Field>
                    <Field
                      id="request-label"
                      label={t("receive.label_in_the_link_optional")}
                      hint={t("receive.who_or_what_the_payment_is")}
                      error={labelCheck.ok ? (longOn === "label" ? longError : null) : labelCheck.error}
                    >
                      {(p) => (
                        <input {...p} type="text" autoComplete="off" value={linkLabel} onChange={(e) => setLinkLabel(e.target.value)} />
                      )}
                    </Field>
                    <Field
                      id="request-message"
                      label={t("receive.message_in_the_link_optional")}
                      error={messageCheck.ok ? (longOn === "message" ? longError : null) : messageCheck.error}
                    >
                      {(p) => (
                        <input
                          {...p}
                          type="text"
                          autoComplete="off"
                          value={linkMessage}
                          onChange={(e) => setLinkMessage(e.target.value)}
                        />
                      )}
                    </Field>
                  </div>
                </AddressBlock>
                {shared && <p className="notice">{t("shared.each_device_counts_addresses")}</p>}
                {can("invoices") && !shared && (
                  <p className="hint request-hint">
                    {t("receive.to_see_when_a_particular_payment")}
                    <Link to="/requests">{t("receive.payment_request")}</Link> {t("receive.instead_it_gets_an_address_of")}
                  </p>
                )}
              </Card>
            );
          }}
        </QueryView>
        <div className="receive-more">
        <Block id="your-addresses" title={t("receive.your_addresses")}>
          <QueryView query={all} what={t("receive.addresses")}>
            {(rows) =>
              rows.length === 0 ? (
                <Sheet className="empty-sheet">
                  <EmptyState lattice={false}>{t("receive.none_yet")}</EmptyState>
                </Sheet>
              ) : (
              <Table
                moreLabel={t("common.more_columns")}
                caption={t("receive.addresses_this_wallet_has_handed_out")}
                captionHidden
                reflow={false}
                rows={rows}
                rowKey={(r) => r.address}
                columns={[
                  {
                    header: t("receive.address_2"),
                    rowHeader: true,
                    cell: (r) => (
                      <span className="addr-cell">
                        <Hash value={r.address} keep={8} copy />
                        <span className="narrow-only hint">
                          {r.pre_restore ? `${displayLabel(r.label) ?? "—"} · ${t("receive.from_before_the_restore")}` : (displayLabel(r.label) ?? "—")}
                        </span>
                      </span>
                    ),
                  },
                  {
                    header: t("receive.label"),
                    hideNarrow: true,
                    cell: (r) =>
                      r.pre_restore ? `${displayLabel(r.label) ?? "—"} · ${t("receive.from_before_the_restore")}` : (displayLabel(r.label) ?? "—"),
                  },
                  { header: t("receive.payments"), align: "end", hideNarrow: true, cell: (r) => <Digits value={r.tx_count} /> },
                  { header: t("receive.received_ltr"), align: "end", cell: (r) => <Amount units={r.received_units} mode="ledger" ticker={false} /> },
                ]}
              />
              )
            }
          </QueryView>
        </Block>
        <Card title={t("receive.new_address")}>
          <form className="form" onSubmit={submit} noValidate>
            <Field id="new-label" label={t("receive.label_optional")} hint={t("receive.who_or_what_it_is_for")}>
              {(p) => <input {...p} type="text" value={label} onChange={(e) => setLabel(e.target.value)} />}
            </Field>
            {fresh.isError && (
              <p className="field-error" role="alert">
                {errorText(fresh.error)}
              </p>
            )}
            <div className="actions">
              <button type="submit" className="button-secondary" disabled={fresh.isPending}>
                {t("receive.new_address")}
              </button>
            </div>
          </form>
        </Card>
        </div>
      </div>
    </>
  );
}

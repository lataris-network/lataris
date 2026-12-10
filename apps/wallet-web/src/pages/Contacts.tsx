import { Card, EmptyState, Field, Hash, Icon, Sheet, Table, useAnnounce } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { Link } from "react-router";
import { type BookEntry, wallet } from "../api";
import { usePageTitle } from "../layout";
import { displayLabel } from "../text";
import { Block, errorText, QueryView } from "./common";
import { t } from "../i18n/t";

function AddContact() {
  const client = useQueryClient();
  const announce = useAnnounce();
  const [label, setLabel] = useState("");
  const [address, setAddress] = useState("");
  const [errors, setErrors] = useState<{ label?: string; address?: string; form?: string }>({});
  const [busy, setBusy] = useState(false);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const next: typeof errors = {};
    if (!label.trim()) next.label = t("contacts.give_the_contact_a_name");
    if (!address.trim()) next.address = t("contacts.enter_their_address");
    setErrors(next);
    if (next.label || next.address) return;
    setBusy(true);
    try {
      const v = await wallet.validate(address.trim());
      if (!v.valid) {
        setErrors({ address: t("contacts.not_a_valid_address_for_this", { error: v.error }) });
        return;
      }
      if (v.mine) {
        setErrors({ address: t("contacts.that_is_one_of_your_own") });
        return;
      }
      await wallet.setLabel(v.address, label.trim());
      await client.invalidateQueries({ queryKey: ["book"] });
      announce(t("contacts.v0_added_to_the_address_book", { v0: displayLabel(label) ?? v.address }));
      setLabel("");
      setAddress("");
    } catch (err) {
      setErrors({ form: errorText(err) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <Field id="contact-label" label={t("contacts.name")} error={errors.label}>
        {(p) => <input {...p} type="text" value={label} onChange={(e) => setLabel(e.target.value)} />}
      </Field>
      <Field id="contact-address" label={t("contacts.address")} error={errors.address}>
        {(p) => (
          <input
            {...p}
            type="text"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            value={address}
            onChange={(e) => setAddress(e.target.value)}
          />
        )}
      </Field>
      {errors.form && (
        <p className="field-error" role="alert">
          {errors.form}
        </p>
      )}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={busy}>
          {t("contacts.add_contact")}
        </button>
      </div>
    </form>
  );
}

function Row({ c }: { c: BookEntry }) {
  const client = useQueryClient();
  const announce = useAnnounce();
  const [confirming, setConfirming] = useState(false);
  // The label as shown (it may come from an imported file): no invisible or direction characters.
  const name = displayLabel(c.label) ?? c.address;
  const remove = async () => {
    await wallet.setLabel(c.address, "");
    await client.invalidateQueries({ queryKey: ["book"] });
    announce(t("contacts.label_removed_from_the_address_book", { label: name }));
  };
  return (
    <div className="actions row-actions">
      <Link className="button button-secondary" to={`/send?to=${encodeURIComponent(c.address)}`}>
        <Icon name="send" size={16} />
        {t("contacts.pay")}<span className="visually-hidden"> {name}</span>
      </Link>
      {confirming ? (
        <>
          <button type="button" className="button-danger" onClick={() => void remove()}>
            {t("contacts.remove")}{name}
          </button>
          <button type="button" className="button-quiet" onClick={() => setConfirming(false)}>
            {t("contacts.keep")}
          </button>
        </>
      ) : (
        <button type="button" className="button-quiet" onClick={() => setConfirming(true)}>
          {t("contacts.remove_2")}<span className="visually-hidden"> {name}</span>
        </button>
      )}
    </div>
  );
}

export function ContactsPage() {
  usePageTitle(t("contacts.address_book"));
  const book = useQuery({ queryKey: ["book"], queryFn: wallet.addressBook });
  return (
    <>
      <div className="page-head">
        <h1>{t("contacts.address_book")}</h1>
        <p className="lede">{t("contacts.people_and_places_you_pay_stored")}</p>
      </div>
      <div className="contacts">
          <Block id="contacts-list" title={t("contacts.contacts")}>
            <QueryView query={book} what={t("contacts.address_book_2")}>
              {(all) => {
                const rows = all.filter((r) => !r.mine);
                return rows.length === 0 ? (
                  <Sheet className="empty-sheet">
                    <EmptyState>{t("contacts.no_contacts_yet")}</EmptyState>
                  </Sheet>
                ) : (
                  <Table
                    moreLabel={t("common.more_columns")}
                    caption={t("contacts.your_contacts")}
                    captionHidden
                    reflow={false}
                    rows={rows}
                    rowKey={(r) => r.address}
                    columns={[
                      {
                        header: t("contacts.name"),
                        rowHeader: true,
                        cell: (r) => (
                          <span className="contact">
                            <span className="contact-name">{displayLabel(r.label)}</span>
                            <Hash value={r.address} keep={8} copy />
                          </span>
                        ),
                      },
                      { header: t("contacts.actions"), align: "end", cell: (r) => <Row c={r} /> },
                    ]}
                  />
                );
              }}
            </QueryView>
          </Block>
          <Card title={t("contacts.add_a_contact")}>
            <AddContact />
          </Card>
      </div>
    </>
  );
}

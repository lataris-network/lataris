import { Table } from "@ltr/ui-kit";
import {
  API_TEXT,
  type Endpoint,
  type Field,
  GENERAL,
  GROUPS,
  REGION_CREDIT,
  WALLET_ERRORS,
  WALLET_LIMITS,
} from "../apidocs";
import { usePageTitle } from "../layout";
import { Section } from "./common";

/** A two-column reference table: a name in code, and what it means. */
function FieldTable({
  caption,
  first,
  second,
  rows,
  code = true,
}: {
  caption: string;
  first: string;
  second: string;
  rows: Field[];
  code?: boolean;
}) {
  return (
    <Table
      reflow={false}
      caption={caption}
      captionHidden
      rows={rows}
      rowKey={(r) => r.name}
      columns={[
        { header: first, rowHeader: true, cell: (r) => (code ? <code>{r.name}</code> : r.name) },
        { header: second, cell: (r) => r.text },
      ]}
    />
  );
}

function EndpointView({ e }: { e: Endpoint }) {
  const id = `api-${e.id}`;
  return (
    <article className="api-endpoint" aria-labelledby={id}>
      <h3 id={id} className="api-route">
        <span className="label api-method">{e.method}</span> <code>{e.path}</code>
      </h3>
      <p className="api-summary">{e.summary}</p>
      {e.query && <FieldTable caption={`Query fields of ${e.path}`} first={API_TEXT.query} second={API_TEXT.meaning} rows={e.query} />}
      {e.body && <FieldTable caption={`Body fields of ${e.path}`} first={API_TEXT.body} second={API_TEXT.meaning} rows={e.body} />}
      {e.notes && (
        <ul className="api-notes">
          {e.notes.map((n) => (
            <li key={n}>{n}</li>
          ))}
        </ul>
      )}
      <figure className="api-answer">
        <figcaption className="label">{e.answerLabel ?? API_TEXT.example}</figcaption>
        <pre tabIndex={0}>
          <code>{e.answer}</code>
        </pre>
      </figure>
    </article>
  );
}

export function ApiPage() {
  usePageTitle(API_TEXT.title);
  return (
    <>
      <div className="page-head">
        <h1>{API_TEXT.title}</h1>
        <p className="lede">{API_TEXT.lede}</p>
      </div>
      <div className="stack api-page">
        <p className="section-note api-shortened">{API_TEXT.shortened}</p>
        <Section title="General">
          <FieldTable caption="How every route behaves" first={API_TEXT.setting} second={API_TEXT.meaning} rows={GENERAL} code={false} />
        </Section>
        {GROUPS.map((g) => (
            <Section key={g.id} title={g.title}>
              {g.intro.map((p) => (
                <p key={p} className="card-text">
                  {p}
                </p>
              ))}
              {g.endpoints.map((e) => (
                <EndpointView key={e.id} e={e} />
              ))}
              {g.id === "wallet" && (
                <>
                  <h3 className="card-subhead" id="api-wallet-errors">
                    Errors
                  </h3>
                  <p className="card-text">
                    A failure is <code>{`{"error": text, "code": word}`}</code> with the HTTP status below.
                  </p>
                  <FieldTable caption="Wallet service error codes" first={API_TEXT.code} second={API_TEXT.meaning} rows={WALLET_ERRORS} />
                  <h3 className="card-subhead" id="api-wallet-limits">
                    Limits
                  </h3>
                  <FieldTable caption="Wallet service limits" first={API_TEXT.limit} second={API_TEXT.value} rows={WALLET_LIMITS} code={false} />
                </>
              )}
              {g.id === "region" && (
                <p className="card-text api-credit">
                  <a href={REGION_CREDIT.href} rel="noopener noreferrer">
                    {REGION_CREDIT.text}
                  </a>
                  , licensed{" "}
                  <a href={REGION_CREDIT.licenceHref} rel="noopener noreferrer">
                    {REGION_CREDIT.licence}
                  </a>
                  .
                </p>
              )}
            </Section>
        ))}
      </div>
    </>
  );
}

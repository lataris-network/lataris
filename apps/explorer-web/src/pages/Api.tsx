import {
  type Endpoint,
  type Field,
  GENERAL,
  GROUPS,
  REGION_CREDIT,
  WALLET_ERRORS,
  WALLET_LIMITS,
} from "../apidocs";
import { rich } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { DataTable, Section } from "./common";

/** A two-column reference table: a name (in code unless it is a word), and what it means. Names of routes,
 * fields and codes stay as they are; the words around them are the reader's language. */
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
  rows: { name: string; text: string }[];
  code?: boolean;
}) {
  return (
    <DataTable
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
  const { t } = useTexts();
  const id = `api-${e.id}`;
  const key = `api.ep.${e.id}`;
  const fields = (list: Field[] | undefined, kind: "q" | "b") => list?.map((f) => ({ name: f.name, text: t(`${key}.${kind}.${f.name}`) }));
  const query = fields(e.query, "q");
  const body = fields(e.body, "b");
  return (
    <article className="api-endpoint" aria-labelledby={id}>
      <h3 id={id} className="api-route">
        <span className="label api-method">{e.method}</span> <code>{e.path}</code>
      </h3>
      <p className="api-summary">{t(`${key}.summary`)}</p>
      {query && <FieldTable caption={t("api.query_caption", { path: e.path })} first={t("api.text.query")} second={t("api.text.meaning")} rows={query} />}
      {body && <FieldTable caption={t("api.body_caption", { path: e.path })} first={t("api.text.body")} second={t("api.text.meaning")} rows={body} />}
      {e.notes && (
        <ul className="api-notes">
          {e.notes.map((n, i) => (
            <li key={n}>{t(`${key}.note.${i}`)}</li>
          ))}
        </ul>
      )}
      {/* The example is JSON or event text: never translated, always left to right. */}
      <figure className="api-answer">
        <figcaption className="label">{e.answerLabel ? t(`${key}.label`) : t("api.text.example")}</figcaption>
        <pre tabIndex={0} dir="ltr">
          <code>{e.answer}</code>
        </pre>
      </figure>
    </article>
  );
}

export function ApiPage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("api.text.title"));
  return (
    <>
      <div className="page-head">
        <h1>{t("api.text.title")}</h1>
        <p className="lede">{t("api.text.lede")}</p>
      </div>
      <div className="stack api-page">
        <p className="section-note api-shortened">{t("api.text.shortened")}</p>
        <Section title={t("api.general")}>
          <FieldTable
            caption={t("api.general_caption")}
            first={t("api.text.setting")}
            second={t("api.text.meaning")}
            rows={GENERAL.map((g, i) => ({ name: t(`api.general.${i}.name`), text: t(`api.general.${i}.text`) }))}
            code={false}
          />
        </Section>
        {GROUPS.map((g) => (
          <Section key={g.id} title={t(`api.group.${g.id}.title`)}>
            {g.intro.map((p, i) => (
              <p key={p} className="card-text">
                {t(`api.group.${g.id}.intro.${i}`)}
              </p>
            ))}
            {g.endpoints.map((e) => (
              <EndpointView key={e.id} e={e} />
            ))}
            {g.id === "wallet" && (
              <>
                <h3 className="card-subhead" id="api-wallet-errors">
                  {t("api.errors")}
                </h3>
                <p className="card-text">{rich(x, "api.errors_intro", { shape: <code dir="ltr">{`{"error": text, "code": word}`}</code> })}</p>
                <FieldTable
                  caption={t("api.errors_caption")}
                  first={t("api.text.code")}
                  second={t("api.text.meaning")}
                  rows={WALLET_ERRORS.map((e) => ({ name: e.name, text: t(`api.error.${e.name}`) }))}
                />
                <h3 className="card-subhead" id="api-wallet-limits">
                  {t("api.limits")}
                </h3>
                <FieldTable
                  caption={t("api.limits_caption")}
                  first={t("api.text.limit")}
                  second={t("api.text.value")}
                  rows={WALLET_LIMITS.map((l, i) => ({ name: t(`api.limit.${i}.name`), text: t(`api.limit.${i}.text`) }))}
                  code={false}
                />
              </>
            )}
            {g.id === "region" && (
              <p className="card-text api-credit">
                {rich(x, "api.credit", {
                  credit: (
                    <a href={REGION_CREDIT.href} rel="noopener noreferrer">
                      {REGION_CREDIT.text}
                    </a>
                  ),
                  licence: (
                    <a href={REGION_CREDIT.licenceHref} rel="noopener noreferrer">
                      {REGION_CREDIT.licence}
                    </a>
                  ),
                })}
              </p>
            )}
          </Section>
        ))}
      </div>
    </>
  );
}

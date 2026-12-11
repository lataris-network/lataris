import { More, Page, Section, Side, Terms } from "../components";
import { useI18n } from "../i18n/use";
import { REPORT_VULNERABILITY_URL } from "../links";

export function SecurityPage() {
  const x = useI18n();
  return (
    <Page
      path="/security"
      lede={x.t("security.lede")}
      aside={
        <>
          <p className="side-label">{x.t("security.terms.title")}</p>
          <Terms
            label={x.t("security.terms.title")}
            items={[
              { label: x.t("security.terms.how"), value: x.t("security.terms.how.value") },
              { label: x.t("security.terms.ack"), value: x.t("security.terms.ack.value") },
              { label: x.t("security.terms.assessment"), value: x.t("security.terms.assessment.value") },
              { label: x.t("security.terms.disclosure"), value: x.t("security.terms.disclosure.value") },
            ]}
          />
        </>
      }
    >
      <Section id="audit" title={x.t("security.audit.title")}>
        <p>{x.t("security.audit.p1")}</p>
        <p>{x.t("security.audit.p2")}</p>
        <More doc="audit">{x.t("security.audit.more")}</More>
      </Section>

      <Section id="protects" title={x.t("security.protects.title")}>
        <ul>
          <li>{x.rich("security.protects.spending")}</li>
          <li>{x.rich("security.protects.unspent")}</li>
          <li>{x.rich("security.protects.peers")}</li>
          <li>{x.rich("security.protects.wallet")}</li>
        </ul>
      </Section>

      <Section id="limits" title={x.t("security.limits.title")}>
        <ul className="gaps">
          <li>{x.t("security.limits.visible")}</li>
          <li>{x.t("security.limits.break")}</li>
          <li>{x.t("security.limits.path")}</li>
          <li>{x.t("security.limits.words")}</li>
          <li>{x.t("security.limits.signin")}</li>
          <li>{x.t("security.limits.memory")}</li>
        </ul>
        <More doc="threatModel">{x.t("security.limits.more")}</More>
      </Section>

      <Section id="report" title={x.t("security.report.title")}>
        <p>{x.t("security.report.p1")}</p>
        <ul>
          <li>{x.t("security.report.include")}</li>
          <li>{x.t("security.report.test")}</li>
        </ul>
        <Side>
          <p className="captioned">
            <a className="button button-secondary" href={REPORT_VULNERABILITY_URL}>
              {x.t("security.report.button")}
            </a>
            <span className="caption">{x.t("security.report.caption")}</span>
          </p>
        </Side>
        <More doc="security">{x.t("security.report.more")}</More>
      </Section>
    </Page>
  );
}

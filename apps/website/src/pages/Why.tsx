import { More, Note, Page, Section } from "../components";
import { ENCODING, p2pqhPayment } from "../economics";
import { useI18n } from "../i18n/use";

const PAYMENT = p2pqhPayment();

/** The page in one object: what Shor's algorithm breaks against what Grover's only weakens, in the words of
 * the two sections below. */
function TwoSides() {
  const x = useI18n();
  return (
    <div className="two-sides" role="group" aria-label={x.t("why.sides.label")}>
      <div>
        <h2 className="side-label">{x.t("why.sides.break")}</h2>
        <ul>
          <li>{x.t("why.sides.break.1")}</li>
          <li>{x.t("why.sides.break.2")}</li>
          <li>{x.t("why.sides.break.3")}</li>
        </ul>
        <p className="two-sides-why">{x.t("why.sides.break.why")}</p>
      </div>
      <div>
        <h2 className="side-label">{x.t("why.sides.keep")}</h2>
        <ul>
          <li>{x.t("why.sides.keep.1")}</li>
          <li>{x.t("why.sides.keep.2")}</li>
          <li>{x.t("why.sides.keep.3")}</li>
        </ul>
        <p className="two-sides-why">{x.t("why.sides.keep.why")}</p>
      </div>
    </div>
  );
}

export function WhyPage() {
  const x = useI18n();
  return (
    <Page path="/why" lede={x.t("why.lede")} aside={<TwoSides />}>
      <Section id="what-breaks" title={x.t("why.breaks.title")}>
        <p>{x.t("why.breaks.p1")}</p>
        <p>{x.t("why.breaks.p2")}</p>
        <ul>
          <li>{x.t("why.breaks.li1")}</li>
          <li>{x.t("why.breaks.li2")}</li>
        </ul>
        <p>{x.t("why.breaks.p3")}</p>
      </Section>

      <Section id="what-does-not" title={x.t("why.not.title")}>
        <ul>
          <li>{x.rich("why.not.hash")}</li>
          <li>{x.rich("why.not.pow")}</li>
          <li>{x.rich("why.not.words")}</li>
        </ul>
      </Section>

      <Section id="when" title={x.t("why.when.title")}>
        <p>{x.t("why.when.p1")}</p>
        <p>{x.t("why.when.p2")}</p>
      </Section>

      <Section id="what-lataris-does" title={x.t("why.does.title")}>
        <ul>
          <li>{x.rich("why.does.li1")}</li>
          <li>{x.t("why.does.li2")}</li>
          <li>{x.t("why.does.li3")}</li>
          <li>{x.t("why.does.li4")}</li>
          <li>{x.rich("why.does.li5")}</li>
        </ul>
      </Section>

      <Section id="limits" title={x.t("why.limits.title")}>
        <Note tone="warn">
          <p>{x.t("why.limits.warn")}</p>
        </Note>
        <p>
          {x.rich("why.limits.size", {
            key: x.n(ENCODING.mldsaPublicKeyBytes),
            signature: x.n(ENCODING.mldsaSignatureBytes),
            payment: x.n(PAYMENT.baseBytes + PAYMENT.witnessBytes),
          })}
        </p>
        <More doc="threatModel">{x.t("why.limits.more")}</More>
      </Section>
    </Page>
  );
}

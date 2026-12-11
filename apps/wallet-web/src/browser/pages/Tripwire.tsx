// The tripwire: this site sent code that is not a signed release, and the wallet was closed. The one thing
// to say, and the way out.

import { VisuallyHidden } from "@ltr/ui-kit";
import { t } from "../../i18n/t";
import { useBrowserTitle, useFocusHeading } from "../BrowserLayout";

export function Tripwire() {
  useBrowserTitle(t("tripwire.dont_enter_your_password"));
  const heading = useFocusHeading();
  return (
    <div className="stack tripwire" role="alert">
      <div className="page-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("tripwire.dont_enter_your_password")}
        </h1>
      </div>
      <p className="lede">{t("tripwire.this_site_sent_code_that_is")}</p>
      <div className="actions">
        <a className="button key-tag" href="https://lataris.com/download" target="_blank" rel="noopener">
          {t("tripwire.get_the_desktop_app")}
          <VisuallyHidden>{t("tripwire.opens_in_a_new_tab")}</VisuallyHidden>
        </a>
      </div>
    </div>
  );
}

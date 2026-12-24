// "Save the setup file" of a loaded shared wallet: where the overview's reminder leads while this setup's file was not
// said to be saved (`multisig.setup_saved`), after a creation cut short or keys added later.
import { Panel } from "@ltr/ui-kit";
import { useNavigate } from "react-router";
import { t } from "../i18n/t";
import { usePageTitle } from "../layout";
import { sharedOf } from "../shared";
import { useLoaded } from "../wallet";
import { SaveSetup } from "./SharedParts";

export function SetupFilePage() {
  const navigate = useNavigate();
  const id = sharedOf(useLoaded())?.setup_id;
  usePageTitle(t("shared.save_the_setup_file"));
  return (
    <div className="stack">
      <div className="page-head">
        <h1>{t("shared.save_the_setup_file")}</h1>
      </div>
      <div className="flow">
        <Panel className="flow-plate stack-s">
          <SaveSetup action={t("shared.done")} {...(id ? { id } : {})} onSaved={() => void navigate("/")} />
        </Panel>
      </div>
    </div>
  );
}

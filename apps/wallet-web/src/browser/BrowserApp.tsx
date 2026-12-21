// The browser wallet (wallet.lataris.com): which screen shows follows the vault's state.
//   starting     the worker is loading
//   unsupported  this browser cannot run the wallet
//   none         no wallet here: welcome, create, restore, open a wallet file
//   closed       a wallet is stored, sealed: unlock (or restore, when the password is forgotten)
//   view|unlocked  the wallet: the overview, send, receive, history, address book, settings
//   elsewhere    another tab has it ("Use it here")
//   tripwire     this site sent code that is not a signed release
// An onboarding flow that ends in a result (the restore's count, the keep-data notice) holds its screen
// while the vault changes state under it, and lets go when the person continues.

import "./browser.css";
import { Loading } from "@ltr/ui-kit";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { Link, Navigate, Route, Routes, useLocation, useNavigate } from "react-router";
import { t } from "../i18n/t";
import type { MadeSheets } from "../pages/SheetsMaker";
import { ContactsPage } from "../pages/Contacts";
import { HistoryPage } from "../pages/History";
import { ReceivePage } from "../pages/Receive";
import { RecoveryCardPage } from "../pages/RecoveryCard";
import { SendPage } from "../pages/Send";
import { TxPage } from "../pages/Tx";
import { useWalletChanges } from "../wallet";
import { BrowserLayout, OnboardingContext, useBrowserTitle, useFocusHeading, useOnboarding } from "./BrowserLayout";
import { CreateCheck } from "./pages/CreateCheck";
import { CreatePassword } from "./pages/CreatePassword";
import { CreateWords } from "./pages/CreateWords";
import { Dashboard, markJustCreated } from "./pages/Dashboard";
import { KeepData } from "./pages/KeepData";
import { OpenFile } from "./pages/OpenFile";
import { OtherTab } from "./pages/OtherTab";
import { Tripwire } from "./pages/Tripwire";
import { VaultRestore } from "./pages/VaultRestore";
import { VaultSettings } from "./pages/VaultSettings";
import { VaultUnlock } from "./pages/VaultUnlock";
import { VaultWelcome } from "./pages/VaultWelcome";
import { useVault } from "./vault";

/** Why the vault was refused or closed, as a plain notice above the screens (the worker's `problem`). */
function Problem() {
  const { problem } = useVault();
  if (problem === null) return null;
  return (
    <div className="notice notice-warn" role="alert">
      <p>
        {problem === "testnet_reset" && t("browserapp.the_test_network_was_reset_this_wallets")}
        {problem === "inconsistent" && (
          <>
            {t("browserapp.this_browsers_wallet_data_is_inconsistent")}{" "}
            <Link to="/restore?replace=1">{t("browserapp.restore_with_your_recovery_words")}</Link>
          </>
        )}
        {problem === "integrity" && t("browserapp.the_wallets_code_failed_its_check_use")}
      </p>
    </div>
  );
}

/** The routes of an onboarding flow. */
const FLOW_PATHS = ["/create", "/restore", "/open"];

/** This browser lacks Web Workers, IndexedDB or WebAssembly. */
function Unsupported() {
  useBrowserTitle(t("browserapp.this_browser_cannot_run_the_wallet"));
  const heading = useFocusHeading();
  return (
    <div className="stack unsupported">
      <div className="page-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("browserapp.this_browser_cannot_run_the_wallet")}
        </h1>
      </div>
      <p className="lede">{t("browserapp.the_wallet_needs_a_current_browser")}</p>
      <div className="actions">
        <a className="button key-tag" href="https://lataris.com/download">
          {t("browserapp.get_the_desktop_app")}
        </a>
      </div>
    </div>
  );
}

/** Create: the words, the check, the password, then (when the browser may delete the data) the notice. */
function CreateFlow() {
  const navigate = useNavigate();
  const { release } = useOnboarding();
  const [step, setStep] = useState<"words" | "check" | "password" | "keep">("words");
  const [again, setAgain] = useState(false);
  // Sheets of the recovery words were made (the optional second backup): checked next, in place of three words.
  const [made, setMade] = useState<MadeSheets | null>(null);
  const finish = () => {
    release();
    void navigate("/", { replace: true });
  };
  switch (step) {
    case "words":
      return (
        <CreateWords
          key={again ? "again" : "first"}
          again={again}
          made={made}
          onMade={(m) => {
            setMade(m);
            setStep("check");
          }}
          onNext={() => setStep("check")}
        />
      );
    case "check":
      return (
        <CreateCheck
          made={made}
          onBack={() => {
            setAgain(true);
            setStep("words");
          }}
          onDone={() => setStep("password")}
        />
      );
    case "password":
      return (
        <CreatePassword
          sheets={made !== null}
          onCreated={(persisted) => {
            setMade(null);
            markJustCreated();
            if (persisted === false) setStep("keep");
            else finish();
          }}
        />
      );
    case "keep":
      return <KeepData onDone={finish} />;
  }
}

/** Receive: the keep-data notice comes first while it is unanswered and the browser may delete the data. */
function ReceiveGate() {
  const vault = useVault();
  const [seen, setSeen] = useState(false);
  if (vault.needsKeepDataNotice && vault.persisted === false && !seen) return <KeepData onDone={() => setSeen(true)} />;
  return <ReceivePage />;
}

/** The open wallet's pages: the existing ones where they fit, the browser's own where they differ. */
function SignedIn() {
  useWalletChanges();
  return (
    <Routes>
      <Route path="/" element={<Dashboard />} />
      <Route path="/send" element={<SendPage />} />
      <Route path="/receive" element={<ReceiveGate />} />
      <Route path="/history" element={<HistoryPage />} />
      <Route path="/tx/:txid" element={<TxPage />} />
      <Route path="/contacts" element={<ContactsPage />} />
      <Route path="/settings" element={<VaultSettings />} />
      <Route path="/recovery-card" element={<RecoveryCardPage />} />
      <Route path="/unlock" element={<VaultUnlock />} />
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
  );
}

function Onboarding() {
  return (
    <Routes>
      <Route path="/" element={<VaultWelcome />} />
      <Route path="/create" element={<CreateFlow />} />
      <Route path="/restore" element={<VaultRestore />} />
      <Route path="/open" element={<OpenFile />} />
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
  );
}

export function BrowserApp() {
  const vault = useVault();
  const { pathname } = useLocation();
  const [held, setHeld] = useState(false);
  const onboarding = useMemo(() => ({ hold: () => setHeld(true), release: () => setHeld(false) }), []);
  const inFlow = FLOW_PATHS.includes(pathname);
  // Leaving the flow's screens lets go of the hold.
  useEffect(() => {
    if (!inFlow) setHeld(false);
  }, [inFlow]);

  const holding = held && inFlow;
  const open = vault.state === "view" || vault.state === "unlocked";

  let content: ReactNode;
  switch (vault.state) {
    case "starting":
      content = <Loading what={t("browserapp.your_wallet")} />;
      break;
    case "unsupported":
      content = <Unsupported />;
      break;
    case "elsewhere":
      content = <OtherTab />;
      break;
    case "tripwire":
      content = <Tripwire />;
      break;
    case "none":
      content = <Onboarding />;
      break;
    case "closed":
      // The restore of a forgotten password is one of the onboarding routes, so its screen stays the same
      // one (and keeps its scan) whether the flow holds it or not.
      content = holding || pathname === "/restore" ? <Onboarding /> : <VaultUnlock />;
      break;
    case "view":
    case "unlocked":
      content = holding ? <Onboarding /> : <SignedIn />;
      break;
  }

  return (
    <OnboardingContext.Provider value={onboarding}>
      <BrowserLayout nav={open && !holding}>
        <Problem />
        {content}
      </BrowserLayout>
    </OnboardingContext.Provider>
  );
}

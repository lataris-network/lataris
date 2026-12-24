import { EmptyState, ErrorMessage, Loading } from "@ltr/ui-kit";
import { useEffect } from "react";
import { Link, Navigate, Route, Routes, useLocation, useNavigate } from "react-router";
import { HOLD_PATH, sessionEnded, useBackupHold } from "./backup";
import { Layout, usePageTitle } from "./layout";
import { errorText } from "./pages/common";
import { ConnectPage } from "./pages/Connect";
import { ContactsPage } from "./pages/Contacts";
import { CreatePage } from "./pages/Create";
import { HistoryPage } from "./pages/History";
import { MessagesPage } from "./pages/Messages";
import { OverviewPage } from "./pages/Overview";
import { ReceivePage } from "./pages/Receive";
import { RequestPage, RequestsPage } from "./pages/Requests";
import { RecoveryCardPage } from "./pages/RecoveryCard";
import { isRestoring, restoredState, RestorePage } from "./pages/Restore";
import { SavingsPage } from "./pages/Savings";
import { VaultsPage } from "./pages/Vaults";
import { vaultsOffered } from "./vaults";
import { SendPage } from "./pages/Send";
import { SharedCreatePage } from "./pages/SharedCreate";
import { SharedSignPage } from "./pages/SharedPay";
import { KeyFilePage } from "./pages/SharedKeyFile";
import { SharedRestorePage } from "./pages/SharedRestore";
import { SetupFilePage } from "./pages/SharedSetupFile";
import { SettingsPage } from "./pages/Settings";
import { SwapPage } from "./pages/Swap";
import { SwapListPage } from "./pages/SwapList";
import { SwapProgressPage } from "./pages/SwapProgress";
import { TransferPage } from "./pages/Transfer";
import { TxPage } from "./pages/Tx";
import { UnlockPage } from "./pages/Unlock";
import { WelcomePage } from "./pages/Welcome";
import { SignerExportPage, SignerHomePage, SignerSetupPage, SignerSignPage, SignerWelcomePage } from "./pages/Signer";
import { WatchOnlyPage } from "./pages/WatchOnly";
import { can } from "./backend";
import { inAndroidApp } from "./network";
import { PHONE_SIGNER_OFFERED, signerBridge, useMode } from "./signer";
import { ScreenReporter } from "./screen";
import { useSession } from "./session";
import { isShared, keysPending } from "./shared";
import { useWalletChanges, useWalletInfo } from "./wallet";
import { t } from "./i18n/t";

/** No page at this address: the kit's empty state (a sentence, the next step as a quiet button, the small
 * empty box), as the explorer's 404 has it. */
function NotFoundPage() {
  usePageTitle(t("app.page_not_found"));
  return (
    <div className="not-found">
      <div className="page-head">
        <h1>{t("app.page_not_found")}</h1>
      </div>
      <EmptyState
        action={
          <Link className="button button-quiet" to="/">
            {t("app.go_to_the_overview")}
          </Link>
        }
      >
        {t("app.there_is_no_page_at_this")}
      </EmptyState>
    </div>
  );
}

function SignedIn() {
  const info = useWalletInfo();
  useWalletChanges();
  const { pathname } = useLocation();
  const navigate = useNavigate();
  // From `createwallet` until the words are checked, every route is held on the flow (backup.ts): a link, back,
  // a typed address or a reload lands on it again (after a reload, from the password that shows the words again).
  const hold = useBackupHold(info.data);
  // In the Android app, its mode: an offline signer has screens of its own (pages/Signer.tsx).
  const mode = useMode();
  useEffect(() => {
    if (hold !== null && pathname !== HOLD_PATH) void navigate(HOLD_PATH);
  }, [hold, pathname, navigate]);
  if (info.isPending || mode === undefined) {
    return (
      <Layout nav={false}>
        <Loading what={t("app.your_wallet")} />
      </Layout>
    );
  }
  if (info.isError) {
    return (
      <Layout nav={false}>
        <ErrorMessage title={t("app.could_not_reach_the_wallet_service")} detail={errorText(info.error)} />
      </Layout>
    );
  }
  const loaded = info.data.loaded;
  const shared = isShared(info.data);
  const sharedCreate = pathname === "/shared/create";
  const sharedRestore = pathname === "/shared/restore";
  const setup = pathname === "/create" || pathname === "/restore" || sharedCreate || sharedRestore;
  // This device's keys wait for their shared wallet: no other wallet is made (the service refuses it too). The start page
  // says how to go on, or to start over.
  const waiting = hold === null && can("multisig") && keysPending(info.data);
  // The creation page keeps its place in the tree whether or not it holds the routes, so that nothing of it is lost
  // when the hold begins.
  const creating = hold !== null || pathname === "/create";
  // The shared wallet's creation keeps its place too: its last steps (the setup file) are shown with the wallet loaded.
  // So does its restore, whose way to the overview carries the notice.
  return (
    <Layout nav={loaded && !setup && hold === null} held={hold !== null}>
      {waiting && ((setup && !sharedCreate) || pathname === "/watch-only") ? (
        <Navigate to="/" replace />
      ) : creating ? (
        <CreatePage />
      ) : sharedRestore && hold === null && can("multisig") ? (
        <SharedRestorePage />
      ) : sharedCreate && hold === null && can("multisig") ? (
        <SharedCreatePage />
      ) : (
      <Routes>
        <Route path="/restore" element={loaded && !isRestoring() ? <Navigate to="/" replace state={restoredState()} /> : <RestorePage />} />
        {loaded && mode === "signer" ? (
          <>
            <Route path="/" element={<SignerHomePage />} />
            <Route path="/signer/export" element={<SignerExportPage />} />
            <Route path="/signer/sign" element={<SignerSignPage />} />
            <Route path="/settings" element={<SettingsPage />} />
            <Route path="/recovery-card" element={<RecoveryCardPage />} />
            <Route path="/unlock" element={<UnlockPage />} />
            <Route path="*" element={<NotFoundPage />} />
          </>
        ) : loaded ? (
          <>
            <Route path="/" element={<OverviewPage />} />
            <Route path="/send" element={<SendPage />} />
            <Route path="/receive" element={<ReceivePage />} />
            {!shared && <Route path="/requests" element={<RequestsPage />} />}
            {!shared && <Route path="/requests/:id" element={<RequestPage />} />}
            {!shared && <Route path="/swap" element={<SwapPage />} />}
            {!shared && <Route path="/swaps" element={<SwapListPage />} />}
            {!shared && <Route path="/swaps/:id" element={<SwapProgressPage />} />}
            <Route path="/history" element={<HistoryPage />} />
            <Route path="/tx/:txid" element={<TxPage />} />
            <Route path="/contacts" element={<ContactsPage />} />
            <Route path="/settings" element={<SettingsPage />} />
            {!shared && <Route path="/recovery-card" element={<RecoveryCardPage />} />}
            {!shared && <Route path="/transfer" element={<TransferPage />} />}
            {!shared && <Route path="/messages" element={<MessagesPage />} />}
            {!shared && <Route path="/savings" element={<SavingsPage />} />}
            {shared && <Route path="/shared/sign" element={<SharedSignPage />} />}
            {shared && <Route path="/shared/setup-file" element={<SetupFilePage />} />}
            {vaultsOffered() && <Route path="/vaults" element={<VaultsPage />} />}
            <Route path="/unlock" element={<UnlockPage />} />
            <Route path="*" element={<NotFoundPage />} />
          </>
        ) : mode === "signer" ? (
          <Route path="*" element={<SignerWelcomePage />} />
        ) : (
          <>
            {signerBridge() !== null && <Route path="/signer/setup" element={<SignerSetupPage />} />}
            {can("multisig") && <Route path="/shared/key-file" element={<KeyFilePage />} />}
            {PHONE_SIGNER_OFFERED && can("watchonly") && !inAndroidApp() && (
              <Route path="/watch-only" element={<WatchOnlyPage />} />
            )}
            <Route path="*" element={<WelcomePage />} />
          </>
        )}
      </Routes>
      )}
    </Layout>
  );
}

function Shell() {
  const { state } = useSession();
  // A session that ended takes an unfinished creation's words and password out of the page's memory (backup.ts).
  const signedOut = state.status === "signed-out";
  useEffect(() => {
    if (signedOut) sessionEnded();
  }, [signedOut]);
  if (state.status === "checking") {
    return (
      <Layout nav={false}>
        <Loading what={t("app.your_wallet")} />
      </Layout>
    );
  }
  if (state.status === "signed-out") {
    return (
      <Layout nav={false}>
        <ConnectPage message={state.message} />
      </Layout>
    );
  }
  return <SignedIn />;
}

export function App() {
  return (
    <>
      {/* In the Android app, the one place the page says that no secret is on screen (screen.tsx). */}
      <ScreenReporter />
      <Shell />
    </>
  );
}

import { EmptyState, ErrorMessage, Loading } from "@ltr/ui-kit";
import { Link, Navigate, Route, Routes, useLocation } from "react-router";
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
import { SendPage } from "./pages/Send";
import { SettingsPage } from "./pages/Settings";
import { SwapPage } from "./pages/Swap";
import { SwapListPage } from "./pages/SwapList";
import { SwapProgressPage } from "./pages/SwapProgress";
import { TransferPage } from "./pages/Transfer";
import { TxPage } from "./pages/Tx";
import { UnlockPage } from "./pages/Unlock";
import { WelcomePage } from "./pages/Welcome";
import { useSession } from "./session";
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
  if (info.isPending) {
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
  const setup = pathname === "/create" || pathname === "/restore";
  return (
    <Layout nav={loaded && !setup}>
      <Routes>
        <Route path="/create" element={<CreatePage />} />
        <Route path="/restore" element={loaded && !isRestoring() ? <Navigate to="/" replace state={restoredState()} /> : <RestorePage />} />
        {loaded ? (
          <>
            <Route path="/" element={<OverviewPage />} />
            <Route path="/send" element={<SendPage />} />
            <Route path="/receive" element={<ReceivePage />} />
            <Route path="/requests" element={<RequestsPage />} />
            <Route path="/requests/:id" element={<RequestPage />} />
            <Route path="/swap" element={<SwapPage />} />
            <Route path="/swaps" element={<SwapListPage />} />
            <Route path="/swaps/:id" element={<SwapProgressPage />} />
            <Route path="/history" element={<HistoryPage />} />
            <Route path="/tx/:txid" element={<TxPage />} />
            <Route path="/contacts" element={<ContactsPage />} />
            <Route path="/settings" element={<SettingsPage />} />
            <Route path="/recovery-card" element={<RecoveryCardPage />} />
            <Route path="/transfer" element={<TransferPage />} />
            <Route path="/messages" element={<MessagesPage />} />
            <Route path="/savings" element={<SavingsPage />} />
            <Route path="/unlock" element={<UnlockPage />} />
            <Route path="*" element={<NotFoundPage />} />
          </>
        ) : (
          <Route path="*" element={<WelcomePage />} />
        )}
      </Routes>
    </Layout>
  );
}

export function App() {
  const { state } = useSession();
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

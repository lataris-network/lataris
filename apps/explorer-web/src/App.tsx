import { Route, Routes } from "react-router";
import { Layout } from "./layout";
import { AddressPage } from "./pages/Address";
import { ApiPage } from "./pages/Api";
import { BlockPage } from "./pages/Block";
import { BlocksPage } from "./pages/Blocks";
import { HomePage } from "./pages/Home";
import { InsightsPage } from "./pages/Insights";
import { MempoolPage } from "./pages/Mempool";
import { MiningPage } from "./pages/Mining";
import { NetworkPage } from "./pages/Network";
import { NotFoundPage } from "./pages/NotFound";
import { OutputsPage } from "./pages/Outputs";
import { SearchPage } from "./pages/Search";
import { SupplyPage } from "./pages/Supply";
import { TxPage } from "./pages/Tx";
import { VerifyFilePage } from "./pages/VerifyFile";

export function App() {
  return (
    <Layout>
      <Routes>
        <Route path="/" element={<HomePage />} />
        <Route path="/blocks" element={<BlocksPage />} />
        <Route path="/block/:id" element={<BlockPage />} />
        <Route path="/tx/:txid" element={<TxPage />} />
        <Route path="/address/:address" element={<AddressPage />} />
        <Route path="/mempool" element={<MempoolPage />} />
        <Route path="/insights" element={<InsightsPage />} />
        <Route path="/supply" element={<SupplyPage />} />
        <Route path="/mining" element={<MiningPage />} />
        <Route path="/network" element={<NetworkPage />} />
        <Route path="/outputs" element={<OutputsPage />} />
        <Route path="/search" element={<SearchPage />} />
        <Route path="/verify-file" element={<VerifyFilePage />} />
        <Route path="/api-docs" element={<ApiPage />} />
        <Route path="*" element={<NotFoundPage />} />
      </Routes>
    </Layout>
  );
}

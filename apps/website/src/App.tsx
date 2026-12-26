import type { ComponentType } from "react";
import { Route, Routes } from "react-router";
import { Layout } from "./layout";
import { CommunityPage } from "./pages/Community";
import { CryptographyPage } from "./pages/Cryptography";
import { DevelopersPage } from "./pages/Developers";
import { DownloadPage } from "./pages/Download";
import { FaqPage } from "./pages/Faq";
import { HomePage } from "./pages/Home";
import { HowItWorksPage } from "./pages/HowItWorks";
import { MiningPage } from "./pages/Mining";
import { MonetaryPolicyPage } from "./pages/MonetaryPolicy";
import { NotFoundPage } from "./pages/NotFound";
import { RunANodePage } from "./pages/RunANode";
import { SecurityPage } from "./pages/Security";
import { StatusPage } from "./pages/Status";
import { TestnetPage } from "./pages/Testnet";
import { WalletsPage } from "./pages/Wallets";
import { WhyPage } from "./pages/Why";
import { LOCALES, localePath } from "./i18n/paths";
import { ROUTES } from "./routes";

/** Each route's page; a route without one fails the unit tests. */
export const PAGES: Record<string, ComponentType> = {
  "/": HomePage,
  "/why": WhyPage,
  "/how-it-works": HowItWorksPage,
  "/monetary-policy": MonetaryPolicyPage,
  "/cryptography": CryptographyPage,
  "/security": SecurityPage,
  "/download": DownloadPage,
  "/wallets": WalletsPage,
  "/run-a-node": RunANodePage,
  "/mining": MiningPage,
  "/testnet": TestnetPage,
  "/developers": DevelopersPage,
  "/community": CommunityPage,
  "/status": StatusPage,
  "/faq": FaqPage,
};

export function App() {
  return (
    <Layout>
      <Routes>
        {/* Every page in every language: English at its own address, the others under their code. */}
        {LOCALES.flatMap((l) =>
          ROUTES.map((r) => {
            const Page = PAGES[r.path] ?? NotFoundPage;
            return <Route key={`${l}${r.path}`} path={localePath(l, r.path)} element={<Page />} />;
          }),
        )}
        <Route path="*" element={<NotFoundPage />} />
      </Routes>
    </Layout>
  );
}

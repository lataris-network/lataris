import { Block, DesktopDownload, More, Page, Section } from "../components";
import { WALLET_DEFAULT_MAX_FEE_RATE } from "../economics";
import { SWAP } from "../facts";
import { useI18n } from "../i18n/use";

export function WalletsPage() {
  const x = useI18n();
  return (
    <Page path="/wallets" lede={x.t("wallets.lede")}>
      <DesktopDownload title={x.t("wallets.desktop.title")} item={x.rich("wallets.desktop.tor")} />

      <Section id="web" title={x.t("wallets.web.title")}>
        <p>{x.rich("wallets.web.p1")}</p>
        <ul>
          <li>{x.t("wallets.web.li1")}</li>
          <li>{x.t("wallets.web.li2")}</li>
          <li>{x.t("wallets.web.li3")}</li>
          <li>{x.t("wallets.web.li4")}</li>
          <li>{x.t("wallets.web.li5")}</li>
        </ul>
        <p>{x.rich("wallets.web.p2")}</p>
        <ul>
          <li>{x.t("wallets.web.li6")}</li>
          <li>{x.t("wallets.web.li7")}</li>
          <li>{x.t("wallets.web.li8")}</li>
          <li>{x.t("wallets.web.li9")}</li>
          <li>{x.t("wallets.web.li10")}</li>
          <li>{x.t("wallets.web.li11")}</li>
        </ul>
      </Section>

      <Section id="swaps" title={x.t("wallets.swaps.title")}>
        <p>{x.t("wallets.swaps.p1")}</p>
        <ul>
          <li>{x.t("wallets.swaps.li1", { seconds: x.n(SWAP.quoteSeconds) })}</li>
          <li>{x.t("wallets.swaps.li2")}</li>
          <li>{x.t("wallets.swaps.li3")}</li>
        </ul>
        <More doc="swaps">{x.t("wallets.swaps.more")}</More>
      </Section>

      <Section id="requests" title={x.t("wallets.requests.title")}>
        <p>{x.rich("wallets.requests.p1")}</p>
        <Block>{"lataris:<address>?amount=<LTR>&label=<text>&message=<text>"}</Block>
        <ul>
          <li>{x.t("wallets.requests.li1", { bytes: x.n(4096) })}</li>
          <li>{x.rich("wallets.requests.li2")}</li>
          <li>{x.rich("wallets.requests.li3")}</li>
          <li>{x.t("wallets.requests.li4")}</li>
        </ul>
      </Section>

      <Section id="pay-page" title={x.t("wallets.pay.title")}>
        <p>{x.rich("wallets.pay.p1")}</p>
        <ul>
          <li>{x.rich("wallets.pay.li1")}</li>
          <li>{x.rich("wallets.pay.li2")}</li>
          <li>{x.rich("wallets.pay.li3", { count: x.n(10) })}</li>
          <li>{x.rich("wallets.pay.li4")}</li>
        </ul>
        <p>{x.t("wallets.pay.p2")}</p>
        <More doc="pay">{x.t("wallets.pay.more")}</More>
      </Section>

      <Section id="coins" title={x.t("wallets.coins.title")}>
        <ul>
          <li>{x.rich("wallets.coins.control")}</li>
          <li>{x.rich("wallets.coins.labels")}</li>
          <li>
            {x.rich("wallets.coins.cap", { rate: x.n(WALLET_DEFAULT_MAX_FEE_RATE), fee: x.dec(0.01, 2), max: x.n(1000) })}
          </li>
          <li>{x.rich("wallets.coins.dust")}</li>
        </ul>
      </Section>

      <Section id="shared-wallets" title={x.t("wallets.shared.title")}>
        <p>{x.t("wallets.shared.p1")}</p>
        <p>{x.t("wallets.shared.p2")}</p>
        <ul>
          <li>{x.rich("wallets.shared.li1")}</li>
          <li>{x.rich("wallets.shared.li2")}</li>
          <li>{x.rich("wallets.shared.li3")}</li>
        </ul>
        <p>{x.rich("wallets.shared.keep")}</p>
        <p>{x.t("wallets.shared.pay")}</p>
        <p>{x.rich("wallets.shared.where")}</p>
        <p>{x.rich("wallets.shared.limits")}</p>
        <More doc="wallet">{x.t("wallets.qr.more")}</More>
      </Section>

      <Section id="backup" title={x.t("wallets.backup.title")}>
        <p>{x.rich("wallets.backup.p1")}</p>
        <p>{x.t("wallets.backup.sheets")}</p>
        <p>{x.t("wallets.backup.p2")}</p>
        <p>{x.rich("wallets.backup.p3")}</p>
        <p>{x.rich("wallets.backup.shared")}</p>
      </Section>

      <Section id="confirmations" title={x.t("wallets.confirmations.title")}>
        <p>{x.t("wallets.confirmations.p1")}</p>
      </Section>

      <Section id="cli" title={x.t("wallets.cli.title")}>
        <p>{x.rich("wallets.cli.p1")}</p>
        <Block wide>{`target/release/ltr-walletd &
wcli() { target/release/ltr-wallet-cli call --rpcwait 30 "$@"; }
wcli createwallet -      # ${x.t("wallets.cli.create_note")}
wcli getnewaddress
wcli getbalances`}</Block>
        <p>{x.rich("wallets.cli.p2")}</p>
      </Section>

      <Section id="offline" title={x.t("wallets.offline.title")}>
        <p>{x.t("wallets.offline.p1")}</p>
        <ul>
          <li>{x.t("wallets.offline.li1")}</li>
          <li>{x.t("wallets.offline.li2")}</li>
          <li>{x.t("wallets.offline.li3", { max: x.n(1000) })}</li>
        </ul>
      </Section>

      <Section id="animated-qr" title={x.t("wallets.qr.title")}>
        <p>{x.t("wallets.qr.p1")}</p>
        <Block>{"LTRP/<seq>/<total>/<checksum8>/<base32 payload>"}</Block>
        <ul>
          <li>{x.t("wallets.qr.li1")}</li>
          <li>{x.rich("wallets.qr.li2")}</li>
          <li>{x.rich("wallets.qr.li3")}</li>
        </ul>
        <More doc="wallet">{x.t("wallets.qr.more")}</More>
      </Section>

      <Section id="multisig" title={x.t("wallets.multisig.title")}>
        <p>{x.t("wallets.multisig.p1", { keys: x.n(1000) })}</p>
        <p>{x.t("wallets.multisig.p2")}</p>
      </Section>
    </Page>
  );
}

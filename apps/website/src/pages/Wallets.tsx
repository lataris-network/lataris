import { formatNumber, NBSP } from "@ltr/ui-kit";
import { Link } from "react-router";
import { Block, DesktopDownload, More, Page, Section } from "../components";
import { WALLET_DEFAULT_MAX_FEE_RATE } from "../economics";
import { WEB_WALLET_URL } from "../links";

export function WalletsPage() {
  return (
    <Page
      path="/wallets"
      lede="Your keys stay on your own computer. A wallet service runs there, with a web wallet and a command line on top. Every key comes from 24 recovery words."
    >
      <DesktopDownload title="The desktop app" />

      <Section id="web" title="The web wallet: for small amounts">
        <p>
          The web wallet runs in your browser. <a href={WEB_WALLET_URL}>Open it at wallet.lataris.com</a>, or use the one
          that <code>ltr-walletd</code> serves on your own machine, on loopback, and signs you in to with a one-time
          link. Use it for small, everyday amounts. Keep larger amounts offline or in multisig.
        </p>
        <ul>
          <li>Create a wallet. The 24 recovery words are shown once, and three of them are checked.</li>
          <li>
            Receive (a QR code of a payment link), payment requests with a live status, send with a review of the exact
            transaction, history, and an address book.
          </li>
          <li>
            Speed up a stuck payment. Replace one you sent with a higher fee, or spend from one you received with a fee
            that pays for both (child pays for parent).
          </li>
          <li>
            Choose the coins a payment spends, freeze coins, label anything, print a recovery card, and move a payment
            to an offline signer as an animated QR code.
          </li>
          <li>
            The browser can unlock the wallet for at most five minutes, and never sees the recovery words again after
            they are created.
          </li>
          <li>
            Every change needs the session cookie, a CSRF token and a same-origin request. Pages from other origins, DNS
            rebinding and framing are refused.
          </li>
        </ul>
      </Section>

      <Section id="requests" title="Payment links and payment requests">
        <p>
          A payment link is a <code>lataris:</code> link: an address, and optionally an amount, a label and a message.
        </p>
        <Block>{"lataris:<address>?amount=<LTR>&label=<text>&message=<text>"}</Block>
        <ul>
          <li>
            The amount is read exactly, in LTR, with at most 8 decimals and no signs or exponents. A label or message
            is at most 256 characters, without control or text-direction characters. A link is at most {formatNumber(4096)} bytes.
          </li>
          <li>
            A link for another network is refused, never “converted”. So is one with a parameter starting{" "}
            <code>req-</code>, since the wallet understands none.
          </li>
          <li>
            A <strong>payment request</strong> is one the wallet keeps, on a fresh address no other request uses. Its
            status (unpaid, pending, paid, overpaid, underpaid, expired) is computed from the wallet’s transactions
            each time, so it follows a reorganisation. Only payments in blocks make a request paid, and the wallet
            never calls a payment final.
          </li>
          <li>
            Payment requests are not in the recovery words. After a restore, make new requests and tell payers that old
            links are no longer valid, because an old unpaid request’s address can be handed out again.
          </li>
        </ul>
      </Section>

      <Section id="coins" title="Coin control, labels and the fee cap">
        <ul>
          <li>
            <strong>Coin control.</strong> Every coin is listed with its label, confirmations and state. A payment can
            name the coins it spends (in the web wallet, “Choose coins”). A frozen coin is never chosen by coin
            selection, a fee bump or a child payment, and stays frozen across restarts.
          </li>
          <li>
            <strong>Labels</strong> for addresses, transactions and single outputs, exported and imported as BIP-329 JSON
            Lines, frozen coins included. A whole file is checked before anything changes. Labels are not in the
            recovery words. Keep the export if you want them after a restore.
          </li>
          <li>
            <strong>Fee cap.</strong> The wallet builds no payment, fee bump or child payment above{" "}
            {WALLET_DEFAULT_MAX_FEE_RATE} unit/vB, or
            with a fee above 0.01 LTR, unless told to for that payment. No rate above {formatNumber(1000)} unit/vB is
            accepted at all. The cap guards against a mistyped rate. A payment that spends many coins can need it
            raised.
          </li>
          <li>
            <strong>Dust warning.</strong> An output worth less than the fee of spending it later is refused unless you
            confirm it (“Send it anyway”).
          </li>
        </ul>
      </Section>

      <Section id="backup" title="Recovery words and the recovery card">
        <p>
          The 24 recovery words, and the passphrase if you set one, restore every key. The wallet file holds them encrypted
          with Argon2id and XChaCha20-Poly1305. Every key comes from the words and no raw secret key can be imported,
          which keeps every coin open to the <Link to="/cryptography#rescue">drafted rescue rule</Link>.
        </p>
        <p>
          The recovery card is a printable page with what a restore needs besides the words: the network, the mnemonic
          scheme (BIP39 English, 24 words), the derivation pattern, the wallet file and software versions, the creation
          date, the block the wallet scans from, and a self-test address (the receive address at index 0). The browser
          never receives the words after the wallet is created, so the card has 24 numbered blank lines to write them
          on by hand.
        </p>
        <p>
          “Test a restore” derives the self-test address from the words and says whether it matches. Nothing is
          imported or stored. Comparing the card with the Receive page is no test: once the address at index 0 has been
          paid, Receive shows a newer one.
        </p>
      </Section>

      <Section id="confirmations" title="Confirmations">
        <p>
          The wallet counts confirmations by the work on top of a payment: about a minute of the network’s work for
          small payments, ten minutes for everyday amounts and an hour for large ones. It never calls a payment final.
          How hard a payment is to reverse depends on the network’s mining power against what an attacker could rent
          or build. On a young network, wait longer for large amounts.
        </p>
      </Section>

      <Section id="cli" title="The command line">
        <p>
          <code>ltr-wallet-cli call …</code> talks to a running wallet service. <code>ltr-wallet-cli create</code>,{" "}
          <code>restore</code>, <code>sign</code> and others work on a wallet directory directly, with no node. That is
          what an offline signer needs.
        </p>
        <Block wide>{`target/release/ltr-walletd --network testnet &
wcli() { target/release/ltr-wallet-cli --network testnet call --rpcwait 30 "$@"; }
wcli createwallet -      # type the password, Enter, Ctrl-D; prints the 24 words once
wcli getnewaddress
wcli getbalances`}</Block>
        <p>
          <code>createwallet -</code> reads the password from standard input (with letters in it: one made only of digits
          is read as a number), which keeps it out of your shell history and the process list.
        </p>
      </Section>

      <Section id="offline" title="Offline signing with PSLT">
        <p>
          Keep the keys on a machine that never goes online. An online watch-only wallet builds the transaction as a
          PSLT (partially signed Lataris transaction). The offline signer checks it and signs it, and the online wallet
          broadcasts it.
        </p>
        <ul>
          <li>A signer refuses a PSLT made for another network.</li>
          <li>
            It decides which outputs are its own change from its own keys, never from the PSLT’s labels, and refuses
            a PSLT that calls someone else’s output change.
          </li>
          <li>
            It shows the amount leaving the wallet and the fee, and asks before signing. A fee rate above{" "}
            {formatNumber(1000)}
            {NBSP}unit/vB, or a fee larger than the amount sent, needs an explicit override.
          </li>
        </ul>
      </Section>

      <Section id="animated-qr" title="Moving a PSLT by animated QR code">
        <p>
          A signed input carries an ML-DSA-65 signature and key, about 5 KB, which is too much for one QR code. So a
          PSLT travels as a series of frames, shown one after another, and no cable or USB stick has to touch the offline
          machine.
        </p>
        <Block>{"LTRP/<seq>/<total>/<checksum8>/<base32 payload>"}</Block>
        <ul>
          <li>
            The reader takes frames in any order and skips copies. It refuses a frame of another PSLT, and joins them
            only when the SHA-256 checksum over the whole PSLT matches. The joined PSLT is then reviewed like any other
            before signing.
          </li>
          <li>
            In the web wallet, “Move a payment” shows a PSLT as an animated QR code (a frame every 0.4 s, with Pause,
            Previous and Next, paused from the start when the system asks for reduced motion) and reads one with the
            camera, or from pasted frames. The camera needs a secure context, which <code>http://127.0.0.1</code> is.
          </li>
          <li>
            On an offline machine, <code>ltr-wallet-cli frames encode</code> and <code>frames decode</code> do the same
            as text.
          </li>
        </ul>
        <More doc="wallet">The wallet guide</More>
      </Section>

      <Section id="multisig" title="Watch-only and multisig">
        <p>
          ML-DSA keys cannot be derived from public data, so there are no extended public keys. A watch-only wallet
          (a merchant’s server, say) holds a versioned bundle of public keys exported by the signing wallet,{" "}
          {formatNumber(1000)} per chain by default. It warns when fewer than 100 remain, names the index to export more
          from, and refuses to reuse an address when it runs out.
        </p>
        <p>
          An output can require M of N signatures, with N up to 16. A multisig wallet is a threshold and one key bundle
          per cosigner, in an agreed order. A coordinator holds no key. It builds the PSLT and combines the signed
          copies. Each cosigner recognises change by its own setup, so a coordinator cannot redirect it. A setup that
          lists one key twice is refused.
        </p>
      </Section>
    </Page>
  );
}

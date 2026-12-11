// What the page's own address and the faucet's status can ask of it: an address in the link
// (`?address=`), and the two links to the wallet.

/** The address in a query string (`?address=…`), trimmed, or `null` when there is none or it is blank.
 * When the parameter is repeated the first one counts. Nothing is checked here: `checkAddress` does that. */
export function addressFromQuery(search: string): string | null {
  const value = new URLSearchParams(search).get("address");
  if (value === null) return null;
  const text = value.trim();
  return text === "" ? null : text;
}

/** `url` when it is a web address (http or https), else `null`. A link from the faucet's status is shown
 * only if it passes: anything else (a script, a data address, a path, a malformed value) is ignored. */
export function safeLink(url: string | null | undefined): string | null {
  if (typeof url !== "string") return null;
  const text = url.trim();
  if (!/^https?:\/\//i.test(text)) return null;
  try {
    const u = new URL(text);
    return (u.protocol === "https:" || u.protocol === "http:") && u.hostname !== "" ? text : null;
  } catch {
    return null;
  }
}

export interface WalletLink {
  /** Which link: the page writes its words in the reader's language (catalogue keys `wallet.open`, `wallet.download`). */
  kind: "open" | "download";
  href: string;
}

/** The links to show, in order: the web wallet, then the desktop wallet's download. */
export function walletLinks(status: { wallet_url?: string | null; download_url?: string | null }): WalletLink[] {
  const out: WalletLink[] = [];
  const open = safeLink(status.wallet_url);
  if (open) out.push({ kind: "open", href: open });
  const download = safeLink(status.download_url);
  if (download) out.push({ kind: "download", href: download });
  return out;
}

// The POS server's access token as the till reads it: from its sign-in link
// (`http://<host>:<port>/#token=<token>`), a pasted link, or the bare token. Unlike ltr-walletd's
// one-time tokens (64 hex digits, the SDK's `tokenFromLink`), this is whatever the operator set in
// LTR_POS_ACCESS_TOKEN: at least 32 characters from TOKEN_ALPHABET (server/src/config.ts refuses
// others, since they cannot stand in a link unchanged). It is taken exactly as written, case kept:
// the server compares it byte for byte.

/** The characters an access token may use: hex, base64 and base64url all fit. */
export const TOKEN_ALPHABET = /^[A-Za-z0-9._~+/=-]+$/;

/** True when `text` (a page address's hash, or a pasted link) carries a `token=` parameter. */
export function hasTokenParam(text: string): boolean {
  return /(?:^|[#&?])token=/.test(text);
}

/** The token after `token=` in a link or hash, up to the next `&`; `null` if there is none. */
export function tokenFromLink(text: string): string | null {
  const m = /(?:^|[#&?])token=([^&#\s]*)/.exec(text.trim());
  const t = m?.[1] ?? "";
  return t !== "" && TOKEN_ALPHABET.test(t) ? t : null;
}

/** What the sign-in screen sends: the token in a pasted link, or else the text itself, trimmed. */
export function tokenFromInput(text: string): string {
  return tokenFromLink(text) ?? text.trim();
}

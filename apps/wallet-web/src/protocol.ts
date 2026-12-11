// Open `web+lataris:` payment links with this wallet (Settings, "Open payment links with this wallet").
// A browser lets a page ask to handle a `web+` scheme; the person is asked once, and from then on a link
// with that scheme opens Send with the payment filled in (uri.ts reads it like a pasted link, and Send
// still shows it for checking before anything is paid).

import { WEB_SCHEME } from "./uri";

/** The address a browser opens for a link: `%s` becomes the whole link, percent-encoded. */
export function handlerUrl(origin: string): string {
  return `${origin}/send?uri=%s`;
}

export type Registration = "asked" | "unsupported" | "refused";

type Registrar = Pick<Navigator, "registerProtocolHandler">;

/** Ask the browser to send `web+lataris:` links to this page's Send. `unsupported` where the browser
 * has no such feature (or the page is not a secure origin), `refused` where it turned the request down. */
export function registerPaymentLinks(
  origin: string = globalThis.location?.origin ?? "",
  nav: Partial<Registrar> | undefined = globalThis.navigator,
): Registration {
  if (!nav?.registerProtocolHandler || origin === "") return "unsupported";
  try {
    nav.registerProtocolHandler(WEB_SCHEME, handlerUrl(origin));
    return "asked";
  } catch {
    return "refused";
  }
}

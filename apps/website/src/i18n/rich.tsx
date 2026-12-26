// A catalogue text with its inline markup, drawn as React: translators move the words, and the markup
// (links, code, emphasis) goes with them, so a link sits where its words sit in every language.
//
//   **bold**   *emphasis*   `code`   [words](target)
//
// A link's target is one of: a page of the site (`/why#fees`, in the current language), a document of the
// repository (`doc:spec`, sources.ts), a named address of the project (`url:repo`, `url:wallet`, …), or a
// full https address. Targets are the same in every language; a test compares them with English.
import type { ReactNode } from "react";
import { Link } from "react-router";
import { COMMUNITY_URL, NETWORK_PAGE_URL, REPO_URL, RELEASES_URL, REPORT_VULNERABILITY_URL, TESTNET_WALLET_URL, WEB_WALLET_URL } from "../links";
import { DOCS, type DocKey, docUrl } from "../sources";

/** The named addresses a text may link to. */
export const NAMED_URLS: Readonly<Record<string, string>> = {
  repo: REPO_URL,
  releases: RELEASES_URL,
  community: COMMUNITY_URL,
  wallet: WEB_WALLET_URL,
  testnetwallet: TESTNET_WALLET_URL,
  report: REPORT_VULNERABILITY_URL,
  network: NETWORK_PAGE_URL,
};

export interface RichContext {
  /** A page's address in the current language. */
  to: (path: string) => string;
  /** Right to left: code stays left to right. */
  rtl: boolean;
  /** The `rel` of a link that leaves the site (a document, a named address, an https address); none by default. */
  rel?: string;
}

/** The target kinds of a link, for the tests: `page`, `doc`, `url` or `external`. */
export function linkKind(target: string): "page" | "doc" | "url" | "external" | null {
  if (target.startsWith("/")) return "page";
  if (target.startsWith("doc:") && target.slice(4) in DOCS) return "doc";
  if (target.startsWith("url:") && target.slice(4) in NAMED_URLS) return "url";
  if (/^https:\/\/[^\s]+$/.test(target)) return "external";
  return null;
}

function link(label: ReactNode, target: string, ctx: RichContext, key: number): ReactNode {
  switch (linkKind(target)) {
    case "page":
      return (
        <Link key={key} to={ctx.to(target)}>
          {label}
        </Link>
      );
    case "doc":
      return (
        <a key={key} className="doc-link" data-doc={target.slice(4)} href={docUrl(target.slice(4) as DocKey)} rel={ctx.rel}>
          {label}
        </a>
      );
    case "url":
      return (
        <a key={key} href={NAMED_URLS[target.slice(4)]} rel={ctx.rel}>
          {label}
        </a>
      );
    case "external":
      return (
        <a key={key} href={target} rel={ctx.rel}>
          {label}
        </a>
      );
    default:
      throw new Error(`a text links to ${target}, which is no page, document or named address`);
  }
}

/** The markup of `src` as React nodes. Anything that is not closed is plain text. */
export function renderRich(src: string, ctx: RichContext): ReactNode[] {
  const out: ReactNode[] = [];
  let text = "";
  let key = 0;
  const flush = () => {
    if (text !== "") out.push(text);
    text = "";
  };
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    if (c === "`") {
      const end = src.indexOf("`", i + 1);
      if (end > i) {
        flush();
        out.push(
          ctx.rtl ? (
            <code key={key++} dir="ltr">
              {src.slice(i + 1, end)}
            </code>
          ) : (
            <code key={key++}>{src.slice(i + 1, end)}</code>
          ),
        );
        i = end + 1;
        continue;
      }
    } else if (c === "*" && src[i + 1] === "*") {
      const end = src.indexOf("**", i + 2);
      if (end > i + 1) {
        flush();
        out.push(<strong key={key++}>{renderRich(src.slice(i + 2, end), ctx)}</strong>);
        i = end + 2;
        continue;
      }
    } else if (c === "*") {
      const end = src.indexOf("*", i + 1);
      if (end > i && src[end + 1] !== "*") {
        flush();
        out.push(<em key={key++}>{renderRich(src.slice(i + 1, end), ctx)}</em>);
        i = end + 1;
        continue;
      }
    } else if (c === "[") {
      const close = matchingBracket(src, i);
      if (close > i && src[close + 1] === "(") {
        const end = src.indexOf(")", close + 2);
        if (end > close) {
          flush();
          out.push(link(renderRich(src.slice(i + 1, close), ctx), src.slice(close + 2, end), ctx, key++));
          i = end + 1;
          continue;
        }
      }
    }
    text += c;
    i++;
  }
  flush();
  return out;
}

/** The `]` that closes the `[` at `open`, or -1. */
function matchingBracket(src: string, open: number): number {
  let depth = 0;
  for (let i = open; i < src.length; i++) {
    if (src[i] === "[") depth++;
    else if (src[i] === "]" && --depth === 0) return i;
  }
  return -1;
}

/** Every link target in a text, in order (for the tests). */
export function linkTargets(src: string): string[] {
  return [...src.matchAll(/\]\(([^)]*)\)/g)].map((m) => m[1] ?? "");
}

/** The text without its markup, as a reader sees it (for the tests and for plain-text places). */
export function plainText(src: string): string {
  return src
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/\*([^*]+)\*/g, "$1")
    .replace(/`([^`]*)`/g, "$1");
}

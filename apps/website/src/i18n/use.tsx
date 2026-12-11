// The language of the page, for components: `useI18n()` gives the translator, `rich()` for texts with
// markup, the formatters and the address helper. Without a provider (a test of one component) the page is
// English, which is what the site was before it had languages.
import { LocaleProvider, type Locale } from "@ltr/ui-kit";
import { createContext, type ReactNode, useContext, useMemo } from "react";
import { Link, type LinkProps, NavLink, type NavLinkProps } from "react-router";
import { routeText } from "../routes";
import { renderRich } from "./rich";
import { type Catalogue, textsFor, type Texts } from "./texts";
import type { SiteKey } from "./en";
import type { Vars } from "@ltr/ui-kit";

export interface I18n extends Texts {
  /** A catalogue text with its markup drawn: links, code and emphasis. */
  rich: (key: Parameters<Texts["t"]>[0], vars?: Vars) => ReactNode;
  /** A page's heading, title, label and description in this language. */
  route: (path: string) => ReturnType<typeof routeText>;
}

function build(locale: Locale, catalogue?: Catalogue): I18n {
  const x = textsFor(locale, catalogue);
  const rtl = x.dir === "rtl";
  return { ...x, rich: (key, vars) => renderRich(x.t(key, vars), { to: x.to, rtl }), route: (path) => routeText(path, catalogue) };
}

const ENGLISH = build("en");
const I18nContext = createContext<I18n>(ENGLISH);

export function I18nProvider({ locale, catalogue, children }: { locale: Locale; catalogue?: Catalogue; children: ReactNode }) {
  const value = useMemo(() => build(locale, catalogue), [locale, catalogue]);
  return (
    <I18nContext.Provider value={value}>
      <LocaleProvider initial={locale}>{children}</LocaleProvider>
    </I18nContext.Provider>
  );
}

export function useI18n(): I18n {
  return useContext(I18nContext);
}

/** A link to a page of the site, in the language the reader is in. */
export function LLink({ to, ...rest }: LinkProps & { to: string }) {
  return <Link to={useI18n().to(to)} {...rest} />;
}

/** A navigation link to a page of the site, in the language the reader is in. */
export function LNavLink({ to, ...rest }: NavLinkProps & { to: string }) {
  return <NavLink to={useI18n().to(to)} {...rest} />;
}

export type { SiteKey };

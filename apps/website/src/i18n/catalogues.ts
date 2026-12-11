// The site's thirteen catalogues, all loaded: for the build (which writes each language's pages' titles
// and descriptions) and for the tests. The running site loads only the page's own language (load.ts).
// Plain data only: vite.config.ts imports this file.
import type { Locale } from "./paths";
import { ar } from "./ar";
import { de } from "./de";
import { en } from "./en";
import { es } from "./es";
import { fr } from "./fr";
import { it } from "./it";
import { ja } from "./ja";
import { ko } from "./ko";
import { ptBR } from "./pt-BR";
import { ru } from "./ru";
import { sq } from "./sq";
import { tr } from "./tr";
import { zhCN } from "./zh-CN";

export const CATALOGUES: Readonly<Record<Locale, Readonly<Record<string, string>>>> = {
  en,
  es,
  "pt-BR": ptBR,
  fr,
  de,
  "zh-CN": zhCN,
  ja,
  it,
  tr,
  ko,
  ru,
  ar,
  sq,
};

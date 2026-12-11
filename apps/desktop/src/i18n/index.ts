// The desktop app's thirteen catalogues. English is the source (en.ts); the rest are checked against it by
// catalogue.test.ts (the kit's checkCatalogues) and by the record in docs/TRANSLATING.md.
import type { Locale } from "@ltr/ui-kit";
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

export type { MessageKey } from "./en";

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

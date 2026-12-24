import { useLocale } from "@ltr/ui-kit";
import { useMemo } from "react";
import { type Texts, textsFor } from "./text";

/** The texts of the language the page is in now. */
export function useTexts(): Texts {
  const { locale } = useLocale();
  return useMemo(() => textsFor(locale), [locale]);
}

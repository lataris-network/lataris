// @ltr/ui-kit/i18n: language groundwork shared by every Lataris app. See docs/TRANSLATING.md.
export { isolateLtrValue, isolateNumbers } from "./bidi";
export { checkCatalogues, type CheckOptions } from "./completeness";
export { acceptedLocales, detectedLocale, detectLocale, type DetectSources, needsRegionHint, parseAcceptLanguage, suggestedLocale } from "./detect";
export { GLOSSARY, type GlossaryTerm, glossaryTerm } from "./glossary";
export {
  formatAmountL,
  formatCoinsL,
  formatCountdown,
  formatCountL,
  formatDateL,
  formatNumberL,
  formatRelativeL,
  formatUnitL,
  pluralCategories,
  pluralCategory,
} from "./intl";
export { networkLabelL, useDecimalMark, useKitText } from "./kit-text";
export { LanguageMenu } from "./LanguageMenu";
export { LanguageOfferBar } from "./LanguageOfferBar";
export { applyDocumentLocale, LocaleProvider, useLocale } from "./locale";
export { BRAND_NAMES, DEFAULT_LOCALE, intlTag, isLocale, LOCALE_INFO, type Locale, type LocaleInfo, localeDir, localeFromTag, LOCALES } from "./locales";
export { Ltr } from "./Ltr";
export { amountErrorText, MESSAGES } from "./messages";
export { type AmountError, DEFAULT_MAX_UNITS, parseAmount, type ParsedAmount } from "./parse";
export { countryFromAnswer, fetchRegionHint, isNeutralCountry, languageForCountry, NEUTRAL_COUNTRIES } from "./region";
export { LOCALE_KEY, readStoredLocale, rememberLocale } from "./storage";
export { type BaseKey, type Catalogue, createTranslator, interpolate, placeholders, type Translate, type Vars } from "./t";

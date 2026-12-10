/// <reference types="vite/client" />

interface ImportMetaEnv {
  /** The repository base URL that documentation links start with (src/sources.ts). */
  readonly VITE_LTR_SOURCE_BASE?: string;
  /** The public explorer the home page links to (src/links.ts). */
  readonly VITE_LTR_EXPLORER_URL?: string;
  /** Where the status page reads status.json (src/status.ts). */
  readonly VITE_LTR_STATUS_URL?: string;
}

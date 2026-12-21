// The wallet core's JavaScript glue (wasm-bindgen --target web of crates/ltr-wallet-web, made by
// scripts/build-wallet-wasm.sh), as the worker imports it. Written by hand from src/wasm.rs: the build makes
// no .d.ts. Every method that can fail throws an Error whose message is "<code>|<text>".

declare module "virtual:ltr-wallet-core" {
  export class Core {
    constructor();
    free(): void;
    network(): string;
    genesis(): string;
    state(): string;
    new_words(): Uint8Array;
    show_words(): Uint8Array;
    quiz(): Uint32Array;
    confirm_words(words: Uint8Array): boolean;
    /** The words being created as sheets (UTF-8, one per line): `count` of them, any `threshold` restore the wallet. */
    new_sheets(threshold: number, count: number): Uint8Array;
    /** Whether the sheets (UTF-8, one per line) restore the words being created. */
    confirm_sheets(sheets: Uint8Array): boolean;
    /** Undefined when the sheets restore a wallet; else the refusal as JSON `{code, message, data: {reason, ...}}`. */
    sheets_problem(sheets: Uint8Array): string | undefined;
    restore_sheets(id: Uint8Array, sheets: Uint8Array, passphrase: Uint8Array, password: Uint8Array): void;
    first_address_matches_sheets(sheets: Uint8Array, passphrase: Uint8Array): boolean;
    create(id: Uint8Array, password: Uint8Array, passphrase: Uint8Array): void;
    restore(id: Uint8Array, words: Uint8Array, passphrase: Uint8Array, password: Uint8Array): void;
    import_file(id: Uint8Array, file: Uint8Array, password: Uint8Array, newPassword: Uint8Array): void;
    open(id: Uint8Array, ltw: Uint8Array, rows: Uint8Array): void;
    unlock(password: Uint8Array): void;
    lock_keys(): void;
    close(): void;
    change_password(old: Uint8Array, next: Uint8Array): void;
    call(method: string, params: string): string;
    take_changes(): Uint8Array;
    epoch(): number | undefined;
    first_address_matches(words: Uint8Array, passphrase: Uint8Array): boolean;
    words_check(id: Uint8Array): Uint8Array;
    restore_summary(): string;
    set_tip(tip: string): void;
    set_fees(fees: string): void;
    sync_request(now: number): string | undefined;
    sync_apply_history(reply: string): string;
    sync_apply_txs(reply: string): number;
    sync_failed(what: string): void;
    take_woken(): boolean;
    finalize(pslt: string): string;
    record_broadcast(hex: string): void;
  }
  export function initSync(module: { module: BufferSource }): unknown;
  export function ltr_test_net_build(): boolean;
}

/** Set by the worker's build (vite/vault-integrity.ts): where the core's wasm is, and its SHA-384 (base64). */
declare const __VAULT_WASM_URL__: string;
declare const __VAULT_WASM_SHA384__: string;

declare module "virtual:vault-integrity" {
  /** The worker's script, as built (empty outside the browser build). */
  export const WORKER_URL: string;
  /** Its SHA-384, base64. */
  export const WORKER_SHA384: string;
}

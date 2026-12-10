// The Node APIs the kit's tests use (they run under Vitest in Node); the ui-kit has no @types/node.
declare module "node:fs" {
  export function readFileSync(path: URL, encoding: "utf8"): string;
  export function readFileSync(path: URL): Uint8Array;
  export function readdirSync(path: URL): string[];
  export function existsSync(path: URL): boolean;
}

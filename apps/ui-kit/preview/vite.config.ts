// The kit's preview page (every token, the type scale, every component; light and dark follow the
// system). The kit has no bundler or React DOM of its own, so this borrows the website's (the same
// versions and store paths as the kit's React), and the preview adds no dependency. From the repo root:
//
//   apps/website/node_modules/.bin/vite build --config apps/ui-kit/preview/vite.config.ts --outDir <dir>
//
// then serve <dir> with any static server (module scripts do not load from file://).
import { realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));
const reactDom = realpathSync(fileURLToPath(new URL("../../website/node_modules/react-dom", import.meta.url)));

export default {
  root: here,
  base: "./",
  oxc: { jsx: { runtime: "automatic" } },
  resolve: { alias: [{ find: /^react-dom(\/.*)?$/, replacement: `${reactDom}$1` }] },
  build: { emptyOutDir: true },
};

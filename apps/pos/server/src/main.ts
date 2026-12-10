// Start the POS server: node apps/pos/server/dist/main.js --network regtest

import { JsonRpcClient } from "@ltr/sdk";
import { cookieAuth } from "@ltr/sdk/node";
import { readFileSync } from "node:fs";
import type { AddressInfo } from "node:net";
import { createSecureContext } from "node:tls";
import { ConfigError, networkName, parseConfig, publicHost, serverLinks, startWarnings } from "./config.js";
import { createPosServer } from "./server.js";

/** The certificate chain and key files, read once at start. */
function readTls(files: { certFile: string; keyFile: string }): { cert: Buffer; key: Buffer } {
  const read = (option: string, file: string) => {
    try {
      return readFileSync(file);
    } catch (e) {
      throw new ConfigError(`${option} ${file}: ${e instanceof Error ? e.message : String(e)}`);
    }
  };
  const pair = { cert: read("--tls-cert", files.certFile), key: read("--tls-key", files.keyFile) };
  try {
    // A certificate that does not parse, or a key that is not its own, stops the start here.
    createSecureContext(pair);
  } catch (e) {
    throw new ConfigError(`--tls-cert and --tls-key: ${e instanceof Error ? e.message : String(e)}`);
  }
  return pair;
}

function main(): void {
  let config;
  let tls;
  try {
    config = parseConfig(process.argv.slice(2), process.env);
    tls = config.tls === undefined ? undefined : readTls(config.tls);
  } catch (e) {
    if (e instanceof ConfigError) {
      process.stderr.write(`${e.message}\n`);
      process.exitCode = 2;
      return;
    }
    throw e;
  }
  for (const line of startWarnings(config)) process.stderr.write(`${line}\n`);
  const auth =
    config.walletUser !== undefined && config.walletPassword !== undefined
      ? { username: config.walletUser, password: config.walletPassword }
      : cookieAuth(config.walletCookie ?? "");
  const wallet = new JsonRpcClient({ url: config.walletUrl, auth, timeoutMs: 15_000 });
  const server = createPosServer({
    network: config.network,
    wallet,
    host: config.host,
    accessToken: config.accessToken,
    // The public URL's name is accepted as an --allow-host name is (the proxy passes the Host on).
    allowHosts: config.publicUrl === undefined ? config.allowHosts : [...config.allowHosts, publicHost(config.publicUrl)],
    // A session made through it gets a Secure cookie.
    publicUrl: config.publicUrl,
    // Wrong access tokens are counted per till behind these proxies (their X-Forwarded-For).
    trustedProxies: config.trustedProxies,
    tls,
    staticDir: config.staticDir,
    invoiceExpiry: config.invoiceExpiry,
    invoicesPerMinute: config.invoicesPerMinute,
    log: (line) => process.stdout.write(`${new Date().toISOString()} ${line}\n`),
  });
  server.listen(config.port, config.host, () => {
    const { port } = server.address() as AddressInfo;
    const links = serverLinks(config, port).join(" ");
    process.stdout.write(
      `ltr-pos-server (${networkName(config.network)}) listening on ${config.host} port ${port}, at ${links}` +
        `${config.accessToken ? " (sign in with #token=<LTR_POS_ACCESS_TOKEN>)" : ""}\n` +
        `wallet service: ${config.walletUrl}; only createinvoice and getinvoice are passed on\n`,
    );
  });
  const stop = () => {
    server.close();
    server.closeAllConnections();
  };
  process.once("SIGINT", stop);
  process.once("SIGTERM", stop);
}

main();

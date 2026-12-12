import { describe, expect, it } from "vitest";
import { formatInt } from "./monetary";
import { type Net, NETS, net } from "./networks";
import { repoText } from "./repo.test-helpers";

/** The cells of one row of SPEC §6.1's table (main, devnet, regtest), by its first cell. */
function specRow(label: string): string[] {
  const spec = repoText("docs/SPEC.md");
  const table = spec.slice(spec.indexOf("### §6.1 Network parameters"), spec.indexOf("## §7"));
  const line = table.split("\n").find((l) => l.startsWith(`| ${label} |`));
  if (!line) throw new Error(`SPEC §6.1 has no row "${label}"`);
  return line
    .split("|")
    .slice(2, -1)
    .map((c) => c.trim());
}

/** The value one `match self` arm of network.rs gives for `name`'s variant. */
function rustArm(fnName: string, variant: string): string {
  const src = repoText("crates/ltr-primitives/src/network.rs");
  const start = src.indexOf(`pub const fn ${fnName}(self)`);
  if (start < 0) throw new Error(`network.rs has no ${fnName}`);
  const body = src.slice(start, src.indexOf("\n    }\n", start));
  const m = new RegExp(`Self::${variant} => ([^,]+),`).exec(body);
  if (!m?.[1]) throw new Error(`network.rs ${fnName}: no arm for ${variant}`);
  return m[1].trim();
}

const VARIANT: Record<Net["name"], string> = { main: "Main", devnet: "Devnet", regtest: "Regtest" };

describe("genesis times", () => {
  it("are params.rs's: main's launch time, and the test networks' shared time", () => {
    const params = repoText("crates/ltr-consensus/src/params.rs");
    const constant = (name: string) => {
      const m = new RegExp(`pub const ${name}: u64 = ([0-9_]+);`).exec(params);
      if (!m?.[1]) throw new Error(`params.rs has no ${name}`);
      return Number(m[1].replace(/_/g, ""));
    };
    expect(net("main").genesisTime).toBe(constant("MAIN_GENESIS_TIME"));
    expect(net("devnet").genesisTime).toBe(constant("TEST_GENESIS_TIME"));
    expect(net("regtest").genesisTime).toBe(constant("TEST_GENESIS_TIME"));
  });
});

describe("the networks are the ones of SPEC §6.1 and network.rs", () => {
  it("lists main, devnet and regtest in the SPEC's column order", () => {
    expect(NETS.map((n) => n.name)).toEqual(["main", "devnet", "regtest"]);
  });

  it.each(NETS.map((n, i) => [n.name, n, i] as const))("%s", (_name, n, i) => {
    expect(specRow("address HRP")[i]).toBe(`\`${n.hrp}\``);
    expect(specRow("P2P / RPC port")[i]).toBe(`${n.p2pPort} / ${n.rpcPort}`);
    const time = specRow("target block time")[i] ?? "";
    expect(time.startsWith(`${n.params.targetSpacing} s`)).toBe(true);
    expect(time.includes("mined on demand")).toBe(n.minedOnDemand);
    expect(specRow("coinbase maturity")[i]?.startsWith(formatInt(n.params.coinbaseMaturity))).toBe(true);

    const v = VARIANT[n.name];
    expect(rustArm("hrp", v)).toBe(`"${n.hrp}"`);
    expect(rustArm("default_p2p_port", v)).toBe(String(n.p2pPort));
    expect(rustArm("default_rpc_port", v)).toBe(String(n.rpcPort));
  });

  it("finds a network by name", () => {
    expect(net("regtest").rpcPort).toBe(47532);
    expect(() => net("nope" as Net["name"])).toThrow();
  });
});

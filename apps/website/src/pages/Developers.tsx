import { Block, More, Page, Section } from "../components";
import { useI18n } from "../i18n/use";
import { net } from "../networks";

export function DevelopersPage() {
  const x = useI18n();
  const testnet = net("devnet");
  return (
    <Page path="/developers" lede={x.t("developers.lede")}>
      <Section id="code" title={x.t("developers.code.title")}>
        <p>{x.t("developers.code.p1")}</p>
        <ul>
          <li>{x.rich("developers.code.consensus")}</li>
          <li>{x.rich("developers.code.crypto")}</li>
          <li>{x.rich("developers.code.node")}</li>
          <li>{x.rich("developers.code.wallet")}</li>
          <li>{x.rich("developers.code.references")}</li>
        </ul>
        <p className="more">{x.rich("developers.code.repo")}</p>
      </Section>

      <Section id="spec" title={x.t("developers.spec.title")}>
        <p>{x.t("developers.spec.p1")}</p>
        <ul>
          <li>{x.rich("developers.spec.consensus")}</li>
          <li>{x.rich("developers.spec.crypto")}</li>
          <li>{x.rich("developers.spec.wallet")}</li>
        </ul>
        <p>{x.t("developers.spec.p2")}</p>
        <More doc="spec">{x.t("developers.spec.more")}</More>
      </Section>

      <Section id="apis" title={x.t("developers.apis.title")}>
        <ul>
          <li>{x.rich("developers.apis.node")}</li>
          <li>{x.rich("developers.apis.proofs")}</li>
          <li>{x.rich("developers.apis.wallet")}</li>
          <li>{x.rich("developers.apis.explorer")}</li>
        </ul>
        <Block>{`curl --user "$(cat ~/.lataris/devnet/.cookie)" -H 'Content-Type: application/json' \\
  --data '{"jsonrpc":"2.0","id":1,"method":"getblockchaininfo","params":[]}' \\
  http://127.0.0.1:${testnet.rpcPort}/`}</Block>
        <More doc="rpc">{x.t("developers.apis.more")}</More>
      </Section>

      <Section id="sdks" title={x.t("developers.sdks.title")}>
        <p>{x.t("developers.sdks.p1")}</p>
        <ul>
          <li>{x.rich("developers.sdks.ts")}</li>
          <li>{x.rich("developers.sdks.rust")}</li>
          <li>{x.rich("developers.sdks.python")}</li>
        </ul>
        <Block>{`import { NodeClient } from "@ltr/sdk";
import { cookieAuth, nodeCookiePath } from "@ltr/sdk/node";

const node = new NodeClient({ url: "http://127.0.0.1:${testnet.rpcPort}/", auth: cookieAuth(nodeCookiePath("devnet")) });
console.log(await node.getBlockCount());`}</Block>
        <More doc="sdk">{x.t("developers.sdks.more")}</More>
      </Section>

      <Section id="building" title={x.t("developers.building.title")}>
        <p>{x.t("developers.building.p1")}</p>
        <Block>{`cargo build --release --locked --bins
pnpm install --frozen-lockfile
pnpm build`}</Block>
        <More doc="docs">{x.t("developers.building.more")}</More>
      </Section>

      <Section id="contributing" title={x.t("developers.contributing.title")}>
        <p>{x.rich("developers.contributing.p1")}</p>
        <Block>{`scripts/check.sh --quick     # ${x.t("developers.contributing.cmd.quick")}
scripts/check.sh             # ${x.t("developers.contributing.cmd.full")}`}</Block>
        <More doc="contributing">{x.t("developers.contributing.more")}</More>
      </Section>

      <Section id="proposals" title={x.t("developers.proposals.title")}>
        <p>{x.t("developers.proposals.p1")}</p>
        <More doc="lip">{x.t("developers.proposals.more")}</More>
      </Section>
    </Page>
  );
}

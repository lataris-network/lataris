import type { ReactNode } from "react";
import { Note, Page, Section } from "../components";
import type { SiteKey } from "../i18n/en";
import { renderRich } from "../i18n/rich";
import { type I18n, useI18n } from "../i18n/use";
import { CHANNELS, COMMUNITY_URL, ISSUES_URL, REPO_URL } from "../links";

/** Every link of this page that leaves the site carries this: the other site learns nothing of the page it was
 * followed from, and gets no handle on it. */
const OUTSIDE = "noopener noreferrer";

interface ChannelLink {
  /** The words a reader follows. */
  text: SiteKey;
  href: string;
}

interface Channel {
  id: string;
  /** The service's own name, the same in every language. */
  name: string;
  /** What the channel is for, in one line. */
  purpose: SiteKey;
  links: readonly ChannelLink[];
}

/** The project's channels, in the page's order: the two with one address, then the two with three, so the plates of
 * a row are of one height. Their addresses are links.ts's: the page shows no other. */
export const CHANNEL_LIST: readonly Channel[] = [
  {
    id: "x",
    name: "X",
    purpose: "community.x.purpose",
    links: [{ text: "community.x.link", href: CHANNELS.x }],
  },
  {
    id: "discord",
    name: "Discord",
    purpose: "community.discord.purpose",
    links: [{ text: "community.discord.link", href: CHANNELS.discord }],
  },
  {
    id: "telegram",
    name: "Telegram",
    purpose: "community.telegram.purpose",
    links: [
      { text: "community.telegram.both", href: CHANNELS.telegramBoth },
      { text: "community.telegram.channel", href: CHANNELS.telegramChannel },
      { text: "community.telegram.chat", href: CHANNELS.telegramChat },
    ],
  },
  {
    id: "github",
    name: "GitHub",
    purpose: "community.github.purpose",
    links: [
      { text: "community.github.repo", href: REPO_URL },
      { text: "community.github.discussions", href: COMMUNITY_URL },
      { text: "community.github.issues", href: ISSUES_URL },
    ],
  },
];

/** An address as a reader compares it: without its scheme. */
function written(href: string): string {
  return href.replace(/^https:\/\//, "");
}

/** A catalogue text with its markup, its links out of the site marked as this page marks them. */
function rich(x: I18n, key: SiteKey): ReactNode {
  return renderRich(x.t(key), { to: x.to, rtl: x.dir === "rtl", rel: OUTSIDE });
}

export function CommunityPage() {
  const x = useI18n();
  return (
    <Page
      path="/community"
      lede={x.t("community.lede")}
      note={
        <Note tone="warn">
          <p>{x.t("community.warn")}</p>
        </Note>
      }
    >
      <Section id="channels" title={x.t("community.channels.title")}>
        <ul className="channels wide">
          {CHANNEL_LIST.map((c) => (
            <li className="panel channel" key={c.id}>
              <h3 id={`channel-${c.id}`}>{c.name}</h3>
              <p>{x.t(c.purpose)}</p>
              <ul className="channel-links" aria-labelledby={`channel-${c.id}`}>
                {c.links.map((l) => (
                  <li key={l.href}>
                    <a href={l.href} rel={OUTSIDE}>
                      {x.t(l.text)}
                    </a>
                    <code className="channel-address">{written(l.href)}</code>
                  </li>
                ))}
              </ul>
            </li>
          ))}
        </ul>
      </Section>

      <Section id="security" title={x.t("community.security.title")}>
        <p>{rich(x, "community.security.p1")}</p>
        <p>{rich(x, "community.security.p2")}</p>
      </Section>

      <Section id="get-involved" title={x.t("community.involved.title")}>
        <ul>
          <li>{rich(x, "community.involved.mine")}</li>
          <li>{rich(x, "community.involved.node")}</li>
          <li>{rich(x, "community.involved.contribute")}</li>
          <li>{rich(x, "community.involved.propose")}</li>
        </ul>
      </Section>
    </Page>
  );
}

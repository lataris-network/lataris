// Building blocks of the site's pages. A section that needs to send the reader deeper ends with at most one
// <DocLink> to the document, named in words; the pages carry no per-sentence citations.
//
// The reading page, in the deposit room (brand/BRAND.md): the title engraved into the wall with the page's
// own object on a raised plate beside it, a directory of the sections under them, then one box door per
// section, each with its engraved box number ("01") as its index. Inside a door, a 12-column grid: text in
// 1–7 at a reading measure, commands and side objects in 9–12 beside the paragraph they belong to (after it
// below 1024 px), tables and drawings across 1–12 on recessed sheets.

import { BoxNumber, Icon, NodeGlyph, Table } from "@ltr/ui-kit";
import {
  useContext,
  createContext,
  Children,
  type CSSProperties,
  Fragment,
  isValidElement,
  type ReactNode,
  type RefObject,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { useI18n } from "./i18n/use";
import { DESKTOP_MIN } from "./facts";
import { type Detected, useVisitorOs } from "./os";
import { downloadUrl, type FileId, MACOS_MINIMUM, type Os, VERSION } from "./release";
import { type DocKey, docUrl } from "./sources";

/** Sets the document title, whole. */
export function usePageTitle(title: string) {
  useEffect(() => {
    document.title = title;
  }, [title]);
}

/** The sections of the page that is being written into its file, or taken over from it (prerender.tsx,
 * main.tsx): its contents list is there from the start, and nothing moves when the page comes to life. */
export const KnownSections = createContext<{ path: string; sections: readonly { id: string; title: string }[] } | null>(null);

/** The sections of the page, as the contents list names them: read from the page once it is drawn. */
function useSections(article: RefObject<HTMLElement | null>, path: string) {
  const known = useContext(KnownSections);
  const [sections, setSections] = useState<{ id: string; title: string }[]>(() => (known?.path === path ? [...known.sections] : []));
  useLayoutEffect(() => {
    const el = article.current;
    if (!el) return;
    const found = [...el.querySelectorAll<HTMLElement>(":scope > section.section")].map((s) => ({
      id: s.id,
      title: s.querySelector(":scope h2")?.textContent?.trim() ?? "",
    }));
    setSections((old) => (JSON.stringify(old) === JSON.stringify(found) ? old : found));
  }, [article, path]);
  return sections;
}

/** A box number as the sections and the directory print it: two figures, "01". */
export function boxNumber(i: number): string {
  return String(i + 1).padStart(2, "0");
}

/** The directory's columns from 1024 px: four for four, then three or four, whichever leaves the last
 * row fullest (four on a tie, for fewer rows). */
export function directoryColumns(n: number): number {
  if (n <= 4) return Math.max(n, 1);
  const empty = (c: number) => (c - (n % c)) % c;
  return empty(4) <= empty(3) ? 4 : 3;
}

/**
 * The top of a reading page: the h1 engraved into the wall, the lede under it and the page's note under
 * that; the page's own object (`aside`) on a raised plate beside them from 1024 px, after them below.
 */
export function Masthead({
  h1,
  lede,
  aside,
  note,
  children,
}: {
  h1: string;
  lede?: ReactNode;
  aside?: ReactNode;
  note?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <header className={aside ? "masthead grid-12 has-aside" : "masthead grid-12"}>
      <div className="masthead-title">
        <h1>{h1}</h1>
        {lede && <p className="lede-lg">{lede}</p>}
        {note && <div className="masthead-note">{note}</div>}
      </div>
      {aside && <div className="masthead-side">{aside}</div>}
      {children}
    </header>
  );
}

/** The directory: the page's boxes by their numbers, on a recessed sheet. */
function Directory({ label, items }: { label: string; items: { id: string; title: string }[] }) {
  return (
    <nav className="directory" aria-label={label}>
      <ol style={{ "--cols": directoryColumns(items.length) } as CSSProperties}>
        {items.map((s, i) => (
          <li key={s.id}>
            <a href={`#${s.id}`}>
              <BoxNumber value={boxNumber(i)} />
              <span className="directory-title">{s.title}</span>
            </a>
          </li>
        ))}
      </ol>
    </nav>
  );
}

/**
 * A page: its title, its one h1 and a lede, from the route table. `aside` is the page's own object (a
 * figure, a ledger, a drawing) on a plate beside the title; `note` is its warning, under the lede. A page
 * with three sections or more lists them under the masthead as a directory, each by its box number
 * (`contents={false}` leaves it out). A page whose boxes are not sections (the FAQ's questions) gives
 * them as `directory`.
 */
export function Page({
  path,
  lede,
  aside,
  note,
  contents = true,
  directory,
  className,
  children,
}: {
  path: string;
  lede?: ReactNode;
  aside?: ReactNode;
  /** The page's own note or warning, set under the lede in the masthead, before anything else. */
  note?: ReactNode;
  contents?: boolean;
  directory?: { label: string; items: { id: string; title: string }[] };
  className?: string;
  children: ReactNode;
}) {
  const x = useI18n();
  const r = x.route(path);
  usePageTitle(r.seoTitle);
  const article = useRef<HTMLElement>(null);
  const sections = useSections(article, path);
  const toc = contents && sections.length >= 3;
  return (
    <article className={className ? `article ${className}` : "article"} ref={article}>
      <Masthead h1={r.h1} lede={lede} aside={aside} note={note}>
        {directory ? (
          <Directory label={directory.label} items={directory.items} />
        ) : (
          toc && <Directory label={x.t("page.on_this_page")} items={sections} />
        )}
      </Masthead>
      {children}
    </article>
  );
}

/** An object set in the section's right-hand column (9–12) beside its text: a drawing, a ledger. */
export function Side({ children }: { children: ReactNode }) {
  return <div className="side-item">{children}</div>;
}

/** Goes in the right-hand column: commands and anything wrapped in <Side>. */
function isSide(c: ReactNode): boolean {
  if (!isValidElement(c)) return false;
  if (c.type === Block) return (c.props as { wide?: boolean }).wide !== true;
  return c.type === Side;
}

/** Runs across the grid: tables, folds, and anything marked "wide" or "stacked". */
function isWide(c: ReactNode): boolean {
  if (!isValidElement(c)) return false;
  if (c.type === "details" || c.type === Table) return true;
  if (c.type === Block) return (c.props as { wide?: boolean }).wide === true;
  const cls = (c.props as { className?: unknown }).className;
  return typeof cls === "string" && /\b(stacked|wide)\b/.test(cls);
}

/**
 * A numbered section with an anchor: a box door, its box number ("01", counted by the stylesheet in the
 * page's order, as the directory numbers it) engraved at its top left over the heading, then the grid.
 * Its children are set in runs: text in columns 1–7 with the commands and side objects that follow it beside
 * it in 9–12, anchored to the run's first line (below 1024 px they follow the text); text after them starts
 * the next run. A table or a wide drawing runs across all twelve columns.
 */
export function Section({
  id,
  title,
  className,
  pending = false,
  children,
}: {
  id: string;
  title: string;
  className?: string;
  /** The section holds the room of content that is still on its way (a table of the live status): hidden
   * from assistive technology until the content is there, and from a reader without a script. */
  pending?: boolean;
  children: ReactNode;
}) {
  type Run = { wide: ReactNode } | { main: ReactNode[]; side: ReactNode[] };
  const runs: Run[] = [];
  for (const c of Children.toArray(children)) {
    if (isWide(c)) {
      runs.push({ wide: c });
      continue;
    }
    let last = runs[runs.length - 1];
    const side = isSide(c);
    // Text after a side item starts a new run, so each command sits beside the text it belongs to, and
    // below 1024 px follows it.
    if (!last || "wide" in last || (!side && last.side.length > 0)) {
      last = { main: [], side: [] };
      runs.push(last);
    }
    (side ? last.side : last.main).push(c);
  }
  return (
    <section
      className={["section", className, pending ? "section-pending" : ""].filter(Boolean).join(" ")}
      aria-labelledby={`${id}-h`}
      {...(pending ? { "aria-hidden": true } : {})}
      id={id}
    >
      <span className="box-number section-number" aria-hidden="true" />
      <div className="grid-12 section-grid">
        <h2 id={`${id}-h`}>{title}</h2>
        {runs.map((r, i) =>
          "wide" in r ? (
            <div className="section-wide" key={i}>
              {r.wide}
            </div>
          ) : (
            <Fragment key={i}>
              {r.main.length > 0 && (
                <div className={r.side.length > 0 ? "section-main" : "section-main section-main-only"}>{r.main}</div>
              )}
              {r.side.length > 0 && <div className="section-side">{r.side}</div>}
            </Fragment>
          ),
        )}
      </div>
    </section>
  );
}

/** A link to one of the documents in DOCS, in words ("Read the specification"), never as a path. */
export function DocLink({ doc, children }: { doc: DocKey; children?: ReactNode }) {
  const x = useI18n();
  return (
    <a className="doc-link" data-doc={doc} href={docUrl(doc)}>
      {children ?? x.t(`doc.${doc}`)}
    </a>
  );
}

/** A section's way deeper: one plain link to a document, on its own line after the text. */
export function More({ doc, children }: { doc: DocKey; children: ReactNode }) {
  return (
    <p className="more">
      <DocLink doc={doc}>{children}</DocLink>
    </p>
  );
}

/**
 * A shell command or another block of literal text, in Martian Mono on a recessed sheet. A shell comment
 * (a "#" after two spaces) is set under its command in the secondary ink. Wraps instead of scrolling.
 */
export function Block({ children, wide = false }: { children: string; wide?: boolean }) {
  const lines = children.split("\n");
  // Commands and code read left to right in every language, Arabic included.
  const rtl = useI18n().dir === "rtl";
  return (
    <pre className={wide ? "block block-wide" : "block"} dir={rtl ? "ltr" : undefined}>
      <code>
        {lines.map((line, i) => {
          const at = line.search(/\s{2,}# /);
          const text = at < 0 ? line : line.slice(0, at).trimEnd();
          const note = at < 0 ? null : line.slice(at).trim();
          return (
            <span className="block-line" key={i}>
              {text}
              {note && <span className="block-note">{note}</span>}
              {i < lines.length - 1 ? "\n" : null}
            </span>
          );
        })}
      </code>
    </pre>
  );
}

/** A note set apart from the text: the kit's notice, a small lighter plate with a full seam (the waiting
 * hue on the whole edge for a warning), its kind engraved over the words. */
export function Note({ tone = "info", children }: { tone?: "info" | "warn"; children: ReactNode }) {
  const x = useI18n();
  return (
    <div className={tone === "warn" ? "notice notice-warn note note-warn" : "notice note"} role="note">
      <p className="note-label">
        <span className="note-kind">
          {tone === "warn" ? <Icon name="warning" size={16} /> : <NodeGlyph kind="pending" />}
          {tone === "warn" ? x.t("note.warning") : x.t("note.note")}
        </span>
      </p>
      <div className="note-body">{children}</div>
    </div>
  );
}

/** Terms and their meaning as a ruled two-column list: the label at the left in the secondary ink, the
 * value as prose (proportional figures, so a sentence's commas and points sit close). Numbers in a value
 * come from the kit's formatters. For figures that line up, use the kit's <Ledger>. */
export function Terms({ items, label }: { items: { label: ReactNode; value: ReactNode; key?: string }[]; label?: string }) {
  return (
    <dl className="terms" aria-label={label}>
      {items.map((i, n) => (
        <div className="term" key={i.key ?? (typeof i.label === "string" ? i.label : String(n))}>
          <dt>{i.label}</dt>
          <dd>{i.value}</dd>
        </div>
      ))}
    </dl>
  );
}

/** One system's installers in the shared download block: a heading, a button for each file, a caption. The
 * visitor's own system's first file is the block's one key tag. */
function Choice({
  os,
  title,
  caption,
  files,
  visitor,
}: {
  os: Os;
  title: string;
  caption: string;
  files: { id: FileId; label: string }[];
  visitor: Detected | undefined;
}) {
  const id = useId();
  return (
    <div className="download-choice" role="group" aria-labelledby={id} data-os={os}>
      <p className="side-label" id={id}>
        {title}
      </p>
      <div className="choice-buttons">
        {files.map((f, i) => (
          <a
            key={f.id}
            className={visitor === os && i === 0 ? "button button-primary" : "button button-secondary"}
            href={downloadUrl(f.id)}
          >
            {f.label}
          </a>
        ))}
      </div>
      <span className="download-for">{caption}</span>
    </div>
  );
}

/**
 * The desktop app's download, one section shared by Run a node and Wallets: what the app does, its installers
 * for Windows, macOS and Linux on a name plate beside it (the visitor's own system's first file as the
 * view's key tag, once the page knows it), a link to the Download page for the whole list, and under the text
 * how to check a download. `item` is a line of the page's own, at the end of the list. Every file is one of the release the desktop app's version names.
 */
export function DesktopDownload({ id = "desktop", title, item }: { id?: string; title: string; item?: ReactNode }) {
  const visitor = useVisitorOs();
  const x = useI18n();
  return (
    <Section id={id} title={title} className="download">
      <p>{x.t("dd.intro")}</p>
      <ul>
        <li>{x.t("dd.first_run")}</li>
        <li>{x.t("dd.wallet")}</li>
        <li>{x.t("dd.quit")}</li>
        {item !== undefined && <li>{item}</li>}
      </ul>
      <Side>
        <div className="nameplate download-plate" role="group" aria-labelledby={`${id}-files`}>
          <p className="side-label" id={`${id}-files`}>
            {x.t("dd.version", { version: VERSION })}
          </p>
          <Choice
            os="windows"
            title="Windows"
            caption={x.t("dd.windows.caption")}
            files={[{ id: "windowsInstaller", label: x.t("dd.windows.download") }]}
            visitor={visitor}
          />
          <Choice
            os="mac"
            title="macOS"
            caption={x.t("dd.mac.caption", { version: MACOS_MINIMUM })}
            files={[
              { id: "macArm", label: x.t("dd.mac.arm") },
              { id: "macIntel", label: x.t("dd.mac.intel") },
            ]}
            visitor={visitor}
          />
          <Choice
            os="linux"
            title="Linux"
            caption={x.t("dd.linux.caption", DESKTOP_MIN)}
            files={[
              { id: "linuxDeb", label: x.t("dd.linux.deb") },
              { id: "linuxAppImage", label: x.t("dd.linux.appimage") },
            ]}
            visitor={visitor}
          />
          <p className="download-all">{x.rich("dd.all")}</p>
        </div>
      </Side>
      <div className="download-check">
        <h3>{x.t("dd.check.title")}</h3>
        <p>{x.rich("dd.check.text")}</p>
        <More doc="release">{x.t("dd.check.more")}</More>
      </div>
    </Section>
  );
}

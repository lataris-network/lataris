import { type Column, Table } from "@ltr/ui-kit";
import { Block, DocLink, Page } from "../components";
import { DESKTOP_REQUIREMENTS, TESTNET } from "../facts";
import { WEB_WALLET_URL } from "../links";
import { type Detected, useVisitorOs } from "../os";
import {
  type FileId,
  FILES,
  file,
  downloadUrl,
  MACOS_MINIMUM,
  type Os,
  RELEASE_PAGE_URL,
  SHA256SUMS_FILE,
  SHA256SUMS_URL,
  VERSION,
} from "../release";

/** What each file is for, in the table of the release's files. */
const FILE_FOR: Record<FileId, string> = {
  windowsInstaller: "Windows installer",
  windowsPrograms: "Windows command-line programs",
  macArm: "macOS, Apple silicon",
  macIntel: "macOS, Intel",
  linuxDeb: "Debian and Ubuntu",
  linuxAppImage: "Other Linux distributions",
  linuxPrograms: "Linux command-line programs",
};

/** One download link: the file's name beside it, as a caption. The visitor's own system's first file is the
 * page's one key tag. */
function FileItem({ id, label, keyTag }: { id: FileId; label: string; keyTag: boolean }) {
  return (
    <li>
      <a className={keyTag ? "button button-primary dl" : "button button-secondary dl"} href={downloadUrl(id)}>
        {label}
      </a>
      <span className="download-for">
        <code>{file(id).name}</code>
      </span>
    </li>
  );
}

/** A box door for one system: its box number, "This computer" when it is the visitor's, its requirements,
 * its installers and, under them, the command-line programs. */
function Locker({
  id,
  os,
  title,
  here,
  req,
  files,
  more,
}: {
  id: string;
  os: Os;
  title: string;
  here: boolean;
  req: string;
  files: { id: FileId; label: string }[];
  more?: { id: FileId; label: string };
}) {
  return (
    <section className={here ? "section locker locker-here" : "section locker"} id={id} data-os={os} aria-labelledby={`${id}-h`}>
      <div className="locker-top">
        <span className="box-number section-number" aria-hidden="true" />
        {here && <span className="badge here-badge">This computer</span>}
      </div>
      <h2 id={`${id}-h`}>{title}</h2>
      <p className="locker-req">{req}</p>
      <ul className="download-files">
        {files.map((f, i) => (
          <FileItem key={f.id} id={f.id} label={f.label} keyTag={here && i === 0} />
        ))}
      </ul>
      {more && (
        <p className="locker-more">
          <a href={downloadUrl(more.id)}>{more.label}</a>
        </p>
      )}
    </section>
  );
}

interface Row {
  id: FileId;
}

const FILE_COLUMNS: Column<Row>[] = [
  {
    header: "File",
    rowHeader: true,
    cell: (r) => (
      <a href={downloadUrl(r.id)}>
        <code className="file-name">{file(r.id).name}</code>
      </a>
    ),
  },
  { header: "For", cell: (r) => FILE_FOR[r.id], hideNarrow: true },
];

const CHECK_COMMANDS: { os: Os; label: string; command: string }[] = [
  {
    os: "windows",
    label: "Windows, in PowerShell",
    command: `Get-FileHash .\\${file("windowsInstaller").name}\nSelect-String ${file("windowsInstaller").name} ${SHA256SUMS_FILE}`,
  },
  {
    os: "mac",
    label: "macOS, in Terminal",
    command: `shasum -a 256 Lataris_${VERSION}_*.dmg\ngrep .dmg ${SHA256SUMS_FILE}`,
  },
  { os: "linux", label: "Linux", command: `sha256sum -c --ignore-missing ${SHA256SUMS_FILE}` },
];

function Check({ visitor }: { visitor: Detected | undefined }) {
  return (
    <section className="section" id="check" aria-labelledby="check-h">
      <span className="box-number section-number" aria-hidden="true" />
      <div className="grid-12 section-grid">
        <h2 id="check-h">Check your download</h2>
        <div className="section-main">
          <p>
            Each release lists the SHA-256 of every file in <a href={SHA256SUMS_URL}>{SHA256SUMS_FILE}</a>, signed by the
            maintainers. Download it into the folder that holds your file, work out the hash of the file, and compare it
            with the file’s line in {SHA256SUMS_FILE}. If they match, you have the file the maintainers built.
          </p>
          <p>
            The command for your computer is beside this text. It prints a long line of letters and figures; the first
            and last eight are enough to compare by eye.
          </p>
        </div>
        <div className="section-side commands">
          {CHECK_COMMANDS.map((c) => (
            <div key={c.os} className={visitor === c.os ? "cmd is-here" : "cmd"} data-os={c.os}>
              <p className="side-label">{c.label}</p>
              <Block>{c.command}</Block>
            </div>
          ))}
        </div>
        <div className="section-wide">
          <Table
            caption={`Files of version ${VERSION}`}
            columns={FILE_COLUMNS}
            rows={FILES.map((f) => ({ id: f.id }))}
            rowKey={(r) => r.id}
          />
          <p className="more">
            <DocLink doc="release">How to check the maintainers’ signatures</DocLink>
          </p>
        </div>
      </div>
    </section>
  );
}

function FirstRun({ visitor }: { visitor: Detected | undefined }) {
  const cls = (os: Os) => (visitor === os ? "firstrun-os is-here" : "firstrun-os");
  const here = (os: Os) => visitor === os && <span className="badge here-badge">This computer</span>;
  return (
    <section className="section" id="first-run" aria-labelledby="first-h">
      <span className="box-number section-number" aria-hidden="true" />
      <div className="grid-12 section-grid">
        <h2 id="first-h">The first run</h2>
        <div className="section-main section-main-only">
          <p>Your computer meets Lataris for the first time and asks once before it opens it. These are the steps.</p>
        </div>
        <div className="section-wide">
          <div className="firstrun">
            <div className={cls("windows")} data-os="windows">
              <h3>
                Windows
                {here("windows")}
              </h3>
              <p>Windows SmartScreen shows “Windows protected your PC”.</p>
              <ol className="firstrun-steps">
                <li>
                  Select <strong>More info</strong>.
                </li>
                <li>
                  Check that the app is <code>{file("windowsInstaller").name}</code>.
                </li>
                <li>
                  Select <strong>Run anyway</strong>.
                </li>
              </ol>
            </div>
            <div className={cls("mac")} data-os="mac">
              <h3>
                macOS
                {here("mac")}
              </h3>
              <p>Gatekeeper stops Lataris the first time, because it was downloaded from the web.</p>
              <ol className="firstrun-steps">
                <li>Drag Lataris from the disk image to Applications, and open it.</li>
                <li>
                  When macOS stops it, choose <strong>Done</strong>.
                </li>
                <li>
                  Open <strong>System Settings</strong>, then <strong>Privacy &amp; Security</strong>.
                </li>
                <li>
                  Next to “Lataris was blocked”, choose <strong>Open Anyway</strong> and confirm.
                </li>
              </ol>
            </div>
            <div className={cls("linux")} data-os="linux">
              <h3>
                Linux
                {here("linux")}
              </h3>
              <p>Install the .deb with apt, or make the AppImage executable.</p>
              <Block>{`sudo apt install ./${file("linuxDeb").name}`}</Block>
              <Block>{`chmod +x ${file("linuxAppImage").name}`}</Block>
            </div>
          </div>
          <p className="after-run">
            Then the app asks for a data folder and a full or a pruned node, and finds testnet peers by itself. In its
            wallet, <strong>Get test coins</strong> sends you {TESTNET.faucet.amountLtr} LTR; they arrive in about a
            minute.
          </p>
        </div>
      </div>
    </section>
  );
}

/**
 * The Download page: the three systems as a row of box doors, the visitor's own marked and its first file
 * the one key tag; a phone visitor is pointed to the wallet in the browser instead. Then how to check a
 * download and what to do when the system stops the app at its first run. Every link goes to a file of the
 * release the desktop app's own version names.
 */
export function DownloadPage() {
  const visitor = useVisitorOs();
  return (
    <Page
      path="/download"
      contents={false}
      className="download-page"
      lede="The desktop app runs a Lataris node and wallet on your computer. It joins the testnet by itself, and your keys never leave the machine."
      note={
        <p className="release-line">
          Version {VERSION}. <a href={RELEASE_PAGE_URL}>Release notes</a>
        </p>
      }
    >
      {visitor === "phone" && (
        <div className="notice phone-offer">
          <p className="phone-offer-text">
            <strong>On a phone, use the wallet in your browser.</strong> The app on this page is for Windows, macOS and
            Linux computers.
          </p>
          <a className="button button-primary" href={WEB_WALLET_URL}>
            Open the web wallet
          </a>
        </div>
      )}

      <div className="lockers">
        <Locker
          id="windows"
          os="windows"
          title="Windows"
          here={visitor === "windows"}
          req="Windows 10 or 11, 64-bit. Installs for your user account, with no administrator rights."
          files={[{ id: "windowsInstaller", label: "Download for Windows" }]}
          more={{ id: "windowsPrograms", label: "Command-line programs (.zip)" }}
        />
        <Locker
          id="macos"
          os="mac"
          title="macOS"
          here={visitor === "mac"}
          req={`macOS ${MACOS_MINIMUM} or newer. In the Apple menu, About This Mac names a Chip for Apple silicon, a Processor for Intel.`}
          files={[
            { id: "macArm", label: "Download for Apple silicon" },
            { id: "macIntel", label: "Download for Intel" },
          ]}
        />
        <Locker
          id="linux"
          os="linux"
          title="Linux"
          here={visitor === "linux"}
          req={DESKTOP_REQUIREMENTS}
          files={[
            { id: "linuxDeb", label: "Download the .deb" },
            { id: "linuxAppImage", label: "Download the AppImage" },
          ]}
          more={{ id: "linuxPrograms", label: "Command-line programs (.tar.gz)" }}
        />
      </div>

      <Check visitor={visitor} />
      <FirstRun visitor={visitor} />
    </Page>
  );
}

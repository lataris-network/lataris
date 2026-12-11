// The desktop app's release as the Download page links it. The version is the desktop app's own
// (apps/desktop/src-tauri/tauri.conf.json), read at build time: it is written nowhere else in the site, so
// a release changes one number and every link follows. The file names are those scripts/release.sh and the
// desktop bundle configs produce (docs/RELEASE.md, "What a release holds"). Plain data and addresses; the
// words around them are the page's.
import tauri from "../../desktop/src-tauri/tauri.conf.json" with { type: "json" };
import tauriMacos from "../../desktop/src-tauri/tauri.macos.conf.json" with { type: "json" };
import { REPO_URL } from "./links";

/** The desktop app's version, from its Tauri configuration. */
export const VERSION: string = tauri.version;

/** The release's tag on GitHub. */
export const TAG = `v${VERSION}`;

/** The folder of the release's files on GitHub. */
export const DOWNLOAD_BASE = `${REPO_URL}/releases/download/${TAG}/`;

/** The release's page, with its notes. */
export const RELEASE_PAGE_URL = `${REPO_URL}/releases/tag/${TAG}`;

/** The list of every file's SHA-256, signed by the maintainers. */
export const SHA256SUMS_FILE = "SHA256SUMS";

/** The oldest macOS the app runs on, from the macOS bundle configuration ("11.0" is macOS 11). */
export const MACOS_MINIMUM: string = tauriMacos.bundle.macOS.minimumSystemVersion.replace(/\.0$/, "");

/** The systems a visitor can be on, and the first-run guidance for each. */
export type Os = "windows" | "mac" | "linux";

export type FileId = "windowsInstaller" | "windowsPrograms" | "macArm" | "macIntel" | "linuxDeb" | "linuxAppImage" | "linuxPrograms";

export interface ReleaseFile {
  id: FileId;
  os: Os;
  /** The file's name in the release. */
  name: string;
}

/** Every file the Download page offers, in the order it lists them. */
export const FILES: readonly ReleaseFile[] = [
  { id: "windowsInstaller", os: "windows", name: `Lataris_${VERSION}_x64-setup.exe` },
  { id: "windowsPrograms", os: "windows", name: `lataris-${VERSION}-x86_64-pc-windows-gnu.zip` },
  { id: "macArm", os: "mac", name: `Lataris_${VERSION}_aarch64.dmg` },
  { id: "macIntel", os: "mac", name: `Lataris_${VERSION}_x64.dmg` },
  { id: "linuxDeb", os: "linux", name: `Lataris_${VERSION}_amd64.deb` },
  { id: "linuxAppImage", os: "linux", name: `Lataris_${VERSION}_amd64.AppImage` },
  { id: "linuxPrograms", os: "linux", name: `lataris-${VERSION}-x86_64-unknown-linux-gnu.tar.gz` },
];

const BY_ID = new Map(FILES.map((f) => [f.id, f]));

/** The file with this id. */
export function file(id: FileId): ReleaseFile {
  const f = BY_ID.get(id);
  if (!f) throw new Error(`no release file ${id}`);
  return f;
}

/** The direct link to a file of the release. */
export function downloadUrl(id: FileId): string {
  return `${DOWNLOAD_BASE}${encodeURIComponent(file(id).name)}`;
}

/** The link to the release's SHA256SUMS. */
export const SHA256SUMS_URL = `${DOWNLOAD_BASE}${SHA256SUMS_FILE}`;

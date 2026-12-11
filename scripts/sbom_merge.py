"""Merge the release's software bill of materials (CycloneDX 1.5): the Rust crates and the JS apps.

  python3 -I scripts/sbom_merge.py SRC COMMIT EPOCH VERSION [--windows NSIS PLUGIN PLUGIN_SHA256] > lataris-VERSION.cdx.json

Rust: every component of every package's BOM from `cargo cyclonedx` appears once, keyed by its purl (or
bom-ref): the workspace's (the `*.cdx.json` files under SRC/crates and SRC/bins) and the desktop app's, which
is a Cargo workspace of its own (SRC/apps/desktop/src-tauri/*.cdx.json, when scripts/release.sh ran
`cargo cyclonedx` there too: Tauri, WebKitGTK's bindings and the rest of what the installers carry).

JS: every app that ships (`SHIPPED_APPS`: the website, the web wallet, the explorer, the faucet page, the
point-of-sale app and the desktop app's UI) is a component of type `application`, and every npm package in
the production dependencies of any of them is a `library` component, read from SRC/pnpm-lock.yaml: an app's
`dependencies` (never its `devDependencies`), then each package's `dependencies` and `optionalDependencies`
in the lockfile's `snapshots`, transitively. Workspace packages an app links (`link:../ui-kit`) are followed
into their own production dependencies. Each npm component carries its purl, its SHA-512 from the
lockfile's `integrity`, scope `optional` when it is reached only through optional dependencies, and the
property `lataris:apps` listing the apps that ship it. The `dependencies` section gives each app's direct
dependencies and each package's own. This is what the lockfile says may be bundled; a bundler drops what
the code never imports (type packages, for example), so the list errs on the side of more.

Windows: the release builds Windows programs and the desktop app's Windows installer as well, so cargo
cyclonedx also runs for x86_64-pc-windows-gnu (`--target-in-filename`: `<crate>_<triple>.cdx.json` beside the
host's), and each package is listed once. With `--windows NSIS PLUGIN PLUGIN_SHA256` the two things the
installer carries that are not crates are components too: NSIS's stub and plugins (Debian's nsis-common at
version NSIS) and tauri's NSIS plugin nsis_tauri_utils (version PLUGIN, the SHA-256 of its x86-unicode DLL).

The timestamp is the commit time, the serial number is derived from the commit, and the source directory's
path, which cargo cyclonedx writes into each workspace crate's bom-ref, is written as /lataris, so the file is
a function of the commit like the rest of the release (docs/RELEASE.md).
"""
import base64
import datetime
import hashlib
import json
import pathlib
import re
import sys
import uuid

# The desktop app's Rust crate: its own Cargo workspace (apps/desktop/src-tauri/Cargo.toml).
DESKTOP_CRATE = "apps/desktop/src-tauri"

SHIPPED_APPS = ["apps/website", "apps/wallet-web", "apps/explorer-web", "apps/faucet-web", "apps/pos",
                "apps/desktop"]


# ---- pnpm-lock.yaml (lockfile v9) ----------------------------------------------------------------

def _scalar(text):
    text = text.strip()
    if len(text) >= 2 and text[0] == text[-1] and text[0] in "'\"":
        return text[1:-1]
    return text


def parse_yaml_block(lines):
    """The subset of YAML that pnpm writes: nested block mappings, `key: value` scalars, flow values
    (`{...}`, `[...]`) kept as text, and `- item` sequences kept as lists of text."""
    root = {}
    stack = [(-1, root)]   # (indent, container)
    pending = None         # (indent, parent dict, key) of a `key:` whose value is a nested block
    for raw in lines:
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        indent = len(raw) - len(raw.lstrip(" "))
        line = raw.strip()
        if pending is not None:
            p_indent, p_parent, p_key = pending
            pending = None
            if indent > p_indent:
                child = [] if line.startswith("- ") else {}
                p_parent[p_key] = child
                stack.append((p_indent, child))
            else:
                p_parent[p_key] = None
        while stack[-1][0] >= indent and len(stack) > 1:
            stack.pop()
        container = stack[-1][1]
        if line.startswith("- "):
            if isinstance(container, list):
                container.append(_scalar(line[2:]))
            continue
        if not isinstance(container, dict):
            continue
        m = re.match(r"""^('(?:[^']|'')*'|"[^"]*"|[^:]+?):(?:\s+(.*))?$""", line)
        if not m:
            continue
        key, value = _scalar(m.group(1)), m.group(2)
        if value is None or value == "":
            pending = (indent, container, key)
        else:
            container[key] = _scalar(value) if not value.startswith(("{", "[")) else value
    if pending is not None:
        pending[1][pending[2]] = None
    return root


def parse_pnpm_lock(text):
    """The lockfile's project document: pnpm may put a document of its own package-manager
    dependencies first (`---` separated); the project's is the one whose importers include apps."""
    docs, cur = [], []
    for line in text.splitlines():
        if line.strip() == "---":
            if cur:
                docs.append(cur)
            cur = []
        else:
            cur.append(line)
    if cur:
        docs.append(cur)
    parsed = [parse_yaml_block(d) for d in docs]
    for d in parsed:
        if any(k.startswith("apps/") for k in (d.get("importers") or {})):
            return d
    raise ValueError("pnpm-lock.yaml: no document lists the apps/ importers")


def _integrity(flow):
    m = re.search(r"integrity:\s*([^,}\s]+)", flow or "")
    return m.group(1) if m else None


def npm_purl(name, version):
    return "pkg:npm/" + name.replace("@", "%40", 1) + "@" + version if name.startswith("@") \
        else f"pkg:npm/{name}@{version}"


def js_components(src):
    """(app components, npm components, dependency graph) for SHIPPED_APPS, from SRC/pnpm-lock.yaml."""
    lock = parse_pnpm_lock((src / "pnpm-lock.yaml").read_text())
    importers = lock.get("importers") or {}
    packages = lock.get("packages") or {}
    snapshots = lock.get("snapshots") or {}
    libs = {}       # purl -> component
    required = set()
    shipped_by = {}  # purl -> set of app names
    graph = {}      # ref -> set of refs

    def pkg_ref(name, version):
        return npm_purl(name, version.split("(", 1)[0])

    def visit(name, version, optional, app, parent_ref):
        if version.startswith("link:"):
            return  # handled by the importer walk
        base = version.split("(", 1)[0]
        ref = pkg_ref(name, version)
        graph.setdefault(parent_ref, set()).add(ref)
        first = ref not in libs
        was_optional_only = ref not in required
        if first:
            info = packages.get(f"{name}@{base}")
            info = info if isinstance(info, dict) else {}
            comp = {"type": "library", "bom-ref": ref, "name": name, "version": base, "purl": ref}
            integ = _integrity(info.get("resolution"))
            if integ and integ.startswith("sha512-"):
                comp["hashes"] = [{"alg": "SHA-512", "content": base64.b64decode(integ[7:]).hex()}]
            libs[ref] = comp
        if not optional:
            required.add(ref)
        apps_before = len(shipped_by.setdefault(ref, set()))
        shipped_by[ref].add(app)
        # Walk on if new, newly required, or newly reached from this app.
        if not first and not (not optional and was_optional_only) and len(shipped_by[ref]) == apps_before:
            return
        snap = snapshots.get(f"{name}@{version}") or snapshots.get(f"{name}@{base}") or {}
        snap = snap if isinstance(snap, dict) else {}   # `{}` written inline: no dependencies
        for field, opt in (("dependencies", False), ("optionalDependencies", True)):
            for dep, dep_version in sorted((snap.get(field) or {}).items()):
                visit(dep, dep_version, optional or opt, app, ref)
        graph.setdefault(ref, set())

    def walk_importer(path, app, parent_ref, seen):
        if path in seen:
            return
        seen.add(path)
        imp = importers.get(path)
        if imp is None:
            raise ValueError(f"pnpm-lock.yaml: no importer {path}")
        imp = imp if isinstance(imp, dict) else {}
        for field, opt in (("dependencies", False), ("optionalDependencies", True)):
            for dep, spec in sorted((imp.get(field) or {}).items()):
                version = spec.get("version", "") if isinstance(spec, dict) else str(spec)
                if version.startswith("link:"):
                    target = str(pathlib.PurePosixPath(path, version[5:]))
                    target = _normalise(target)
                    ws_ref = f"workspace:{target}"
                    graph.setdefault(parent_ref, set()).add(ws_ref)
                    graph.setdefault(ws_ref, set())
                    walk_importer(target, app, ws_ref, seen)
                else:
                    visit(dep, version, opt, app, parent_ref)

    apps, workspace = [], {}
    for path in SHIPPED_APPS:
        manifest = json.loads((src / path / "package.json").read_text())
        name = pathlib.PurePosixPath(path).name
        ref = f"workspace:{path}"
        apps.append({"type": "application", "bom-ref": ref, "name": manifest.get("name", name),
                     "version": manifest.get("version", "0.0.0"),
                     "description": f"JS app shipped from {path}"})
        graph.setdefault(ref, set())
        seen = set()
        walk_importer(path, name, ref, seen)
        for linked in sorted(seen - {path}):
            if linked not in workspace:
                m = json.loads((src / linked / "package.json").read_text())
                workspace[linked] = {"type": "library", "bom-ref": f"workspace:{linked}",
                                     "name": m.get("name", linked), "version": m.get("version", "0.0.0"),
                                     "description": f"workspace package {linked}, bundled into the apps"}
            shipped_by.setdefault(f"workspace:{linked}", set()).add(name)
    for ref, comp in libs.items():
        if ref not in required:
            comp["scope"] = "optional"
        comp["properties"] = [{"name": "lataris:apps", "value": ",".join(sorted(shipped_by[ref]))}]
    for linked, comp in workspace.items():
        comp["properties"] = [{"name": "lataris:apps", "value": ",".join(sorted(shipped_by[comp["bom-ref"]]))}]
    return apps, list(workspace.values()) + list(libs.values()), graph


def _normalise(path):
    parts = []
    for p in path.split("/"):
        if p == "..":
            if parts:
                parts.pop()
        elif p not in ("", "."):
            parts.append(p)
    return "/".join(parts)


# ---- the merged BOM ----------------------------------------------------------------------------

def load_cargo_bom(path, src):
    """One BOM of `cargo cyclonedx`, with the source directory written as /lataris. cargo cyclonedx names each
    crate of a workspace by its absolute path (bom-ref "path+file:///<src>/crates/x#0.1.0"), so without this the
    SBOM would depend on where the release was built; the release binaries map the same directory to
    /lataris (scripts/release-env.sh)."""
    root = str(pathlib.Path(src).resolve())
    return json.loads(path.read_text().replace("file://" + root, "file:///lataris"))


def windows_components(windows):
    """The Windows installer's parts that are not crates: NSIS's stub and plugins, and tauri's NSIS plugin.
    `windows` holds their versions ("nsis", "nsis_tauri_utils") and the plugin DLL's SHA-256."""
    nsis = windows["nsis"]
    plugin = windows["nsis_tauri_utils"]
    deb_version = nsis.replace("+", "%2B")
    return [
        {"type": "application", "name": "nsis-common", "version": nsis,
         "bom-ref": f"pkg:deb/debian/nsis-common@{deb_version}?arch=all&distro=debian-12",
         "purl": f"pkg:deb/debian/nsis-common@{deb_version}?arch=all&distro=debian-12",
         "description": "NSIS: the installer stub and plugins in the desktop app's Windows installer",
         "licenses": [{"license": {"id": "Zlib"}}]},
        {"type": "library", "name": "nsis_tauri_utils", "version": plugin,
         "bom-ref": f"pkg:github/tauri-apps/nsis-tauri-utils@nsis_tauri_utils-v{plugin}",
         "purl": f"pkg:github/tauri-apps/nsis-tauri-utils@nsis_tauri_utils-v{plugin}",
         "description": "Tauri's NSIS plugin in the desktop app's Windows installer (x86-unicode)",
         "hashes": [{"alg": "SHA-256", "content": windows["nsis_tauri_utils_sha256"]}],
         "licenses": [{"expression": "MIT OR Apache-2.0"}]},
    ]


def merge(src, rev, epoch, version, windows=None):
    files = sorted(p for top in ("crates", "bins") for p in (src / top).glob("*/*.cdx.json"))
    if not files:
        sys.exit("sbom_merge: no *.cdx.json under crates/ or bins/ (did cargo cyclonedx run?)")
    files += sorted((src / DESKTOP_CRATE).glob("*.cdx.json"))
    components, packages = {}, {}
    for f in files:
        bom = load_cargo_bom(f, src)
        main_component = bom.get("metadata", {}).get("component", {})
        package = {k: main_component[k] for k in ("name", "version", "purl") if k in main_component}
        # One BOM per target: a package is listed once.
        packages.setdefault(json.dumps(package, sort_keys=True), package)
        for c in bom.get("components", []):
            components.setdefault(c.get("purl") or c.get("bom-ref") or c["name"], c)
    apps, js, graph = js_components(src)
    for c in js:
        components.setdefault(c["bom-ref"], c)
    for c in windows_components(windows) if windows else []:
        components.setdefault(c["purl"], c)
    serial = uuid.UUID(bytes=hashlib.sha256(f"lataris-sbom {rev}".encode()).digest()[:16], version=5)
    when = datetime.datetime.fromtimestamp(epoch, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "serialNumber": f"urn:uuid:{serial}",
        "version": 1,
        "metadata": {
            "timestamp": when,
            "component": {
                "type": "application",
                "bom-ref": f"lataris@{version}",
                "name": "lataris",
                "version": version,
                "description": f"Lataris {version}, commit {rev}",
                "components": sorted(packages.values(), key=lambda p: p.get("name", ""))
                + sorted(apps, key=lambda a: a["bom-ref"]),
            },
        },
        "components": [components[k] for k in sorted(components)],
        "dependencies": [{"ref": ref, "dependsOn": sorted(deps)} for ref, deps in sorted(graph.items())],
    }


def main():
    args = sys.argv[1:]
    windows = None
    if len(args) == 8 and args[4] == "--windows":
        windows = {"nsis": args[5], "nsis_tauri_utils": args[6], "nsis_tauri_utils_sha256": args[7]}
    elif len(args) != 4:
        sys.exit("usage: sbom_merge.py SRC COMMIT EPOCH VERSION [--windows NSIS PLUGIN PLUGIN_SHA256]")
    src, rev, epoch, version = pathlib.Path(args[0]), args[1], int(args[2]), args[3]
    json.dump(merge(src, rev, epoch, version, windows), sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()

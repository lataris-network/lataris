//! Embeds the pay page (docs/PAY.md, "The page's files") in `ltr-walletd`: the built page in
//! `apps/pay-page/dist` when it holds an `index.html`. Every file becomes an entry of `PAGE_FILES`
//! in `$OUT_DIR/pay_page.rs`, read by `src/pay/files.rs`. Without the built page the list is empty
//! and `ltr-walletd` refuses `--pay-bind`; with `LTR_PAY_PAGE=required` in the environment, as every
//! release build sets it, the build stops instead.
//!
//! The output is the same wherever the tree is checked out and whenever it is built: the entries are
//! sorted by path, named relative to the page's directory, and read with `include_bytes!` from a
//! path relative to `CARGO_MANIFEST_DIR`; no absolute path, time or file metadata is written.
//! Symbolic links and hidden files are not embedded, and a page past the bounds below stops the
//! build rather than ship without a file.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// The largest file.
const MAX_FILE: u64 = 8 << 20;
/// The most files.
const MAX_FILES: usize = 256;
/// The most bytes in all.
const MAX_TOTAL: u64 = 16 << 20;
/// The page's package, relative to this crate's directory.
const APP: &str = "../../apps/pay-page";
/// The built page, relative to this crate's directory.
const DIST: &str = "../../apps/pay-page/dist";
/// Set to `required`, a build without the page fails.
const REQUIRE: &str = "LTR_PAY_PAGE";

/// Whether every segment of `rel` is a plain, visible name.
fn safe(rel: &str) -> bool {
    rel.split('/').all(|s| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@' | b'~'))
    })
}

/// The files under `dir` (relative to `root`, `/`-separated) with their sizes.
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, u64)>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        let path = entry.path();
        // Links are not followed: only what the directory itself holds is embedded.
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let rel = path
            .strip_prefix(root)
            .map_err(|_| format!("{} is outside {}", path.display(), root.display()))?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if rel.split('/').any(|s| s.starts_with('.')) {
            continue;
        }
        if !safe(&rel) || meta.file_type().is_symlink() {
            println!(
                "cargo::warning=the pay page's {rel:?} is not embedded (a link, or a name other than letters, digits and - _ . @ ~)"
            );
            continue;
        }
        if meta.is_dir() {
            collect(root, &path, out)?;
        } else if meta.is_file() {
            if meta.len() > MAX_FILE {
                return Err(format!(
                    "the pay page's {rel} is larger than {MAX_FILE} bytes"
                ));
            }
            out.push((rel, meta.len()));
            if out.len() > MAX_FILES {
                return Err(format!("the pay page has more than {MAX_FILES} files"));
            }
        }
    }
    Ok(())
}

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let built = manifest.join(DIST).join("index.html").is_file();
    // Watch the built page, or the package it will appear in: a watched path that does not exist
    // would run this script again at every build.
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed={REQUIRE}");
    if manifest.join(DIST).is_dir() {
        println!("cargo::rerun-if-changed={DIST}");
    } else if manifest.join(APP).is_dir() {
        println!("cargo::rerun-if-changed={APP}");
    }
    match std::env::var(REQUIRE).as_deref() {
        Ok("required") if !built => {
            println!(
                "cargo::error={REQUIRE}=required, and apps/pay-page/dist holds no index.html: build the pay page first (docs/PAY.md)"
            );
            return;
        }
        Ok("required" | "") | Err(std::env::VarError::NotPresent) => {}
        _ => {
            println!("cargo::error={REQUIRE} is `required` or not set");
            return;
        }
    }
    let root = manifest.join(DIST);
    let mut files = Vec::new();
    if built && let Err(e) = collect(&root, &root, &mut files) {
        println!("cargo::error={e}");
        return;
    }
    let total: u64 = files.iter().map(|(_, n)| n).sum();
    if total > MAX_TOTAL {
        println!("cargo::error=the pay page holds {total} bytes, more than {MAX_TOTAL}");
        return;
    }
    files.sort();
    let mut code = String::from(
        "/// The pay page's files, embedded at build time: (path, bytes), sorted by path; none in a\n\
         /// build made without the page.\n\
         pub(crate) static PAGE_FILES: &[(&str, &[u8])] = &[\n",
    );
    for (rel, _) in &files {
        let from = format!("/{DIST}/{rel}");
        let _ = writeln!(
            code,
            "    ({rel:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {from:?}))),"
        );
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("pay_page.rs");
    if let Err(e) = fs::write(&out, code) {
        println!("cargo::error=cannot write {}: {e}", out.display());
    }
}

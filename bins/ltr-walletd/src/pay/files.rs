//! The pay page's files, compiled in by `build.rs` from `apps/pay-page/dist`. A build made without
//! the page has none, and `--pay-bind` is then refused ([`check`]): there is no second, simpler
//! page that asks for money.

include!(concat!(env!("OUT_DIR"), "/pay_page.rs"));

/// Builds the page, from the repository's root; `ltr-walletd` is built again after it.
pub const BUILD_COMMAND: &str = "pnpm install --frozen-lockfile && pnpm -r --filter \"@ltr/pay-page...\" --if-present run build";

/// Debug builds only: set to `1`, it lets the Rust tests use the pay listener's API in a build
/// without the page. A release build does not read it, nor hold its name (`scripts/release.sh`
/// checks the program for it).
#[cfg(debug_assertions)]
const NO_PAGE: &str = "LTR_WALLET_PAY_TEST_NO_PAGE";

/// The files the listener serves: the embedded ones; in this crate's unit tests, two stand-ins when
/// the page was not built.
pub(super) fn served() -> &'static [(&'static str, &'static [u8])] {
    #[cfg(test)]
    if PAGE_FILES.is_empty() {
        return &[
            ("assets/test.js", b"// a stand-in"),
            ("index.html", b"<!doctype html><title>a stand-in</title>"),
        ];
    }
    PAGE_FILES
}

/// The file at `path` (relative, without a leading `/`), if the build embedded it.
pub fn get(path: &str) -> Option<&'static [u8]> {
    served()
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(_, bytes)| *bytes)
}

/// The page itself (`index.html`).
pub fn index() -> Option<&'static [u8]> {
    get("index.html")
}

/// Whether the build embedded the page.
pub fn built() -> bool {
    PAGE_FILES.iter().any(|(p, _)| *p == "index.html")
}

/// Whether the pay listener may start: only with its page.
///
/// # Errors
/// In a build without the page, with the command that builds it.
pub fn check() -> Result<(), String> {
    #[cfg(debug_assertions)]
    if std::env::var_os(NO_PAGE).is_some_and(|v| v == "1") {
        return Ok(());
    }
    if built() {
        return Ok(());
    }
    Err(format!(
        "--pay-bind needs the pay page, and this ltr-walletd was built without it: in the repository, run `{BUILD_COMMAND}`, then build ltr-walletd again (docs/PAY.md)"
    ))
}

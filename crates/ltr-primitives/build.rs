//! Declares the `kani` cfg, set only by `cargo kani` (docs/FORMAL.md), so `#[cfg(kani)]` passes
//! the `unexpected_cfgs` check in normal builds.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(kani)");
}

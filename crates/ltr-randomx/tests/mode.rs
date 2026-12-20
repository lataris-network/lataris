//! The mode the logs report: that of a virtual machine actually made, never a guess. A test file of its own, so that it
//! runs in a process where no machine has been made yet.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use ltr_randomx::{Cache, LightVm, Options, mode_summary};

fn first_word() -> String {
    mode_summary()
        .split('+')
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn the_mode_says_jit_only_when_a_machine_made_with_the_jit_asked_for_runs_it() {
    // Before any machine: the probe may allow the JIT, but that proves nothing (a hardened macOS program without the
    // JIT entitlement passes it and gets the interpreter).
    let before = first_word();
    assert_ne!(before, "jit", "{}", mode_summary());
    assert_eq!(ltr_randomx::jit_confirmed(), None);
    let opts = Options::default();
    let vm =
        LightVm::new(Arc::new(Cache::new(&[7; 32], &opts).expect("cache")), &opts).expect("vm");
    let after = first_word();
    assert_eq!(after == "jit", vm.jit(), "{}", mode_summary());
    assert_eq!(after == "interpreter", !vm.jit(), "{}", mode_summary());
    assert_eq!(ltr_randomx::jit_confirmed(), Some(vm.jit()));
}

//! Builds the vendored `RandomX` (`VENDOR.md`) and the C shim into one static library, with the flags set
//! explicitly per target and per file, as upstream's `CMakeLists.txt` sets them for its default (portable) build:
//!
//! - every C and C++ file: `-O3 -DNDEBUG`, `-ffp-contract=off` (no fused multiply-add: the interpreter's doubles must
//!   round exactly as the specification says on every CPU, `aarch64` included, where compilers fuse by default),
//!   C++11, and `-ffile-prefix-map` so the library holds no build path;
//! - `x86_64`: `-maes` on every file (hardware AES is still chosen at run time), `-mssse3` on `argon2_ssse3.c` only,
//!   `-mavx2` on `argon2_avx2.c` only, and the x86 JIT compiler;
//! - `aarch64`: `-march=armv8-a+crypto`, `HAVE_HWCAP` on Linux and Android, and the ARM64 JIT compiler;
//! - any other architecture: the interpreter only;
//! - hardening, on Linux, Android and macOS with GCC or Clang, for C and C++ files only (never the JIT's assembly):
//!   `-fstack-protector-strong` and `-D_FORTIFY_SOURCE=2`, each only if the compiler takes it (`cc`'s flag check).
//!   Upstream's `CMakeLists.txt` adds none; the inputs are a 120-byte header and a 32-byte key, so these are a
//!   second line only. Measured with `rx_bench` (`x86_64`, 2026-12-20): the JIT hash and the cache build do not
//!   change; the interpreter, which checks every header the JIT finds short, takes 165.6 ms instead of 160 ms
//!   (+3%). `-fcf-protection` is left out: it made the interpreter 10% slower (177 ms) and protects nothing here,
//!   since the Rust code around it is not built for CET and the linked program is then not marked for it. Not on
//!   Windows: `MinGW`'s stack protector and fortified functions need `libssp` at link time, which the Rust link
//!   does not pass;
//! - MSVC (Windows CI builds natively; releases use `MinGW`): upstream's MASM file
//!   (`jit_compiler_x86_static.asm` with the tarball's `asm/configuration.asm`), `/arch:AVX2` on
//!   `argon2_avx2.c`, and `/fp:precise` (MSVC does not fuse multiply-adds under it).
//!
//! The C++ runtime is linked statically on Linux and Windows (`MinGW`), so the programs need no `libstdc++` beside
//! them, and as `c++_static` and `c++abi` on Android (from the NDK's sysroot, with compiler-rt's builtins on `aarch64`
//! for the JIT's instruction-cache flush, since Rust links Android programs without default libraries); macOS uses
//! the system's `libc++`. `scripts/randomx_upstream_vectors.sh`
//! builds upstream's own tests with the same flags (it reads them from `build_flags.txt`, which this script writes).

use std::env;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const COMMON: &[&str] = &[
    "aes_hash.cpp",
    "argon2_ref.c",
    "bytecode_machine.cpp",
    "cpu.cpp",
    "dataset.cpp",
    "soft_aes.cpp",
    "virtual_memory.c",
    "vm_interpreted.cpp",
    "allocator.cpp",
    "assembly_generator_x86.cpp",
    "instruction.cpp",
    "randomx.cpp",
    "superscalar.cpp",
    "vm_compiled.cpp",
    "vm_interpreted_light.cpp",
    "argon2_core.c",
    "blake2_generator.cpp",
    "instructions_portable.cpp",
    "reciprocal.c",
    "virtual_machine.cpp",
    "vm_compiled_light.cpp",
    "blake2/blake2b.c",
];

/// One compilation unit and the flags only it gets.
struct Unit {
    file: PathBuf,
    extra: Vec<&'static str>,
}

/// What the target asks for.
struct Target {
    arch: String,
    os: String,
    env_abi: String,
    msvc: bool,
}

/// The units, the flags every unit gets for the architecture, and the defines.
struct Plan {
    units: Vec<Unit>,
    arch_flags: Vec<&'static str>,
    defines: Vec<&'static str>,
    /// Hardening flags for C and C++ units (never assembly), kept only where the compiler takes them.
    hardening: Vec<&'static str>,
}

fn unit(src: &Path, file: &str, extra: &[&'static str]) -> Unit {
    Unit {
        file: src.join(file),
        extra: extra.to_vec(),
    }
}

/// The files and flags for `t`.
fn plan(t: &Target, src: &Path) -> Plan {
    let mut units: Vec<Unit> = COMMON.iter().map(|f| unit(src, f, &[])).collect();
    let mut arch_flags: Vec<&'static str> = Vec::new();
    let mut defines: Vec<&'static str> = Vec::new();
    match t.arch.as_str() {
        "x86_64" if t.msvc => {
            units.push(unit(src, "argon2_ssse3.c", &[]));
            units.push(unit(src, "argon2_avx2.c", &["/arch:AVX2"]));
            units.push(unit(src, "jit_compiler_x86.cpp", &[]));
            units.push(unit(src, "jit_compiler_x86_static.asm", &[]));
        }
        "x86_64" => {
            arch_flags.push("-maes");
            units.push(unit(src, "argon2_ssse3.c", &["-mssse3"]));
            units.push(unit(src, "argon2_avx2.c", &["-mavx2"]));
            units.push(unit(src, "jit_compiler_x86.cpp", &[]));
            units.push(unit(src, "jit_compiler_x86_static.S", &[]));
        }
        "aarch64" => {
            arch_flags.push("-march=armv8-a+crypto");
            if t.os == "linux" || t.os == "android" {
                defines.push("HAVE_HWCAP");
            }
            units.push(unit(src, "argon2_ssse3.c", &[]));
            units.push(unit(src, "argon2_avx2.c", &[]));
            units.push(unit(src, "jit_compiler_a64.cpp", &[]));
            units.push(unit(src, "jit_compiler_a64_static.S", &[]));
        }
        _ => {
            units.push(unit(src, "argon2_ssse3.c", &[]));
            units.push(unit(src, "argon2_avx2.c", &[]));
        }
    }
    Plan {
        units,
        arch_flags,
        defines,
        hardening: hardening_wanted(t),
    }
}

/// The hardening flags asked for on `t` (before the compiler is asked whether it takes them).
fn hardening_wanted(t: &Target) -> Vec<&'static str> {
    if t.msvc || !matches!(t.os.as_str(), "linux" | "android" | "macos") {
        return Vec::new();
    }
    vec!["-fstack-protector-strong", "-D_FORTIFY_SOURCE=2"]
}

/// The flags of every C and C++ file.
fn common_flags(msvc: bool) -> &'static [&'static str] {
    if msvc {
        &["/fp:precise"]
    } else {
        &["-ffp-contract=off"]
    }
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let env_abi = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let t = Target {
        arch: env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default(),
        os: env::var("CARGO_CFG_TARGET_OS").unwrap_or_default(),
        msvc: env_abi == "msvc",
        env_abi,
    };
    let src = manifest.join("vendor/RandomX/src");
    println!("cargo:rerun-if-changed=vendor/RandomX/src");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    println!("cargo:rerun-if-changed=build.rs");

    let mut plan = plan(&t, &src);
    // Keep the hardening flags both compilers take: the same set then goes on every C and C++ file and into
    // build_flags.txt. Which flags a compiler takes depends on the compiler, never on the machine building.
    let takes = |cpp: bool, f: &str| {
        base(cpp, &src, t.msvc)
            .is_flag_supported(f)
            .unwrap_or(false)
    };
    plan.hardening.retain(|f| takes(false, f) && takes(true, f));
    plan.units.push(Unit {
        file: manifest.join("src/shim.cpp"),
        extra: Vec::new(),
    });
    let prefix_maps: Vec<String> = if t.msvc {
        Vec::new()
    } else {
        vec![
            format!("-ffile-prefix-map={}=.", manifest.display()),
            format!("-ffile-prefix-map={}=out", out.display()),
        ]
    };
    let objects = compile_units(&plan, &t, &src, &prefix_maps);
    let mut lib = base(true, &src, t.msvc);
    lib.objects(&objects);
    lib.cpp_link_stdlib(None::<&str>);
    lib.compile("ltr_randomx");

    link_cpp_runtime(&t.os, &t.env_abi, &out);
    if t.os == "android" && t.arch == "aarch64" {
        link_android_builtins(&out);
    }
    if t.os == "windows" {
        // virtual_memory.c asks for SeLockMemoryPrivilege (large pages) through advapi32.
        println!("cargo:rustc-link-lib=advapi32");
    }
    let _ = std::fs::write(out.join("build_flags.txt"), flags_text(&plan, &t, &src));
}

/// Compile each unit with its own flags; the objects go into one archive afterwards.
fn compile_units(plan: &Plan, t: &Target, src: &Path, prefix_maps: &[String]) -> Vec<PathBuf> {
    let mut objects = Vec::new();
    for u in &plan.units {
        let ext = u
            .file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let mut b = base(ext == "cpp", src, t.msvc);
        if ext == "asm" {
            // MASM: the include path only (it finds asm/*.inc and asm/configuration.asm there).
            b.file(&u.file);
            objects.extend(b.compile_intermediates());
            continue;
        }
        for f in plan.arch_flags.iter().chain(common_flags(t.msvc)) {
            b.flag(f);
        }
        for f in prefix_maps {
            b.flag(f);
        }
        for d in &plan.defines {
            b.define(d, None);
        }
        if ext != "S" {
            for f in &plan.hardening {
                b.flag(f);
            }
        }
        for f in &u.extra {
            b.flag(f);
        }
        b.file(&u.file);
        objects.extend(b.compile_intermediates());
    }
    objects
}

/// `build_flags.txt`: the flags for `scripts/randomx_upstream_vectors.sh`, which builds upstream's tests the same
/// way.
fn flags_text(plan: &Plan, t: &Target, src: &Path) -> String {
    let mut text = String::new();
    let _ = writeln!(text, "arch {}", t.arch);
    let _ = write!(text, "all -O3 -DNDEBUG {}", common_flags(t.msvc).join(" "));
    for f in &plan.arch_flags {
        let _ = write!(text, " {f}");
    }
    for d in &plan.defines {
        let _ = write!(text, " -D{d}");
    }
    text.push('\n');
    let _ = writeln!(text, "harden {}", plan.hardening.join(" "));
    for u in &plan.units {
        let Ok(rel) = u.file.strip_prefix(src) else {
            continue; // the shim is ours, not upstream's
        };
        let _ = write!(text, "src {}", rel.display());
        for f in &u.extra {
            let _ = write!(text, " {f}");
        }
        text.push('\n');
    }
    text
}

/// The settings every unit shares.
fn base(cpp: bool, src: &Path, msvc: bool) -> cc::Build {
    let mut b = cc::Build::new();
    b.cpp(cpp)
        .include(src)
        .opt_level(3)
        .debug(false)
        .define("NDEBUG", None)
        .warnings(false)
        .extra_warnings(false);
    // MSVC has no C++11 mode; its default (C++14) builds upstream as its own project files do.
    if cpp && !msvc {
        b.std("c++11");
    }
    b
}

/// Link the C++ standard library: statically where the toolchain ships a static one. `out` is `OUT_DIR`, which is on
/// the link's search path already (the `cc` crate puts this crate's archive there).
fn link_cpp_runtime(os: &str, env_abi: &str, out: &Path) {
    match (os, env_abi) {
        ("macos" | "ios", _) => println!("cargo:rustc-link-lib=c++"),
        ("android", _) => {
            // The NDK keeps its static C++ runtime in the target's sysroot folder, beside a static libc.a: that folder
            // must never be on the search path (the program's -lc would then link bionic statically, and the app
            // crashes at load). The two archives are copied into OUT_DIR instead.
            for name in ["libc++_static.a", "libc++abi.a"] {
                copy_archive(&format!("-print-file-name={name}"), out, name);
            }
            println!("cargo:rustc-link-lib=static=c++_static");
            println!("cargo:rustc-link-lib=static=c++abi");
        }
        // MSVC links its C++ runtime by itself.
        ("windows", "msvc") => {}
        ("linux" | "windows", "gnu") => {
            if let Some(dir) = static_lib_dir("libstdc++.a") {
                println!("cargo:rustc-link-search=native={}", dir.display());
            }
            println!("cargo:rustc-link-lib=static=stdc++");
        }
        _ => println!("cargo:rustc-link-lib=stdc++"),
    }
}

/// The ARM64 JIT flushes the instruction cache with `__clear_cache`, which compiler-rt's builtins define. Rust links
/// Android programs with `-nodefaultlibs`, so the NDK clang's builtins archive (`-print-libgcc-file-name`) is named
/// here; the linker takes only the members it needs from it.
fn link_android_builtins(out: &Path) {
    let file = compiler_print("-print-libgcc-file-name")
        .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned));
    let Some(file) = file else {
        println!("cargo:warning=no compiler-rt builtins found: the ARM64 JIT needs __clear_cache");
        return;
    };
    copy_archive("-print-libgcc-file-name", out, &file);
    if let Some(name) = file.strip_prefix("lib").and_then(|n| n.strip_suffix(".a")) {
        println!("cargo:rustc-link-lib=static={name}");
    }
}

/// Copy the archive the C++ compiler prints for `arg` into `out` as `name`, so it is linked from there.
fn copy_archive(arg: &str, out: &Path, name: &str) {
    match compiler_print(arg) {
        Some(path) => {
            if let Err(e) = std::fs::copy(&path, out.join(name)) {
                println!("cargo:warning=could not copy {}: {e}", path.display());
            }
        }
        None => println!("cargo:warning=the C++ compiler names no {name}"),
    }
}

/// Where the C++ compiler keeps `name`, from `<c++> -print-file-name=<name>`.
fn static_lib_dir(name: &str) -> Option<PathBuf> {
    compiler_print(&format!("-print-file-name={name}"))?
        .parent()
        .map(Path::to_path_buf)
}

/// The existing file the C++ compiler prints for `arg` (`-print-file-name=…`, `-print-libgcc-file-name`).
fn compiler_print(arg: &str) -> Option<PathBuf> {
    let compiler = cc::Build::new().cpp(true).get_compiler();
    let output = Command::new(compiler.path()).arg(arg).output().ok()?;
    let path = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
    (path.is_absolute() && path.exists()).then_some(path)
}

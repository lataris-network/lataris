# Sourced by the mobile scripts: the Android toolchain on this machine (JDK 21, SDK, NDK) and the
# pinned Rust toolchain. Override ANDROID_HOME, NDK_HOME or JAVA_HOME before sourcing to use others.
export PATH="$HOME/.cargo/bin:$PATH"
export JAVA_HOME="${JAVA_HOME:-/usr/lib/jvm/java-21-openjdk-amd64}"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_SDK_ROOT="$ANDROID_HOME"
export NDK_HOME="${NDK_HOME:-$ANDROID_HOME/ndk/27.1.12297006}"
BT="$(ls -d "$ANDROID_HOME"/build-tools/* 2>/dev/null | sort -V | tail -1)"
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$ANDROID_HOME/emulator:$ANDROID_HOME/cmdline-tools/latest/bin:$BT:$PATH"
# Plain `cargo check/clippy --target <android>` (tauri android build sets these itself).
_tc="$NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CC_aarch64_linux_android="$_tc/aarch64-linux-android26-clang" AR_aarch64_linux_android="$_tc/llvm-ar"
export CC_x86_64_linux_android="$_tc/x86_64-linux-android26-clang" AR_x86_64_linux_android="$_tc/llvm-ar"
# ltr-randomx's C++ (the vendored RandomX): the NDK's clang++, whose C++ runtime build.rs links as c++_static.
export CXX_aarch64_linux_android="$_tc/aarch64-linux-android26-clang++" CXX_x86_64_linux_android="$_tc/x86_64-linux-android26-clang++"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$_tc/aarch64-linux-android26-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$_tc/x86_64-linux-android26-clang"

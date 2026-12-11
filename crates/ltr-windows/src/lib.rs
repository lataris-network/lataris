//! The Windows system calls the Lataris programs need, in one place. This is the one crate of the
//! workspace that may hold `unsafe` code (the others forbid it); every unsafe block says why it is
//! sound.
//!
//! - [`private`]: files and directories only this user can open, as modes 0600 and 0700 make them
//!   on unix. Their DACL is protected (nothing is inherited from the directory above) and has one
//!   entry: full access for the user this process runs as.
//! - [`console`]: a line read from the console, with echo off for a password.
//! - [`disk`]: the free space of the disk a directory is on.
//! - [`process`]: the desktop app's job object, which ends the app's programs when the app ends
//!   however it ends, and Ctrl-Break, which asks one of them to stop.
//!
//! On every other system the crate is empty; the programs depend on it under `cfg(windows)` only.
#![cfg(windows)]

// Cargo.toml denies `unsafe` code; each module that calls the Windows API allows it by name, so a
// new module holds none unless it says so here.
#[allow(unsafe_code)]
pub mod console;
#[allow(unsafe_code)]
pub mod disk;
#[allow(unsafe_code)]
pub mod private;
#[allow(unsafe_code)]
pub mod process;
#[allow(unsafe_code)]
mod sys;

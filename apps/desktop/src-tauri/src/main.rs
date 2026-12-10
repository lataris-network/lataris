//! The Lataris desktop app's entry point (see the library).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    lataris_desktop::run();
}

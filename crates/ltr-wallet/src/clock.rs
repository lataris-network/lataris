//! Time that works natively and in a browser (ADR 0021): `std::time` panics on
//! `wasm32-unknown-unknown`, so there both clocks come from `web-time` (the page's
//! `Date.now()` and `performance.now()`), with the same API.

#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
pub use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[cfg(all(target_family = "wasm", target_os = "unknown"))]
pub use web_time::{Instant, SystemTime, UNIX_EPOCH};

/// Current Unix time in seconds (0 before 1970).
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clocks_run() {
        // After 2026-01-01 and moving forward.
        assert!(now_secs() > 1_767_225_600);
        let t = Instant::now();
        assert!(Instant::now() >= t);
    }
}

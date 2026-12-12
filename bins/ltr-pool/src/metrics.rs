//! Counters, served as Prometheus text on a loopback-only address (docs/POOL.md §9).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::net::TcpListener;

use crate::stats::ShareWindow;

/// The pool's counters.
#[derive(Debug, Default)]
pub struct Metrics {
    /// Open miner connections.
    pub connections: AtomicU64,
    /// Connections accepted since start.
    pub connections_total: AtomicU64,
    /// Connections refused by the limits.
    pub connections_refused: AtomicU64,
    /// Connections closed to make room while the pool was full: each had not had a share
    /// accepted.
    pub connections_evicted: AtomicU64,
    /// Accepted shares.
    pub shares_accepted: AtomicU64,
    /// Sum of accepted shares' work (expected hashes), saturating.
    pub share_work: AtomicU64,
    /// Refused shares by reason.
    pub shares_rejected: Mutex<BTreeMap<&'static str, u64>>,
    /// Shares that met the block target.
    pub blocks_found: AtomicU64,
    /// Blocks the node took as its new tip.
    pub blocks_accepted: AtomicU64,
    /// Blocks it did not (or could not be asked about).
    pub blocks_rejected: AtomicU64,
    /// Failed `getblocktemplate` calls.
    pub node_errors: AtomicU64,
    /// Templates received.
    pub templates: AtomicU64,
    /// Height of the block being mined.
    pub height: AtomicU64,
    /// Accepted shares per minute over the last hour, for `/stats`.
    pub share_window: Mutex<ShareWindow>,
    /// Authorized connections by worker name (a name as the miner sent it, possibly empty).
    pub workers: Mutex<BTreeMap<String, u64>>,
    /// The Unix time the share windows use in place of the system clock; 0 is the system clock.
    clock: AtomicU64,
}

impl Metrics {
    /// The Unix time (seconds) the share windows count shares and `/stats` reads them at.
    pub fn now(&self) -> u64 {
        match self.clock.load(Ordering::Relaxed) {
            0 => crate::job::unix_now(),
            fixed => fixed,
        }
    }

    /// Fix the clock of the share windows at `secs` (Unix seconds; 0 returns to the system clock), so a
    /// test's shares and its read of `/stats` fall in the same minute whatever the machine's speed.
    pub fn set_clock(&self, secs: u64) {
        self.clock.store(secs, Ordering::Relaxed);
    }

    /// Count a refused share.
    pub fn reject(&self, reason: &'static str) {
        let mut m = self
            .shares_rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *m.entry(reason).or_insert(0) += 1;
    }

    /// Count an accepted share of `work`, now.
    pub fn accept(&self, work: u128) {
        self.accept_at(work, self.now());
    }

    /// Count an accepted share of `work` at `now` (Unix seconds).
    pub fn accept_at(&self, work: u128, now: u64) {
        self.share_window
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(now, work);
        self.shares_accepted.fetch_add(1, Ordering::Relaxed);
        let w = u64::try_from(work).unwrap_or(u64::MAX);
        let _ = self
            .share_work
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_add(w))
            });
    }

    /// A connection authorized as `worker`.
    pub fn worker_joined(&self, worker: &str) {
        let mut w = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        let n = w.entry(worker.to_owned()).or_insert(0);
        *n = n.saturating_add(1);
    }

    /// A connection authorized as `worker` closed.
    pub fn worker_left(&self, worker: &str) {
        let mut w = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = w.get_mut(worker) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                w.remove(worker);
            }
        }
    }

    /// Authorized connections.
    pub fn workers_connected(&self) -> u64 {
        self.workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .sum()
    }

    /// Prometheus text exposition.
    #[allow(clippy::too_many_lines, reason = "one call per metric family")]
    pub fn render(&self) -> String {
        let mut out = String::new();
        let mut put = |name: &str, kind: &str, help: &str, v: u64| {
            let _ = writeln!(
                out,
                "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {v}"
            );
        };
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        put(
            "ltr_pool_connections",
            "gauge",
            "Open miner connections.",
            get(&self.connections),
        );
        put(
            "ltr_pool_connections_total",
            "counter",
            "Miner connections accepted.",
            get(&self.connections_total),
        );
        put(
            "ltr_pool_connections_refused_total",
            "counter",
            "Connections refused by the connection limits.",
            get(&self.connections_refused),
        );
        put(
            "ltr_pool_connections_evicted_total",
            "counter",
            "Connections without an accepted share closed to make room for a new one.",
            get(&self.connections_evicted),
        );
        put(
            "ltr_pool_shares_accepted_total",
            "counter",
            "Accepted shares.",
            get(&self.shares_accepted),
        );
        put(
            "ltr_pool_share_work_total",
            "counter",
            "Expected hashes represented by accepted shares (saturating).",
            get(&self.share_work),
        );
        put(
            "ltr_pool_blocks_found_total",
            "counter",
            "Shares that met the block target.",
            get(&self.blocks_found),
        );
        put(
            "ltr_pool_blocks_accepted_total",
            "counter",
            "Found blocks the node accepted as its new tip.",
            get(&self.blocks_accepted),
        );
        put(
            "ltr_pool_blocks_rejected_total",
            "counter",
            "Found blocks the node did not accept as its new tip.",
            get(&self.blocks_rejected),
        );
        put(
            "ltr_pool_node_errors_total",
            "counter",
            "Failed getblocktemplate calls.",
            get(&self.node_errors),
        );
        put(
            "ltr_pool_templates_total",
            "counter",
            "Block templates received.",
            get(&self.templates),
        );
        put(
            "ltr_pool_height",
            "gauge",
            "Height of the block being mined.",
            get(&self.height),
        );
        put(
            "ltr_pool_workers",
            "gauge",
            "Authorized miner connections.",
            self.workers_connected(),
        );
        let _ = writeln!(
            out,
            "# HELP ltr_pool_shares_rejected_total Refused shares by reason.\n\
             # TYPE ltr_pool_shares_rejected_total counter"
        );
        let m = self
            .shares_rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (reason, n) in m.iter() {
            let _ = writeln!(
                out,
                "ltr_pool_shares_rejected_total{{reason=\"{reason}\"}} {n}"
            );
        }
        out
    }
}

/// Serve `GET /metrics` alone on `listener` until `shutdown`. Refuses a listener that is not on
/// a loopback address: the counters are for the operator, not the public. `ltr-pool` serves
/// `/stats` and the dashboard there too ([`crate::stats::serve`]).
pub async fn serve(
    listener: TcpListener,
    metrics: Arc<Metrics>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    crate::stats::serve(listener, metrics, None, false, shutdown).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_counters_and_reasons() {
        let m = Metrics::default();
        m.accept(5);
        m.accept(u128::MAX);
        m.reject("stale");
        m.reject("stale");
        m.reject("duplicate");
        let text = m.render();
        assert!(
            text.contains("ltr_pool_shares_accepted_total 2\n"),
            "{text}"
        );
        assert!(
            text.contains(&format!("ltr_pool_share_work_total {}\n", u64::MAX)),
            "{text}"
        );
        assert!(
            text.contains("ltr_pool_shares_rejected_total{reason=\"stale\"} 2\n"),
            "{text}"
        );
        assert!(text.contains("ltr_pool_shares_rejected_total{reason=\"duplicate\"} 1\n"));
    }

    #[test]
    fn workers_are_counted_by_name_and_leave() {
        let m = Metrics::default();
        m.worker_joined("rig-a");
        m.worker_joined("rig-a");
        m.worker_joined("");
        assert_eq!(m.workers_connected(), 3);
        m.worker_left("rig-a");
        m.worker_left("nobody"); // never joined: nothing happens
        assert_eq!(m.workers_connected(), 2);
        m.worker_left("rig-a");
        m.worker_left("");
        assert_eq!(m.workers_connected(), 0);
        assert!(
            m.workers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        assert!(m.render().contains("ltr_pool_workers 0\n"));
        // Accepted shares go into the window too.
        m.accept_at(5, 600);
        assert_eq!(
            m.share_window
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .totals(600, 1),
            (1, 5)
        );
    }

    #[test]
    fn a_fixed_clock_stands_for_the_share_windows_until_it_is_released() {
        let m = Metrics::default();
        m.set_clock(6_000);
        assert_eq!(m.now(), 6_000);
        m.accept(7);
        let held = |at: u64| {
            m.share_window
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .totals(at, 1)
        };
        assert_eq!(held(6_000), (1, 7));
        assert_eq!(held(6_060), (0, 0), "the next minute has none");
        m.set_clock(0);
        assert!(m.now() > 1_700_000_000, "the system clock again");
    }
}

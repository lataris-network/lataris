//! Prometheus metrics (text exposition format 0.0.4) for a node: chain, mempool and peers.
//! Served by `latarisd --metricsport` at `GET /metrics`, without authentication: it is
//! read-only and binds to loopback unless told otherwise.

use std::fmt::Write as _;

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use ltr_node::Node;
use ltr_p2p::P2p;
use std::sync::Arc;

/// The content type of the exposition format.
pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Builds a metrics page: `# HELP`/`# TYPE` once per family, then samples.
#[derive(Default)]
pub struct Page {
    out: String,
}

impl Page {
    /// Start a metric family.
    pub fn family(&mut self, name: &str, kind: &str, help: &str) -> &mut Self {
        let _ = writeln!(self.out, "# HELP {name} {help}");
        let _ = writeln!(self.out, "# TYPE {name} {kind}");
        self
    }

    /// A sample with labels `[(name, value)]` (values are escaped).
    pub fn sample(
        &mut self,
        name: &str,
        labels: &[(&str, &str)],
        value: impl std::fmt::Display,
    ) -> &mut Self {
        self.out.push_str(name);
        if !labels.is_empty() {
            self.out.push('{');
            for (i, (k, v)) in labels.iter().enumerate() {
                if i > 0 {
                    self.out.push(',');
                }
                let escaped = v
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n");
                let _ = write!(self.out, "{k}=\"{escaped}\"");
            }
            self.out.push('}');
        }
        let _ = writeln!(self.out, " {value}");
        self
    }

    /// A family with a single unlabelled sample.
    pub fn one(
        &mut self,
        name: &str,
        kind: &str,
        help: &str,
        value: impl std::fmt::Display,
    ) -> &mut Self {
        self.family(name, kind, help).sample(name, &[], value)
    }

    /// The finished page.
    pub fn finish(self) -> String {
        self.out
    }
}

fn chain_and_mempool(m: &mut Page, node: &Node) {
    let st = node.state();
    let c = &st.chain;
    let tip = c.tip();
    m.one(
        "ltr_chain_height",
        "gauge",
        "Height of the active chain's tip.",
        tip.height,
    );
    m.one(
        "ltr_chain_headers",
        "gauge",
        "Height of the best known header.",
        c.best_header().height,
    );
    m.one(
        "ltr_chain_tip_time_seconds",
        "gauge",
        "Timestamp of the tip block (Unix seconds).",
        tip.header.time,
    );
    m.one(
        "ltr_chain_difficulty",
        "gauge",
        "Difficulty of the tip: the proof-of-work limit divided by its target.",
        ltr_consensus::pow::difficulty(node.params().pow_limit, tip.header.bits),
    );
    let next = c.next_bits();
    m.one(
        "ltr_chain_next_difficulty",
        "gauge",
        "Difficulty the next block needs (ASERT).",
        ltr_consensus::pow::difficulty(node.params().pow_limit, next),
    );
    let i = st.mempool.info();
    m.one(
        "ltr_mempool_transactions",
        "gauge",
        "Transactions in the mempool.",
        i.count,
    );
    m.one(
        "ltr_mempool_vsize_vbytes",
        "gauge",
        "Total virtual size of the mempool.",
        i.vsize,
    );
    m.one(
        "ltr_mempool_fees_units",
        "gauge",
        "Total fees in the mempool (base units).",
        i.total_fee,
    );
    m.one(
        "ltr_mempool_max_vsize_vbytes",
        "gauge",
        "Configured mempool size limit.",
        i.max_vsize,
    );
    let cache = st.chain.sig_cache();
    m.one(
        "ltr_sigcache_entries",
        "gauge",
        "Transactions whose verified witnesses wait for their block (POL-10).",
        cache.len(),
    );
    m.one(
        "ltr_sigcache_hits_total",
        "counter",
        "Block transactions whose witnesses were not verified again (POL-10).",
        cache.hits(),
    );
}

/// The facts of `gethealth` ([OPS-1]): initial block download, disk, clock and one 0/1 gauge
/// per warning code, so an alert can name the condition.
fn health(m: &mut Page, node: &Node, p2p: Option<&P2p>) {
    let h = crate::health::check(node, p2p);
    m.one(
        "ltr_chain_initial_block_download",
        "gauge",
        "1 while the node is in its initial block download (tip over a day old, or below the minimum chain work).",
        u8::from(h.ibd),
    );
    m.one(
        "ltr_chain_verification_progress",
        "gauge",
        "Tip height divided by the best header height.",
        &h.verification_progress,
    );
    if let Some(free) = h.disk.free_bytes {
        m.one(
            "ltr_disk_free_bytes",
            "gauge",
            "Bytes free for the node on the data directory's filesystem.",
            free,
        );
    }
    m.one(
        "ltr_datadir_bytes",
        "gauge",
        "Bytes of the files in the node's data directory.",
        h.disk.data_bytes,
    );
    if let Some(o) = h.clock_offset {
        m.one(
            "ltr_clock_offset_seconds",
            "gauge",
            "Median clock offset of the outbound peers (theirs minus ours).",
            o,
        );
    }
    m.family(
        "ltr_health_warning",
        "gauge",
        "1 while gethealth reports this warning.",
    );
    for code in crate::health::WARNING_CODES {
        let on = h.warnings.iter().any(|w| w.code == code);
        m.sample("ltr_health_warning", &[("code", code)], u8::from(on));
    }
}

/// The node's metrics now.
pub fn render(node: &Node, p2p: Option<&P2p>) -> String {
    let mut m = Page::default();
    m.family("ltr_info", "gauge", "Node build and network (always 1).")
        .sample(
            "ltr_info",
            &[
                ("network", node.network().name()),
                ("version", env!("CARGO_PKG_VERSION")),
            ],
            1,
        );
    m.one(
        "ltr_uptime_seconds",
        "gauge",
        "Seconds since the node started.",
        ltr_node::now().saturating_sub(node.started()),
    );
    chain_and_mempool(&mut m, node);
    let changes = node.change_count();
    m.one(
        "ltr_chain_changes_total",
        "counter",
        "Blocks connected to or disconnected from the active chain since start.",
        changes.chain,
    );
    m.one(
        "ltr_mempool_added_total",
        "counter",
        "Transactions added to the mempool since start.",
        changes.mempool,
    );
    health(&mut m, node, p2p);
    if let Some(net) = p2p.and_then(|p| p.network_info().ok()) {
        m.family("ltr_peers", "gauge", "Connected peers by direction.")
            .sample("ltr_peers", &[("direction", "inbound")], net.inbound)
            .sample("ltr_peers", &[("direction", "outbound")], net.outbound);
        m.family(
            "ltr_p2p_bytes_total",
            "counter",
            "P2P bytes since start by direction.",
        )
        .sample(
            "ltr_p2p_bytes_total",
            &[("direction", "sent")],
            net.bytes_sent,
        )
        .sample(
            "ltr_p2p_bytes_total",
            &[("direction", "received")],
            net.bytes_recv,
        );
        m.one(
            "ltr_p2p_active",
            "gauge",
            "1 if networking is enabled.",
            u8::from(net.active),
        );
    }
    m.finish()
}

/// `GET /metrics` for `node`.
pub fn router(node: Arc<Node>, p2p: Option<Arc<P2p>>) -> Router {
    Router::new().route(
        "/metrics",
        get(move || {
            let node = Arc::clone(&node);
            let p2p = p2p.clone();
            async move {
                let body = tokio::task::spawn_blocking(move || render(&node, p2p.as_deref()))
                    .await
                    .unwrap_or_default();
                ([(header::CONTENT_TYPE, CONTENT_TYPE)], body).into_response()
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposition_format() {
        let mut p = Page::default();
        p.family("x_total", "counter", "Things.").sample(
            "x_total",
            &[("a", "q\"u\\o\nte"), ("b", "2")],
            7,
        );
        p.one("y", "gauge", "Y.", "0.500");
        assert_eq!(
            p.finish(),
            "# HELP x_total Things.\n# TYPE x_total counter\nx_total{a=\"q\\\"u\\\\o\\nte\",b=\"2\"} 7\n\
             # HELP y Y.\n# TYPE y gauge\ny 0.500\n"
        );
    }
}

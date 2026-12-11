//! The maker's HTTP API (design §3.2), on localhost behind Caddy (TLS). Engine calls block on
//! chain reads, so they run on the blocking pool.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ltr_swap::chain::{ChainId, ChainTip};
use ltr_swap::clock::Clock;
use ltr_swap::engine::Engine;
use ltr_swap::protocol::{
    API_VERSION, AbortRequest, AcceptRequest, ErrorResponse, InfoResponse, PairInfo, QuoteRequest,
};
use ltr_swap::terms::{Direction, Quote};
use ltr_swap::timeouts::Timeouts;
use ltr_swap::{Result, SwapError};

use crate::config::Config;
use crate::guard::paused;
use crate::pricing::{RateSource, amount_c2, spread_bps};
use crate::risk::{RateLimiter, check_new_swap};

/// What the handlers share.
pub struct App {
    /// The maker's engine.
    pub engine: Arc<Engine>,
    /// The configuration.
    pub config: Config,
    /// Per-IP limits.
    pub limiter: Mutex<RateLimiter>,
    /// The wall clock.
    pub clock: Arc<dyn Clock>,
}

/// An error as an HTTP response.
struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(ErrorResponse { error: self.1 })).into_response()
    }
}

impl From<SwapError> for ApiError {
    fn from(e: SwapError) -> Self {
        let code = match &e {
            SwapError::Refused(_) | SwapError::Stale(_) => StatusCode::CONFLICT,
            SwapError::Decode(_) | SwapError::Range(_) => StatusCode::BAD_REQUEST,
            SwapError::Source { .. } | SwapError::Disagree(_) | SwapError::Http(_) => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(code, e.to_string())
    }
}

type ApiResult<T> = std::result::Result<Json<T>, ApiError>;

/// Serializes acceptances (see [`accept`]).
static ACCEPTS: Mutex<()> = Mutex::new(());

/// The API's routes.
pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/v1/info", get(info))
        .route("/v1/quote", post(quote))
        .route("/v1/accept", post(accept))
        .route("/v1/swap/{id}", get(status))
        .route("/v1/abort", post(abort))
        .with_state(app)
}

/// Serve `app` on `listener` until the process ends.
pub async fn serve(app: Arc<App>, listener: tokio::net::TcpListener) -> std::io::Result<()> {
    axum::serve(
        listener,
        router(app).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> std::result::Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(ApiError::from)
}

impl App {
    /// The client a request counts against. Behind the proxy (Caddy on this machine), the
    /// address the proxy appended last to `X-Forwarded-For`: the entries before it are whatever
    /// the client sent. The header is believed only from a peer on this machine.
    fn client_ip(&self, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
        if self.config.behind_proxy
            && peer.ip().to_canonical().is_loopback()
            && let Some(ip) = headers
                .get_all("x-forwarded-for")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .next_back()
                .and_then(|v| v.trim().parse().ok())
        {
            return ip;
        }
        peer.ip()
    }

    fn admit(&self, peer: SocketAddr, headers: &HeaderMap) -> std::result::Result<(), ApiError> {
        if paused(&self.config.kill_switch) {
            return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, "paused".into()));
        }
        self.admit_any(peer, headers)
    }

    /// The per-client rate limit alone: also while paused (an abort, a status).
    fn admit_any(
        &self,
        peer: SocketAddr,
        headers: &HeaderMap,
    ) -> std::result::Result<(), ApiError> {
        let ip = self.client_ip(peer, headers);
        let ok = self
            .limiter
            .lock()
            .is_ok_and(|mut l| l.allow(ip, self.clock.now(), self.config.risk.per_ip_per_min));
        if ok {
            Ok(())
        } else {
            Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "too many requests".into(),
            ))
        }
    }

    /// What the maker gives for `amount_c1` on `direction`, after limits.
    fn price(&self, direction: Direction, amount_c1: u64) -> Result<u64> {
        let pair = self
            .config
            .pair(direction)
            .ok_or_else(|| SwapError::Refused("this maker does not trade that way".into()))?;
        if amount_c1 < pair.min || amount_c1 > pair.max {
            return Err(SwapError::Refused(format!(
                "amount outside {}..={}",
                pair.min, pair.max
            )));
        }
        let rate = RateSource::parse(&pair.rate_source)?.rate()?;
        let c2 = amount_c2(direction, amount_c1, rate, spread_bps(pair, amount_c1))
            .ok_or_else(|| SwapError::Refused("the amount is too small".into()))?;
        let records = self.engine.store().list()?;
        check_new_swap(&self.config.risk, &records, direction, c2, self.clock.now())?;
        Ok(c2)
    }

    fn tip(&self, chain: ChainId) -> Result<ChainTip> {
        let v = self.engine.view(chain)?;
        Ok(ChainTip {
            height: v.height_max,
            hash: [0; 32],
            time: v.time_newest,
            mtp: v.mtp_max,
        })
    }
}

async fn info(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<InfoResponse> {
    app.admit_any(peer, &headers)?;
    let a = app.clone();
    let r = blocking(move || {
        let pairs = [Direction::SellLtrForBtc, Direction::SellBtcForLtr]
            .into_iter()
            .filter_map(|d| {
                a.config.pair(d).map(|p| PairInfo {
                    direction: d,
                    min_c1: p.min,
                    max_c1: p.max,
                    timeouts: Timeouts::for_direction(d),
                })
            })
            .collect();
        Ok(InfoResponse {
            api_version: API_VERSION,
            name: a.config.name.clone(),
            identity_pk: hex::encode(a.engine.maker_identity()?.as_bytes()),
            networks: a.engine.networks(),
            pairs,
            lataris_tip: a.tip(ChainId::Lataris)?,
            bitcoin_tip: a.tip(ChainId::Bitcoin)?,
            paused: paused(&a.config.kill_switch),
        })
    })
    .await?;
    Ok(Json(r))
}

async fn quote(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<QuoteRequest>,
) -> ApiResult<ltr_swap::terms::Signed> {
    app.admit(peer, &headers)?;
    let a = app.clone();
    let r = blocking(move || {
        let c2 = a.price(req.direction, req.amount_c1)?;
        a.engine
            .maker_quote(req.direction, req.amount_c1, c2, a.config.risk.quote_ttl)
    })
    .await?;
    Ok(Json(r))
}

async fn accept(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<AcceptRequest>,
) -> ApiResult<ltr_swap::terms::Signed> {
    app.admit(peer, &headers)?;
    let a = app.clone();
    let r = blocking(move || {
        // One acceptance at a time: the limits read the book, and two acceptances racing would
        // both pass them.
        let _one = ACCEPTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let q = Quote::decode(&req.quote.bytes)?;
        // Limits again: the book may have filled since the quote.
        let records = a.engine.store().list()?;
        check_new_swap(
            &a.config.risk,
            &records,
            q.direction,
            q.amount_c2,
            a.clock.now(),
        )?;
        a.engine.maker_accept(&req)
    })
    .await?;
    Ok(Json(r))
}

async fn status(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<ltr_swap::protocol::StatusResponse> {
    app.admit_any(peer, &headers)?;
    let r = blocking(move || {
        let bytes = hex::decode(&id).map_err(|e| SwapError::Decode(e.to_string()))?;
        let id: [u8; 16] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| SwapError::Decode("a swap id is 16 bytes".into()))?;
        app.engine.maker_status(&id)
    })
    .await?;
    Ok(Json(r))
}

async fn abort(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<AbortRequest>,
) -> ApiResult<ltr_swap::protocol::AbortResponse> {
    // Rate-limited like every other request; the engine refuses at once while the swap is
    // being stepped, and never co-signs once its lock is built.
    app.admit_any(peer, &headers)?;
    let r = blocking(move || app.engine.maker_cosign_abort(&req)).await?;
    Ok(Json(r))
}

/// Step every open swap every `secs` seconds, forever (a thread of its own).
pub fn spawn_stepper(engine: Arc<Engine>, secs: u64) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        loop {
            match engine.step_all() {
                Ok(results) => {
                    for (id, r) in results {
                        match r {
                            Ok(state) => {
                                tracing::debug!(swap = %hex::encode(id), ?state, "stepped");
                            }
                            Err(e) => {
                                tracing::warn!(swap = %hex::encode(id), error = %e, "step failed");
                            }
                        }
                    }
                }
                Err(e) => tracing::warn!(error = %e, "cannot list swaps"),
            }
            std::thread::sleep(std::time::Duration::from_secs(secs));
        }
    })
}

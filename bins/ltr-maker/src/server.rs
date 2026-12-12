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
use ltr_swap::eth::Asset;
use ltr_swap::eth::engine::EvmEngine;
use ltr_swap::eth::protocol::{
    EVM_API_VERSION, EvmAcceptRequest, EvmInfoResponse, EvmPairInfo, EvmQuoteRequest,
    EvmStatusResponse,
};
use ltr_swap::eth::terms::{EvmDirection, EvmPair, EvmQuote, TIMEOUTS_EVM};
use ltr_swap::protocol::{
    API_VERSION, AbortRequest, AcceptRequest, ErrorResponse, InfoResponse, PairInfo, QuoteRequest,
};
use ltr_swap::terms::{Direction, Quote};
use ltr_swap::timeouts::Timeouts;
use ltr_swap::{Result, SwapError};

use crate::config::{Config, evm_pairs};
use crate::guard::paused;
use crate::pricing::{EvmRate, RateSource, amount_c2, evm_amount_c2, evm_spread_bps, spread_bps};
use crate::risk::{RateLimiter, check_new_evm_swap, check_new_swap, check_shared_with_evm};

/// What the handlers share.
pub struct App {
    /// The maker's engine (Bitcoin pairs).
    pub engine: Arc<Engine>,
    /// The engine of Ethereum pairs, when `[ethereum]` is configured.
    pub evm: Option<Arc<EvmEngine>>,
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
        .route("/v1/evm/info", get(evm_info))
        .route("/v1/evm/quote", post(evm_quote))
        .route("/v1/evm/accept", post(evm_accept))
        .route("/v1/evm/swap/{id}", get(evm_status))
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
        check_shared_with_evm(
            &self.config.risk,
            &records,
            &self.evm_records()?,
            direction,
            c2,
            self.clock.now(),
        )?;
        Ok(c2)
    }

    /// The Ethereum pairs' records (none without Ethereum pairs).
    fn evm_records(&self) -> Result<Vec<ltr_swap::eth::record::EvmSwapRecord>> {
        self.evm
            .as_ref()
            .map_or(Ok(Vec::new()), |e| e.store().list())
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
        check_shared_with_evm(
            &a.config.risk,
            &records,
            &a.evm_records()?,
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

impl App {
    fn evm(&self) -> Result<&Arc<EvmEngine>> {
        self.evm
            .as_ref()
            .ok_or_else(|| SwapError::Refused("this maker trades no Ethereum pairs".into()))
    }

    /// What the maker gives for `amount_c1` on an Ethereum pair, after limits and inventory.
    fn evm_price(&self, pair: EvmPair, amount_c1: u128) -> Result<u128> {
        let evm = self.evm()?;
        let p = self
            .config
            .evm_pair(pair)
            .ok_or_else(|| SwapError::Refused("this maker does not trade that pair".into()))?;
        if amount_c1 < p.min || amount_c1 > p.max {
            return Err(SwapError::Refused(format!(
                "amount outside {}..={}",
                p.min, p.max
            )));
        }
        let rate = EvmRate::parse(&p.rate_source)?.rate()?;
        let c2 = evm_amount_c2(
            pair.direction,
            amount_c1,
            rate,
            evm_spread_bps(p, amount_c1),
        )
        .ok_or_else(|| SwapError::Refused("the amount is out of range".into()))?;
        check_new_evm_swap(
            &self.config.risk,
            &self.config.evm_risk,
            &self.engine.store().list()?,
            &evm.store().list()?,
            pair,
            c2,
            self.clock.now(),
        )?;
        self.evm_inventory(evm, pair, c2)?;
        Ok(c2)
    }

    /// Refuse a quote the inventory address cannot honour: the ETH or tokens it would lock,
    /// and the gas reserve for its claims and refunds.
    fn evm_inventory(&self, evm: &EvmEngine, pair: EvmPair, amount_c2: u128) -> Result<()> {
        let me = evm.maker_address()?;
        let reserve = self.config.evm_risk.eth_gas_reserve;
        let eth = evm.eth().balance(&me)?;
        let gives = pair.direction == EvmDirection::SellLtr;
        let need_eth = if gives && pair.asset == Asset::Eth {
            amount_c2.saturating_add(reserve)
        } else {
            reserve
        };
        if eth < need_eth {
            return Err(SwapError::Refused(
                "the maker's ETH inventory is too low".into(),
            ));
        }
        if gives && pair.asset != Asset::Eth {
            let token = evm.deployment().token(pair.asset)?;
            let have = evm
                .eth()
                .call_u128(&token, &ltr_swap::eth::contract::erc20_balance_data(&me))?;
            if have < amount_c2 {
                return Err(SwapError::Refused(format!(
                    "the maker's {} inventory is too low",
                    pair.asset.symbol()
                )));
            }
        }
        Ok(())
    }
}

async fn evm_info(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<EvmInfoResponse> {
    app.admit_any(peer, &headers)?;
    let a = app.clone();
    let r = blocking(move || {
        let evm = a.evm()?;
        let pairs = evm_pairs()
            .into_iter()
            .filter_map(|pair| {
                a.config.evm_pair(pair).map(|p| EvmPairInfo {
                    pair,
                    min_c1: p.min,
                    max_c1: p.max,
                    timeouts: TIMEOUTS_EVM,
                })
            })
            .collect();
        let tip = |chain: ChainId| -> Result<ChainTip> {
            let v = evm.view(chain)?;
            Ok(ChainTip {
                height: v.height_max,
                hash: [0; 32],
                time: v.time_newest,
                mtp: v.mtp_max,
            })
        };
        Ok(EvmInfoResponse {
            api_version: EVM_API_VERSION,
            name: a.config.name.clone(),
            identity_pk: hex::encode(evm.maker_identity()?.as_bytes()),
            lataris: evm.lataris(),
            deployment: evm.deployment().clone(),
            maker_eth: evm.maker_address()?,
            pairs,
            lataris_tip: tip(ChainId::Lataris)?,
            eth_tip: tip(ChainId::Ethereum)?,
            paused: paused(&a.config.kill_switch),
        })
    })
    .await?;
    Ok(Json(r))
}

async fn evm_quote(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<EvmQuoteRequest>,
) -> ApiResult<ltr_swap::terms::Signed> {
    app.admit(peer, &headers)?;
    let a = app.clone();
    let r = blocking(move || {
        let c2 = a.evm_price(req.pair, req.amount_c1)?;
        a.evm()?
            .maker_quote(req.pair, req.amount_c1, c2, a.config.risk.quote_ttl)
    })
    .await?;
    Ok(Json(r))
}

async fn evm_accept(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<EvmAcceptRequest>,
) -> ApiResult<ltr_swap::terms::Signed> {
    app.admit(peer, &headers)?;
    let a = app.clone();
    let r = blocking(move || {
        // One acceptance at a time, shared with the Bitcoin pairs: the limits read both books,
        // and two acceptances racing would both pass them.
        let _one = ACCEPTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let evm = a.evm()?;
        let q = EvmQuote::decode(&req.quote.bytes)?;
        // Limits again: the book may have filled since the quote.
        check_new_evm_swap(
            &a.config.risk,
            &a.config.evm_risk,
            &a.engine.store().list()?,
            &evm.store().list()?,
            q.pair,
            q.amount_c2,
            a.clock.now(),
        )?;
        evm.maker_accept(&req)
    })
    .await?;
    Ok(Json(r))
}

async fn evm_status(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<EvmStatusResponse> {
    app.admit_any(peer, &headers)?;
    let r = blocking(move || {
        let bytes = hex::decode(&id).map_err(|e| SwapError::Decode(e.to_string()))?;
        let id: [u8; 16] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| SwapError::Decode("a swap id is 16 bytes".into()))?;
        app.evm()?.maker_status(&id)
    })
    .await?;
    Ok(Json(r))
}

/// Step every open Ethereum-pair swap every `secs` seconds, forever (a thread of its own).
pub fn spawn_evm_stepper(engine: Arc<EvmEngine>, secs: u64) -> std::thread::JoinHandle<()> {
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

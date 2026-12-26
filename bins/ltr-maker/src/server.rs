//! The maker's HTTP API (design §3.2), on localhost behind Caddy (TLS). Engine calls block on
//! chain reads, so they run on the blocking pool.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ltr_swap::btc::rpc::BitcoindRpc;
use ltr_swap::chain::{ChainId, ChainTip};
use ltr_swap::clock::Clock;
use ltr_swap::engine::Engine;
use ltr_swap::eth::Asset;
use ltr_swap::eth::engine::EvmEngine;
use ltr_swap::eth::protocol::{
    EVM_API_VERSION, EvmAcceptRequest, EvmInfoResponse, EvmPairInfo, EvmQuoteRequest,
    EvmStatusResponse,
};
use ltr_swap::eth::terms::{EvmDirection, EvmPair, EvmQuote};
use ltr_swap::net::BtcNetwork;
use ltr_swap::protocol::{
    API_VERSION, AbortRequest, AcceptRequest, ErrorResponse, InfoResponse, PairInfo, QuoteRequest,
};
use ltr_swap::rounds::{BEAT_SECS, MAX_GAP, RoundBook};
use ltr_swap::store::Unread;
use ltr_swap::terms::{Direction, Quote};
use ltr_swap::{Result, SwapError};

use crate::config::{Config, evm_pairs};
use crate::gas::Gas;
use crate::guard::paused;
use crate::pricing::{EvmRate, RateSource, amount_c2, evm_amount_c2, evm_spread_bps, spread_bps};
use crate::risk::{
    Counted, RateLimiter, check_client, check_evm_inventory, check_new_evm_swap, check_new_swap,
    check_shared_with_evm, client_key, evm_promised,
};
use crate::store::ClientBook;
use crate::swaps::{Watched, watching_line};

/// What the handlers share.
pub struct App {
    /// The maker's engine (Bitcoin pairs).
    pub engine: Arc<Engine>,
    /// The engine of Ethereum pairs, when `[ethereum]` is configured.
    pub evm: Option<Arc<EvmEngine>>,
    /// The gas of that engine's claims and refunds.
    pub gas: Option<Gas>,
    /// The configuration.
    pub config: Config,
    /// Per-IP limits.
    pub limiter: Mutex<RateLimiter>,
    /// The wall clock.
    pub clock: Arc<dyn Clock>,
    /// Which client accepted each swap (the per-client cap on unpaid orders).
    pub clients: Arc<dyn ClientBook>,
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
        let code = match e.kind() {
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

/// Serve `app` on `listener` until the process ends, within the bounds of [`crate::listen`].
pub async fn serve(app: Arc<App>, listener: tokio::net::TcpListener) -> std::io::Result<()> {
    crate::listen::serve(router(app), listener).await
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
        let rate = RateSource::parse(&pair.rate_source)?
            .rate(self.clock.now(), self.config.rate_max_age)?;
        let c2 = amount_c2(direction, amount_c1, rate, spread_bps(pair, amount_c1))
            .ok_or_else(|| SwapError::Refused("the amount is too small".into()))?;
        let records = self.btc_records()?;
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

    /// The Bitcoin pairs' records, for the limits of a new swap.
    fn btc_records(&self) -> Result<Vec<ltr_swap::record::SwapRecord>> {
        let store = self.engine.store();
        none_unread(&store.unread()?)?;
        store.list()
    }

    /// The same of the Ethereum pairs (none without them).
    fn evm_records(&self) -> Result<Vec<ltr_swap::eth::record::EvmSwapRecord>> {
        let Some(evm) = &self.evm else {
            return Ok(Vec::new());
        };
        none_unread(&evm.store().unread()?)?;
        evm.store().list()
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
                    timeouts: ltr_swap::timeouts::schedule(a.engine.networks(), d).timeouts,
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
    let client = client_key(app.client_ip(peer, &headers)).to_string();
    let a = app.clone();
    let r = blocking(move || {
        let q = Quote::decode(&req.quote.bytes)?;
        // The chain reads first, outside the lock: a slow source of one acceptance holds up no other.
        let prepared = a.engine.maker_prepare(&req)?;
        // One acceptance at a time: the limits read the book, and two acceptances racing would
        // both pass them.
        let _one = ACCEPTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        check_client(
            &a.config.risk,
            &a.btc_records()?,
            &a.evm_records()?,
            &a.clients.clients()?,
            &client,
        )?;
        // Limits again: the book may have filled since the quote.
        let records = a.btc_records()?;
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
        a.noting_client(
            &q.quote_id,
            &client,
            a.engine.store().get(&q.quote_id)?.is_some(),
            || a.engine.maker_commit(prepared),
        )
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
    /// Run the acceptance `accept` of swap `id` by `client`, its client noted first (so a crash
    /// between them leaves a note without a swap, which counts for nobody, never a swap without
    /// its client) and forgotten if the acceptance fails. A swap already stored (`known`) keeps
    /// the client it has: a repeated acceptance cannot pin it on someone else.
    fn noting_client<T>(
        &self,
        id: &[u8; 16],
        client: &str,
        known: bool,
        accept: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        if known {
            return accept();
        }
        self.clients.set_client(id, client)?;
        let r = accept();
        if r.is_err() {
            self.clients.remove_client(id)?;
        }
        r
    }

    fn evm(&self) -> Result<&Arc<EvmEngine>> {
        self.evm
            .as_ref()
            .ok_or_else(|| SwapError::Refused("this maker trades no Ethereum pairs".into()))
    }

    fn gas(&self) -> Result<&Gas> {
        self.gas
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
        let rate =
            EvmRate::parse(&p.rate_source)?.rate(self.clock.now(), self.config.rate_max_age)?;
        let c2 = evm_amount_c2(
            pair.direction,
            amount_c1,
            rate,
            evm_spread_bps(p, amount_c1),
        )
        .ok_or_else(|| SwapError::Refused("the amount is out of range".into()))?;
        let records = self.evm_records()?;
        check_new_evm_swap(
            &self.config.risk,
            &self.config.evm_risk,
            &self.btc_records()?,
            &records,
            pair,
            c2,
            self.clock.now(),
        )?;
        let gas = self.gas()?;
        gas.check(&evm.gas_lines()?, &records)?;
        let (have_eth, have_token) = evm_balances(evm, pair)?;
        check_evm_inventory(
            have_eth,
            have_token,
            gas.reserve.saturating_add(gas.promised(self.clock.now())?),
            pair,
            c2,
            evm_promised(&records, pair.asset),
        )?;
        Ok(c2)
    }

    /// The limits on Ethereum-pair quotes: the client's own first, then all clients' together
    /// (counted under the unspecified address, which no client has). A quote the client's own
    /// limit refuses does not count against everyone's, so one client cannot use that up
    /// (review F, L5).
    fn admit_evm_quote(
        &self,
        peer: SocketAddr,
        headers: &HeaderMap,
    ) -> std::result::Result<(), ApiError> {
        let client = self.client_ip(peer, headers);
        let all = IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);
        let (now, r) = (self.clock.now(), &self.config.evm_risk);
        let (mine, everyone) = self.limiter.lock().map_or((false, false), |mut l| {
            let mine =
                l.allow_counted(Counted::EvmQuotes, client, now, r.quotes_per_client_per_min);
            (
                mine,
                mine && l.allow_counted(Counted::EvmQuotes, all, now, r.quotes_per_min),
            )
        });
        let refused = |why: &str| Err(ApiError(StatusCode::TOO_MANY_REQUESTS, why.into()));
        if !mine {
            refused("too many quotes from this client just now: try again in a minute")
        } else if !everyone {
            refused("too many quotes just now: try again in a minute")
        } else {
            Ok(())
        }
    }
}

/// The inventory address's ETH and, selling a token, its token balance (read before any lock
/// is taken: one slow endpoint never holds up the acceptances of both books).
fn evm_balances(evm: &EvmEngine, pair: EvmPair) -> Result<(u128, u128)> {
    let me = evm.maker_address()?;
    let eth = evm.eth().balance(&me)?;
    let token = if pair.direction == EvmDirection::SellLtr && pair.asset != Asset::Eth {
        let token = evm.deployment().token(pair.asset)?;
        evm.eth()
            .call_u128(&token, &ltr_swap::eth::contract::erc20_balance_data(&me))?
    } else {
        0
    };
    Ok((eth, token))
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
                    timeouts: ltr_swap::eth::terms::evm_schedule(evm.lataris(), pair.direction)
                        .timeouts,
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
            paused: a.config.evm_paused()(),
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
    app.admit_evm_quote(peer, &headers)?;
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
    let client = client_key(app.client_ip(peer, &headers)).to_string();
    let a = app.clone();
    let r = blocking(move || {
        let evm = a.evm()?;
        let q = EvmQuote::decode(&req.quote.bytes)?;
        // The chain reads first, outside the lock: the terms (tips, keys) and the inventory's
        // balances (review E, L4).
        let prepared = evm.maker_prepare(&req)?;
        let (have_eth, have_token) = evm_balances(evm, q.pair)?;
        let gas = a.gas()?;
        let lines = evm.gas_lines()?;
        // One acceptance at a time, shared with the Bitcoin pairs: the limits read both books,
        // and two acceptances racing would both pass them.
        let _one = ACCEPTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let records = a.evm_records()?;
        check_client(
            &a.config.risk,
            &a.btc_records()?,
            &records,
            &a.clients.clients()?,
            &client,
        )?;
        // Limits and inventory again: the book may have filled since the quote.
        check_new_evm_swap(
            &a.config.risk,
            &a.config.evm_risk,
            &a.btc_records()?,
            &records,
            q.pair,
            q.amount_c2,
            a.clock.now(),
        )?;
        let known = evm.store().get(&q.quote_id)?.is_some();
        if !known {
            gas.check(&lines, &records)?;
        }
        check_evm_inventory(
            have_eth,
            have_token,
            gas.reserve.saturating_add(gas.promised(a.clock.now())?),
            q.pair,
            q.amount_c2,
            evm_promised(&records, q.pair.asset),
        )?;
        a.noting_client(&q.quote_id, &client, known, || evm.maker_commit(prepared))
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

/// While a stored swap cannot be read, the limits cannot count it: no new one is made then. (The taker is not told
/// which; the log says it.)
fn none_unread(unread: &[Unread]) -> Result<()> {
    if unread.is_empty() {
        return Ok(());
    }
    Err(SwapError::Refused(
        "this maker makes no new swap now: a record of its own cannot be read".into(),
    ))
}

/// Log a step of swap `id`: one that failed, and once a swap that goes into watching (`line`).
fn log_step(
    watched: &mut Watched,
    id: [u8; 16],
    r: Result<ltr_swap::record::State>,
    line: impl FnOnce() -> Option<String>,
) {
    let swap = hex::encode(id);
    match r {
        Ok(state) => {
            tracing::debug!(%swap, ?state, "stepped");
            if watched.is_new(id, state) {
                tracing::warn!(%swap, "{}", line().unwrap_or_else(|| "nothing is locked".into()));
            }
        }
        Err(e) => tracing::warn!(%swap, error = %e, "step failed"),
    }
}

/// How often the gas at the operators' addresses is looked at.
const GAS_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Step every open Ethereum-pair swap every `secs` seconds, forever (a thread of its own), and
/// after them, once a minute, the gas of their claims and refunds.
pub fn spawn_evm_stepper(
    engine: Arc<EvmEngine>,
    gas: Gas,
    secs: u64,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut looked: Option<std::time::Instant> = None;
        let mut watched = Watched::default();
        loop {
            match engine.step_all() {
                Ok(results) => {
                    for (id, r) in results {
                        log_step(&mut watched, id, r, || {
                            let rec = engine.store().get(&id).ok()??;
                            Some(watching_line(
                                rec.terms().ok()?.pair.direction.c2(),
                                &rec.log,
                            ))
                        });
                    }
                }
                Err(e) => tracing::warn!(error = %e, "cannot list swaps"),
            }
            if looked.is_none_or(|t| t.elapsed() >= GAS_EVERY) {
                looked = Some(std::time::Instant::now());
                if let Err(e) = gas.step(&engine) {
                    tracing::warn!(error = %e, "gas for claims and refunds");
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(secs));
        }
    })
}

/// Note in `book` that the service runs at `now` ([`ltr_swap::rounds::time`]). After more than [`MAX_GAP`] seconds without it the swaps accepted
/// before are not locked any more ([`ltr_swap::rounds`]).
pub fn beat(now: u64, book: &dyn RoundBook) -> Result<()> {
    if book.beat(now)? {
        tracing::warn!(
            "the service did not run for more than {} minutes, or an older copy of its records was put \
             back: swaps accepted before are only watched, not locked",
            MAX_GAP / 60
        );
    }
    Ok(())
}

/// [`beat`] every [`BEAT_SECS`], forever: a thread of its own, for a round over the swaps can take longer
/// than a gap is, and so can the wait for `bitcoind` ([`wait_for_bitcoind`]).
pub fn spawn_beats(
    time: impl Fn() -> u64 + Send + 'static,
    book: Arc<dyn RoundBook>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(BEAT_SECS));
            if let Err(e) = beat(time(), &*book) {
                tracing::warn!(error = %e, "cannot note that the service runs: nothing is locked");
            }
        }
    })
}

/// Seconds between two tries of [`wait_for_bitcoind`].
const BITCOIND_RETRY: u64 = 5;

/// The chain `btc` is on, once it answers: a computer that starts may start the kit first. An error if that
/// is not `network`.
pub fn wait_for_bitcoind(btc: &BitcoindRpc, network: BtcNetwork) -> Result<String> {
    let chain = loop {
        match btc.chain() {
            Ok(chain) => break chain,
            Err(e) => tracing::warn!(
                error = %e,
                "waiting for bitcoind: until it answers nothing is quoted, accepted, locked or claimed"
            ),
        }
        std::thread::sleep(std::time::Duration::from_secs(BITCOIND_RETRY));
    };
    if BtcNetwork::from_core_chain(&chain) == Some(network) {
        Ok(chain)
    } else {
        Err(SwapError::Network(format!(
            "bitcoind is on {chain}, not {network:?}"
        )))
    }
}

/// Step every open swap every `secs` seconds, forever (a thread of its own).
pub fn spawn_stepper(engine: Arc<Engine>, secs: u64) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut watched = Watched::default();
        loop {
            match engine.step_all() {
                Ok(results) => {
                    for (id, r) in results {
                        log_step(&mut watched, id, r, || {
                            let rec = engine.store().get(&id).ok()??;
                            Some(watching_line(rec.terms().ok()?.direction.c2(), &rec.log))
                        });
                    }
                }
                Err(e) => tracing::warn!(error = %e, "cannot list swaps"),
            }
            std::thread::sleep(std::time::Duration::from_secs(secs));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a request of the kit's left makes no difference to a taker: its source could not be asked.
    #[test]
    fn an_error_of_a_request_that_never_left_has_the_same_status() {
        let e = || SwapError::Http("no answer".into());
        let (as_it_is, marked) = (ApiError::from(e()), ApiError::from(e().never_left()));
        assert_eq!(as_it_is.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!((marked.0, marked.1), (as_it_is.0, as_it_is.1));
    }
}

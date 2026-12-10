//! A typed client for `ltr-walletd`'s JSON-RPC API (docs/WALLET.md, "API"): balances, addresses,
//! sending, and invoices ([WAL-8]); the calls `packages/sdk/src/wallet.ts` and
//! `packages/sdk-python/lataris_sdk/clients.py` wrap. Amounts go in as [`AmountInput`] (units or a
//! decimal string of LTR) and are sent as decimal strings, never as bare numbers (which the service
//! would read as whole LTR); they come out as `u64` units. Inputs are checked here first, with the
//! service's own rules, so a typo fails before anything is sent; the service checks them again.

use std::path::Path;
use std::str::FromStr;

use ltr_primitives::{ActiveVersions, AddressKind, Network};
use serde_json::{Map, Value, json};

use crate::address::{encode_address, parse_address_with};
use crate::amount::{AmountInput, DUST_LIMIT, format_ltr, to_positive_units, to_units};
use crate::error::{AmountError, AmountErrorReason, Error, RpcError};
use crate::json::{
    JsonObject, arr, boolean, hash, int, obj, opt_int, opt_string, string, strings, units,
};
use crate::rpc::{JsonRpcClient, wallet_rpc};
use crate::uri::{PaymentRequest, check_text, format_payment_uri, parse_payment_uri_with};

/// The longest an invoice may wait for payment: one year, in seconds.
pub const MAX_INVOICE_EXPIRY: u64 = 31_536_000;
/// How long an invoice waits by default: one day, in seconds.
pub const DEFAULT_INVOICE_EXPIRY: u64 = 86_400;
/// The highest fee rate the service accepts, in units per virtual byte.
pub const MAX_FEE_RATE: u64 = 1_000;

/// The wallet's balances, in units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Balances {
    /// Spendable now.
    pub confirmed: u64,
    /// Not in a block yet.
    pub unconfirmed: u64,
    /// Mining rewards with fewer than 100 confirmations.
    pub immature: u64,
    /// All of it.
    pub total: u64,
}

/// What kind of wallet is loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WalletKind {
    /// Keys from a seed.
    Hd,
    /// Public keys only.
    WatchOnly,
    /// One signer of a multisig policy.
    Multisig,
}

/// A loaded wallet, as `getwalletinfo` reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedWallet {
    /// What kind.
    pub kind: WalletKind,
    /// True when it must be unlocked before spending.
    pub locked: bool,
    /// Seconds until it locks again, when unlocked.
    pub unlocked_for: Option<u64>,
    /// The height it has followed the chain to.
    pub synced_height: Option<u64>,
    /// The height it was made at.
    pub birth_height: u64,
    /// Its transactions.
    pub tx_count: u64,
    /// True when more addresses were handed out unpaid than it looks ahead for.
    pub gap_exceeded: bool,
    /// Its balances.
    pub balances: Balances,
}

/// `getwalletinfo`.
#[derive(Clone, Debug, PartialEq)]
pub struct WalletInfo {
    /// The service's network.
    pub network: Network,
    /// The node's height, when known.
    pub node_height: Option<u64>,
    /// Why the service cannot follow the node, when it cannot.
    pub sync_error: Option<String>,
    /// The wallet, or `None` when the service has none loaded.
    pub wallet: Option<LoadedWallet>,
    /// The whole answer.
    pub raw: JsonObject,
}

/// The service's verdict on an address (`validateaddress`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressCheck {
    /// Valid for the service's network.
    Valid {
        /// The address.
        address: String,
        /// Whether it is this wallet's own, when the service says.
        mine: Option<bool>,
        /// Its label in this wallet.
        label: Option<String>,
    },
    /// Refused, with the service's reason.
    Invalid {
        /// The service's reason.
        error: String,
    },
}

/// What `send` and `sendmany` report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendResult {
    /// The transaction.
    pub txid: String,
    /// Its fee, in units.
    pub fee: u64,
    /// Its virtual size.
    pub vsize: u64,
    /// Units per virtual byte.
    pub fee_rate: u64,
}

/// One fee choice of `estimatefees`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeChoice {
    /// Units per virtual byte.
    pub fee_rate: u64,
    /// The confirmation target it is for, in blocks.
    pub blocks: u64,
}

/// `estimatefees`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeEstimates {
    /// False while the node has no fee history: the rates are then the mempool's or the minimum.
    pub estimated: bool,
    /// About 1 block.
    pub fast: FeeChoice,
    /// About 6 blocks.
    pub normal: FeeChoice,
    /// About 144 blocks.
    pub slow: FeeChoice,
}

/// Where a wallet transaction stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TxStatus {
    /// In a block of the active chain.
    Confirmed,
    /// In the mempool.
    Pending,
    /// Neither: replaced, or dropped from the mempool.
    Dropped,
}

/// One entry of `listtransactions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletTransaction {
    /// The transaction.
    pub txid: String,
    /// Where it stands.
    pub status: TxStatus,
    /// Its block's height, when in one.
    pub height: Option<u64>,
    /// Confirmations.
    pub confirmations: u64,
    /// Unix seconds: the block's time, or when the wallet first saw it.
    pub time: u64,
    /// True for a mining reward.
    pub coinbase: bool,
    /// Received by this wallet, in units.
    pub received: u64,
    /// Sent by this wallet, in units.
    pub sent: u64,
    /// The fee, when this wallet paid it.
    pub fee: Option<u64>,
}

/// Where an invoice stands (docs/WALLET.md, "Payment requests").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InvoiceState {
    /// Nothing received.
    Unpaid,
    /// A payment is seen, not in a block yet.
    Pending,
    /// Payments in blocks make up the amount.
    Paid,
    /// Less than the amount arrived.
    Underpaid,
    /// More than the amount arrived.
    Overpaid,
    /// It stopped waiting without payment.
    Expired,
}

impl InvoiceState {
    /// Every state.
    pub const ALL: [Self; 6] = [
        Self::Unpaid,
        Self::Pending,
        Self::Paid,
        Self::Underpaid,
        Self::Overpaid,
        Self::Expired,
    ];

    /// The service's word for it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unpaid => "unpaid",
            Self::Pending => "pending",
            Self::Paid => "paid",
            Self::Underpaid => "underpaid",
            Self::Overpaid => "overpaid",
            Self::Expired => "expired",
        }
    }

    /// True when payments in blocks make up the amount (`paid` or `overpaid`). Never final.
    pub const fn is_settled(self) -> bool {
        matches!(self, Self::Paid | Self::Overpaid)
    }
}

/// An invoice and its status now. Amounts in units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invoice {
    /// Its number in this wallet (from 1).
    pub id: u64,
    /// A receive address handed out for this invoice alone.
    pub address: String,
    /// Its canonical `lataris:` payment link.
    pub uri: String,
    /// The amount asked for.
    pub amount: u64,
    /// Shown to the payer.
    pub label: Option<String>,
    /// Shown to the payer.
    pub message: Option<String>,
    /// Unix seconds.
    pub created: u64,
    /// Unix seconds: when it stops waiting for payment.
    pub expires: u64,
    /// Where it stands.
    pub status: InvoiceState,
    /// Some payment arrived, and the wallet first saw every one at or after `expires`.
    pub late: bool,
    /// For `paid` and `overpaid`: the fewest confirmations among the deepest payments that make up
    /// the amount; for `underpaid`: the fewest of all payments; otherwise 0. Never final.
    pub confirmations: u64,
    /// Everything paid to the address by transactions in the active chain or the mempool.
    pub received: u64,
    /// The part of `received` not in a block yet.
    pub unconfirmed: u64,
    /// The payments.
    pub txids: Vec<String>,
}

/// What to ask for in an invoice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvoiceRequest {
    /// At least the dust limit (5,000 units, 0.00005 LTR).
    pub amount: AmountInput,
    /// Shown to the payer.
    pub label: Option<String>,
    /// Shown to the payer.
    pub message: Option<String>,
    /// Seconds, 1 to 31,536,000 (default 86,400).
    pub expires_in: Option<u64>,
}

/// The spending options of `send`, `sendmany` and `createpslt` (docs/WALLET.md).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpendOptions {
    /// Spend these coins (`txid:vout`).
    pub inputs: Vec<String>,
    /// With `inputs`: whether other coins may be added.
    pub add_inputs: Option<bool>,
    /// Send an output worth less than spending it would cost.
    pub allow_uneconomic: bool,
    /// Lift the fee cap.
    pub allow_high_fee: bool,
    /// The highest fee rate for this payment, units per virtual byte.
    pub max_fee_rate: Option<u64>,
    /// The highest fee for this payment.
    pub max_fee: Option<AmountInput>,
}

impl SpendOptions {
    fn put(&self, params: &mut Map<String, Value>) -> Result<(), Error> {
        if !self.inputs.is_empty() {
            params.insert("inputs".into(), json!(self.inputs));
        }
        if let Some(a) = self.add_inputs {
            params.insert("add_inputs".into(), json!(a));
        }
        if self.allow_uneconomic {
            params.insert("allow_uneconomic".into(), json!(true));
        }
        if self.allow_high_fee {
            params.insert("allow_high_fee".into(), json!(true));
        }
        if let Some(r) = self.max_fee_rate {
            params.insert("max_fee_rate".into(), json!(r));
        }
        if let Some(f) = &self.max_fee {
            params.insert("max_fee".into(), json!(format_ltr(to_units(f)?)));
        }
        Ok(())
    }
}

/// A payment to one address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendRequest {
    /// The address (checked for the wallet's network, when known).
    pub address: String,
    /// More than zero.
    pub amount: AmountInput,
    /// Units per virtual byte, 1 to 1,000. Default: the node's estimate for 6 blocks.
    pub fee_rate: Option<u64>,
    /// The spending options.
    pub options: SpendOptions,
}

fn check_fee_rate(rate: Option<u64>) -> Result<Option<u64>, Error> {
    match rate {
        Some(r) if !(1..=MAX_FEE_RATE).contains(&r) => Err(Error::Invalid(format!(
            "the fee rate must be a whole number of units per vbyte from 1 to {MAX_FEE_RATE}"
        ))),
        r => Ok(r),
    }
}

fn read_network(o: &JsonObject, what: &str) -> Result<Network, Error> {
    let n = string(o, "network", what)?;
    Network::from_str(&n).map_err(|_| Error::Response(format!("{what}: unknown network {n:?}")))
}

fn read_balances(value: Option<&Value>, what: &str) -> Result<Balances, Error> {
    let o = obj(value.cloned().unwrap_or(Value::Null), what)?;
    Ok(Balances {
        confirmed: units(&o, "confirmed", what)?,
        unconfirmed: units(&o, "unconfirmed", what)?,
        immature: units(&o, "immature", what)?,
        total: units(&o, "total", what)?,
    })
}

fn fee_choice(value: Option<&Value>, what: &str) -> Result<FeeChoice, Error> {
    let o = obj(value.cloned().unwrap_or(Value::Null), what)?;
    Ok(FeeChoice {
        fee_rate: int(&o, "fee_rate", what)?,
        blocks: int(&o, "blocks", what)?,
    })
}

fn read_send(value: Value, what: &str) -> Result<SendResult, Error> {
    let o = obj(value, what)?;
    Ok(SendResult {
        txid: hash(o.get("txid").unwrap_or(&Value::Null), what)?,
        fee: units(&o, "fee", what)?,
        vsize: int(&o, "vsize", what)?,
        fee_rate: int(&o, "fee_rate", what)?,
    })
}

/// The parameters `createinvoice` takes, checked as the service checks them: an amount of at least
/// the dust limit and at most 21,000,000 LTR, a label and message within 256 characters without
/// control or text-direction characters, an expiry of 1 to 31,536,000 seconds and, with `network`,
/// a payment link no longer than 4,096 bytes.
pub fn invoice_params(
    request: &InvoiceRequest,
    network: Option<Network>,
) -> Result<JsonObject, Error> {
    let amount = to_positive_units(&request.amount)?;
    if amount < DUST_LIMIT {
        return Err(AmountError::new(
            AmountErrorReason::Range,
            format!(
                "an invoice asks for at least {} LTR (the dust limit)",
                format_ltr(DUST_LIMIT)
            ),
        )
        .into());
    }
    let mut params = Map::new();
    params.insert("amount".into(), json!(format_ltr(amount)));
    let label = request
        .label
        .as_deref()
        .map(|l| check_text("label", l))
        .transpose()?
        .flatten();
    let message = request
        .message
        .as_deref()
        .map(|m| check_text("message", m))
        .transpose()?
        .flatten();
    if let Some(l) = &label {
        params.insert("label".into(), json!(l));
    }
    if let Some(m) = &message {
        params.insert("message".into(), json!(m));
    }
    if let Some(e) = request.expires_in {
        if !(1..=MAX_INVOICE_EXPIRY).contains(&e) {
            return Err(Error::Invalid(format!(
                "expires_in must be a whole number of seconds from 1 to {MAX_INVOICE_EXPIRY}"
            )));
        }
        params.insert("expires_in".into(), json!(e));
    }
    if let Some(n) = network {
        // Every receive address of a network has the same length, so any one shows how long the
        // link will be.
        let sample = encode_address(n, AddressKind::P2pqh, &[7; 32])?;
        format_payment_uri(
            &PaymentRequest {
                address: sample,
                amount: Some(amount),
                label,
                message,
            },
            Some(n),
        )?;
    }
    Ok(params)
}

fn invoice_state(s: &str) -> Option<InvoiceState> {
    InvoiceState::ALL.into_iter().find(|st| st.as_str() == s)
}

/// An invoice from `createinvoice`, `getinvoice` or `listinvoices`, checked: every field as
/// documented, each amount's two forms agreeing, and its `uri` a valid payment link (for `network`,
/// when given) that pays exactly this invoice's address and amount, so the link a payer is shown
/// cannot ask for something else.
pub fn read_invoice(
    value: Value,
    network: Option<Network>,
    active: ActiveVersions,
) -> Result<Invoice, Error> {
    let what = "invoice";
    let o = obj(value, what)?;
    let status_text = string(&o, "status", what)?;
    let status = invoice_state(&status_text)
        .ok_or_else(|| Error::Response(format!("{what}: unknown status {status_text:?}")))?;
    let invoice = Invoice {
        id: int(&o, "id", what)?,
        address: string(&o, "address", what)?,
        uri: string(&o, "uri", what)?,
        amount: units(&o, "amount", what)?,
        label: opt_string(&o, "label", what)?,
        message: opt_string(&o, "message", what)?,
        created: int(&o, "created", what)?,
        expires: int(&o, "expires", what)?,
        status,
        late: boolean(&o, "late", what)?,
        confirmations: int(&o, "confirmations", what)?,
        received: units(&o, "received", what)?,
        unconfirmed: units(&o, "unconfirmed", what)?,
        txids: strings(&o, "txids", what)?,
    };
    let id = invoice.id;
    let net = parse_address_with(&invoice.address, network, active)
        .map_err(|e| Error::Response(format!("{what} {id}: its address is not valid: {e}")))?
        .network();
    let request = parse_payment_uri_with(&invoice.uri, net, active)
        .map_err(|e| Error::Response(format!("{what} {id}: its payment link is not valid: {e}")))?;
    if request.address != invoice.address || request.amount != Some(invoice.amount) {
        return Err(Error::Response(format!(
            "{what} {id}: its payment link does not ask for its address and amount"
        )));
    }
    if invoice.unconfirmed > invoice.received {
        return Err(Error::Response(format!(
            "{what} {id}: more unconfirmed than received"
        )));
    }
    Ok(invoice)
}

/// A client for `ltr-walletd`. Parameters are named.
#[derive(Debug)]
pub struct WalletClient {
    rpc: JsonRpcClient,
    network: Option<Network>,
    active: ActiveVersions,
}

impl WalletClient {
    /// A client over `rpc`. With `network`, addresses and links for another network are refused
    /// before any call; without, the first [`Self::get_wallet_info`] sets it.
    pub const fn new(rpc: JsonRpcClient, network: Option<Network>) -> Self {
        Self {
            rpc,
            network,
            active: ActiveVersions::NONE,
        }
    }

    /// A client for the local `ltr-walletd` of `network`, authenticated by its cookie file
    /// (`<walletdir>/.cookie`, by default `<datadir>/<network>/wallet/.cookie`).
    pub fn local(
        network: Network,
        wallet_dir: Option<&Path>,
        data_dir: Option<&Path>,
        port: Option<u16>,
    ) -> Result<Self, Error> {
        Ok(Self::new(
            wallet_rpc(network, wallet_dir, data_dir, port)?,
            Some(network),
        ))
    }

    /// The same client accepting the savings address versions in `active` (ADR 0020), where the
    /// caller knows them to be active.
    #[must_use]
    pub const fn with_active_versions(mut self, active: ActiveVersions) -> Self {
        self.active = active;
        self
    }

    /// The network, when given or once [`Self::get_wallet_info`] has reported it.
    pub const fn network(&self) -> Option<Network> {
        self.network
    }

    /// The transport, for batches and timeouts.
    pub const fn rpc(&self) -> &JsonRpcClient {
        &self.rpc
    }

    /// Any method, unchecked: the raw JSON result.
    pub fn call(&self, method: &str, params: Value) -> Result<Value, Error> {
        self.rpc.call(method, params)
    }

    /// Several calls in one request.
    pub fn batch(
        &self,
        calls: Vec<(String, Value)>,
    ) -> Result<Vec<Result<Value, RpcError>>, Error> {
        self.rpc.batch(calls)
    }

    fn address(&self, text: &str) -> Result<String, Error> {
        Ok(parse_address_with(text, self.network, self.active)?.to_string())
    }

    fn answered_address(&self, value: &Value, what: &str) -> Result<String, Error> {
        let text = value
            .as_str()
            .ok_or_else(|| Error::Response(format!("{what}: the address is not text")))?;
        self.address(text).map_err(|e| {
            Error::Response(format!(
                "{what}: the service returned an invalid address: {e}"
            ))
        })
    }

    /// `getwalletinfo`.
    pub fn get_wallet_info(&mut self) -> Result<WalletInfo, Error> {
        let what = "getwalletinfo";
        let o = obj(self.call(what, json!({}))?, what)?;
        let network = read_network(&o, what)?;
        self.network.get_or_insert(network);
        let node_height = opt_int(&o, "node_height", what)?;
        let sync_error = opt_string(&o, "sync_error", what)?;
        let wallet = if boolean(&o, "loaded", what)? {
            let kind = match string(&o, "kind", what)?.as_str() {
                "hd" => WalletKind::Hd,
                "watchonly" => WalletKind::WatchOnly,
                "multisig" => WalletKind::Multisig,
                other => {
                    return Err(Error::Response(format!(
                        "{what}: unknown wallet kind {other:?}"
                    )));
                }
            };
            Some(LoadedWallet {
                kind,
                locked: boolean(&o, "locked", what)?,
                unlocked_for: opt_int(&o, "unlocked_for", what)?,
                synced_height: opt_int(&o, "synced_height", what)?,
                birth_height: int(&o, "birth_height", what)?,
                tx_count: int(&o, "txcount", what)?,
                gap_exceeded: boolean(&o, "gap_exceeded", what)?,
                balances: read_balances(o.get("balances"), "getwalletinfo: balances")?,
            })
        } else {
            None
        };
        Ok(WalletInfo {
            network,
            node_height,
            sync_error,
            wallet,
            raw: o,
        })
    }

    /// `getbalances`: confirmed, unconfirmed, immature and total, in units (both forms checked).
    pub fn get_balances(&self) -> Result<Balances, Error> {
        let v = self.call("getbalances", json!({}))?;
        read_balances(Some(&v), "getbalances")
    }

    fn label_params(label: Option<&str>) -> Result<Value, Error> {
        Ok(
            match label.map(|l| check_text("label", l)).transpose()?.flatten() {
                Some(l) => json!({ "label": l }),
                None => json!({}),
            },
        )
    }

    /// A new receive address, optionally labelled.
    pub fn get_new_address(&self, label: Option<&str>) -> Result<String, Error> {
        let v = self.call("getnewaddress", Self::label_params(label)?)?;
        self.answered_address(&v, "getnewaddress")
    }

    /// The address to show for receiving: the newest one until something pays it ([WAL-5]).
    pub fn get_receive_address(&self, label: Option<&str>) -> Result<String, Error> {
        let v = self.call("getreceiveaddress", Self::label_params(label)?)?;
        self.answered_address(&v, "getreceiveaddress")
    }

    /// The service's verdict on an address: valid for its network, and whether it is the wallet's
    /// own.
    pub fn validate_address(&self, address: &str) -> Result<AddressCheck, Error> {
        let what = "validateaddress";
        let o = obj(self.call(what, json!({ "address": address }))?, what)?;
        if !boolean(&o, "valid", what)? {
            return Ok(AddressCheck::Invalid {
                error: string(&o, "error", what)?,
            });
        }
        Ok(AddressCheck::Valid {
            address: string(&o, "address", what)?,
            mine: o.get("mine").and_then(Value::as_bool),
            label: opt_string(&o, "label", what)?,
        })
    }

    /// Pay `amount` to `address`. The address is checked (for the wallet's network, when known) and
    /// the amount must be more than zero, before anything is sent. The wallet must be unlocked
    /// ([`crate::RpcErrorKind::WalletLocked`] otherwise).
    pub fn send(&self, request: &SendRequest) -> Result<SendResult, Error> {
        let mut params = Map::new();
        params.insert("address".into(), json!(self.address(&request.address)?));
        params.insert(
            "amount".into(),
            json!(format_ltr(to_positive_units(&request.amount)?)),
        );
        if let Some(r) = check_fee_rate(request.fee_rate)? {
            params.insert("fee_rate".into(), json!(r));
        }
        request.options.put(&mut params)?;
        read_send(self.call("send", Value::Object(params))?, "send")
    }

    /// Pay several addresses in one transaction (`sendmany`). The service takes an object keyed by
    /// address, so an address may appear once: two payments to one address are refused here rather
    /// than silently merged or dropped.
    pub fn send_many(
        &self,
        outputs: &[(String, AmountInput)],
        fee_rate: Option<u64>,
        options: &SpendOptions,
    ) -> Result<SendResult, Error> {
        if outputs.is_empty() {
            return Err(Error::Invalid("no outputs".into()));
        }
        let mut out = Map::new();
        for (address, amount) in outputs {
            let a = self.address(address)?;
            if out.contains_key(&a) {
                return Err(Error::Invalid(format!(
                    "{a} appears twice: sendmany pays each address once; add the amounts"
                )));
            }
            out.insert(a, json!(format_ltr(to_positive_units(amount)?)));
        }
        let mut params = Map::new();
        params.insert("outputs".into(), Value::Object(out));
        if let Some(r) = check_fee_rate(fee_rate)? {
            params.insert("fee_rate".into(), json!(r));
        }
        options.put(&mut params)?;
        read_send(self.call("sendmany", Value::Object(params))?, "sendmany")
    }

    /// `estimatefees`: rates for about 1, 6 and 144 blocks.
    pub fn estimate_fees(&self) -> Result<FeeEstimates, Error> {
        let what = "estimatefees";
        let o = obj(self.call(what, json!({}))?, what)?;
        Ok(FeeEstimates {
            estimated: boolean(&o, "estimated", what)?,
            fast: fee_choice(o.get("fast"), "estimatefees: fast")?,
            normal: fee_choice(o.get("normal"), "estimatefees: normal")?,
            slow: fee_choice(o.get("slow"), "estimatefees: slow")?,
        })
    }

    /// The wallet's transactions, newest first.
    pub fn list_transactions(
        &self,
        count: u64,
        skip: u64,
    ) -> Result<Vec<WalletTransaction>, Error> {
        let what = "listtransactions";
        arr(
            self.call(what, json!({ "count": count, "skip": skip }))?,
            what,
        )?
        .into_iter()
        .map(|v| {
            let o = obj(v, what)?;
            let status = match string(&o, "status", what)?.as_str() {
                "confirmed" => TxStatus::Confirmed,
                "pending" => TxStatus::Pending,
                "dropped" => TxStatus::Dropped,
                other => {
                    return Err(Error::Response(format!("{what}: unknown status {other:?}")));
                }
            };
            Ok(WalletTransaction {
                txid: hash(o.get("txid").unwrap_or(&Value::Null), what)?,
                status,
                height: opt_int(&o, "height", what)?,
                confirmations: int(&o, "confirmations", what)?,
                time: int(&o, "time", what)?,
                coinbase: boolean(&o, "coinbase", what)?,
                received: units(&o, "received", what)?,
                sent: units(&o, "sent", what)?,
                fee: if o.contains_key("fee_units") {
                    Some(units(&o, "fee", what)?)
                } else {
                    None
                },
            })
        })
        .collect()
    }

    /// A payment request on a fresh receive address ([WAL-8]). The parameters are checked first
    /// ([`invoice_params`]); the answer is checked by [`read_invoice`], its link included.
    pub fn create_invoice(&self, request: &InvoiceRequest) -> Result<Invoice, Error> {
        let params = invoice_params(request, self.network)?;
        read_invoice(
            self.call("createinvoice", Value::Object(params))?,
            self.network,
            self.active,
        )
    }

    /// An invoice and its status now, as the wallet computes it from the chain.
    pub fn get_invoice(&self, id: u64) -> Result<Invoice, Error> {
        if id < 1 {
            return Err(Error::Invalid(
                "an invoice id is a whole number from 1".into(),
            ));
        }
        read_invoice(
            self.call("getinvoice", json!({ "id": id }))?,
            self.network,
            self.active,
        )
    }

    /// Every invoice, newest first.
    pub fn list_invoices(&self) -> Result<Vec<Invoice>, Error> {
        arr(self.call("listinvoices", json!({}))?, "listinvoices")?
            .into_iter()
            .map(|v| read_invoice(v, self.network, self.active))
            .collect()
    }
}

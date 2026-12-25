//! `ltr-wallet-cli`: the Lataris wallet from the command line.
//!
//! `call` talks to a running `ltr-walletd`. The other commands work on a wallet directory
//! directly and need no node or network, so they can run on an air-gapped signer:
//!
//! - `create` / `restore`: make a wallet (the mnemonic is printed once, by `create`)
//! - `restore --sheets`: make a wallet from split recovery words (SPEC [WAL-16]), one sheet per line
//!   on standard input
//! - `export-watch`: a bundle of public keys for a watch-only copy (`createwatchonly`, later
//!   `importwatchkeys`, on the online side)
//! - `sign`: sign an PSLT, after showing what it really pays and asking (`--yes` to skip)
//! - `decode` / `finalize`: inspect an PSLT, or turn a complete one into a raw transaction
//! - `parse-uri`: check a `lataris:` payment URI for this network (SPEC [WAL-8])
//!
//! `invoice new|show|list` are payment requests kept by a running `ltr-walletd` (`invoice webhooks`
//! and `invoice webhook-secret` for its invoice webhooks); `send`, `coins`
//! and `labels` also go through it (coin control, the fee cap and dust warning, BIP-329 labels).
//! `frames` turns an PSLT into the frames of an animated QR code and back (SPEC [WAL-10]),
//! offline.
//!
//! The wallet password comes from `LTR_WALLET_PASSWORD` or `--password-file`, or, when neither is
//! given and standard input or standard error is a terminal, from a prompt on the terminal
//! (`/dev/tty`; on Windows the console, `CONIN$`) with echo off, so `restore < words.txt` still
//! asks; never from the command line (where other users could see it). In zsh:
//! `read -rs "LTR_WALLET_PASSWORD?Wallet password: " && export LTR_WALLET_PASSWORD`.
//!
//! `message sign|verify` are message signatures (SPEC [WAL-11]); `health`, `events` and
//! `export-transactions` ask the running service; `rescue-drill` prints the data of the draft
//! rescue rule (ADR 0015) for one coin of a test-network wallet, offline.
//!
//! `stamp` and `verify-stamp` are file stamps (docs/WALLET.md, "File stamps"): the file's digest
//! is worked out here and the file never leaves the machine; `stamp` sends through the running
//! service, `verify-stamp` asks a node or an explorer.
//!
//! `split-words` asks the running service for the wallet's recovery words split into sheets, any
//! `--threshold` of `--count` of which restore it (SPEC [WAL-16]); `check-sheets` checks sheets
//! read from standard input against the running wallet (`testrestore` with sheets) without
//! restoring anything. Sheets, like the words, are only ever read from standard input.
//!
//! `addresses` and `check-address` work offline on a wallet directory: the addresses a wallet or
//! multisig setup hands out at given indices, and whether a given address is one of them (SPEC
//! [WAL-5], [WAL-7]; docs/CUSTODY.md step 5). `rescan --gap` asks the running service to look
//! further for payments ([WAL-5]).
#![forbid(unsafe_code)]
// Printing results and errors is this program's job.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use ltr_consensus::WitnessRules;
use ltr_primitives::Network;
use ltr_rpc::client::{Client, ClientError, param};
use ltr_wallet::{
    DEFAULT_WATCH_EXPORT, KeyChain, KeyPath, MAX_ADDRESS_SEARCH, MAX_RESCAN_GAP, Mnemonic,
    PaymentUri, Pslt, PsltReview, Wallet, WalletError, WalletKind, WalletOptions, parse_watch_keys,
    watch_bundle_json,
};
use ltr_walletd::methods::pslt_json;
use serde_json::Value;
use zeroize::Zeroizing;

/// Wiped from memory when dropped.
type Secret = Zeroizing<String>;

fn parse_network(s: &str) -> Result<Network, String> {
    s.parse().map_err(|_| {
        format!("unknown network '{s}' (expected main, testnet or regtest; devnet is testnet)")
    })
}

#[derive(Parser, Debug)]
#[command(
    name = "ltr-wallet-cli",
    version,
    about = "Lataris wallet command-line tool"
)]
struct Args {
    /// Network: main, testnet or regtest (`devnet` is accepted for testnet, and names its
    /// directories).
    #[arg(long, env = "LTR_NETWORK", default_value = "main", value_parser = parse_network)]
    network: Network,
    #[cfg_attr(unix, doc = " Base data directory (default: ~/.lataris).")]
    #[cfg_attr(
        windows,
        doc = r" Base data directory (default: %LOCALAPPDATA%\Lataris)."
    )]
    #[arg(long, env = "LTR_DATADIR")]
    datadir: Option<PathBuf>,
    /// Wallet directory (default: <datadir>/<network>/wallet).
    #[arg(long, env = "LTR_WALLETDIR")]
    walletdir: Option<PathBuf>,
    /// File holding the wallet password (instead of `LTR_WALLET_PASSWORD`). With neither, on a
    /// terminal, the password is asked for with echo off.
    #[arg(long)]
    password_file: Option<PathBuf>,
    /// Open a main or testnet wallet file whose Argon2id parameters are below the minimum (19 MiB,
    /// 2 passes). Only for a file you made yourself; change its password afterwards to re-encrypt
    /// it with the defaults.
    #[arg(long)]
    allow_weak_kdf: bool,
    #[command(subcommand)]
    command: Command,
}

/// Where the running ltr-walletd is.
#[derive(clap::Args, Debug)]
struct Connect {
    /// Address of the wallet service (it binds to loopback unless told otherwise).
    #[arg(long, env = "LTR_WALLET_RPCCONNECT", default_value = "127.0.0.1")]
    rpcconnect: String,
    /// Wallet RPC port (default: the node's RPC port plus two).
    #[arg(long, env = "LTR_WALLET_RPCPORT")]
    rpcport: Option<u16>,
}

/// Payment requests kept by ltr-walletd (SPEC [WAL-8]).
#[derive(Subcommand, Debug)]
enum InvoiceCommand {
    /// Ask for a payment: a fresh address and a `lataris:` URI for it.
    New {
        /// The amount in LTR, as a decimal (at most 8 decimals).
        amount: String,
        /// Who or what it is for (also labels the address).
        #[arg(long)]
        label: Option<String>,
        /// A note for the payer, carried in the URI.
        #[arg(long)]
        message: Option<String>,
        /// Seconds it waits for payment (default one day, at most a year).
        #[arg(long)]
        expires_in: Option<u64>,
        #[command(flatten)]
        connect: Connect,
    },
    /// One invoice and its status, from the wallet's own view of the chain.
    Show {
        /// Its id.
        id: u64,
        #[command(flatten)]
        connect: Connect,
    },
    /// Every invoice, newest first.
    List {
        #[command(flatten)]
        connect: Connect,
    },
    /// Invoice webhooks (`ltr-walletd --webhook-url`): where they go and how delivery stands.
    Webhooks {
        #[command(flatten)]
        connect: Connect,
    },
    /// Print the webhook signing secret (made on first use), for the receiver to check the
    /// `Lataris-Webhook-Signature` header with. Anyone holding it can forge events.
    WebhookSecret {
        #[command(flatten)]
        connect: Connect,
    },
    /// Print a signed payment link for the pay page (`ltr-walletd --pay-bind`, docs/PAY.md),
    /// made with the pay key as a shop's server makes it, and checked as the pay listener checks
    /// it. Nothing is sent anywhere.
    PayLink {
        /// The pay listener's public URL (its `--pay-public-url`), such as `https://pay.example.com`.
        #[arg(long, value_name = "URL")]
        base_url: String,
        /// The amount in LTR, as a decimal (at most 8 decimals).
        #[arg(long)]
        amount: String,
        /// The shop's reference for the order: 1 to 64 letters, digits or - _ . : / #. One invoice
        /// per reference.
        #[arg(long)]
        reference: String,
        /// Seconds from now until the link stops working, which is also the invoice's time to pay
        /// (at most 30 days).
        #[arg(long, default_value_t = 3_600, conflicts_with = "expires")]
        expires_in: u64,
        /// When the link stops working, in Unix seconds, instead of --expires-in.
        #[arg(long, value_name = "UNIX_SECONDS")]
        expires: Option<u64>,
        /// A note for the payer, shown on the page (at most 100 characters).
        #[arg(long)]
        text: Option<String>,
        /// The pay key (default: <walletdir>/pay.key, which ltr-walletd makes on its first start
        /// with --pay-bind).
        #[arg(long, value_name = "PATH")]
        key_file: Option<PathBuf>,
    },
}

/// The options of `send`.
#[derive(clap::Args, Debug)]
struct SendArgs {
    /// The address to pay.
    address: String,
    /// The amount in LTR, as a decimal.
    amount: String,
    /// Fee rate in units/vB (default: the node's estimate).
    #[arg(long)]
    fee_rate: Option<u64>,
    /// Spend this coin (`<txid>:<vout>`); repeat for more. Only these are spent unless
    /// `--add-coins` is given.
    #[arg(long = "coin")]
    coins: Vec<String>,
    /// With `--coin`: add other coins if the chosen ones are not enough.
    #[arg(long)]
    add_coins: bool,
    /// The highest fee rate allowed for this payment (units/vB).
    #[arg(long)]
    max_fee_rate: Option<u64>,
    /// The highest fee allowed for this payment (LTR).
    #[arg(long)]
    max_fee: Option<String>,
    /// Lift the fee cap for this payment (the signer's limit of 1,000 units/vB stays).
    #[arg(long)]
    allow_high_fee: bool,
    /// Send an output worth less than spending it would cost, without asking.
    #[arg(long)]
    allow_uneconomic: bool,
    #[command(flatten)]
    connect: Connect,
}

/// The options of `stamp`.
#[derive(clap::Args, Debug)]
struct StampArgs {
    /// The file. It is read here and never sent anywhere: only its 32-byte digest goes into the
    /// transaction.
    file: PathBuf,
    /// Fee rate in units/vB (default: the node's estimate).
    #[arg(long)]
    fee_rate: Option<u64>,
    /// The request's name, so a repeat sends nothing new (default: `stamp:` and the start of the
    /// file's digest, so stamping the same file again answers with the first transaction).
    #[arg(long)]
    request_id: Option<String>,
    /// Spend this coin (`<txid>:<vout>`); repeat for more. Only these are spent unless
    /// `--add-coins` is given.
    #[arg(long = "coin")]
    coins: Vec<String>,
    /// With `--coin`: add other coins if the chosen ones are not enough.
    #[arg(long)]
    add_coins: bool,
    /// The highest fee rate allowed (units/vB).
    #[arg(long)]
    max_fee_rate: Option<u64>,
    /// The highest fee allowed (LTR).
    #[arg(long)]
    max_fee: Option<String>,
    /// Lift the fee cap for this stamp (the signer's limit of 1,000 units/vB stays).
    #[arg(long)]
    allow_high_fee: bool,
    #[command(flatten)]
    connect: Connect,
}

/// The options of `verify-stamp`.
#[derive(clap::Args, Debug)]
struct VerifyStampArgs {
    /// The file. It is read here and never sent anywhere: only its digest is looked up.
    file: PathBuf,
    /// The transaction that carries the stamp (`stamp` printed it). Needed when asking a node.
    #[arg(long)]
    txid: Option<String>,
    /// The hash of the block holding that transaction (lets a node without `--txindex` find it).
    #[arg(long, requires = "txid")]
    blockhash: Option<String>,
    /// Ask this explorer (its base URL, https://…; plain http only to this machine) instead of a
    /// node. Without `--txid` it looks the digest up among every stamp it has indexed.
    #[arg(long, value_name = "URL")]
    explorer: Option<String>,
    /// Node RPC URL (default: `http://127.0.0.1:<the network's RPC port>/`).
    #[arg(long, env = "LTR_NODE_URL", conflicts_with = "explorer")]
    node_url: Option<String>,
    /// Node cookie file (default: <datadir>/<network>/.cookie).
    #[arg(long, env = "LTR_NODE_COOKIE", conflicts_with = "explorer")]
    node_cookie: Option<PathBuf>,
    /// Pass only when the stamp has at least this many confirmations (default 0: a stamp still
    /// waiting for a block passes too, though it does not yet prove a time).
    #[arg(long, value_name = "N", default_value_t = 0)]
    min_confirmations: u64,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

/// Coins of the running ltr-walletd (coin control).
#[derive(Subcommand, Debug)]
enum CoinsCommand {
    /// Every unspent coin, with its label, confirmations and whether it is frozen.
    List {
        #[command(flatten)]
        connect: Connect,
    },
    /// Freeze coins (`<txid>:<vout>`): never chosen automatically, until unfrozen.
    Freeze {
        /// The coins.
        #[arg(required = true)]
        coins: Vec<String>,
        #[command(flatten)]
        connect: Connect,
    },
    /// Unfreeze coins (`<txid>:<vout>`).
    Unfreeze {
        /// The coins.
        #[arg(required = true)]
        coins: Vec<String>,
        #[command(flatten)]
        connect: Connect,
    },
}

/// Labels of the running ltr-walletd, in the JSON Lines format of BIP-329.
#[derive(Subcommand, Debug)]
enum LabelsCommand {
    /// Label an address, a transaction (txid) or an output (`<txid>:<vout>`); an empty label
    /// clears it.
    Set {
        /// What to label.
        reference: String,
        /// The label (at most 256 characters).
        label: String,
        #[command(flatten)]
        connect: Connect,
    },
    /// Print every label as JSON Lines (frozen coins carry `"spendable": false`).
    Export {
        #[command(flatten)]
        connect: Connect,
    },
    /// Import a label file (a path, or `-` for standard input). The whole file is checked
    /// first: one bad line, or an address of another network, refuses all of it. Labels of
    /// addresses that are not this wallet's (address-book contacts) are listed as
    /// `held_back` and not applied, unless `--include-contacts`.
    Import {
        /// The file, or `-`.
        file: String,
        /// Also apply the contacts the file adds, renames or clears (look at `held_back` from
        /// an import without it first).
        #[arg(long)]
        include_contacts: bool,
        #[command(flatten)]
        connect: Connect,
    },
}

/// The animated-QR transport of PSLTs (SPEC [WAL-10]); needs no wallet or service.
#[derive(Subcommand, Debug)]
enum FramesCommand {
    /// Print the frames of an PSLT (argument, or `-` for standard input), one per line.
    Encode {
        /// The PSLT in base64, or `-`.
        pslt: String,
        /// PSLT bytes per frame.
        #[arg(long, default_value_t = ltr_wallet::frames::DEFAULT_FRAME_BYTES)]
        frame_bytes: usize,
    },
    /// Read frames from standard input (one per line, any order, copies allowed) and print the
    /// PSLT they carry, once every frame is there and the checksum matches.
    Decode,
}

/// Message signatures (SPEC [WAL-11]).
#[derive(Subcommand, Debug)]
enum MessageCommand {
    /// Sign a message with the key of one of the wallet's addresses, through the running
    /// ltr-walletd (unlocked). Prints the signature (base64). It reveals that address's public key.
    Sign {
        /// The address (one of this wallet's single-key addresses).
        address: String,
        /// The message, exactly as it is to be signed, or `-` to read it from standard input
        /// (every byte counts: `printf '%s' "$text" |`, not `echo`, which adds a line end).
        message: String,
        #[command(flatten)]
        connect: Connect,
    },
    /// Check a message signature, offline (no wallet or service needed). Exits 1 if it does not
    /// verify.
    Verify {
        /// The address that is said to have signed.
        address: String,
        /// The signature (base64).
        signature: String,
        /// The message, or `-` for standard input.
        message: String,
    },
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Call a method of the running ltr-walletd.
    Call {
        /// Address of the wallet service (it binds to loopback unless told otherwise).
        #[arg(long, env = "LTR_WALLET_RPCCONNECT", default_value = "127.0.0.1")]
        rpcconnect: String,
        /// Wallet RPC port (default: the node's RPC port plus two).
        #[arg(long, env = "LTR_WALLET_RPCPORT")]
        rpcport: Option<u16>,
        /// Wait up to this many seconds for ltr-walletd to come up.
        #[arg(long, default_value_t = 0)]
        rpcwait: u64,
        /// Method name.
        method: String,
        /// Parameters (JSON where they look like JSON, otherwise strings); `-` reads one from
        /// standard input.
        params: Vec<String>,
    },
    /// Pay an address through the running ltr-walletd. An output worth less than spending it
    /// later would cost (at the node's current estimate) is refused unless you confirm it; a fee
    /// above the cap (default 100 units/vB and 0.01 LTR) is refused unless allowed.
    Send(SendArgs),
    /// Stamp a file through the running ltr-walletd: a transaction whose data carrier holds the
    /// file's digest, so anyone with the file can later check that it existed at that block. The
    /// file never leaves this machine. Prints the transaction id and the fee; the fee cap applies
    /// as for `send`.
    Stamp(StampArgs),
    /// Check that a file was stamped: works out its digest here and finds the transaction that
    /// carries it, on a node (with `--txid`) or an explorer (`--explorer`). Prints "found" with the
    /// block and its confirmations (exit status 0), or "not found" (exit status 1; also a stamp with
    /// fewer than `--min-confirmations`); exit status 2 when the check could not be done.
    VerifyStamp(VerifyStampArgs),
    /// Coin control: list, freeze and unfreeze coins of the running ltr-walletd.
    #[command(subcommand)]
    Coins(CoinsCommand),
    /// Labels of the running ltr-walletd: set, export and import (BIP-329 JSON Lines).
    #[command(subcommand)]
    Labels(LabelsCommand),
    /// Animated-QR frames of an PSLT, offline (SPEC [WAL-10]).
    #[command(subcommand)]
    Frames(FramesCommand),
    /// Change the wallet password. Neither password is ever an argument (other users can read a
    /// command line): the current one comes as for every command (`LTR_WALLET_PASSWORD`,
    /// --password-file, or asked), the new one from `LTR_WALLET_NEW_PASSWORD`,
    /// --new-password-file, or asked twice; with --stdin both come from standard input, the
    /// current one on the first line and the new one on the second. Through the running
    /// ltr-walletd (which ends every web wallet session), or with --offline on the wallet
    /// directory while no service has it open.
    Changepassword {
        /// File holding the new password (its first line).
        #[arg(long, value_name = "PATH")]
        new_password_file: Option<PathBuf>,
        /// Read both passwords from standard input: current, then new, one per line.
        #[arg(long, conflicts_with = "new_password_file")]
        stdin: bool,
        /// Change it on the wallet directory itself, not through ltr-walletd.
        #[arg(long)]
        offline: bool,
        #[command(flatten)]
        connect: Connect,
    },
    /// Print a web wallet sign-in link: good for one sign-in within 10 minutes. Until it is
    /// used, anyone with it can sign in as you: open it in your own browser only.
    Weburl {
        /// Wallet RPC port (default: the node's RPC port plus two).
        #[arg(long, env = "LTR_WALLET_RPCPORT")]
        rpcport: Option<u16>,
    },
    /// Create a new wallet; prints its 24-word mnemonic once. Write it down.
    Create {
        /// First block height to scan (0 if unsure).
        #[arg(long, default_value_t = 0)]
        birth_height: u32,
    },
    /// Restore a wallet from a mnemonic read from standard input; with --sheets, from split
    /// recovery words (SPEC [WAL-16]): enough sheets of one set, one sheet per line.
    Restore {
        /// Read split recovery words (one sheet per line) instead of the 24 words.
        #[arg(long)]
        sheets: bool,
        /// Also read sheets made by another SLIP-39 tool with an iteration exponent above the
        /// usual limit (SPEC [WAL-16]): each step up doubles the time they take to read.
        #[arg(long, requires = "sheets")]
        allow_slow_sheets: bool,
    },
    /// Print the wallet's recovery words split into sheets (SPEC [WAL-16]): any `--threshold` of
    /// the `--count` sheets restore the wallet, fewer reveal nothing of it. Through the running
    /// ltr-walletd, with the wallet password (counted like every password try). Each call makes a
    /// new set; sheets of different sets do not combine. The words go to standard output only.
    SplitWords {
        /// Sheets needed to restore the wallet (2 to the number of sheets).
        #[arg(long, default_value_t = ltr_wallet::split::DEFAULT_THRESHOLD)]
        threshold: u8,
        /// Sheets to make (at most 16).
        #[arg(long, default_value_t = ltr_wallet::split::DEFAULT_COUNT)]
        count: u8,
        #[command(flatten)]
        connect: Connect,
    },
    /// Check split recovery words against the running wallet without restoring anything: reads the
    /// sheets from standard input, one per line, and prints the self-test address they give and
    /// whether it is this wallet's (`testrestore` with sheets; the recovery passphrase, if any,
    /// from `LTR_WALLET_PASSPHRASE`).
    CheckSheets {
        /// Also read sheets made by another SLIP-39 tool with an iteration exponent above the
        /// usual limit (SPEC [WAL-16]): they are then read here, and only the words they give are
        /// sent to the running service.
        #[arg(long)]
        allow_slow_sheets: bool,
        #[command(flatten)]
        connect: Connect,
    },
    /// Print a bundle of public keys for a watch-only copy of this wallet (JSON). Keys not yet
    /// derived need the password.
    ExportWatch {
        /// Keys per chain beyond the highest one used or handed out.
        #[arg(long, default_value_t = DEFAULT_WATCH_EXPORT, value_parser = clap::value_parser!(u32).range(1..=100_000))]
        count: u32,
        /// Export only indices `start..start + count` (to add to a watch-only wallet whose
        /// `keypool` is `start`), instead of every key from 0.
        #[arg(long)]
        start: Option<u32>,
        /// Export this wallet's multisig keys (account 1) for the cosigners' multisig wallets,
        /// from index `start` (default 0).
        #[arg(long)]
        multisig: bool,
    },
    /// Create this cosigner's multisig wallet (SPEC [WAL-7]), for signing offline: the mnemonic
    /// comes from standard input, the cosigners' bundles (`export-watch --multisig`) from files,
    /// in the order every cosigner uses. With `--setup`, restore a cosigner's shared wallet from
    /// its setup file and its words: it scans when ltr-walletd runs it, and hands out no address
    /// until that scan is done.
    CreateMultisig {
        /// Signatures needed.
        #[arg(long, required_unless_present = "setup")]
        threshold: Option<u8>,
        /// The shared wallet's setup file (`exportmultisigsetup`), of any size, in place of the
        /// threshold and the bundles.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["threshold", "cosigners"])]
        setup: Option<PathBuf>,
        /// Each cosigner's bundle file, this wallet's own included.
        #[arg(required_unless_present = "setup")]
        cosigners: Vec<PathBuf>,
    },
    /// Merge the signatures of several copies of one PSLT (a multisig payment signed by
    /// different cosigners); prints the combined PSLT.
    Combine {
        /// The PSLTs in base64.
        #[arg(required = true)]
        pslts: Vec<String>,
    },
    /// Sign an PSLT (argument, or `-` for standard input); prints the signed PSLT. It first shows
    /// what the PSLT really pays, judged by this wallet's own keys, and asks for confirmation.
    Sign {
        /// The PSLT in base64, or `-`.
        pslt: String,
        /// Sign without asking (for scripts).
        #[arg(long)]
        yes: bool,
        /// Sign even above the fee limits (a rate above 1,000 units/vB, or a fee larger than
        /// the amount sent).
        #[arg(long)]
        allow_high_fee: bool,
    },
    /// Show what an PSLT spends and pays.
    Decode {
        /// The PSLT in base64, or `-`.
        pslt: String,
    },
    /// Print the raw transaction of a fully signed PSLT (hex).
    Finalize {
        /// The PSLT in base64, or `-`.
        pslt: String,
    },
    /// Payment requests (invoices) of the running ltr-walletd.
    #[command(subcommand)]
    Invoice(InvoiceCommand),
    /// Check a `lataris:` payment URI for this network and print what it asks for (JSON). The
    /// address is printed in full: compare all of it with the payee.
    ParseUri {
        /// The URI.
        uri: String,
    },
    /// Sign or verify a message (SPEC [WAL-11]).
    #[command(subcommand)]
    Message(MessageCommand),
    /// What the running ltr-walletd can check about the wallet now: backup last verified, keys
    /// left, payments waiting over 24 hours, webhook failures, recent reorganisations. A health
    /// check is not a guarantee.
    Health {
        #[command(flatten)]
        connect: Connect,
    },
    /// Wallet events (reorganisations that took wallet transactions out of the chain), newest
    /// first.
    Events {
        #[command(flatten)]
        connect: Connect,
    },
    /// Write the transaction history as CSV (time, txid, kind, amount, fee, confirmations, label,
    /// address) to a new file (mode 0600), or `-` for standard output.
    ExportTransactions {
        /// The file to create (an existing file is not overwritten), or `-`.
        file: PathBuf,
        #[command(flatten)]
        connect: Connect,
    },
    /// Scan the chain again from the wallet's birth height, through the running ltr-walletd. With
    /// `--gap`, first keep that many unused addresses past the last used one on each chain
    /// (SPEC [WAL-5]; at most 5,000): after a restore, when payments may have gone to addresses
    /// further on (many unpaid invoices or deposit addresses in a row). The window is kept. A
    /// locked wallet is unlocked for 300 seconds first (the password as for every command), so
    /// the scan can derive keys past what it finds.
    Rescan {
        /// Unused addresses to look past the last used one, on each chain.
        #[arg(long, value_parser = clap::value_parser!(u32).range(i64::from(ltr_wallet::wallet::GAP_LIMIT)..=i64::from(MAX_RESCAN_GAP)))]
        gap: Option<u32>,
        #[command(flatten)]
        connect: Connect,
    },
    /// Print the addresses this wallet hands out at indices `start..start + count`, offline (no
    /// node, no service): for a multisig wallet the setup's P2PQMS addresses, the same ones its
    /// coordinator hands out at those indices (SPEC [WAL-7]); with the setup's id to compare. An
    /// HD wallet's keys not yet derived need the password.
    Addresses {
        /// First index.
        #[arg(long, default_value_t = 0)]
        start: u32,
        /// How many (at most 10,000).
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_ADDRESS_SEARCH)))]
        count: u32,
        /// The change chain instead of the receive chain.
        #[arg(long)]
        change: bool,
    },
    /// Check, offline, whether an address is one this wallet (or multisig setup) hands out, and
    /// at which index; exits 1 if it is not. With `--index`, checks that one index on each chain
    /// (the index the online service reported: any index, one key each); otherwise looks in the
    /// wallet's keys, then searches the first `--search` indices of each chain (an HD wallet
    /// derives them: the password).
    CheckAddress {
        /// The address.
        address: String,
        /// Indices to search on each chain (at most 10,000).
        #[arg(long, default_value_t = 1_000, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_ADDRESS_SEARCH)))]
        search: u32,
        /// Check only this index (on the receive and change chains), as `validateaddress` on
        /// the online service gave it, instead of searching.
        #[arg(long, conflicts_with = "search")]
        index: Option<u32>,
    },
    /// A drill of the draft hash-preimage rescue (ADR 0015, docs/lips/draft-rescue.md) for one coin
    /// of this wallet on regtest or testnet: prints its xi, the commitment and the reveal output,
    /// after checking them against testdata/wallet/rescue.json. Offline (stop ltr-walletd first);
    /// refused on main. The rule is dormant and revealing xi gives away the coin's key.
    RescueDrill {
        /// The coin, `<txid>:<vout>`.
        coin: String,
    },
}

type Fallible<T> = Result<T, String>;

fn walletdir(args: &Args) -> Fallible<PathBuf> {
    if let Some(d) = &args.walletdir {
        return Ok(d.clone());
    }
    #[cfg(unix)]
    let base = args
        .datadir
        .clone()
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".lataris")))
        .ok_or("no --walletdir or --datadir given and HOME is not set")?;
    // Windows has no `HOME`: latarisd's default there, `%LOCALAPPDATA%\Lataris`.
    #[cfg(windows)]
    let base = args
        .datadir
        .clone()
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Lataris")))
        .ok_or("no --walletdir or --datadir given and LOCALAPPDATA is not set")?;
    Ok(base.join(args.network.name()).join("wallet"))
}

/// Methods whose parameters include a password.
const PASSWORD_METHODS: &[&str] = &[
    "changepassword",
    "checkrecoverysheets",
    "checkrecoverywords",
    "createmultisig",
    "createmultisigkeys",
    "createwallet",
    "decryptwalletdb",
    "discardmultisigwallet",
    "encryptwalletdb",
    "exportmultisigkeys",
    "revealmnemonic",
    "splitrecoverywords",
    "unlock",
];

/// Methods that make a vault or hand a key to someone else's (an inheritance vault): before them
/// the command line says what the rescue rule does not cover ([`vault_notice`]).
const VAULT_METHODS: &[&str] = &["createvault", "getvaultrecoverykey"];

/// What `ltr-wallet-cli call <method>` prints first for `method`: the vault notice
/// ([`ltr_wallet::treevault::VAULT_NOTICE`]) before a vault method, else nothing.
fn vault_notice(method: &str) -> Option<String> {
    VAULT_METHODS
        .contains(&method)
        .then(|| format!("notice: {}", ltr_wallet::treevault::VAULT_NOTICE))
}

/// The first line of `text` without its line end, if it is not empty.
fn first_line(text: &str) -> Option<&str> {
    text.lines()
        .next()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
}

/// The current and the new password from standard input: two lines (review finding L2).
fn passwords_from(text: &str) -> Fallible<(Secret, Secret)> {
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    let old = lines
        .next()
        .filter(|l| !l.is_empty())
        .ok_or("standard input holds no current password (the first line)")?;
    let new = lines
        .next()
        .filter(|l| !l.is_empty())
        .ok_or("standard input holds no new password (the second line)")?;
    Ok((
        Zeroizing::new(old.to_owned()),
        Zeroizing::new(new.to_owned()),
    ))
}

/// The new password: from `file`, else `LTR_WALLET_NEW_PASSWORD`, else asked twice.
fn new_password(file: Option<&Path>) -> Fallible<Secret> {
    let pw = if let Some(path) = file {
        let raw = Zeroizing::new(
            std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?,
        );
        Zeroizing::new(first_line(&raw).unwrap_or("").to_owned())
    } else if let Ok(v) = std::env::var("LTR_WALLET_NEW_PASSWORD") {
        Zeroizing::new(v)
    } else if may_prompt(
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
        std::io::IsTerminal::is_terminal(&std::io::stderr()),
    ) {
        let first = prompt_hidden("New wallet password: ")?;
        if *prompt_hidden("Type it again: ")? != *first {
            return Err("the two passwords are different".into());
        }
        first
    } else {
        return Err(
            "no terminal to ask for the new password on: set LTR_WALLET_NEW_PASSWORD, pass \
             --new-password-file, or give both on standard input with --stdin"
                .into(),
        );
    };
    if pw.is_empty() {
        return Err("the new password is empty".into());
    }
    Ok(pw)
}

/// `changepassword`: both passwords read, never arguments (review finding L2).
fn change_password(
    args: &Args,
    net: Network,
    new_file: Option<&Path>,
    from_stdin: bool,
    offline: bool,
    connect: &Connect,
) -> Fallible<Option<String>> {
    let (old, new) = if from_stdin {
        passwords_from(&Zeroizing::new(stdin_text()?))?
    } else {
        (password(args)?, new_password(new_file)?)
    };
    ltr_wallet::check_new_password(&new).map_err(|e| e.to_string())?;
    if offline {
        let mut w = open(args, &walletdir(args)?, net)?;
        w.change_password(&old, &new).map_err(|e| e.to_string())?;
        return Ok(Some("The wallet password is changed.".into()));
    }
    service(
        args,
        connect,
        "changepassword",
        &serde_json::json!({ "old": old.as_str(), "new": new.as_str() }),
    )
    .map_err(|e| error_text(&e))?;
    Ok(Some(
        "The wallet password is changed; every web wallet session has ended.".into(),
    ))
}

/// Where the password comes from when no file or variable gives it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// An existing wallet's password: asked once.
    Existing,
    /// A new wallet's password: asked twice, and both must match.
    New,
}

fn password(args: &Args) -> Fallible<Secret> {
    password_for(args, Ask::Existing)
}

/// Whether to ask for the password on the terminal when no file or variable gives it: someone is
/// at a terminal when standard input or standard error is one. Standard input alone is not
/// enough to go by: `restore < words.txt` reads the words from a file while the user watches the
/// terminal, and the prompt reads `/dev/tty`, not standard input. With both redirected (a script,
/// a test harness) it never waits on a prompt nobody sees.
fn may_prompt(stdin_is_terminal: bool, stderr_is_terminal: bool) -> bool {
    stdin_is_terminal || stderr_is_terminal
}

/// The password from `--password-file`, else `LTR_WALLET_PASSWORD`, else (see [`may_prompt`]) a
/// prompt on the terminal with echo off. Never from an argument.
fn password_for(args: &Args, ask: Ask) -> Fallible<Secret> {
    let pw = if let Some(path) = &args.password_file {
        let raw = Zeroizing::new(
            std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?,
        );
        Zeroizing::new(raw.trim_end_matches(['\r', '\n']).to_owned())
    } else if let Ok(v) = std::env::var("LTR_WALLET_PASSWORD") {
        Zeroizing::new(v)
    } else if may_prompt(
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
        std::io::IsTerminal::is_terminal(&std::io::stderr()),
    ) {
        let first = prompt_hidden("Wallet password: ")?;
        if ask == Ask::New && *prompt_hidden("Type it again: ")? != *first {
            return Err("the two passwords are different".into());
        }
        first
    } else {
        return Err(
            "no terminal to ask for the password on (neither standard input nor standard error is one): set LTR_WALLET_PASSWORD or pass --password-file"
                .into(),
        );
    };
    if pw.is_empty() {
        return Err("the wallet password is empty".into());
    }
    // A new wallet's password meets the floor before anything else is asked for (the words).
    if ask == Ask::New {
        ltr_wallet::check_new_password(&pw).map_err(|e| e.to_string())?;
    }
    Ok(pw)
}

/// Terminal echo off until dropped (also when reading fails). A signal that kills the process at
/// the prompt (Ctrl-C) skips the drop: the shell then restores the terminal, as bash and zsh do,
/// or `stty sane` does.
#[cfg(unix)]
struct EchoOff<'a> {
    tty: &'a std::fs::File,
    saved: rustix::termios::Termios,
}

#[cfg(unix)]
impl<'a> EchoOff<'a> {
    fn new(tty: &'a std::fs::File) -> Fallible<Self> {
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
        let saved =
            tcgetattr(tty).map_err(|e| format!("cannot read the terminal's settings: {e}"))?;
        let mut quiet = saved.clone();
        quiet.local_modes.remove(LocalModes::ECHO);
        // The Enter key still moves to the next line.
        quiet.local_modes.insert(LocalModes::ECHONL);
        tcsetattr(tty, OptionalActions::Flush, &quiet)
            .map_err(|e| format!("cannot turn the terminal's echo off: {e}"))?;
        Ok(Self { tty, saved })
    }
}

#[cfg(unix)]
impl Drop for EchoOff<'_> {
    fn drop(&mut self) {
        let _ = rustix::termios::tcsetattr(
            self.tty,
            rustix::termios::OptionalActions::Now,
            &self.saved,
        );
    }
}

/// Ask on the terminal (`/dev/tty`) with echo off; one line, its line end removed.
#[cfg(unix)]
fn prompt_hidden(prompt: &str) -> Fallible<Secret> {
    use std::io::{Read, Write};
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|e| format!("no terminal to ask for the password on: {e}"))?;
    (&tty)
        .write_all(prompt.as_bytes())
        .map_err(|e| e.to_string())?;
    let echo = EchoOff::new(&tty)?;
    // Byte by byte into memory that is wiped, so no buffer keeps a copy.
    let mut line = Zeroizing::new(Vec::new());
    let mut byte = [0u8; 1];
    loop {
        match (&tty).read(&mut byte) {
            Ok(0) => break,
            Ok(_) if byte == *b"\n" => break,
            Ok(_) => {
                let [b] = byte;
                line.push(b);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("cannot read the password: {e}")),
        }
    }
    drop(echo);
    while line.last() == Some(&b'\r') {
        line.pop();
    }
    let text = std::str::from_utf8(&line).map_err(|_| "the password is not UTF-8")?;
    Ok(Zeroizing::new(text.to_owned()))
}

/// Ask on the console (`CONIN$`, not standard input) with echo off; one line, its line end
/// removed.
#[cfg(windows)]
fn prompt_hidden(prompt: &str) -> Fallible<Secret> {
    ltr_windows::console::read_line(prompt, false)
        .map_err(|e| format!("no console to ask for the password on: {e}"))
}

fn stdin_text() -> Fallible<String> {
    let mut s = String::new();
    std::io::stdin()
        .read_to_string(&mut s)
        .map_err(|e| format!("cannot read standard input: {e}"))?;
    Ok(s)
}

/// The sheets in `text`: one per line, blank lines skipped (SPEC [WAL-16]).
fn sheet_lines(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

/// `split-words`: the wallet's recovery words as sheets, from the running service. The sheets go
/// to standard output, one per line; what they are, to standard error.
fn split_words(
    args: &Args,
    threshold: u8,
    count: u8,
    connect: &Connect,
) -> Fallible<Option<String>> {
    let pw = password(args)?;
    let v = service(
        args,
        connect,
        "splitrecoverywords",
        &serde_json::json!({ "password": pw.as_str(), "threshold": threshold, "count": count }),
    )
    .map_err(|e| error_text(&e))?;
    let sheets: Vec<&str> = v
        .get("sheets")
        .and_then(Value::as_array)
        .ok_or("the wallet service sent no sheets")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    eprintln!(
        "Your split recovery words: any {threshold} of these {count} sheets restore this wallet, \
         fewer reveal nothing of it. Write each sheet down on its own, keep them offline and in \
         different places, and check them (check-sheets) before you rely on them."
    );
    if v.get("has_passphrase") == Some(&Value::Bool(true)) {
        eprintln!(
            "This wallet also has a recovery passphrase: it is not on the sheets, keep it too."
        );
    }
    for (i, sheet) in sheets.iter().enumerate() {
        eprintln!("Sheet {} of {count}:", i + 1);
        println!("{sheet}");
    }
    Ok(None)
}

/// The highest SLIP-39 iteration exponent the command line reads: the usual limit, or with
/// `--allow-slow-sheets` any the format holds (SPEC [WAL-16]).
fn sheet_exponent(allow_slow: bool) -> u8 {
    if allow_slow {
        ltr_wallet::split::ANY_ITERATION_EXPONENT
    } else {
        ltr_wallet::split::MAX_ITERATION_EXPONENT
    }
}

/// `check-sheets`: whether sheets from standard input restore the running wallet (`testrestore`
/// with sheets). With `allow_slow`, the sheets are combined here (the service reads only sets
/// within the usual limit) and the words they give are checked.
fn check_sheets(args: &Args, allow_slow: bool, connect: &Connect) -> Fallible<Option<String>> {
    let text = Zeroizing::new(stdin_text()?);
    let passphrase = Zeroizing::new(std::env::var("LTR_WALLET_PASSPHRASE").unwrap_or_default());
    let lines = sheet_lines(&text);
    let params = if allow_slow {
        let m = ltr_wallet::split::mnemonic_from_sheets_up_to(&lines, sheet_exponent(true))
            .map_err(|e| e.to_string())?;
        serde_json::json!({ "words": m.phrase(), "passphrase": passphrase.as_str() })
    } else {
        serde_json::json!({ "shares": lines, "passphrase": passphrase.as_str() })
    };
    let v = service(args, connect, "testrestore", &params).map_err(|e| error_text(&e))?;
    Ok(Some(pretty(&v)))
}

fn pslt_arg(s: &str) -> Fallible<Pslt> {
    let text = if s == "-" {
        stdin_text()?
    } else {
        s.to_owned()
    };
    Pslt::from_base64(text.trim()).map_err(|e| e.to_string())
}

/// A shared wallet's setup file (`exportmultisigsetup`): its threshold, every cosigner's keys in
/// setup order and its fingerprint, which the keys must give.
struct SetupFile {
    threshold: u8,
    bundles: Vec<Vec<ltr_wallet::WatchKey>>,
    id: String,
}

fn read_setup_file(text: &str, net: Network) -> Fallible<SetupFile> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not a setup file: {e}"))?;
    let field = |name: &str| v.get(name).unwrap_or(&Value::Null);
    if field("format") != "lataris-multisig-setup" || field("version") != 1 {
        return Err("not a setup file of version 1 (lataris-multisig-setup)".into());
    }
    if field("network") != net.name() {
        return Err(format!(
            "this setup file is for the network {}, not {}",
            field("network"),
            net.name()
        ));
    }
    let threshold = field("threshold")
        .as_u64()
        .and_then(|t| u8::try_from(t).ok())
        .ok_or("the setup file names no threshold")?;
    let bundles = field("cosigners")
        .as_array()
        .ok_or("the setup file lists no cosigners")?
        .iter()
        .map(|c| parse_watch_keys(c, net).map_err(|e| e.to_string()))
        .collect::<Fallible<Vec<_>>>()?;
    let id = ltr_wallet::MultisigSetup::new(threshold, &bundles, net)
        .map_err(|e| e.to_string())?
        .id();
    if field("setup_id").as_str() != Some(id.as_str()) {
        return Err(format!(
            "the keys in the setup file give the fingerprint {id}, not the one it names ({})",
            field("setup_id")
        ));
    }
    Ok(SetupFile {
        threshold,
        bundles,
        id,
    })
}

/// `create-multisig --setup`: a cosigner's shared wallet again, from its setup file and its words
/// (standard input), as a restore ([WAL-8]).
fn restore_multisig(args: &Args, net: Network, file: &Path) -> Fallible<Option<String>> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let setup = read_setup_file(&text, net).map_err(|e| format!("{}: {e}", file.display()))?;
    let pw = password_for(args, Ask::New)?;
    let words = Zeroizing::new(stdin_text()?);
    let m = Mnemonic::parse(words.trim()).map_err(|e| e.to_string())?;
    let passphrase = std::env::var("LTR_WALLET_PASSPHRASE").unwrap_or_default();
    let dir = walletdir(args)?;
    let mut w = Wallet::create_multisig_as(
        &dir,
        net,
        setup.threshold,
        &setup.bundles,
        Some((&pw, &m, &passphrase)),
        0,
        WalletOptions::default(),
        ltr_wallet::wallet::MultisigWords::Restored,
    )
    .map_err(|e| e.to_string())?;
    w.record_setup_saved().map_err(|e| e.to_string())?;
    eprintln!(
        "Restored cosigner {} of a {}-of-{} shared wallet into {}. Its fingerprint is {}: compare \
         all 40 digits with the other cosigners' before you use it. It scans from block 0 when \
         ltr-walletd runs it, and hands out no address until that scan is done.",
        w.own_slot().map_or(0, |s| s + 1),
        setup.threshold,
        setup.bundles.len(),
        dir.display(),
        setup.id
    );
    Ok(None)
}

/// `create-multisig`: this cosigner's multisig wallet ([WAL-7]).
fn create_multisig(
    args: &Args,
    net: Network,
    threshold: u8,
    cosigners: &[PathBuf],
) -> Fallible<Option<String>> {
    let bundles = cosigners
        .iter()
        .map(|path| {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let v: Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            parse_watch_keys(&v, net).map_err(|e| format!("{}: {e}", path.display()))
        })
        .collect::<Fallible<Vec<_>>>()?;
    let pw = password_for(args, Ask::New)?;
    let m = Mnemonic::parse(stdin_text()?.trim()).map_err(|e| e.to_string())?;
    let passphrase = std::env::var("LTR_WALLET_PASSPHRASE").unwrap_or_default();
    let dir = walletdir(args)?;
    let w = Wallet::create_multisig(
        &dir,
        net,
        threshold,
        &bundles,
        Some((&pw, &m, &passphrase)),
        0,
        WalletOptions::default(),
    )
    .map_err(|e| e.to_string())?;
    eprintln!(
        "Created a {threshold}-of-{} multisig wallet in {}; this is cosigner {}.",
        bundles.len(),
        dir.display(),
        w.own_slot().map_or(0, |s| s + 1)
    );
    Ok(None)
}

/// `combine`: merge the signatures of copies of one PSLT.
fn combine(pslts: &[String]) -> Fallible<Option<String>> {
    let mut all = pslts.iter().map(|t| pslt_arg(t));
    let mut f = all.next().ok_or("no PSLT")??;
    for g in all {
        f.combine(&g?).map_err(|e| e.to_string())?;
    }
    if !f.is_complete() {
        eprintln!("Not every input has all its signatures yet.");
    }
    Ok(Some(f.to_base64()))
}

/// `export-watch`: a watch-key bundle ([WAL-6]), or with `multisig` this wallet's multisig keys
/// ([WAL-7]).
fn export_watch(
    args: &Args,
    net: Network,
    count: u32,
    start: Option<u32>,
    multisig: bool,
) -> Fallible<Option<String>> {
    let mut w = open(args, &walletdir(args)?, net)?;
    let export = |w: &mut Wallet| match (start, multisig) {
        (s, true) => w.export_multisig_keys(s.unwrap_or(0), count),
        (Some(s), false) => w.export_watch_keys_range(s, count),
        (None, false) => w.export_watch_keys_ahead(count),
    };
    let keys = match export(&mut w) {
        Err(WalletError::Locked) => {
            w.unlock(&password(args)?, None)
                .map_err(|e| e.to_string())?;
            export(&mut w)
        }
        other => other,
    }
    .map_err(|e| e.to_string())?;
    Ok(Some(pretty(&watch_bundle_json(net, &keys))))
}

fn open(args: &Args, dir: &Path, network: Network) -> Fallible<Wallet> {
    let options = WalletOptions {
        allow_weak_kdf: args.allow_weak_kdf,
        ..WalletOptions::default()
    };
    Wallet::open(dir, network, options).map_err(|e| {
        format!(
            "cannot open the wallet in {}: {e} (if ltr-walletd is running on it, use `call` instead)",
            dir.display()
        )
    })
}

/// The wallet in the wallet directory, with an encrypted database ([WAL-13]) opened with the
/// password: sealed, it holds none of its addresses.
fn open_readable(args: &Args, net: Network) -> Fallible<Wallet> {
    let mut w = open(args, &walletdir(args)?, net)?;
    if w.is_db_sealed() {
        w.unlock(&password(args)?, None)
            .map_err(|e| e.to_string())?;
    }
    Ok(w)
}

/// `f`, and if it needs the wallet's keys, the password and `f` again.
fn with_keys<T>(
    args: &Args,
    w: &mut Wallet,
    f: impl Fn(&mut Wallet) -> Result<T, WalletError>,
) -> Fallible<T> {
    let result = match f(w) {
        Err(WalletError::Locked) => {
            w.unlock(&password(args)?, None)
                .map_err(|e| e.to_string())?;
            f(w)
        }
        other => other,
    };
    w.lock();
    result.map_err(|e| e.to_string())
}

fn chain_name(chain: KeyChain) -> &'static str {
    match chain {
        KeyChain::Receive => "receive",
        KeyChain::Change => "change",
    }
}

/// What a wallet is, for comparing with the coordinator's `getwalletinfo`.
fn wallet_json(w: &Wallet) -> Value {
    serde_json::json!({
        "network": w.network().name(),
        "kind": match w.kind() {
            WalletKind::Hd => "hd",
            WalletKind::WatchOnly => "watchonly",
            WalletKind::Multisig => "multisig",
        },
        "multisig": w.multisig().map(|s| serde_json::json!({
            "threshold": s.threshold,
            "cosigners": s.n(),
            "setup_id": s.id(),
            "own_slot": w.own_slot(),
        })),
    })
}

/// `addresses`: the wallet's addresses at an index range, offline.
fn addresses(
    args: &Args,
    net: Network,
    start: u32,
    count: u32,
    change: bool,
) -> Fallible<Option<String>> {
    let chain = if change {
        KeyChain::Change
    } else {
        KeyChain::Receive
    };
    let mut w = open_readable(args, net)?;
    // Before `with_keys` locks it again: an encrypted database then hides the setup.
    let mut v = wallet_json(&w);
    let list = with_keys(args, &mut w, |w| w.addresses(chain, start, count))?;
    if let Some(map) = v.as_object_mut() {
        map.insert("chain".into(), Value::from(chain_name(chain)));
        map.insert(
            "addresses".into(),
            list.iter()
                .map(|(index, a)| serde_json::json!({ "index": index, "address": a.to_string() }))
                .collect(),
        );
    }
    Ok(Some(pretty(&v)))
}

/// `check-address`: whether `address` is one this wallet hands out, offline, at `index` or among
/// the first `search` indices. Not one: an error (exit status 1) saying why.
fn check_address(
    args: &Args,
    net: Network,
    address: &str,
    search: u32,
    index: Option<u32>,
) -> Fallible<Option<String>> {
    let a: ltr_primitives::Address = address
        .trim()
        .parse()
        .map_err(|e| format!("not an address: {e}"))?;
    if a.network() != net {
        return Err(format!(
            "not this wallet's: {address} is a {} address, and this wallet is on {}",
            a.network().name(),
            net.name()
        ));
    }
    let mut w = open_readable(args, net)?;
    // Before `with_keys` locks it again: an encrypted database then hides the setup.
    let mut v = wallet_json(&w);
    let what = match w.multisig() {
        Some(s) => format!("{}-of-{} multisig setup {}", s.threshold, s.n(), s.id()),
        None => "wallet".to_owned(),
    };
    // How far a search can reach on each chain: a multisig or watch-only wallet only as far as
    // it holds keys (read before `with_keys` locks an encrypted database again).
    let held: Option<[u32; 2]> = if let Some(s) = w.multisig() {
        Some([
            s.available(KeyChain::Receive),
            s.available(KeyChain::Change),
        ])
    } else if w.kind() == WalletKind::WatchOnly {
        Some(w.info().pool)
    } else {
        None
    };
    let found: Option<KeyPath> = match index {
        Some(at) => with_keys(args, &mut w, |w| w.address_at(&a, at))?,
        None => with_keys(args, &mut w, |w| w.locate_address(&a, search))?,
    };
    let Some(path) = found else {
        return Err(match (index, held) {
            (Some(at), _) => format!(
                "not this wallet's: {a} is not the receive or change address at index {at} of \
                 this {what} (another wallet, another setup or cosigner order, or another index)"
            ),
            (None, Some([receive, change])) if receive < search || change < search => format!(
                "not this wallet's as far as it holds keys: {a} is not among its first {} \
                 receive and {} change addresses, which is all this {what} has keys for (add \
                 more keys to look further: importmultisigkeys or importwatchkeys, or on an \
                 offline signer a new create-multisig with the larger bundles); or another \
                 wallet, another setup or cosigner order",
                receive.min(search),
                change.min(search)
            ),
            (None, _) => format!(
                "not this wallet's: {a} is not among the first {search} receive and change \
                 addresses of this {what} (another wallet, another setup or cosigner order, or \
                 further on: check it at the index the service reported with --index, or search \
                 further with --search)"
            ),
        });
    };
    if let Some(map) = v.as_object_mut() {
        map.insert("mine".into(), Value::Bool(true));
        map.insert("address".into(), Value::from(a.to_string()));
        map.insert("chain".into(), Value::from(chain_name(path.chain)));
        map.insert("index".into(), Value::from(path.index));
        map.insert("path".into(), Value::from(path.to_string()));
    }
    Ok(Some(pretty(&v)))
}

/// `rescan [--gap N]`: through the service; a locked wallet is unlocked first for the scan.
fn rescan(args: &Args, gap: Option<u32>, connect: &Connect) -> Fallible<Option<String>> {
    let params = match gap {
        Some(g) => serde_json::json!({ "gap": g }),
        None => serde_json::json!({}),
    };
    let v = match service(args, connect, "rescan", &params) {
        Err(ClientError::Rpc { code, .. })
            if code == ltr_walletd::methods::WALLET_UNLOCK_NEEDED =>
        {
            let pw = password(args)?;
            service(
                args,
                connect,
                "unlock",
                &serde_json::json!({ "password": pw.as_str(), "timeout": 300 }),
            )
            .map_err(|e| error_text(&e))?;
            eprintln!(
                "Unlocked the wallet for 300 seconds, so the scan can derive keys past the \
                 payments it finds; it locks itself after that (or: call lock)."
            );
            service(args, connect, "rescan", &params)
        }
        other => other,
    }
    .map_err(|e| error_text(&e))?;
    eprintln!(
        "Rescanning from block {}: `call getwalletinfo` shows synced_height climbing to \
         node_height; until it gets there the wallet hands out no address. If it shows \
         gap_exceeded, unlock again: the scan then continues further.",
        v.get("rescanning_from")
            .and_then(Value::as_u64)
            .unwrap_or(0)
    );
    Ok(Some(pretty(&v)))
}

/// `sign`: show what the PSLT really pays, ask, sign.
fn sign(
    args: &Args,
    net: Network,
    pslt: &str,
    yes: bool,
    allow_high_fee: bool,
) -> Fallible<Option<String>> {
    let mut f = pslt_arg(pslt)?;
    let mut w = open(args, &walletdir(args)?, net)?;
    // An encrypted database opens sealed, with none of its addresses ([WAL-13]): reviewed like
    // that, every output would look external and the change like tampering. Unlock first.
    let unlocked = if w.is_db_sealed() {
        w.unlock(&password(args)?, None)
            .map_err(|e| e.to_string())?;
        true
    } else {
        false
    };
    let signed = review_and_sign(args, net, &mut w, &mut f, unlocked, yes, allow_high_fee);
    w.lock();
    let signed = signed?;
    eprintln!(
        "Signed {signed} input(s); {}.",
        if f.is_complete() {
            "complete"
        } else {
            "more signatures needed"
        }
    );
    Ok(Some(f.to_base64()))
}

/// The review, the question and the signature of [`sign`]; `unlocked` if the wallet already is
/// (an encrypted database, unlocked to be reviewed), else the password is asked for after the
/// question. Returns how many inputs were signed.
fn review_and_sign(
    args: &Args,
    net: Network,
    w: &mut Wallet,
    f: &mut Pslt,
    unlocked: bool,
    yes: bool,
    allow_high_fee: bool,
) -> Fallible<usize> {
    // Unlocked first, so the review shown is the one the signing applies (review round 2, N1):
    // inputs and outputs judged by keys derived from the recovery words.
    if !unlocked {
        w.unlock(&password(args)?, None)
            .map_err(|e| e.to_string())?;
    }
    let review = w.review_pslt(f);
    eprintln!(
        "Signing:\n{}",
        pretty(&pslt_json(f, net, w.naming_rules(), Some(&review)))
    );
    if let Some(why) = review.refusal(allow_high_fee) {
        return Err(format!("not signed: {why}"));
    }
    // The wallet's own figures (review finding M4): another party's coins passing through the
    // same transaction are not counted as sent.
    eprintln!(
        "This sends {} LTR of this wallet's to others, plus a fee of {} LTR.{}",
        review.sent_away,
        review.wallet_fee().unwrap_or_default(),
        if review.verified {
            ""
        } else {
            " Its own outputs are checked against its recovery words when it signs."
        }
    );
    for notice in review.notices() {
        eprintln!("Note: {notice}.");
    }
    if !yes && !confirm("Sign? [y/N] ", "pass --yes to sign without asking")? {
        return Err("not signed".into());
    }
    w.sign_pslt_with(f, allow_high_fee)
        .map_err(|e| e.to_string())
}

/// What `decode` shows of this wallet: which outputs pay it, with the witness rules it names
/// locks by ([`Wallet::naming_rules`]). An encrypted database ([WAL-13])
/// is unlocked for it when a password is at hand (and locked again); without one the outputs
/// are not matched, and the user is told, rather than every output shown as external.
fn review_for_decode(
    args: &Args,
    dir: &Path,
    net: Network,
    f: &Pslt,
) -> Fallible<Option<(WitnessRules, PsltReview)>> {
    if !Wallet::exists(dir) {
        return Ok(None);
    }
    let mut w = open(args, dir, net)?;
    if !w.is_db_sealed() {
        return Ok(Some((w.naming_rules(), w.review_pslt(f))));
    }
    let pw = match password(args) {
        Ok(pw) => pw,
        Err(why) => {
            eprintln!(
                "The wallet's database is encrypted and locked, so the outputs are not matched against it ({why})."
            );
            return Ok(None);
        }
    };
    w.unlock(&pw, None).map_err(|e| e.to_string())?;
    let shown = (w.naming_rules(), w.review_pslt(f));
    w.lock();
    Ok(Some(shown))
}

/// Ask on the terminal (not standard input, which may carry the PSLT); true for "y" or "yes".
fn confirm(prompt: &str, no_terminal: &str) -> Fallible<bool> {
    #[cfg(unix)]
    use std::io::BufRead;
    eprint!("{prompt}");
    #[cfg(unix)]
    let line = {
        let mut line = String::new();
        let tty = std::fs::File::open("/dev/tty")
            .map_err(|_| format!("no terminal to confirm on; {no_terminal}"))?;
        std::io::BufReader::new(tty)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        line
    };
    // The console, not standard input (which may carry the PSLT).
    #[cfg(windows)]
    let line = ltr_windows::console::read_line("", true)
        .map_err(|_| format!("no console to confirm on; {no_terminal}"))?;
    Ok(matches!(line.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

/// The largest answer read from the wallet service: a shared wallet's setup file
/// (`exportmultisigsetup`) of any size a wallet is likely to reach, about 3,960 bytes a key.
const MAX_ANSWER: u64 = 1 << 30;

/// A client of the service at `host:port`, with the cookie in the wallet directory.
fn client(args: &Args, host: &str, port: u16) -> Fallible<Client> {
    let url = if host.contains(':') && !host.starts_with('[') {
        format!("http://[{host}]:{port}/")
    } else {
        format!("http://{host}:{port}/")
    };
    Ok(Client::with_cookie(
        &url,
        &walletdir(args)?.join(ltr_rpc::auth::COOKIE_FILE),
        Duration::from_secs(600),
    )
    .with_max_answer(MAX_ANSWER))
}

fn call(
    args: &Args,
    host: &str,
    rpcport: Option<u16>,
    rpcwait: u64,
    method: &str,
    words: &[String],
) -> Fallible<Value> {
    let port = rpcport.unwrap_or_else(|| ltr_walletd::default_port(args.network));
    let client = client(args, host, port)?;
    // `-` reads that parameter from standard input: a watch-key bundle is megabytes, far over the
    // 128 KiB the kernel allows one command-line argument.
    if words.iter().filter(|w| *w == "-").count() > 1 {
        return Err("only one parameter can be read from standard input".into());
    }
    let params: Vec<Value> = words
        .iter()
        .map(|w| {
            if w == "-" {
                Ok(param(stdin_text()?.trim()))
            } else {
                Ok(param(w))
            }
        })
        .collect::<Fallible<_>>()?;
    let deadline = Instant::now() + Duration::from_secs(rpcwait);
    loop {
        match client.call(method, &params) {
            Ok(v) => return Ok(v),
            Err(ClientError::Connection(_)) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(ClientError::Rpc { code, message }) => {
                return Err(format!("error code: {code}\nerror message:\n{message}"));
            }
            Err(ClientError::Connection(m)) => return Err(m),
        }
    }
}

/// `invoice pay-link`: a signed link, made here from the pay key (no service is asked).
fn pay_link(args: &Args, cmd: &InvoiceCommand) -> Fallible<Option<String>> {
    use ltr_walletd::pay::{self, link};
    let InvoiceCommand::PayLink {
        base_url,
        amount,
        reference,
        expires_in,
        expires,
        text,
        key_file,
    } = cmd
    else {
        return Ok(None);
    };
    let key_file = match key_file {
        Some(p) => p.clone(),
        None => walletdir(args)?.join(pay::KEY_FILE),
    };
    let key = pay::read_key(&key_file)?;
    let base = pay::PayConfig::new(base_url)
        .map_err(|_| {
            format!(
                "--base-url {base_url:?} must be the pay listener's public URL: http or https, scheme and host only"
            )
        })?
        .public_url;
    let units = amount
        .parse::<ltr_primitives::Amount>()
        .map_err(|e| format!("--amount {amount:?}: {e}"))?
        .units();
    let now = ltr_wallet::wallet::now();
    let l = link::Link {
        units,
        reference: reference.clone(),
        expires: expires.unwrap_or_else(|| now.saturating_add(*expires_in)),
        text: text.clone(),
    };
    let query = link::query(&key, &l);
    link::verify(&key, &query, now).map_err(|e| e.to_string())?;
    Ok(Some(format!("{base}{}?{query}", link::PATH)))
}

/// `invoice new|show|list`: through the running service.
fn invoice(args: &Args, cmd: &InvoiceCommand) -> Fallible<Option<String>> {
    let (connect, method, params) = match cmd {
        InvoiceCommand::PayLink { .. } => return pay_link(args, cmd),
        InvoiceCommand::New {
            amount,
            label,
            message,
            expires_in,
            connect,
        } => {
            let mut p = serde_json::json!({ "amount": amount });
            if let Some(map) = p.as_object_mut() {
                if let Some(l) = label {
                    map.insert("label".into(), Value::from(l.as_str()));
                }
                if let Some(m) = message {
                    map.insert("message".into(), Value::from(m.as_str()));
                }
                if let Some(e) = expires_in {
                    map.insert("expires_in".into(), Value::from(*e));
                }
            }
            (connect, "createinvoice", p)
        }
        InvoiceCommand::Show { id, connect } => {
            (connect, "getinvoice", serde_json::json!({ "id": id }))
        }
        InvoiceCommand::List { connect } => (connect, "listinvoices", serde_json::json!([])),
        InvoiceCommand::Webhooks { connect } => (connect, "getwebhookinfo", serde_json::json!([])),
        InvoiceCommand::WebhookSecret { connect } => {
            let v = service(args, connect, "getwebhooksecret", &serde_json::json!([]))
                .map_err(|e| error_text(&e))?;
            return v
                .get("secret")
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()))
                .ok_or_else(|| "the service gave no secret".to_owned());
        }
    };
    let v = service(args, connect, method, &params).map_err(|e| error_text(&e))?;
    Ok(Some(pretty(&v)))
}

/// Call `method` of the running service with named `params`.
fn service(
    args: &Args,
    connect: &Connect,
    method: &str,
    params: &Value,
) -> Result<Value, ClientError> {
    let port = connect
        .rpcport
        .unwrap_or_else(|| ltr_walletd::default_port(args.network));
    client(args, &connect.rpcconnect, port)
        .map_err(ClientError::Connection)?
        .request(method, params)
}

fn error_text(e: &ClientError) -> String {
    match e {
        ClientError::Rpc { code, message } => {
            format!("error code: {code}\nerror message:\n{message}")
        }
        ClientError::Connection(m) => m.clone(),
    }
}

/// `send`: through the service; an uneconomic output is sent only once confirmed.
fn send(args: &Args, a: &SendArgs) -> Fallible<Option<String>> {
    let connect = &a.connect;
    let mut p = serde_json::json!({ "address": a.address, "amount": a.amount });
    if let Some(map) = p.as_object_mut() {
        if let Some(r) = a.fee_rate {
            map.insert("fee_rate".into(), Value::from(r));
        }
        if !a.coins.is_empty() {
            map.insert("inputs".into(), Value::from(a.coins.clone()));
            map.insert("add_inputs".into(), Value::from(a.add_coins));
        }
        if let Some(r) = a.max_fee_rate {
            map.insert("max_fee_rate".into(), Value::from(r));
        }
        if let Some(f) = &a.max_fee {
            map.insert("max_fee".into(), Value::from(f.as_str()));
        }
        if a.allow_high_fee {
            map.insert("allow_high_fee".into(), Value::from(true));
        }
        if a.allow_uneconomic {
            map.insert("allow_uneconomic".into(), Value::from(true));
        }
    }
    let v = match service(args, connect, "send", &p) {
        Err(ClientError::Rpc { code, message })
            if code == ltr_walletd::methods::WALLET_UNECONOMIC_OUTPUT =>
        {
            eprintln!("Warning: {message}");
            if !confirm(
                "Send it anyway? [y/N] ",
                "pass --allow-uneconomic to send it without asking",
            )? {
                return Err("not sent".into());
            }
            if let Some(map) = p.as_object_mut() {
                map.insert("allow_uneconomic".into(), Value::from(true));
            }
            service(args, connect, "send", &p)
        }
        other => other,
    }
    .map_err(|e| error_text(&e))?;
    Ok(Some(pretty(&v)))
}

/// `stamp`: the file's digest here, the transaction through the service (`sendstamp`).
fn stamp(args: &Args, a: &StampArgs) -> Fallible<Option<String>> {
    let digest = ltr_walletd::stamp::digest_file(&a.file)?;
    let request_id = a
        .request_id
        .clone()
        .unwrap_or_else(|| ltr_walletd::stamp::default_request_id(&digest));
    let mut p = serde_json::json!({ "digest": digest.to_string(), "request_id": request_id });
    if let Some(map) = p.as_object_mut() {
        if let Some(r) = a.fee_rate {
            map.insert("fee_rate".into(), Value::from(r));
        }
        if !a.coins.is_empty() {
            map.insert("inputs".into(), Value::from(a.coins.clone()));
            map.insert("add_inputs".into(), Value::from(a.add_coins));
        }
        if let Some(r) = a.max_fee_rate {
            map.insert("max_fee_rate".into(), Value::from(r));
        }
        if let Some(f) = &a.max_fee {
            map.insert("max_fee".into(), Value::from(f.as_str()));
        }
        if a.allow_high_fee {
            map.insert("allow_high_fee".into(), Value::from(true));
        }
    }
    let v = match service(args, &a.connect, "sendstamp", &p) {
        // The automatic request_id names this file: the same file with other options.
        Err(ClientError::Rpc { code, message })
            if a.request_id.is_none()
                && code == ltr_rpc::error::INVALID_PARAMETER
                && message.contains("was already used for another payment") =>
        {
            return Err(format!(
                "this file was already stamped from this wallet with other options, so nothing \
                 was sent ({message}). To stamp it again, add --request-id with a new name."
            ));
        }
        other => other.map_err(|e| error_text(&e))?,
    };
    let txid = v.get("txid").and_then(Value::as_str).unwrap_or("?");
    let fee = v.get("fee").and_then(Value::as_str).unwrap_or("?");
    if v.get("repeated") == Some(&Value::Bool(true)) {
        // The first transaction again. Unless it is in a block, the service handed it to the node
        // again; a node that refused it (replaced, cancelled, conflicted, evicted) is
        // `broadcast_error`, and then the file may not be stamped at all.
        let refused = v.get("broadcast_error").and_then(Value::as_str);
        if refused.is_some() || v.get("status").is_none() {
            println!("{}", pretty(&v));
            return Err(format!(
                "this file was stamped before from this wallet ({txid}), but that transaction is \
                 not in a block and could not be sent again: {}. The file may not be stamped. To \
                 stamp it again, add --request-id with a new name.",
                refused.unwrap_or("the wallet has no record of it")
            ));
        }
        eprintln!("This file was already stamped from this wallet: {txid} (nothing new was sent).");
    } else {
        eprintln!("Stamped {}: {txid}, fee {fee} LTR.", a.file.display());
    }
    Ok(Some(pretty(&v)))
}

/// `verify-stamp`'s exit status when the stamp is not found (or has fewer confirmations than
/// asked for); every error, when the check could not be done, is [`VERIFY_ERROR`].
const VERIFY_NOT_FOUND: u8 = 1;
/// `verify-stamp`'s exit status when the check could not be done.
const VERIFY_ERROR: u8 = 2;

/// `verify-stamp` run from `main`, with its own exit statuses: 0 found, 1 not found, 2 the check
/// could not be done (docs/WALLET.md, "File stamps").
fn verify_stamp_main(args: &Args, a: &VerifyStampArgs) -> ExitCode {
    match verify_stamp(args, a) {
        Ok(Some(out)) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::from(VERIFY_NOT_FOUND),
        Err(e) => {
            eprintln!("ltr-wallet-cli: {e}");
            ExitCode::from(VERIFY_ERROR)
        }
    }
}

/// `verify-stamp`: the file's digest here, looked up on a node or an explorer. `Ok(Some)`: the
/// report of a stamp found (with enough confirmations); `Ok(None)`: not found, already printed.
fn verify_stamp(args: &Args, a: &VerifyStampArgs) -> Fallible<Option<String>> {
    use ltr_walletd::stamp::{report, report_json, verify_by_explorer, verify_by_node};
    let digest = ltr_walletd::stamp::digest_file(&a.file)?;
    let txid = a
        .txid
        .as_deref()
        .map(|t| {
            t.parse::<ltr_primitives::Txid>()
                .map_err(|_| "--txid must be 64 hex characters".to_owned())
        })
        .transpose()?;
    let found = if let Some(url) = &a.explorer {
        let http = ltr_swap::http::UreqHttp::new(true);
        verify_by_explorer(http.as_ref(), url, &digest, txid.as_ref())?
    } else {
        let txid = txid.ok_or(
            "a node finds a transaction only by its id: give --txid (printed by stamp), or ask \
             an explorer with --explorer",
        )?;
        let net = args.network;
        let url = a
            .node_url
            .clone()
            .unwrap_or_else(|| format!("http://127.0.0.1:{}/", net.default_rpc_port()));
        let cookie = match &a.node_cookie {
            Some(c) => c.clone(),
            None => node_dir(args)?.join(ltr_rpc::auth::COOKIE_FILE),
        };
        let node = Client::with_cookie(&url, &cookie, Duration::from_secs(60));
        verify_by_node(&node, &digest, &txid, a.blockhash.as_deref())?
            .into_iter()
            .collect()
    };
    let min = a.min_confirmations;
    let (text, ok) = if a.json {
        let ok = ltr_walletd::stamp::enough(&found, min);
        (pretty(&report_json(&digest, &found, min)), ok)
    } else {
        report(&digest, &found, min)
    };
    if ok {
        Ok(Some(text))
    } else {
        println!("{text}");
        Ok(None)
    }
}

/// The node's directory of this network: `<datadir>/<network>`.
fn node_dir(args: &Args) -> Fallible<PathBuf> {
    #[cfg(unix)]
    let base = args
        .datadir
        .clone()
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".lataris")))
        .ok_or("no --node-cookie or --datadir given and HOME is not set")?;
    #[cfg(windows)]
    let base = args
        .datadir
        .clone()
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Lataris")))
        .ok_or("no --node-cookie or --datadir given and LOCALAPPDATA is not set")?;
    Ok(base.join(args.network.name()))
}

/// `coins list|freeze|unfreeze`.
fn coins(args: &Args, cmd: &CoinsCommand) -> Fallible<Option<String>> {
    let (connect, method, params) = match cmd {
        CoinsCommand::List { connect } => (connect, "listunspent", serde_json::json!({})),
        CoinsCommand::Freeze { coins, connect } => (
            connect,
            "freezecoins",
            serde_json::json!({ "coins": coins }),
        ),
        CoinsCommand::Unfreeze { coins, connect } => (
            connect,
            "unfreezecoins",
            serde_json::json!({ "coins": coins }),
        ),
    };
    let v = service(args, connect, method, &params).map_err(|e| error_text(&e))?;
    Ok(Some(pretty(&v)))
}

/// `labels set|export|import`.
fn labels(args: &Args, cmd: &LabelsCommand) -> Fallible<Option<String>> {
    match cmd {
        LabelsCommand::Set {
            reference,
            label,
            connect,
        } => {
            let p = serde_json::json!({ "ref": reference, "label": label });
            service(args, connect, "setlabel", &p).map_err(|e| error_text(&e))?;
            Ok(None)
        }
        LabelsCommand::Export { connect } => {
            let v = service(args, connect, "exportlabels", &serde_json::json!({}))
                .map_err(|e| error_text(&e))?;
            // JSON Lines already end in a newline.
            Ok(v.as_str()
                .map(|s| s.trim_end_matches('\n').to_owned())
                .filter(|s| !s.is_empty()))
        }
        LabelsCommand::Import {
            file,
            include_contacts,
            connect,
        } => {
            let text = if file == "-" {
                stdin_text()?
            } else {
                let meta = std::fs::metadata(file).map_err(|e| format!("{file}: {e}"))?;
                if meta.len() > ltr_wallet::labels::MAX_LABEL_FILE as u64 {
                    return Err(format!(
                        "{file}: larger than {} bytes",
                        ltr_wallet::labels::MAX_LABEL_FILE
                    ));
                }
                std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?
            };
            let v = service(
                args,
                connect,
                "importlabels",
                &serde_json::json!({ "jsonl": text, "include_contacts": include_contacts }),
            )
            .map_err(|e| error_text(&e))?;
            Ok(Some(pretty(&v)))
        }
    }
}

/// `frames encode|decode` ([WAL-10]), offline.
fn frames(cmd: &FramesCommand) -> Fallible<Option<String>> {
    match cmd {
        FramesCommand::Encode { pslt, frame_bytes } => {
            let f = pslt_arg(pslt)?;
            let list =
                ltr_wallet::frames::pslt_frames(&f, *frame_bytes).map_err(|e| e.to_string())?;
            Ok(Some(list.join("\n")))
        }
        FramesCommand::Decode => {
            let text = stdin_text()?;
            let f = ltr_wallet::frames::pslt_from_frames(
                text.lines().map(str::trim).filter(|l| !l.is_empty()),
            )
            .map_err(|e| e.to_string())?;
            Ok(Some(f.to_base64()))
        }
    }
}

/// Call `method` of the running service without parameters and print its answer.
fn ask(args: &Args, connect: &Connect, method: &str) -> Fallible<Option<String>> {
    let v = service(args, connect, method, &serde_json::json!({})).map_err(|e| error_text(&e))?;
    Ok(Some(pretty(&v)))
}

/// A message argument: itself, or with `-` all of standard input, unchanged (every byte is
/// signed).
fn message_arg(m: &str) -> Fallible<String> {
    if m == "-" {
        stdin_text()
    } else {
        Ok(m.to_owned())
    }
}

/// `message sign|verify` ([WAL-11]).
fn message(args: &Args, cmd: &MessageCommand) -> Fallible<Option<String>> {
    match cmd {
        MessageCommand::Sign {
            address,
            message,
            connect,
        } => {
            let text = message_arg(message)?;
            let p = serde_json::json!({ "address": address, "message": text });
            let v = service(args, connect, "signmessage", &p).map_err(|e| error_text(&e))?;
            v.as_str()
                .map(|s| Some(s.to_owned()))
                .ok_or_else(|| "the service gave no signature".to_owned())
        }
        MessageCommand::Verify {
            address,
            signature,
            message,
        } => {
            let text = message_arg(message)?;
            let sig = if signature == "-" {
                return Err("read the message, not the signature, from standard input".into());
            } else {
                signature
            };
            if ltr_wallet::verify_message(args.network, address, &text, sig)
                .map_err(|e| e.to_string())?
            {
                Ok(Some(format!(
                    "valid: the key of {address} signed this message ({} bytes) on {}",
                    text.len(),
                    args.network.name()
                )))
            } else {
                Err("not valid: this signature is not by that address's key, or not of this message (every byte counts)".into())
            }
        }
    }
}

/// `export-transactions <file>`: the CSV from the service, into a new file only the user can read.
fn export_transactions(args: &Args, file: &Path, connect: &Connect) -> Fallible<Option<String>> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let v = service(args, connect, "exporttransactions", &serde_json::json!({}))
        .map_err(|e| error_text(&e))?;
    let csv = v.as_str().ok_or("the service gave no CSV")?;
    if file == Path::new("-") {
        return Ok(Some(csv.trim_end_matches(['\r', '\n']).to_owned()));
    }
    #[cfg(unix)]
    let opened = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file);
    #[cfg(windows)]
    let opened = ltr_windows::private::create_file(file, ltr_windows::private::Create::New);
    let mut f = opened.map_err(|e| {
        format!(
            "{}: {e} (an existing file is not overwritten)",
            file.display()
        )
    })?;
    // A byte order mark first, so a spreadsheet reads the labels as UTF-8.
    f.write_all(ltr_wallet::wallet::CSV_FILE_BOM.as_bytes())
        .and_then(|()| f.write_all(csv.as_bytes()))
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let rows = csv.lines().count().saturating_sub(1);
    eprintln!("Wrote {rows} transaction(s) to {}.", file.display());
    Ok(None)
}

/// `rescue-drill <txid>:<vout>`: the draft rescue's data for one coin, on a test network.
fn rescue_drill(args: &Args, net: Network, coin: &str) -> Fallible<Option<String>> {
    if net == Network::Main {
        return Err("rescue-drill is refused on main: it prints the coin's xi, which gives away its secret key. Run it on regtest or testnet".into());
    }
    let outpoint = ltr_wallet::labels::parse_outpoint(coin).map_err(|e| e.to_string())?;
    let mut w = open(args, &walletdir(args)?, net)?;
    w.unlock(&password(args)?, None)
        .map_err(|e| e.to_string())?;
    let d = w.rescue_drill(outpoint);
    w.lock();
    let d = d.map_err(|e| e.to_string())?;
    let spend_hex = hex::encode(ltr_primitives::encode::Encode::encode(&d.spend));
    let v = serde_json::json!({
        "drill": "draft rescue rule (ADR 0015, docs/lips/draft-rescue.md): dormant, NOT part of consensus. Nothing was signed, stored or broadcast.",
        "warning": "This prints xi, the key-generation seed of this coin's key: whoever sees it has the coin's secret key. Never reveal the xi of a coin of real value; a real rescue would reveal it only in the spend, after a commitment buried 1,440 blocks deep.",
        "network": net.name(),
        "coin": coin,
        "value": d.value.to_string(),
        "path": d.path.to_string(),
        "xi": hex::encode(*d.xi),
        "public_key": hex::encode(d.public_key.as_bytes()),
        "program": hex::encode(d.program),
        "spend": {
            "txid": d.spend.txid().to_string(),
            "hex_unsigned": spend_hex,
            "about": "the coin back to its own address (less a fee of 1 unit/vB) and the reveal output; its txid does not cover the witness, so it is fixed before signing",
        },
        "commitment": hex::encode(d.commitment),
        "commitment_output": { "version": 0, "value": "0", "program": hex::encode(&d.commit_program),
            "about": "\"LTRR\" || TaggedHash(\"LTR/rescue\", xi || outpoint || spend txid), a data carrier in an earlier transaction" },
        "reveal_output": { "version": 0, "value": "0", "input": 0, "key": 0, "program": hex::encode(&d.reveal_program),
            "about": "\"LTRX\" || u32le(input) || u8(key) || xi, a data carrier of the spend itself" },
        "steps": [
            "1. a transaction with the commitment output is mined at height h",
            "2. at least D = 1,440 blocks (and at most W, proposed 525,600) later, the spend is signed and broadcast",
            "3. a node with the rule checks KeyGen(xi).pk against the input's key and finds the commitment in its index",
        ],
        "reference_vectors": format!(
            "{} cases of testdata/wallet/rescue.json (scripts/vectors/rescue_ref.py, independent Python) agree with the functions used here",
            d.vectors_checked
        ),
    });
    Ok(Some(pretty(&v)))
}

#[allow(clippy::too_many_lines)] // the dispatch table: one short arm per command
fn run(args: &Args) -> Fallible<Option<String>> {
    let net = args.network;
    match &args.command {
        Command::Call {
            rpcconnect,
            rpcport,
            rpcwait,
            method,
            params,
        } => Ok({
            if PASSWORD_METHODS.contains(&method.as_str()) && params.iter().any(|p| p != "-") {
                eprintln!(
                    "warning: a password given as an argument can be read by every user of this \
                     machine (ps): pass it as `-` to read it from standard input, or use \
                     ltr-wallet-cli changepassword"
                );
            }
            if let Some(notice) = vault_notice(method) {
                eprintln!("{notice}");
            }
            match call(args, rpcconnect, *rpcport, *rpcwait, method, params)? {
                Value::Null => None,
                Value::String(s) => Some(s),
                v => Some(pretty(&v)),
            }
        }),
        Command::Changepassword {
            new_password_file,
            stdin,
            offline,
            connect,
        } => change_password(
            args,
            net,
            new_password_file.as_deref(),
            *stdin,
            *offline,
            connect,
        ),
        Command::Weburl { rpcport } => {
            // A one-time token from the service, never the API cookie (review finding R-11).
            let port = rpcport.unwrap_or_else(|| ltr_walletd::default_port(net));
            let v = call(args, "127.0.0.1", Some(port), 0, "websignin", &[])?;
            let token = v
                .get("token")
                .and_then(Value::as_str)
                .ok_or("the wallet service sent no sign-in token")?;
            Ok(Some(format!("http://127.0.0.1:{port}/#token={token}")))
        }
        Command::Create { birth_height } => {
            let pw = password_for(args, Ask::New)?;
            let m = Mnemonic::generate().map_err(|e| e.to_string())?;
            let dir = walletdir(args)?;
            Wallet::create(
                &dir,
                net,
                &pw,
                &m,
                "",
                *birth_height,
                WalletOptions::default(),
            )
            .map_err(|e| e.to_string())?;
            eprintln!(
                "Created {}. Your recovery phrase (write it down, keep it offline):",
                dir.display()
            );
            Ok(Some(m.phrase().to_owned()))
        }
        Command::CreateMultisig {
            setup: Some(file), ..
        } => restore_multisig(args, net, file),
        Command::CreateMultisig {
            threshold,
            setup: None,
            cosigners,
        } => create_multisig(args, net, threshold.unwrap_or(0), cosigners),
        Command::Combine { pslts } => combine(pslts),
        Command::Restore {
            sheets,
            allow_slow_sheets,
        } => {
            let pw = password_for(args, Ask::New)?;
            let text = Zeroizing::new(stdin_text()?);
            let m = if *sheets {
                ltr_wallet::split::mnemonic_from_sheets_up_to(
                    &sheet_lines(&text),
                    sheet_exponent(*allow_slow_sheets),
                )
            } else {
                Mnemonic::parse(text.trim())
            }
            .map_err(|e| e.to_string())?;
            let passphrase = std::env::var("LTR_WALLET_PASSPHRASE").unwrap_or_default();
            let dir = walletdir(args)?;
            // As `createwallet` with words ([WAL-8]): invoices are not in the words, so it hands
            // out no address until ltr-walletd's first scan is done, then none from before.
            Wallet::create_restored(&dir, net, &pw, &m, &passphrase, 0, WalletOptions::default())
                .map_err(|e| e.to_string())?;
            eprintln!(
                "Restored into {}; it scans from block 0 when ltr-walletd runs it, and hands out \
                 no address until that scan is done (then none from before the restore).",
                dir.display()
            );
            Ok(None)
        }
        Command::ExportWatch {
            count,
            start,
            multisig,
        } => export_watch(args, net, *count, *start, *multisig),
        Command::Sign {
            pslt,
            yes,
            allow_high_fee,
        } => sign(args, net, pslt, *yes, *allow_high_fee),
        Command::Decode { pslt } => {
            let f = pslt_arg(pslt)?;
            // With a wallet here, also show which outputs really pay it.
            let wallet = review_for_decode(args, &walletdir(args)?, net, &f)?;
            let (rules, review) = match &wallet {
                Some((rules, review)) => (*rules, Some(review)),
                // No wallet and no node: no height is known here.
                None => (ltr_consensus::params(net).witness_rules(0), None),
            };
            Ok(Some(pretty(&pslt_json(&f, net, rules, review))))
        }
        Command::Invoice(cmd) => invoice(args, cmd),
        Command::Send(a) => send(args, a),
        Command::Stamp(a) => stamp(args, a),
        // `main` runs it with its own exit statuses ([`verify_stamp_main`]).
        Command::VerifyStamp(a) => verify_stamp(args, a)?
            .ok_or_else(|| "not found".to_owned())
            .map(Some),
        Command::Coins(cmd) => coins(args, cmd),
        Command::Labels(cmd) => labels(args, cmd),
        Command::Frames(cmd) => frames(cmd),
        Command::Message(cmd) => message(args, cmd),
        Command::SplitWords {
            threshold,
            count,
            connect,
        } => split_words(args, *threshold, *count, connect),
        Command::CheckSheets {
            allow_slow_sheets,
            connect,
        } => check_sheets(args, *allow_slow_sheets, connect),
        Command::Health { connect } => ask(args, connect, "getwallethealth"),
        Command::Events { connect } => ask(args, connect, "listwalletevents"),
        Command::ExportTransactions { file, connect } => export_transactions(args, file, connect),
        Command::RescueDrill { coin } => rescue_drill(args, net, coin),
        Command::Rescan { gap, connect } => rescan(args, *gap, connect),
        Command::Addresses {
            start,
            count,
            change,
        } => addresses(args, net, *start, *count, *change),
        Command::CheckAddress {
            address,
            search,
            index,
        } => check_address(args, net, address, *search, *index),
        Command::ParseUri { uri } => {
            let parsed = PaymentUri::parse(uri, net).map_err(|e| e.to_string())?;
            Ok(Some(pretty(&parsed.to_json())))
        }
        Command::Finalize { pslt } => {
            let tx = pslt_arg(pslt)?.finalize().map_err(|e| e.to_string())?;
            Ok(Some(hex::encode(ltr_primitives::encode::Encode::encode(
                &tx,
            ))))
        }
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    if let Command::VerifyStamp(a) = &args.command {
        return verify_stamp_main(&args, a);
    }
    match run(&args) {
        Ok(out) => {
            if let Some(s) = out {
                println!("{s}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ltr-wallet-cli: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::{
        Args, Command, PASSWORD_METHODS, may_prompt, passwords_from, sheet_lines, vault_notice,
    };

    #[test]
    fn the_command_line_says_what_the_rescue_rule_does_not_cover_before_a_vault() {
        // covers: [WAL-15]
        for m in ["createvault", "getvaultrecoverykey"] {
            let n = vault_notice(m).unwrap();
            assert!(n.contains(ltr_wallet::treevault::VAULT_NOTICE), "{m}");
            assert!(n.contains("ADR 0015") && n.contains("frozen"), "{n}");
        }
        assert_eq!(vault_notice("getbalances"), None);
    }

    #[test]
    fn a_new_password_is_never_an_argument() {
        // Review finding L2: both passwords are read (standard input here), never arguments.
        let (old, new) = passwords_from("old password\r\nnew password\nignored\n").unwrap();
        assert_eq!(
            (old.as_str(), new.as_str()),
            ("old password", "new password")
        );
        assert!(passwords_from("only one\n").is_err());
        assert!(passwords_from("\nnew\n").is_err());
        let a = Args::try_parse_from(["ltr-wallet-cli", "changepassword", "--stdin"]).unwrap();
        assert!(matches!(
            a.command,
            Command::Changepassword { stdin: true, .. }
        ));
        assert!(
            Args::try_parse_from(["ltr-wallet-cli", "changepassword", "old", "new"]).is_err(),
            "no positional passwords"
        );
    }

    #[test]
    fn sheets_come_from_standard_input_and_split_words_takes_its_numbers() {
        assert_eq!(
            sheet_lines("\n first sheet \n\nsecond sheet\r\n"),
            vec!["first sheet", "second sheet"]
        );
        let a = Args::try_parse_from([
            "ltr-wallet-cli",
            "split-words",
            "--threshold",
            "3",
            "--count",
            "5",
        ])
        .unwrap();
        assert!(matches!(
            a.command,
            Command::SplitWords {
                threshold: 3,
                count: 5,
                ..
            }
        ));
        let a = Args::try_parse_from(["ltr-wallet-cli", "split-words"]).unwrap();
        assert!(matches!(
            a.command,
            Command::SplitWords {
                threshold: 2,
                count: 3,
                ..
            }
        ));
        let a = Args::try_parse_from(["ltr-wallet-cli", "restore", "--sheets"]).unwrap();
        assert!(matches!(
            a.command,
            Command::Restore {
                sheets: true,
                allow_slow_sheets: false
            }
        ));
        // Slow sheets only by an explicit choice, and only with --sheets.
        let a = Args::try_parse_from([
            "ltr-wallet-cli",
            "restore",
            "--sheets",
            "--allow-slow-sheets",
        ])
        .unwrap();
        assert!(matches!(
            a.command,
            Command::Restore {
                allow_slow_sheets: true,
                ..
            }
        ));
        assert!(
            Args::try_parse_from(["ltr-wallet-cli", "restore", "--allow-slow-sheets"]).is_err()
        );
        let a = Args::try_parse_from(["ltr-wallet-cli", "check-sheets", "--allow-slow-sheets"])
            .unwrap();
        assert!(matches!(
            a.command,
            Command::CheckSheets {
                allow_slow_sheets: true,
                ..
            }
        ));
        assert_eq!(
            super::sheet_exponent(false),
            ltr_wallet::split::MAX_ITERATION_EXPONENT
        );
        assert_eq!(super::sheet_exponent(true), 15);
        assert!(
            Args::try_parse_from(["ltr-wallet-cli", "check-sheets", "some words"]).is_err(),
            "sheets are never an argument"
        );
        for m in ["splitrecoverywords", "checkrecoverysheets"] {
            assert!(PASSWORD_METHODS.contains(&m), "{m}");
        }
    }

    #[test]
    fn a_shared_wallet_is_restored_from_a_whole_setup_file_only() {
        use ltr_primitives::Network;
        use ltr_wallet::multisig::multisig_keys;
        use ltr_wallet::{Mnemonic, MultisigSetup, watch_bundle_json};
        use serde_json::json;
        // The setup file stands for the threshold and the bundles, and is given alone.
        let cli = ["ltr-wallet-cli", "create-multisig"];
        let parse = |more: &[&str]| Args::try_parse_from(cli.iter().chain(more));
        assert!(parse(&["--setup", "f.json"]).is_ok());
        assert!(parse(&["--threshold", "2", "a.json", "b.json"]).is_ok());
        assert!(parse(&["a.json", "b.json"]).is_err());
        assert!(parse(&["--threshold", "2"]).is_err());
        assert!(parse(&["--setup", "f.json", "--threshold", "2"]).is_err());
        assert!(parse(&["--setup", "f.json", "a.json"]).is_err());

        let net = Network::Regtest;
        let bundles: Vec<_> = (1..=3u8)
            .map(|b| multisig_keys(&Mnemonic::from_entropy(&[b; 32]).to_seed(""), net, 0, 2))
            .collect();
        let id = MultisigSetup::new(2, &bundles, net).unwrap().id();
        let file = json!({
            "format": "lataris-multisig-setup", "version": 1, "network": "regtest",
            "threshold": 2, "setup_id": id,
            "cosigners": bundles.iter().map(|b| watch_bundle_json(net, b)).collect::<Vec<_>>(),
        });
        let read = super::read_setup_file(&file.to_string(), net).unwrap();
        assert_eq!((read.threshold, read.bundles.len()), (2, 3));
        assert_eq!(read.id, id);
        assert!(super::read_setup_file(&file.to_string(), Network::Main).is_err());
        for (field, value) in [
            ("format", json!("lataris-watch-keys")),
            ("version", json!(2)),
            ("threshold", json!(3)),
            ("setup_id", json!(id[..16])),
            ("setup_id", json!(null)),
            ("cosigners", json!([])),
        ] {
            let mut other = file.clone();
            other[field] = value;
            assert!(
                super::read_setup_file(&other.to_string(), net).is_err(),
                "{field}"
            );
        }
        assert!(super::read_setup_file("not json", net).is_err());
    }

    #[test]
    fn the_password_prompt_follows_the_terminal_not_only_standard_input() {
        assert!(may_prompt(true, true), "at a terminal");
        assert!(
            may_prompt(false, true),
            "`restore < words.txt` at a terminal: asked on /dev/tty, not told to use the environment"
        );
        assert!(
            may_prompt(true, false),
            "standard error redirected to a log"
        );
        assert!(
            !may_prompt(false, false),
            "both redirected (a script, a test harness): an error, never a prompt nobody sees"
        );
    }
}

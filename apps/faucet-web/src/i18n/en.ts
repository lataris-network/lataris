// The English catalogue of the faucet: every user-visible string of the app, by key. Plurals are written
// `key.one` / `key.other` (the kit's t(): apps/ui-kit/src/i18n/t.ts). Placeholders are {name}.
// Lataris and LTR are never translated. To change a string, change it here and in every language file
// (docs/TRANSLATING.md): the completeness test fails until all thirteen agree.
export const en = {
  // The shell
  "shell.skip": "Skip to content",
  "shell.app": "Faucet",
  "shell.title": "Lataris Faucet",
  "shell.noscript": "The faucet needs JavaScript. Your browser does a small proof of work before it pays.",
  "shell.loading": "Loading the faucet…",
  "shell.run_by": "Run by {operator}.",
  "title": "Get testnet LTR",

  // Networks, as nouns ("This address is for {network}")
  "net.main": "the main network",
  "net.testnet": "testnet",
  "net.regtest": "regtest",

  // The form
  "form.address": "Your address",
  "form.address_hint": "It starts with {prefix}. The wallet shows it under Receive.",
  "form.send": "Send me {amount}",
  "form.working": "Working…",
  "form.stop": "Stop",
  "form.pow_small": "No account or email. Your browser does a small proof of work first (about {hashes}).",
  "form.pow_busy": "No account or email. Your browser does a proof of work first (about {hashes}, more than usual while many people are asking for coins).",
  "form.try_again": "Try again",

  // A number of hashes, in the plural
  "hashes.one": "{n} hash",
  "hashes.other": "{n} hashes",

  // Waits: seconds, minutes, hours as short units; "1 h 30 min" joins the two
  "wait.s": "{n} s",
  "wait.min": "{n} min",
  "wait.h": "{n} h",
  "wait.h_min": "{h} {min}",
  "wait.about": "about {wait}",

  // Status of the faucet
  "status.no_answer_title": "The faucet did not answer.",
  "status.no_answer_detail": "Check your connection. It may still be starting. Try again in a minute.",
  "status.error_title": "The faucet could not report its status.",
  "status.error_detail": "{error} It may still be starting. Try again in a minute.",

  // The address check, before anything is sent
  "addr.empty": "Enter an address.",
  "addr.mixed_case": "The address mixes upper and lower case.",
  "addr.too_long": "This is too long to be an address.",
  "addr.not_lataris": "This is not a Lataris address.",
  "addr.other_network": "This address is for {other}. This faucet pays addresses for {here}, which start with {prefix}.",
  "addr.wrong_network": "This is not an address for {here}. Those start with {prefix}.",
  "addr.bad_char": "The address contains “{char}”, which no address has.",
  "addr.too_short": "The address is too short.",
  "addr.checksum": "The address has a typo: its checksum does not match.",
  "addr.kind": "This kind of address cannot receive coins.",
  "addr.length": "The address has the wrong length.",
  "addr.link_wrong": "The address in the link is not an address for {here}.",

  // The steps of a claim
  "progress.working": "Working…",
  "progress.failed": "Not sent",
  "progress.claimed": "Your claim",
  "progress.challenge": "Asking the faucet for a challenge…",
  "progress.claiming": "Sending your claim…",
  "announce.computing": "Computing the proof of work. How long it takes depends on your device.",
  "announce.queued": "Queued for the next payout.",
  "announce.status": "Status: {status}.",
  "announce.paid": "Paid. Transaction {txid} is in a block.",
  "announce.sending": "Signed, waiting for a block.",
  "announce.stopped": "Stopped.",

  // The proof of work while it runs
  "pow.computing": "Computing the proof of work on this device.",
  "pow.label": "Proof of work",
  "pow.tried": "Hashes tried",
  "pow.average": "Average",
  "pow.device": "This device",
  "pow.measuring": "measuring",
  "pow.expected": "Expected time",
  "pow.at_rate": "at this device’s rate",
  "pow.random": "The work is random. It can finish well before the average or run past it.",
  "pow.meter_average": "Average",
  "pow.meter_end": "2 × average",
  "pow.unsupported": "The proof of work could not run in this browser.",

  // A claim that was accepted
  "claim.queued": "Queued",
  "claim.sending": "Signed, waiting for a block",
  "claim.paid": "Paid",
  "claim.paid_text": "A block holds the transaction that pays {amount} to your address.",
  "claim.sending_text": "The transaction paying {amount} is signed and sent. It counts as paid once a block includes it. This page updates by itself.",
  "claim.sending_text_testnet": "The transaction paying {amount} is signed and sent. It counts as paid once a block includes it. A block comes about every 30 seconds. This page updates by itself.",
  "claim.queued_minute": "Your claim is waiting for the next payout. Payouts go out once every minute. This page updates by itself.",
  "claim.queued_hour": "Your claim is waiting for the next payout. Payouts go out once every hour. This page updates by itself.",
  "claim.queued_every": "Your claim is waiting for the next payout. Payouts go out once every {wait}. This page updates by itself.",
  "claim.queued_soon": "Your claim is waiting for the next payout. Payouts go out once a minute or so. This page updates by itself.",
  "claim.ledger": "Your claim",
  "claim.row_claim": "Claim",
  "claim.row_amount": "Amount",
  "claim.row_to": "To",
  "claim.row_tx": "Transaction",
  "claim.copy_tx": "Copy the transaction id",

  // The links to the wallet
  "wallet.open": "Open the wallet",
  "wallet.download": "Download the desktop wallet",

  // How this faucet works
  "about.title": "How this faucet works",
  "about.each": "Each claim",
  "about.per_address": "Per address",
  "about.per_connection": "Per connection",
  "about.by_ip": "by IP address",
  "about.per_value": "{n} every {wait}",
  "about.hour": "This hour",
  "about.hour_sub": "of {budget} given out",
  "about.payouts": "Payouts",
  "about.payouts_value": "every {wait}",
  "about.waiting": "{n} waiting",
  "about.balance": "Faucet balance",
  "about.confirmed": "confirmed",
  "about.unknown": "not known yet",
  "about.return": "Return coins to",

  // When the faucet refuses or fails
  "refusal.generic_title": "Something went wrong.",
  "refusal.retry": "Try again in {wait}.",
  "refusal.limit_address": "This address has already received coins today.",
  "refusal.limit_network": "This internet connection has already received coins today.",
  "refusal.limit_share": "Your network has received its share of this hour’s coins.",
  "refusal.limit_budget": "The faucet has given out all of this hour’s coins.",
  "refusal.rate_title": "Too many requests from this connection at once.",
  "refusal.rate_detail": "Wait a moment, then request again.",
  "refusal.stamp_old_title": "The faucet’s challenge is no longer valid.",
  "refusal.stamp_old_detail": "Request again to get a new one.",
  "refusal.stamp_raised_title": "The faucet got busier and now asks for more work.",
  "refusal.stamp_raised_detail": "Request again to compute a new proof of work.",
  "refusal.stamp_bad_title": "The faucet did not accept the proof of work.",
  "refusal.stamp_bad_detail": "Request again to compute a new one. The faucet said: {message}",
  "refusal.busy_title": "The faucet is busy.",
  "refusal.busy_detail": "Try again in a few minutes.",
  "refusal.cross_site_title": "The faucet takes requests only from its own page.",
  "refusal.cross_site_detail": "Open the faucet’s page directly and request again.",
  "refusal.address_title": "The faucet refused the address.",
  "refusal.network_title": "The faucet did not answer.",
  "refusal.network_detail": "The faucet cannot be reached. Check your connection and try again.",
  "refusal.failed_title": "The request failed.",
  "refusal.said": "The faucet said: {message}",
} as const;

export type FaucetKey = keyof typeof en;

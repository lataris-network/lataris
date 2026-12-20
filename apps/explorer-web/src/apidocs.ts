// The text of the API page (pages/Api.tsx): every route of the explorer, the wallet service and the region
// hint, as data, so the page stays plain markup and a test can check that no entry is left half written.
// Example answers are shortened: "…" stands for fields or items left out.

/** A query or body field, or a column of a small table: its name and what it means. */
export interface Field {
  name: string;
  text: string;
}

export interface Endpoint {
  /** The anchor of its heading, unique on the page. */
  id: string;
  method: "GET" | "POST";
  path: string;
  summary: string;
  query?: Field[];
  body?: Field[];
  /** An example answer, as JSON text (or the first events of a stream). */
  answer: string;
  /** What the example is: "Example answer" unless the route is not plain JSON. */
  answerLabel?: string;
  notes?: string[];
}

export interface Group {
  id: string;
  title: string;
  intro: string[];
  endpoints: Endpoint[];
}

/** The words of the page outside the entries. */
export const API_TEXT = {
  title: "API",
  lede: "The explorer’s public HTTP interface: the routes behind this site, and the wallet service that wallet apps use. Answers are JSON unless a route says otherwise.",
  shortened: "Example answers are shortened: … stands for fields or items left out. Amounts are whole base units; 1 LTR is 100 000 000 units.",
  query: "Query fields",
  body: "Body fields",
  field: "Field",
  meaning: "Meaning",
  example: "Example answer",
  code: "Code",
  limit: "Limit",
  value: "Value",
  setting: "Setting",
};

export const GENERAL: Field[] = [
  { name: "Format", text: "GET routes under /api answer JSON with a UTF-8 body. A failure is {\"error\": text} with an HTTP status that says why (400 bad input, 404 not found, 429 too many requests, 503 busy or not ready)." },
  { name: "Rate limit", text: "20 requests a second for each visitor, in bursts of up to 100, on the explorer routes. Past that the answer is 429 with Retry-After." },
  { name: "Other sites", text: "Only /api/stats and /api/region send CORS headers, and only for the project’s website. A page on any other site cannot read the rest from a browser." },
];

export const EXPLORER_ENDPOINTS: Endpoint[] = [
  {
    id: "summary",
    method: "GET",
    path: "/api/summary",
    summary: "The chain at a glance: the tip, difficulty, hash rate, supply, mempool totals and the newest blocks.",
    answer: `{
  "network": "mainnet",
  "synced": true,
  "tip": { "height": 1250, "hash": "0000…", "time": 1781170200 },
  "difficulty": "1.0",
  "hashrate": 4210000,
  "supply": 6250000000000,
  "mempool": { "count": 3, "vsize": 1520, "fees": 4560 },
  "blocks": [ { "height": 1250, "hash": "0000…", "time": 1781170200, "tx_count": 2, … } ],
  …
}`,
  },
  {
    id: "blocks",
    method: "GET",
    path: "/api/blocks?before=&limit=",
    summary: "Blocks from the newest down, a page at a time.",
    query: [
      { name: "before", text: "List blocks below this height. Leave it out for the newest. Use the answer’s next." },
      { name: "limit", text: "How many blocks, 1 to 100. The default is 20." },
    ],
    answer: `{
  "blocks": [
    { "height": 1250, "hash": "0000…", "time": 1781170200, "tx_count": 2, "size": 812, "weight": 3248, "fees": 4560, "reward": 5000004560 },
    …
  ],
  "next": 1230
}`,
    notes: ["next is the height to pass as before for the following page, or null after block 0."],
  },
  {
    id: "block",
    method: "GET",
    path: "/api/block/{id}?page=",
    summary: "One block by height or by hash, with a page of its transactions.",
    query: [{ name: "page", text: "The page of transactions, counted from 0, 25 to a page. The default is 0." }],
    answer: `{
  "hash": "0000…",
  "height": 1250,
  "confirmations": 1,
  "previousblockhash": "0000…",
  "nextblockhash": null,
  "time": 1781170200,
  "tx_count": 2,
  "txs": [ { "txid": "9f2c…", "fee": null, "value_out": 5000000000, "inputs": 1, "outputs": 1, "coinbase": true }, … ],
  "page": 0,
  "pages": 1,
  …
}`,
  },
  {
    id: "tx",
    method: "GET",
    path: "/api/tx/{txid}",
    summary: "One transaction, confirmed or in the mempool, with its inputs, outputs and fee.",
    answer: `{
  "txid": "9f2c…",
  "size": 5321,
  "vsize": 1420,
  "fee": 2840,
  "fee_rate": 2000,
  "value_out": 150000000,
  "status": { "confirmed": true, "block_height": 1250, "block_time": 1781170200, "confirmations": 1, … },
  "vin": [ { "n": 0, "txid": "41ab…", "vout": 1, "value": 150002840, … } ],
  "vout": [ { "n": 0, "value": 150000000, "lock": { "type": "p2pqh", "address": "lt1…", … } } ],
  …
}`,
  },
  {
    id: "address",
    method: "GET",
    path: "/api/address/{address}?older=&newer=",
    summary: "An address: balance, totals, a page of confirmed transactions, its mempool transactions and unspent outputs.",
    query: [
      { name: "older", text: "A cursor, <height>.<position>: the page of transactions older than it. Use the answer’s older." },
      { name: "newer", text: "A cursor of the same form: the page of transactions newer than it. Give older or newer, not both." },
    ],
    answer: `{
  "address": "lt1…",
  "type": "p2pqh",
  "balance": 150000000,
  "received": 150000000,
  "sent": 0,
  "tx_count": 1,
  "txs": [ { "txid": "9f2c…", "height": 1250, "time": 1781170200, "received": 150000000, "sent": 0 } ],
  "older": null,
  "newer": null,
  "pending": [],
  "utxos": [ { "txid": "9f2c…", "vout": 0, "value": 150000000, "height": 1250, "coinbase": false } ],
  …
}`,
    notes: ["A page holds 25 transactions, newest first. A cursor is null when there is no page that way."],
  },
  {
    id: "mempool",
    method: "GET",
    path: "/api/mempool",
    summary: "Transactions waiting for a block: totals, a fee-rate histogram and the newest 50.",
    answer: `{
  "count": 3,
  "vsize": 1520,
  "fees": 4560,
  "histogram": [ { "min_fee_rate": 1000, "count": 3, "vsize": 1520 }, … ],
  "txs": [ { "txid": "9f2c…", "fee": 2840, "vsize": 1420, "fee_rate": 2000, "time": 1781170190 }, … ]
}`,
  },
  {
    id: "search",
    method: "GET",
    path: "/api/search?q=",
    summary: "What a piece of text names: a block height or hash, a transaction id or an address.",
    query: [{ name: "q", text: "The text to look up." }],
    answer: `{ "type": "tx", "id": "9f2c…" }`,
    notes: ["type is block, tx or address. Nothing found is a 404."],
  },
  {
    id: "stamp",
    method: "GET",
    path: "/api/stamp/{digest}",
    summary: "The transactions that stamp a file: data-carrier outputs that carry its digest.",
    answer: `{
  "digest": "594fe0ba…",
  "found": true,
  "stamps": [
    { "txid": "9f2c…", "vout": 0, "confirmed": true, "block_height": 1250, "block_hash": "0000…", "block_time": 1781170200, "confirmations": 6 },
    { "txid": "41d8…", "vout": 1, "confirmed": false, "first_seen": 1781170500, "confirmations": 0 }
  ],
  "more": false,
  "tip_height": 1255
}`,
    notes: [
      "digest is the file’s stamp digest in hex, 64 characters: TaggedHash(\"LTR/stamp\", file). The file itself is never sent.",
      "A stamp output’s program is the 4 bytes LTRS, the version byte 01 and the digest (37 bytes).",
      "Confirmed stamps come first, earliest first; then those waiting in the mempool. At most 20 are listed; more is true when there are more confirmed ones.",
      "Nothing found is found: false, not a 404. A digest that is not 64 hex characters is a 400.",
    ],
  },
  {
    id: "supply",
    method: "GET",
    path: "/api/supply",
    summary: "The supply check: coins issued by the schedule against the unspent outputs and the node’s own count.",
    answer: `{
  "height": 1250,
  "schedule": { "issued": 6250000000000, "next_subsidy": 5000000000, "most_ever": 2099994997690000, … },
  "index": { "claimed": 6250000000000, "fees": 4560, "unclaimed": 0, … },
  "check": { "expected_utxo_value": 6250000000000, "difference": 0, "ok": true },
  …
}`,
  },
  {
    id: "mining",
    method: "GET",
    path: "/api/mining?window=",
    summary: "Hash rate, difficulty and block intervals over a window of recent blocks.",
    query: [{ name: "window", text: "How many blocks to look back over: 30, 120, 500 or 1000. The default is 120." }],
    answer: `{
  "window": 120,
  "tip": { "height": 1250, … },
  "hashrate": 4210000,
  "blocks": [ { "height": 1250, "time": 1781170200, "interval": 58, "difficulty": "1.0", "tx_count": 2, "sigs": 2 }, … ],
  …
}`,
  },
  {
    id: "network",
    method: "GET",
    path: "/api/network?window=",
    summary: "How the blocks of a window, and of each day, were spread over payout addresses, with the reorganisations this explorer followed and the address counts of its node.",
    query: [{ name: "window", text: "How many blocks to look back over: 30, 120, 500 or 1000. The default is 120." }],
    answer: `{
  "window": 120,
  "tip": { "height": 1250, … },
  "miners": {
    "from_height": 1131, "to_height": 1250, "blocks": 120, "unattributed": 0, "addresses": 7,
    "largest_share": "0.341", "half_count": 2,
    "top": [ { "address": "rlt1…", "type": "p2pqh", "version": 1, "program": "…", "blocks": 41, "share": "0.341" }, … ]
  },
  "history": { "bucket_blocks": 1440, "days": 1, "buckets": [ { "index": 0, "from_height": 1, … } ] },
  "reorgs": { "recorded": 1, "kept": 1, … },
  "nodes": { "available": true, "known": 212, "tried": 9, "networks": { "ipv4": { "known": 180, "tried": 8 }, … } },
  …
}`,
    notes: [
      "A block counts for the payout address that received the largest output of its coinbase; one whose coinbase has no spendable output is unattributed. A payout address is not necessarily one operator. Shares are fractions of the blocks counted, with three places, rounded down; half_count is the fewest addresses that together found more than half of them, or null.",
      "The node counts are known, the addresses the explorer’s node has heard of from other nodes (not verified, and some may be out of date), and tried, the nodes it has itself connected to (a lower bound on the nodes that can be reached, not a census). An address is never listed.",
      "An operator may hide the counts: nodes is then { available: false, reason: \"hidden\" } and the node is never asked.",
    ],
  },
  {
    id: "reorgs",
    method: "GET",
    path: "/api/reorgs?limit=",
    summary: "The chain reorganisations this explorer has followed, newest first, with a histogram of their depths.",
    query: [{ name: "limit", text: "How many to list, 1 to 100. The default is 50." }],
    answer: `{
  "recorded": 1,
  "kept": 1000,
  "reorgs": [ { "seq": 1, "time": 1781170000, "fork_height": 1248, "depth": 2, "blocks": [ … ] } ],
  "histogram": { "entries": 1, "buckets": [ { "min": 1, "max": 1, "count": 0 }, { "min": 2, "max": 2, "count": 1 }, … ] },
  …
}`,
  },
  {
    id: "outputs",
    method: "GET",
    path: "/api/outputs",
    summary: "Outputs counted by lock type, and the signatures in all blocks.",
    answer: `{
  "height": 1250,
  "classes": [ { "type": "p2pqh", "version": 1, "created": { "count": 1300, "value": 6250000000000 }, "unspent": { "count": 1200, "value": 6100000000000 }, … }, … ],
  "txs": 1300,
  "inputs": 60,
  "signatures": 60,
  …
}`,
  },
  {
    id: "events",
    method: "GET",
    path: "/api/events",
    summary: "A live stream of server-sent events (text/event-stream). It stays open and sends an event when something changes.",
    answerLabel: "Example events",
    answer: `event: block
data: {"height":1251,"hash":"0000…"}

event: reorg
data: {"height":1249}

event: mempool
data: {"count":4,"vsize":1980}`,
    notes: [
      "block: a block was added. reorg: the chain was rewritten after this height. mempool: the count and virtual size of waiting transactions.",
      "lagged, with {\"missed\": n}, means the reader fell behind: read the routes again.",
      "Each visitor may keep a few streams open at a time.",
    ],
  },
  {
    id: "health",
    method: "GET",
    path: "/api/health",
    summary: "Whether the explorer is caught up with its node and has accepted every block it was sent.",
    answer: `{ "ok": true, "rejected": null, "height": 1250, "node_height": 1250 }`,
  },
  {
    id: "stats",
    method: "GET",
    path: "/api/stats",
    summary: "A small, stable summary of the network for other sites. The only route besides /api/region that a page on another site may read from a browser.",
    answer: `{
  "schema": 1,
  "network": "mainnet",
  "as_of": 1781170210,
  "synced": true,
  "tip": { "height": 1250, "hash": "0000…", "time": 1781170200 },
  "supply": { "issued": 6250000000000, "height": 1250 },
  "hashrate": 4210000,
  "mempool": { "count": 3, "vsize": 1520, "as_of": 1781170209 },
  "missing": {},
  …
}`,
    notes: ["schema changes when a field is removed or renamed. A figure that cannot be given is null, with the reason under missing."],
  },
];

export const WALLET_BASE = "/api/wallet/v1";

export const WALLET_INTRO = [
  "For wallet apps. The base is /api/wallet/v1. Every answer carries Cache-Control: no-store.",
  "Keys go in POST bodies only, never in a URL. The service never sees words or passwords: it sees the keys (addresses) a wallet asks about, and it logs nothing.",
];

export const WALLET_ENDPOINTS: Endpoint[] = [
  {
    id: "wallet-tip",
    method: "GET",
    path: `${WALLET_BASE}/tip`,
    summary: "The network and the chain tip.",
    answer: `{ "network": "mainnet", "genesis": "0000…", "height": 1250, "hash": "0000…", "caught_up": true }`,
    notes: ["caught_up is false while the explorer is still reading the node’s chain."],
  },
  {
    id: "wallet-history",
    method: "POST",
    path: `${WALLET_BASE}/history`,
    summary: "The transactions that touch a set of keys, oldest first.",
    body: [
      { name: "keys", text: "Address index keys: 64 hex characters each, at most 200." },
      { name: "since", text: "A height, or null. Only transactions in blocks above it are listed." },
      { name: "anchors", text: "[{height, hash}], at most 50: blocks the wallet already trusts." },
      { name: "after", text: "{height, pos}, or null. Continues an answer that was cut short; pass the answer’s next." },
    ],
    answer: `{
  "tip": { "height": 1250, "hash": "0000…" },
  "reorg": null,
  "history": [ { "txid": "9f2c…", "height": 1250, "pos": 1, "time": 1781170200 } ],
  "next": null,
  "pending": [ { "txid": "41ab…", "time": 1781170205 } ],
  "caught_up": true
}`,
    notes: [
      "history lists at most 1000 transactions. When there are more, next is where to continue (send it as after); otherwise next is null.",
      "reorg is the lowest anchor that is no longer on the chain, or null. Roll back to below that height and ask again.",
      "pending lists the matching transactions still in the mempool.",
    ],
  },
  {
    id: "wallet-txs",
    method: "POST",
    path: `${WALLET_BASE}/txs`,
    summary: "Transactions by id, as hex.",
    body: [{ name: "txids", text: "Transaction ids, at most 50." }],
    answer: `{
  "txs": [
    { "txid": "9f2c…", "status": "confirmed", "hex": "0100…", "height": 1250, "pos": 1 },
    { "txid": "41ab…", "status": "mempool", "hex": "0100…" },
    { "txid": "77d0…", "status": "unknown" }
  ],
  "truncated": false
}`,
    notes: ["status is confirmed, mempool or unknown. The answer stops at 2 MiB of hex and then sets truncated; ask again for the rest."],
  },
  {
    id: "wallet-fees",
    method: "GET",
    path: `${WALLET_BASE}/fees`,
    summary: "Fee rates in units per virtual byte. The answer is cached for 30 seconds.",
    answer: `{ "estimated": true, "floor": 1, "fast": 4, "normal": 2, "slow": 1 }`,
    notes: ["floor is the least fee rate the network relays. estimated is false while there is no confirmation history to estimate from."],
  },
  {
    id: "wallet-broadcast",
    method: "POST",
    path: `${WALLET_BASE}/broadcast`,
    summary: "Sends a signed transaction to the network.",
    body: [{ name: "hex", text: "The transaction as hex, at most 1 MiB." }],
    answer: `{ "txid": "9f2c…" }`,
    notes: [
      "When the node refuses the transaction the answer is 422 with code rejected, missing_inputs or already_confirmed.",
    ],
  },
];

/** The wallet service's error codes. A failure is {"error": text, "code": word}. */
export const WALLET_ERRORS: Field[] = [
  { name: "bad_request", text: "400. The body cannot be read, or a field is missing or wrong." },
  { name: "too_many_keys", text: "400. More than 200 keys." },
  { name: "too_many_txids", text: "400. More than 50 transaction ids." },
  { name: "too_large", text: "400. The transaction is over 1 MiB." },
  { name: "key_budget", text: "429. The visitor has asked about too many keys for now. Wait for Retry-After." },
  { name: "byte_budget", text: "429. The visitor has read too much transaction data for now. Wait for Retry-After." },
  { name: "rate_limited", text: "429. Too many requests. Wait for Retry-After." },
  { name: "busy", text: "503. The explorer is busy. Try again after Retry-After." },
  { name: "unavailable", text: "503. The explorer cannot reach its node, or the node will not take transactions from it." },
  { name: "rejected", text: "422. The node refused the transaction. The answer also carries node_code, the node’s own code." },
  { name: "missing_inputs", text: "422. The transaction spends outputs the node does not know." },
  { name: "already_confirmed", text: "422. The transaction is already in a block." },
];

export const WALLET_LIMITS: Field[] = [
  { name: "Requests", text: "5 a second for each visitor, in bursts of 40." },
  { name: "Keys", text: "20 000 in 10 minutes." },
  { name: "Transaction data", text: "8 MiB a minute." },
  { name: "Broadcasts", text: "1 every 10 seconds, in bursts of 3." },
  { name: "Over a limit", text: "429, with Retry-After." },
];

export const REGION_ENDPOINT: Endpoint = {
  id: "region",
  method: "GET",
  path: "/api/region",
  summary: "A language hint from the visitor’s network address, looked up in a local file. The address is not logged or kept.",
  answer: `{ "language": "de" }`,
  notes: ["language is null when there is no hint. Like /api/stats, it sends CORS headers for the project’s website."],
};

export const REGION_CREDIT = {
  text: "IP Geolocation by DB-IP",
  href: "https://db-ip.com",
  licence: "CC BY 4.0",
  licenceHref: "https://creativecommons.org/licenses/by/4.0/",
};

export const GROUPS: Group[] = [
  {
    id: "explorer",
    title: "Explorer routes",
    intro: ["All GET, all JSON, except where a route says otherwise."],
    endpoints: EXPLORER_ENDPOINTS,
  },
  {
    id: "wallet",
    title: "Wallet service",
    intro: WALLET_INTRO,
    endpoints: WALLET_ENDPOINTS,
  },
  {
    id: "region",
    title: "Region hint",
    intro: [],
    endpoints: [REGION_ENDPOINT],
  },
];

/** Every endpoint, in page order. */
export const ALL_ENDPOINTS: Endpoint[] = GROUPS.flatMap((g) => g.endpoints);

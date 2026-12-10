# Economics

What the schedule pays miners, what a payment weighs and costs in fees, what a block holds, and how much
work stands behind a confirmation. Every figure below is computed by `scripts/economics.py` from main's
consensus parameters (`crates/ltr-consensus/src/params.rs`) and the SPEC's encoding. The script checks those
files before printing and stops if a value it uses has drifted. The website's Economics page computes the
same tables in TypeScript (`apps/website/src/economics.ts`), and its unit test compares them with the
script's `--json` output. That test also runs `--check-doc`, which fails unless this document shows every table
exactly as the script computes it (`--markdown` prints them) and every figure its prose states.

```sh
python3 -I scripts/economics.py               # the tables
python3 -I scripts/economics.py --json        # everything; exact integers as decimal strings
python3 -I scripts/economics.py --markdown    # this document's tables
python3 -I scripts/economics.py --check-doc   # does this document match?
```

**No prices.** There is no mainnet, no market and no price. Amounts are in LTR or base units (1 LTR =
10^8 units), never in money. Hash rates are either measured in this repository (named) or inputs, marked as
such, that you can change at the top of the script. Nothing here forecasts demand, fees, hash rate or value:
the last section lists what is unknown.

Status of the parameters: one-minute blocks are **proposed** (ADR 0011); the launch period (ADR 0013), the
800,000 WU weight (ADR 0011 amendment 1) and the 120-byte header (ADR 0017, option A) are accepted.
If ADR 0011 falls back to 2.5-minute blocks, the script's check fails until its parameters are
updated, and then `--check-doc` fails until every table and figure here is updated.

## 1. The monetary schedule

`subsidy(h) = 0` for `1 ≤ h ≤ 4,320` (the free launch period), otherwise `(5 × 10^8) >> (h / 2,100,000)`
units ([SUBSIDY-1]). Height 0, the genesis block, issues nothing ([GEN-1]). At most
2,097,839,472,700,000 units, 20,978,394.727 LTR, can be issued. Years below count 525,960 blocks: a year of
365.25 days at one block a minute, which is what ASERT aims for ([DIFF-1]); real block times vary.

| Era | Heights | Years | Subsidy per block (LTR) | Issued in the era (LTR) | Issued by its end |
|---|---|---|---:|---:|---:|
| 0 | 1 – 2,099,999 | 0.0 – 4.0 | 5 | 10,478,395 | 49.95 % |
| 1 | 2,100,000 – 4,199,999 | 4.0 – 8.0 | 2.5 | 5,250,000 | 74.97 % |
| 2 | 4,200,000 – 6,299,999 | 8.0 – 12.0 | 1.25 | 2,625,000 | 87.49 % |
| 3 | 6,300,000 – 8,399,999 | 12.0 – 16.0 | 0.625 | 1,312,500 | 93.74 % |
| 4 | 8,400,000 – 10,499,999 | 16.0 – 20.0 | 0.3125 | 656,250 | 96.87 % |
| 5 | 10,500,000 – 12,599,999 | 20.0 – 24.0 | 0.15625 | 328,125 | 98.44 % |
| 6 | 12,600,000 – 14,699,999 | 24.0 – 27.9 | 0.078125 | 164,062.5 | 99.22 % |
| 7 | 14,700,000 – 16,799,999 | 27.9 – 31.9 | 0.0390625 | 82,031.25 | 99.61 % |
| 8 | 16,800,000 – 18,899,999 | 31.9 – 35.9 | 0.01953125 | 41,015.625 | 99.80 % |
| 9 | 18,900,000 – 20,999,999 | 35.9 – 39.9 | 0.00976562 | 20,507.802 | 99.90 % |
| … | … | … | … | … | … |
| 28 | 58,800,000 – 60,899,999 | 111.8 – 115.8 | 0.00000001 | 0.021 | 100.00 % |

Era 0 issues 21,600 LTR less than 2,099,999 blocks of 5 LTR, because of the free blocks. Era 8's subsidy,
1,953,125 units, is odd, so from era 9 on each halving rounds down. The script prints all 29 eras; "issued by its end" is
a share of the maximum supply, rounded to two decimals.

## 2. The security budget, and its decline

Miners are paid the subsidy and the fees. The subsidy is fixed in advance, so it is the part of the security
budget that can be computed. In LTR it halves every 2,100,000 blocks, about four years:

| Year | Subsidy per block (LTR) | Per day (LTR) | Issued in the year (LTR) | Issued by its end (LTR) | Share of the maximum | Growth of the supply |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 5 | 7,200 | 2,608,200 | 2,608,200 | 12.43 % | — |
| 2 | 5 | 7,200 | 2,629,800 | 5,238,000 | 24.97 % | 100.83 % |
| 3 | 5 | 7,200 | 2,629,800 | 7,867,800 | 37.50 % | 50.21 % |
| 4 | 5 | 7,200 | 2,620,197.5 | 10,487,997.5 | 49.99 % | 33.30 % |
| 5 | 2.5 | 3,600 | 1,314,900 | 11,802,897.5 | 56.26 % | 12.54 % |
| 6 | 2.5 | 3,600 | 1,314,900 | 13,117,797.5 | 62.53 % | 11.14 % |
| 7 | 2.5 | 3,600 | 1,314,900 | 14,432,697.5 | 68.80 % | 10.02 % |
| 8 | 2.5 | 3,600 | 1,305,298.75 | 15,737,996.25 | 75.02 % | 9.04 % |
| 10 | 1.25 | 1,800 | 657,450 | 17,052,896.25 | 81.29 % | 4.01 % |
| 12 | 1.25 | 1,800 | 650,249.375 | 18,360,595.625 | 87.52 % | 3.67 % |
| 16 | 0.625 | 900 | 323,924.6875 | 19,670,695.3125 | 93.77 % | 1.67 % |
| 20 | 0.3125 | 450 | 161,362.34375 | 20,325,145.15625 | 96.89 % | 0.80 % |
| 24 | 0.15625 | 225 | 80,381.171875 | 20,652,070.078125 | 98.44 % | 0.39 % |
| 28 | 0.078125 | 112.5 | 40,040.5859375 | 20,815,382.5390625 | 99.22 % | 0.19 % |
| 32 | 0.0390625 | 56.25 | 19,945.29296875 | 20,896,963.76953125 | 99.61 % | 0.10 % |
| 40 | 0.00976562 | 14.0624928 | 4,948.82070839 | 20,958,074.68178681 | 99.90 % | 0.02 % |
| 48 | 0.0024414 | 3.515616 | 1,227.8276673 | 20,973,324.2690767 | 99.98 % | 0.01 % |
| 60 | 0.00030517 | 0.4394448 | 151.71787661 | 20,977,762.86876058 | 100.00 % | 0.00 % |
| 80 | 0.00000953 | 0.0137232 | 4.64605803 | 20,978,375.22657276 | 100.00 % | 0.00 % |
| 100 | 0.00000029 | 0.0004176 | 0.13812825 | 20,978,394.21544014 | 100.00 % | 0.00 % |
| 116 | 0.00000001 | 0.0000144 | 0.00414599 | 20,978,394.727 | 100.00 % | 0.00 % |

- *Subsidy per block* is the one in force at the year's first paying block (year 1 starts with the 4,320
  free blocks); *per day* is that times 1,440 blocks. Years 4, 8 and 12 end a few days after a halving, so
  they issue a little less than the years before them.
- *Growth of the supply* is the year's issuance over everything issued before it.

**What this does and does not say.** The table gives the budget in LTR. What it buys depends on what miners
can do with the LTR, which this repository cannot know. A falling subsidy is not by itself a falling
security budget: it is one only if fees and the coin's worth to miners do not make up for it. What the code
can say is how much of the work the fees would have to pay for. The fee rate at which full blocks of ordinary
payments (section 3) would pay as much as the subsidy:

| Era | Subsidy (LTR) | Fee rate for full blocks to match it (units/vB) |
|---|---:|---:|
| 0 | 5 | 2,527 |
| 1 | 2.5 | 1,264 |
| 2 | 1.25 | 632 |
| 3 | 0.625 | 316 |
| 4 | 0.3125 | 158 |
| 5 | 0.15625 | 79 |
| 6 | 0.078125 | 40 |
| 7 | 0.0390625 | 20 |

A full block here is one as `latarisd` builds it (section 4). For scale, from the code: the minimum relay fee
rate is 1 unit/vB ([POL-1]); the wallet's default cap is 100 units/vB (`DEFAULT_MAX_FEE_RATE` in
`crates/ltr-wallet/src/fees.rs`), at which a full block pays 0.19788 LTR in fees. No fee rate has been
observed, because there is no network.

## 3. What a payment weighs, and what it pays

An ordinary payment spends one P2PQH output to two P2PQH outputs (the payee and the change). Its size
follows from the SPEC's encoding (§2, [TX-2], [LOCK-2]), and does not vary: ML-DSA-65 public keys and
signatures have fixed sizes.

| Part | Bytes |
|---|---:|
| version (4), input count (1), one input (40), output count (1), two outputs of 8 + 1 + 1 + 32, lock time (8) | 138 base |
| witness: item count (1), public key 3 + 1,952, signature 3 + 3,309 | 5,268 witness |
| **weight** `4 × 138 + 5,268` | **5,820 WU** |
| virtual size `ceil(weight / 4)` | **1,455 vB** |

ADR 0006 estimated about 5,800 WU. The measured block of ADR 0011 (266 real payments of this shape,
1,549,006 WU) agrees with the exact figure: 266 × 5,820 WU plus the header and transaction count
(4 × (120 + 3) = 492 WU) leaves exactly 394 WU. A one-output coinbase weighs 386 WU plus its extra data
(`coinbase()` in `crates/ltr-node/src/mining.rs`; at most 100 bytes, [TX-6]), and `Node::generate`, which
mined that block, puts 8 bytes there: the height and a counter (`crates/ltr-node/src/lib.rs`). So the block
is exactly 266 payments of 5,820 WU, a header and a 394 WU coinbase. The script checks this equality; a
payment weight off by even one unit would fail it.

Fees are quoted per virtual byte, so the fee of this payment is `rate × 1,455` units. The rates are inputs;
a full block is one as `latarisd` builds it (section 4):

| Fee rate (units/vB) | Fee per payment (LTR) | Fees of a full block (LTR) | Full blocks for a day (LTR) |
|---|---:|---:|---:|
| 1 | 0.00001455 | 0.0019788 | 2.849472 |
| 2 | 0.0000291 | 0.0039576 | 5.698944 |
| 5 | 0.00007275 | 0.009894 | 14.24736 |
| 10 | 0.0001455 | 0.019788 | 28.49472 |
| 25 | 0.00036375 | 0.04947 | 71.2368 |
| 50 | 0.0007275 | 0.09894 | 142.4736 |
| 100 | 0.001455 | 0.19788 | 284.9472 |

**Why a payment weighs what it does.** Almost all of a payment is its witness: the ML-DSA-65 public key and
signature (5,261 bytes) that make it safe against a quantum computer. The witness discount (4×) softens their
weight but does not remove it, and the fee follows the weight.

What that **does** imply:
- A block carries a fixed number of payments (section 4), so a given fee income per block is shared by that
  many payments. Per hour of full blocks: 136 × 60 = 8,160 payments.
- A small output can be worth less than spending it. Spending one later costs the weight of its input (the
  wallet's dust check, `crates/ltr-wallet/src/fees.rs`).
- Consolidating many small outputs costs 5,428 WU per input (4 × 40 + 5,268; the wallet measures the same,
  `p2pqh_input_weight`) at the rate of the day.

What it does **not** imply:
- What a payment costs in money. A fee is a number of base units of LTR, and what a base unit is worth is not
  a property of the code.
- That fees will be high or low. Fee rates come from demand for block space, which is unknown (section 7).

## 4. Capacity

At 800,000 WU a block ([BLK-4], ADR 0011 amendment 1):
- **136 payments a block** as `latarisd` builds it, of the shape above. The node keeps
  `COINBASE_WEIGHT_RESERVE` = 8,000 WU free for the header and the coinbase (`crates/ltr-node/src/mining.rs`;
  `getblocktemplate`, regtest `generate` and `ltr-miner` all use it), so its transactions fill at most
  792,000 WU: `floor(792,000 / 5,820)` = 136, with 480 WU unused. Every "full block" figure in this document
  (fees, fee parity, payments an hour) uses this count.
- about **2.27 payments a second**, 195,840 a day.
- **137 payments** is the consensus ceiling, for a miner whose software reserves less. The header and
  transaction count take 484 WU, so 137 fit with any coinbase of up to 2,176 WU; the node's one-output
  coinbase is at most 486 WU, and the measured block's was 394 WU. 137 is also `floor(800,000 / 5,820)`, so
  no block holds more. That is 1 payment a block more (197,280 a day).

That is a ceiling for full blocks of the simplest payment; payments with more inputs or outputs weigh more.
Raising the limit is a hard fork and lowering it a soft fork, so main starts at the lower limit and a LIP can
raise it when measured demand and node costs justify it (ADR 0011 amendment 1).

## 5. Who could attack, and with what (ADR 0017, option A)

The 120-byte header ([HASH-3]) takes three SHA-256 compressions for its first hash and puts a 64-bit nonce
at bytes 112–119. Today's SHA-256 mining chips are built for an 80-byte header with a 32-bit nonce at byte 76.
So:

- **Not a threat today: rented SHA-256 ASIC time.** No SHA-256 ASIC sold today can mine Lataris, and the
  SHA-256 hash power sold by the hour as ASIC time cannot be pointed at it. Merged mining with an
  established SHA-256 chain (ADR 0014's option) is not pursued, since it would bring that fleet in.
- **The threat at launch: GPU and botnet rental.** Lataris is mined by CPUs, GPUs and FPGAs until someone
  builds a chip for this header. GPU time is rented by the hour, and a botnet is hash power someone else pays
  for. An attacker who can rent or command more than the honest hash rate for an hour can rewrite an hour of
  blocks, whatever the confirmation count says.
- **The threat later: the first Lataris chip.** Whoever first builds a chip for this header may command
  many times the hash rate of everyone on GPUs, until others have chips too.
- **At the very start**, main's genesis difficulty (`0x1e00ffff`, 16,777,472 hashes a block) is what one
  `ltr-miner` thread does in under two seconds (section 6). ADR 0013's free blocks and one-hour half-life
  exist because of that: the early chain is cheap to mine and cheap to rewrite, so nothing of value should
  rely on it.

The rental markets are not measured here. The size of the rentable GPU and botnet pool, and its cost, are
unknown to this repository; ADR 0014 lists the measurements a testnet would make.

## 6. Confirmations: guidance in work, not block counts

Hash rate buys security per unit of time, not per block: at the same hash rate, ten one-minute blocks carry
ten minutes of the network's work, however that work is divided into blocks. So a count of blocks is not a
measure of security without the hash rate behind it.

### The probability that an attacker catches up

An attacker with a share `q` of all hash rate (the honest miners have `p = 1 − q`) mines a private chain while
the recipient waits for `z` blocks. The tables give the probability that the attacker's chain ever catches up.
Two formulas:

- **Rosenfeld** (*Analysis of hashrate-based double spending*, 2014): while the honest chain makes `z` blocks,
  the attacker makes `m` with the negative-binomial probability `C(m + z − 1, m) p^z q^m`; from `z − m`
  behind it catches up with probability `(q/p)^(z−m)`, and it has already won if `m > z`. Closed form:
  `P = 1 − Σ_{m=0}^{z} C(m + z − 1, m) (p^z q^m − p^m q^z)` for `q < p`, and 1 otherwise.
- **The Poisson estimate**: the attacker's progress is taken as Poisson with mean `z q / p`, as if the
  time the honest network took were fixed, where Rosenfeld counts it as a negative binomial. Neither is
  above the other everywhere: it is the higher of the two for waits of up to 1 block at q = 10 %, 15 % and
  20 %, 2 at 25 % and 30 %, 4 at 35 %, 7 at 40 % and 24 at 45 %, and lower for every longer
  wait (the script compares up to 600 blocks). For the waits that matter it understates the risk; its waits in the
  last table are shorter.

Both are computed in floating point as sums of positive terms (so small results stay accurate): the figures
are **approximate**. The script checks the Rosenfeld sum against the exact closed form in rational
arithmetic (agreement within 10^-9 relative), and the Poisson sum against the published table of the
Poisson estimate and its list of waits for P below 0.1 %. Minutes assume blocks on schedule at 60 s.

**Rosenfeld** (the one to use):

| q | z = 1 (1 min) | z = 2 (2 min) | z = 3 (3 min) | z = 6 (6 min) | z = 10 (10 min) | z = 20 (20 min) | z = 30 (30 min) | z = 60 (60 min) | z = 120 (120 min) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10 % | 0.2 | 0.056 | 0.017 | 5.9e-4 | 7.9e-6 | 2.1e-10 | 6.2e-15 | 2.2e-28 | 3.7e-55 |
| 15 % | 0.3 | 0.12 | 0.053 | 0.0053 | 2.9e-4 | 2.5e-7 | 2.4e-10 | 2.9e-19 | 5.9e-37 |
| 20 % | 0.4 | 0.21 | 0.12 | 0.023 | 0.0032 | 2.7e-5 | 2.6e-7 | 2.8e-13 | 4.7e-25 |
| 25 % | 0.5 | 0.31 | 0.21 | 0.069 | 0.018 | 7.5e-4 | 3.5e-5 | 4.5e-9 | 1.0e-16 |
| 30 % | 0.6 | 0.43 | 0.33 | 0.16 | 0.065 | 0.0087 | 0.0013 | 5.0e-6 | 1.0e-10 |
| 35 % | 0.7 | 0.56 | 0.47 | 0.3 | 0.17 | 0.054 | 0.018 | 7.9e-4 | 2.0e-6 |
| 40 % | 0.8 | 0.7 | 0.63 | 0.49 | 0.37 | 0.2 | 0.12 | 0.027 | 0.0018 |
| 45 % | 0.9 | 0.85 | 0.81 | 0.73 | 0.66 | 0.53 | 0.44 | 0.27 | 0.12 |

**The Poisson estimate**, for comparison:

| q | z = 1 (1 min) | z = 2 (2 min) | z = 3 (3 min) | z = 6 (6 min) | z = 10 (10 min) | z = 20 (20 min) | z = 30 (30 min) | z = 60 (60 min) | z = 120 (120 min) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10 % | 0.2 | 0.051 | 0.013 | 2.4e-4 | 1.2e-6 | 2.5e-12 | 5.0e-18 | 4.4e-35 | 3.5e-69 |
| 15 % | 0.31 | 0.12 | 0.044 | 0.0027 | 6.7e-5 | 7.0e-9 | 7.6e-13 | 9.9e-25 | 1.8e-48 |
| 20 % | 0.42 | 0.2 | 0.1 | 0.014 | 0.0011 | 1.7e-6 | 2.9e-9 | 1.4e-17 | 3.7e-34 |
| 25 % | 0.52 | 0.32 | 0.2 | 0.05 | 0.0085 | 1.1e-4 | 1.4e-6 | 3.1e-12 | 1.7e-23 |
| 30 % | 0.63 | 0.45 | 0.32 | 0.13 | 0.042 | 0.0025 | 1.5e-4 | 3.7e-8 | 2.3e-15 |
| 35 % | 0.73 | 0.59 | 0.48 | 0.28 | 0.14 | 0.028 | 0.0055 | 4.6e-5 | 3.5e-9 |
| 40 % | 0.83 | 0.74 | 0.66 | 0.5 | 0.36 | 0.16 | 0.076 | 0.0083 | 1.0e-4 |
| 45 % | 0.92 | 0.88 | 0.84 | 0.77 | 0.69 | 0.54 | 0.43 | 0.23 | 0.069 |

Blocks to wait for the probability to fall below a threshold:

| q | Rosenfeld < 1/1,000 | Rosenfeld < 1/1,000,000 | Poisson < 1/1,000 |
|---|---:|---:|---:|
| 10 % | 6 (6 min) | 12 (12 min) | 5 (5 min) |
| 15 % | 9 (9 min) | 19 (19 min) | 8 (8 min) |
| 20 % | 13 (13 min) | 28 (28 min) | 11 (11 min) |
| 25 % | 20 (20 min) | 42 (42 min) | 15 (15 min) |
| 30 % | 32 (32 min) | 69 (69 min) | 24 (24 min) |
| 35 % | 58 (58 min) | 128 (about 2 h) | 41 (41 min) |
| 40 % | 133 (about 2 h) | 294 (about 5 h) | 89 (89 min) |
| 45 % | 539 (about 9 h) | 1,191 (about 20 h) | 340 (about 6 h) |

### What the tables assume, and the guidance

- `q` is fixed and known. It is neither: on a young network it is set by what an attacker can rent (GPUs) or
  command (a botnet) against the honest hash rate, and it can change within the hour. At `q ≥ 50 %` the
  probability is 1 for every `z`: no number of blocks is enough.
- The attacker gains nothing from the payment beyond reversing it. Rosenfeld's paper adds the attacker's
  profit motive; a large payment makes an attack worth more.
- **Guidance.** Decide how much work an attacker must be unable to redo, then wait for that much work, not for
  a block count. For small payments, a few blocks. For large ones, wait long enough that the honest work in
  those blocks is far beyond what could plausibly be rented in that time, and on a young network wait longer.
  Confirmations are never final. ADR 0014 plans a wallet and explorer figure for exactly this: the chain work
  on top of a payment and the hours of the network's current hash rate it represents.

### The work behind a confirmation

The work of a block is `floor(2^256 / (target + 1))` hashes, the expected number to find it ([CHAIN-1]). To
redo `z` blocks an attacker must do about `z × work` hashes, plus whatever the honest chain adds meanwhile.
At a steady network hash rate `H`, a block's work is about `H × 60 s`. The time for an attacker with hash rate
`A` to redo `z` blocks is `z × work / A`.

Only the first row below is a fact of the code (main's genesis and minimum difficulty, `0x1e00ffff`). The
other rows are **inputs**, round numbers to show the scale, not estimates of any network. The last column uses
one `ltr-miner` thread with SHA extensions, **9.3 MH/s, measured** on the development machine, an AMD Ryzen 5
5600H (ADR 0005 amendment 2; `docs/BENCHMARKS.md` names the machine).

| Hashes per block | z = 1 | z = 10 | z = 60 | z = 360 | z = 1,440 | one CPU thread, z = 1,440 |
|---|---:|---:|---:|---:|---:|---:|
| main's genesis difficulty, `0x1e00ffff` (code) | 1.678e+07 | 1.678e+08 | 1.007e+09 | 6.040e+09 | 2.416e+10 | 0.722 h |
| input: network of 1e+09 H/s | 6.000e+10 | 6.000e+11 | 3.600e+12 | 2.160e+13 | 8.640e+13 | 2.58e+03 h |
| input: network of 1e+12 H/s | 6.000e+13 | 6.000e+14 | 3.600e+15 | 2.160e+16 | 8.640e+16 | 2.58e+06 h |
| input: network of 1e+15 H/s | 6.000e+16 | 6.000e+17 | 3.600e+18 | 2.160e+19 | 8.640e+19 | 2.58e+09 h |

Time does not depend on the difficulty, only on the attacker's hash rate against the network's. An attacker
with `k` times the network's hash rate produces `z` blocks' worth of work in `z × 60 s / k`:

| Attacker's hash rate | z = 1 | z = 10 | z = 60 | z = 360 | z = 1,440 |
|---|---:|---:|---:|---:|---:|
| 1 × the network's | 0.0167 h | 0.167 h | 1 h | 6 h | 24 h |
| 2 × the network's | 0.00833 h | 0.0833 h | 0.5 h | 3 h | 12 h |
| 10 × the network's | 0.00167 h | 0.0167 h | 0.1 h | 0.6 h | 2.4 h |

With `k < 1` the attacker falls behind and the probability tables apply (`q = k / (1 + k)`); with `k > 1` it
overtakes, given time. So the question for a large payment is: could someone obtain more than the network's
hash rate for as long as I wait? That depends on the rental market and the network's size, both unknown today.

## 7. What is unknown

- **Demand.** How many payments people will make, and so whether blocks fill and how fast.
- **The fee market.** What fee rates will be paid, and when, if ever, fees replace the subsidy as the main
  payment to miners. Section 2 gives only the rate at which they would.
- **Hash rate.** How much honest hash rate the network attracts, how it is spread over miners, and how much
  could be rented or commanded against it. A public testnet measures the first two (ADR 0014); the third needs
  rental-market data this repository does not have.
- **Hardware.** When a chip for the 120-byte header appears, and who builds it.
- **Value.** What LTR is worth, which decides how much hash rate the subsidy buys. This document gives no
  price and makes no forecast.

## Sources

- `crates/ltr-consensus/src/params.rs` (main's parameters), `docs/SPEC.md` (§2, §6.1, [SUBSIDY-1], [TX-2],
  [LOCK-2], [BLK-4], [CHAIN-1], [DIFF-1], [POL-1]).
- ADR 0006 (weight and the witness discount), ADR 0011 (one-minute blocks, amendment 1, the propagation
  measurement), ADR 0013 (launch period), ADR 0014 (borrowed hash power), ADR 0017 (mining hardware, option A),
  ADR 0005 amendment 2 (the CPU thread's hash rate), `docs/BENCHMARKS.md` (the machine).
- M. Rosenfeld, *Analysis of hashrate-based double spending*, 2014.
- `scripts/economics.py` computes every table and checks this document (`--check-doc`);
  `apps/website/src/economics.ts` and its test compare, and the test runs that check.

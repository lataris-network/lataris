// The English catalogue of the site: the source of every other language (docs/TRANSLATING.md). A text may
// carry inline markup: **bold**, *emphasis*, `code`, [words](target) (rich.tsx); {placeholders} are filled by the
// page; `key.one` / `key.other` are plural forms. Comments above a group tell a translator what it is.
export const en = {
  // ==== chrome
  // The pages: heading, document title (before " · Lataris"), navigation label, one-sentence description
  "route.home.h1": "Money that outlasts the machine.",
  "route.home.title": "Post-quantum money",
  "route.home.label": "Home",
  "route.home.description": "Lataris is proof-of-work money with post-quantum signatures from its first block: ML-DSA-65 (NIST FIPS 204).",
  "route.home.seo.title": "Lataris (LTR): a post-quantum cryptocurrency you can mine",
  "route.home.seo.description": "Lataris is a proof-of-work cryptocurrency with post-quantum signatures (ML-DSA-65, NIST FIPS 204) from its first block. Get a wallet, run a node or mine with a CPU.",
  "route.why.h1": "Why post-quantum signatures",
  "route.why.title": "Why Lataris",
  "route.why.label": "Why Lataris",
  "route.why.description": "What a quantum computer would put at risk, what it would not, and what Lataris does about it.",
  "route.why.seo.title": "Why a post-quantum cryptocurrency? Quantum risk · Lataris",
  "route.why.seo.description": "What a quantum computer could do to the signatures most cryptocurrencies use, what it could not, and why Lataris has used post-quantum signatures from its first block.",
  "route.how-it-works.h1": "How it works",
  "route.how-it-works.title": "How it works",
  "route.how-it-works.label": "How it works",
  "route.how-it-works.description": "Unspent outputs, ML-DSA-65 keys behind a hash, one-minute blocks, ASERT difficulty and versioned outputs.",
  "route.how-it-works.seo.title": "How Lataris works: blocks, keys and proof of work",
  "route.how-it-works.seo.description": "How a Lataris payment and block work: unspent outputs, ML-DSA-65 keys behind a hash, one-minute blocks, RandomX proof of work and difficulty that follows the hash rate.",
  "route.monetary-policy.h1": "Monetary policy",
  "route.monetary-policy.title": "Monetary policy",
  "route.monetary-policy.label": "Monetary policy",
  "route.monetary-policy.description": "The block subsidy, the halvings, the launch period, the total supply, and what a payment weighs and pays.",
  "route.monetary-policy.seo.title": "LTR supply, block reward and halvings · Lataris",
  "route.monetary-policy.seo.description": "How new LTR are made: the block reward, the halvings, the launch period and the total supply, computed from the consensus rules. Every coin is mined.",
  "route.cryptography.h1": "Cryptography",
  "route.cryptography.title": "Cryptography",
  "route.cryptography.label": "Cryptography",
  "route.cryptography.description": "What each primitive protects, what it assumes, and the risk that remains.",
  "route.cryptography.seo.title": "Post-quantum cryptography in Lataris: ML-DSA-65",
  "route.cryptography.seo.description": "The cryptography in Lataris, part by part: what each primitive protects, what it assumes, and the risk that remains.",
  "route.security.h1": "Security",
  "route.security.title": "Security",
  "route.security.label": "Security",
  "route.security.description": "What the cryptography protects, what it does not, and how to report a vulnerability.",
  "route.security.seo.title": "Security model and reporting vulnerabilities · Lataris",
  "route.security.seo.description": "What the cryptography in Lataris protects, what it does not protect, and how to report a vulnerability privately.",
  "route.download.h1": "Download Lataris",
  "route.download.title": "Download",
  "route.download.label": "Download",
  "route.download.description": "The desktop app for Windows, macOS and Linux, and how to check it.",
  "route.download.seo.title": "Download the Lataris wallet, node and miner",
  "route.download.seo.description": "Download Lataris for Windows, macOS, Linux and Android: the desktop app with a node and a wallet, the Android wallet and the miner. Open source, with signed checksums.",
  "route.wallets.h1": "Wallets",
  "route.wallets.title": "Wallets",
  "route.wallets.label": "Wallets",
  "route.wallets.description": "The desktop app, the web wallet, swaps on Testnet, payment requests, coin control, recovery words, offline signing, shared wallets, a pay page for shops and multisig.",
  "route.wallets.seo.title": "Lataris wallets: desktop, web and Android",
  "route.wallets.seo.description": "The Lataris wallets: desktop app, web wallet and Android app. Shared wallets, a pay page for shops, payment requests, recovery words and offline signing.",
  "route.run-a-node.h1": "Run a node",
  "route.run-a-node.title": "Run a node",
  "route.run-a-node.label": "Run a node",
  "route.run-a-node.description": "latarisd from the command line, or the desktop app: networks, pruning, Tor and onion peers.",
  "route.run-a-node.seo.title": "Run a Lataris node on Windows, macOS or Linux",
  "route.run-a-node.seo.description": "How to run a Lataris full node with the desktop app or from the command line: networks, the data folder, pruning and disk space, and Tor peers.",
  "route.mining.h1": "Mining",
  "route.mining.title": "Mining",
  "route.mining.label": "Mining",
  "route.mining.description": "Mining Lataris with RandomX on ordinary processors, solo or through a pool, and the memory fast mining needs.",
  "route.mining.seo.title": "Mine Lataris (LTR) with a CPU: PC and Android",
  "route.mining.seo.description": "How to mine Lataris with RandomX on an ordinary computer or an Android phone, solo or through a pool: the software, the memory it needs, rewards and measured hash rates.",
  "route.testnet.h1": "Testnet",
  "route.testnet.title": "Testnet",
  "route.testnet.label": "Testnet",
  "route.testnet.description": "Testnet, a separate public network with coins that have no value: its seeds, explorer, wallet and faucet, how to join it, and how to run its services.",
  "route.testnet.seo.title": "Lataris Testnet: free test coins, faucet and explorer",
  "route.testnet.seo.description": "Try Lataris with coins that have no value: the Testnet’s faucet, web wallet and explorer, how to join it with a node, and how to run its services.",
  "route.developers.h1": "Developers",
  "route.developers.title": "Developers",
  "route.developers.label": "Developers",
  "route.developers.description": "The code, the specification, the node and wallet APIs, SDKs for TypeScript, Rust and Python, and how to contribute.",
  "route.developers.seo.title": "Lataris for developers: API, SDKs and specification",
  "route.developers.seo.description": "Build on Lataris: the source code, the specification, the node and wallet APIs, and SDKs for TypeScript, Rust and Python.",
  "route.community.h1": "Community",
  "route.community.title": "Community",
  "route.community.label": "Community",
  "route.community.description": "Every official Lataris channel on one page: X, Telegram, Discord and GitHub, and how to take part.",
  "route.community.seo.title": "Lataris community: official X, Telegram, Discord and GitHub",
  "route.community.seo.description": "Every official Lataris channel on one page: X for news, Telegram for announcements and chat, Discord for support, GitHub for code. Admins never message you first.",
  "route.status.h1": "Service status",
  "route.status.title": "Status",
  "route.status.label": "Status",
  "route.status.description": "The current state of each public service, checked once a minute.",
  "route.status.seo.title": "Lataris network and service status",
  "route.status.seo.description": "Whether the Lataris explorer, web wallet and Testnet services are up right now, checked once a minute, with any current incidents.",
  "route.faq.h1": "Frequently asked questions",
  "route.faq.title": "FAQ",
  "route.faq.label": "FAQ",
  "route.faq.description": "Short answers: what Lataris is, how to get it and LTR, how to mine, how to report a security issue.",
  "route.faq.seo.title": "Lataris FAQ: wallet, mining, LTR and Testnet",
  "route.faq.seo.description": "Short answers about Lataris: what it is, how to get a wallet and LTR, how to mine, why syncing takes time, lost passwords, and how to report a security issue.",
  "route.notfound.h1": "Page not found",
  "route.notfound.title": "Page not found",
  "card.alt": "Lataris. Money that outlasts the machine.",

  // Navigation and footer
  "group.Learn": "Learn",
  "group.Use": "Use",
  "group.Build": "Build",
  "nav.main": "Main",
  "nav.menu": "Menu",
  "nav.explorer": "Explorer",
  "nav.pages": "Pages",
  "nav.project": "Project",
  "nav.home": "Lataris, home",
  "nav.spec": "Specification",
  "nav.apis": "APIs",
  "nav.sdks": "SDKs",
  "footer.github": "GitHub",
  "footer.sitemap": "Sitemap",
  "footer.releases": "Releases",
  "footer.report": "Report a vulnerability",

  // Page furniture
  "page.on_this_page": "On this page",
  "note.warning": "Warning",
  "note.note": "Note",

  // The documents the pages link to (sources.ts)
  "doc.docs": "Documentation",
  "doc.spec": "Specification",
  "doc.threatModel": "Threat model",
  "doc.cryptography": "The cryptography reference",
  "doc.security": "The security policy",
  "doc.benchmarks": "Benchmarks",
  "doc.economics": "The economics paper",
  "doc.launch": "Launch principles",
  "doc.rescue": "The rescue draft",
  "doc.node": "The node guide",
  "doc.rpc": "Node API",
  "doc.wallet": "Wallet guide",
  "doc.pay": "The pay page guide",
  "doc.swaps": "Swaps guide",
  "doc.sdk": "SDK guide",
  "doc.release": "Release guide",
  "doc.testnet": "Testnet guide",
  "doc.mining": "Mining guide",
  "doc.pool": "Pool protocol",
  "doc.contributing": "Contributing",
  "doc.lip": "The LIP process",

  // The desktop app's download block (Wallets, Run a node)
  "dd.intro": "The Lataris desktop app runs a node and a wallet on your computer. It joins the main network by default, with Testnet one setting away, and your keys never leave your computer.",
  "dd.first_run": "The first run asks for a data folder and a full or a pruned node, then finds peers by itself.",
  "dd.wallet": "The wallet opens in its own window and signs in by itself. Nothing but your computer can reach it.",
  "dd.quit": "Quitting stops the wallet and the node. The Developer menu also starts a private Regtest network.",
  "dd.version": "Version {version}",
  "dd.windows.caption": "Windows 10 or 11, 64-bit",
  "dd.windows.download": "Download for Windows",
  "dd.mac.caption": "macOS {version} or newer",
  "dd.mac.arm": "Apple silicon",
  "dd.mac.intel": "Intel",
  "dd.linux.caption": "64-bit Linux with glibc {glibc} or newer (Ubuntu {ubuntu} or newer, Debian {debian} or newer)",
  "dd.linux.deb": "Download the .deb",
  "dd.linux.appimage": "Download the AppImage",
  "dd.all": "[All downloads, and how to check them](/download)",
  "dd.check.title": "Check a download",
  "dd.check.text": "Each release lists the SHA-256 of its files in SHA256SUMS, signed by the maintainers. The [Download page](/download#check) has the command for each system. A match shows that you have the file the maintainers built.",
  "dd.check.more": "How to verify a release’s signatures",

  // ==== home
  // The first screen: a wall of safe-deposit boxes, one open, the closed doors carrying figures on name plates
  "home.wall.subline": "Signatures built on lattice mathematics, designed to resist quantum computers.",
  "home.wall.cta": "Open your wallet",
  "home.wall.how": "How it works",
  // The four name plates: a term, then its figure
  "home.wall.supply.term": "Supply · at most",
  "home.wall.supply.value": "{supply} LTR",
  "home.wall.signature.term": "ML-DSA-65 signature",
  "home.wall.signature.value": "{bytes} bytes",
  "home.wall.blocktime.term": "Block time",
  "home.wall.blocktime.value": "{minutes} minute target",
  "home.wall.key.term": "Public key",
  "home.wall.key.value": "{bytes} bytes",

  // Box 1039: the two locks (a hash of the key, then the post-quantum signature)
  "home.locks.title": "Two locks on every coin",
  "home.locks.lead": "A coin is not guarded by a signature alone. A standard output stores a 32-byte hash of its owner’s public key, never the key itself.",
  "home.locks.hash.title": "A hash",
  "home.locks.hash.text": "The output holds a hash of the public key. Until the coin is spent, the key is not on the chain. A quantum attack on signatures needs the public key, so an attacker has only a 256-bit hash to work from.",
  "home.locks.sig.title": "A post-quantum signature",
  "home.locks.sig.text": "To spend it, the owner reveals the {key}-byte ML-DSA-65 public key behind the hash and signs the transaction. The {signature}-byte signature covers the network and every amount spent.",
  "home.locks.after": "Spending reveals the key, so wallets use a fresh address for every payment. If ML-DSA itself ever fails, the drafted [rescue rule](/cryptography#rescue) would let owners prove ownership a third way, through the secret behind their key.",

  // Box 1040: the consensus rules as a two-column table
  "home.rules.title": "The rules",
  "home.rules.caption": "Lataris, rule by rule",
  "home.rules.col.what": "What",
  "home.rules.col.lataris": "Lataris",
  "home.rules.ledger": "Ledger",
  "home.rules.ledger.value": "Unspent transaction outputs (UTXO)",
  "home.rules.pow": "Proof of work",
  "home.rules.pow.value": "RandomX, a proof of work designed for ordinary processors",
  "home.rules.chain": "Which chain wins",
  "home.rules.chain.value": "The valid chain with the most work. A tie goes to the chain seen first.",
  "home.rules.supply": "Supply",
  "home.rules.supply.value": "At most {supply} LTR, halving about every {years} years",
  "home.rules.signatures": "Signatures",
  "home.rules.signatures.value": "ML-DSA-65 (NIST FIPS 204)",
  "home.rules.spending": "Spending conditions",
  "home.rules.spending.value": "Typed, versioned outputs for a single key, M-of-N multisig or data. Time locks are fields of the transaction.",
  "home.rules.difficulty": "Difficulty",
  "home.rules.difficulty.value": "ASERT, adjusted at every block",
  "home.rules.interval": "Block interval",
  "home.rules.interval.value": "1 minute (target)",
  "home.rules.peers": "Peer connections",
  "home.rules.peers.value": "Encrypted with ML-KEM-768 and X25519 together",

  // Box 1041: the programs, a name plate and one line each
  "home.built.title": "The software",
  "home.built.lead": "Every program follows the same numbered specification.",
  "home.built.node": "Node",
  "home.built.node.text": "A full node that checks every rule and relays blocks over encrypted connections. See [Run a node](/run-a-node).",
  "home.built.wallet": "Wallet",
  "home.built.wallet.text": "A wallet service on your own computer, with a web wallet and a command line, for your own wallet or a [shared wallet](/wallets#shared-wallets). A shop can also run its [pay page](/wallets#pay-page) on it. See [Wallets](/wallets).",
  "home.built.desktop": "Desktop app",
  "home.built.desktop.text": "Runs a node and the wallet together on Windows, macOS and Linux. [Download it](/download).",
  "home.built.explorer": "Explorer",
  // {link} is the link "Open the explorer" (home.built.explorer.link)
  "home.built.explorer.text": "Blocks, payments, addresses, the mempool and the supply. {link}.",
  "home.built.explorer.link": "Open the explorer",
  "home.built.miner": "Miner",
  "home.built.miner.text": "Mines on ordinary processors, solo or through a pool. See [Mining](/mining).",
  "home.built.pos": "Point of sale",
  "home.built.pos.text": "A till for a shop counter: it asks for a payment and shows when it is paid. Built on the [TypeScript SDK](/developers#sdks).",

  // Box 1042: the closing call to action
  "home.join.title": "Start on the main network",
  "home.join.text": "The main network started at {date}, from a genesis block fixed in the code. Download the desktop app, which joins it by default, or open your wallet in the browser. Every coin is mined.",
  // Before the launch ceremony, in place of home.join.text: the start time is not known yet.
  "home.join.provisional": "The main network starts at its genesis, published at launch. Download the desktop app, which joins it by default, or open your wallet in the browser. Every coin is mined.",
  "home.join.link": "Download the app",
  // [Testnet](/testnet) is the link to the Testnet page; keep the name Testnet
  "home.join.testnet": "To try Lataris first, use [Testnet](/testnet): a separate network whose coins have no value.",

  // The drawings (shared by several pages). {n} is a number of bytes.
  "draw.bytes": "{n}\u00a0bytes",
  // The two locks, drawn to scale: the output's hash, then what the owner reveals to spend it
  "draw.locks.caption": "Two locks, in bytes, to scale",
  "draw.locks.until": "Until the coin is spent",
  "draw.locks.output": "The output: a hash of the public key",
  "draw.locks.reveals": "To spend it, the owner reveals",
  "draw.locks.key": "The ML-DSA-65 public key",
  "draw.locks.signature": "A signature over the transaction",
  // The block header drawn to scale, with its fields (the field names themselves stay as code)
  "draw.header.caption": "The block header, {n}\u00a0bytes, to scale",
  "draw.header.version": "the header’s version",
  "draw.header.prev_hash": "the previous block’s hash",
  "draw.header.merkle_root": "the merkle root of the transaction ids",
  "draw.header.witness_root": "the merkle root of the witness ids",
  "draw.header.time": "the block’s time, 64-bit",
  "draw.header.bits": "the target, in compact form",
  "draw.header.nonce": "the 64-bit nonce a miner varies",
  "draw.header.source": "A miner varies the filled cells until the header’s RandomX hash is at or below the target.",
  // The supply curve. {first}, {second}, {fourth}: percentages of the supply; {rest}: the number of remaining eras
  "draw.supply.label": "The supply issued by the end of each era, to scale",
  "draw.supply.sentence": "{first} % is issued in the first era (about {years} years), {second} % by the end of the second and {fourth} % by the end of the fourth. The last {rest} eras add the rest.",
  // Axis ticks of the supply curve: a percentage; the start; a number of years ("y" short for years)
  "draw.supply.tick.pct": "{p}%",
  "draw.supply.tick.launch": "launch",
  "draw.supply.tick.years": "{years} y",
  // Keys and signatures to scale (the first row reuses draw.locks.output)
  "draw.sizes.caption": "Keys and signatures, in bytes, to scale",
  "draw.sizes.mldsa_key": "ML-DSA-65 public key",
  "draw.sizes.mldsa_sig": "ML-DSA-65 signature",
  "draw.sizes.slh_key": "SLH-DSA-SHA2-128s public key",
  "draw.sizes.slh_sig": "SLH-DSA-SHA2-128s signature",
  "draw.rates.caption": "Measured hash rates, to scale",

  // ==== why
  "why.sides.label": "What a quantum computer would and would not break",
  "why.sides.break": "Would break",
  "why.sides.break.1": "ECDSA and Schnorr signatures",
  "why.sides.break.2": "RSA",
  "why.sides.break.3": "Elliptic-curve Diffie-Hellman",
  "why.sides.break.why": "Shor’s algorithm recovers the private key from the public key.",
  "why.sides.keep": "Would not break",
  "why.sides.keep.1": "SHA-256 hashes",
  "why.sides.keep.2": "Proof of work",
  "why.sides.keep.3": "Recovery words",
  "why.sides.keep.why": "Grover’s algorithm only speeds up a search by a square root.",
  "why.lede": "A large enough quantum computer would break the signatures that guard most coins today. It would not break everything, and nobody knows when, or whether, one will exist.",

  "why.breaks.title": "What a quantum computer would break",
  "why.breaks.p1": "Shor’s algorithm, run on a large, error-corrected quantum computer, recovers a private key from its public key for the schemes in wide use: ECDSA and Schnorr signatures on elliptic curves, RSA, and elliptic-curve Diffie-Hellman key exchange. Most coins in use today are signed with one of these.",
  "why.breaks.p2": "On a chain signed with those schemes, a capable attacker could spend two kinds of coin.",
  "why.breaks.li1": "Any coin whose public key is already visible, at an address that was reused or spent from before.",
  "why.breaks.li2": "Any coin at the moment its owner spends it, while the transaction, and with it the public key, waits to be mined.",
  "why.breaks.p3": "The second case is why hiding keys behind hashes is not enough on its own. Every coin shows its key when it moves.",

  "why.not.title": "What it would not break",
  "why.not.hash": "**Hash functions.** Grover’s algorithm speeds up a search by a square root. A 256-bit SHA-256 output keeps about 128-bit security against finding a preimage, which is what addresses, transaction ids and merkle trees rely on.",
  "why.not.pow": "**Proof of work.** A quadratic speed-up in mining would be a change in hash rate, and the difficulty adjustment absorbs it.",
  "why.not.words": "**Recovery words.** 24 words carry 256 bits of entropy, which leaves 128 bits against Grover’s search.",

  "why.when.title": "When: nobody knows",
  "why.when.p1": "Whether a quantum computer large enough to run Shor’s algorithm against these curves will be built, and when, is uncertain. Published estimates differ widely.",
  "why.when.p2": "Two things do not depend on the date. Changing the signature scheme of a chain in use needs every holder to move their coins, while a new chain can choose its scheme from the start. And traffic recorded today can be decrypted later by whoever builds such a machine (“harvest now, decrypt later”). That is why Lataris also encrypts its peer connections with a post-quantum key exchange.",

  "why.does.title": "What Lataris does about it",
  "why.does.li1": "Every spend is signed with **ML-DSA-65**, NIST’s primary standardised post-quantum signature (FIPS 204), at security category 3. It is designed to resist known quantum attacks on signatures.",
  "why.does.li2": "Public keys stay behind a 256-bit hash until a coin is spent.",
  "why.does.li3": "Peer connections use a hybrid key exchange, ML-KEM-768 together with X25519. The session keys stay secret while either holds.",
  "why.does.li4": "Outputs carry a version number, so a new signature scheme can be added later by a soft fork.",
  "why.does.li5": "For a break of ML-DSA itself there are two fallbacks: hash-based SLH-DSA and hybrid outputs, which run on regtest, and a drafted hash-preimage rescue rule. See [Cryptography](/cryptography).",

  "why.limits.title": "The limits",
  "why.limits.warn": "Post-quantum signatures are not a guarantee. ML-DSA is far younger than ECDSA. Its security rests on the hardness of lattice problems (Module-LWE and Module-SIS), which may yet be attacked by quantum or classical means.",
  "why.limits.size": "Post-quantum signatures also cost space. A public key is {key} bytes and a signature {signature} bytes, so a simple payment takes {payment} bytes. See [what a payment weighs and pays](/monetary-policy#fees).",
  "why.limits.more": "The threat model",

  // ==== how
  "how.lede": "Lataris is proof-of-work money built from unspent outputs, a most-work chain and post-quantum signatures. Here are the parts and how they fit.",

  "how.utxo.title": "Coins are unspent outputs",
  "how.utxo.p1": "There are no accounts. A transaction spends earlier outputs and creates new ones. The coins a wallet owns are the unspent outputs its keys can unlock (the UTXO set). Inputs must add up to at least the outputs, and the difference is the fee.",
  "how.utxo.p2": "Witnesses (the public keys and signatures) are kept apart from the rest of a transaction, and the transaction id does not cover them, so nobody can change a transaction’s id without its keys.",

  "how.outputs.title": "Hash-committed ML-DSA-65 outputs",
  "how.outputs.p1": "An output’s lock is a version byte and a program. The standard lock, version 1, stores only a hash of its owner’s ML-DSA-65 public key:",
  "how.outputs.p2": "To spend it, the witness must give a public key that hashes to the program, and an ML-DSA-65 signature (FIPS 204, pure mode, hedged) that verifies under it. The signed message commits to the genesis block, so a signature cannot be replayed on another network, and to the amount and lock of every output the transaction spends, so an offline signer can check the fee without the earlier transactions. The context string `\"LATARIS/tx/v1\"` keeps the signature from meaning anything to another protocol.",
  "how.outputs.p3": "ML-DSA signatures are large, so a single-input payment weighs about {weight} weight units, most of it witness. Witness bytes count a quarter of other bytes toward the block weight.",

  "how.versions.title": "Versioned outputs instead of a script language",
  "how.versions.p1": "Lataris has no script language. Payments, multisig and time locks need no interpreter, and script interpreters have been a large source of consensus bugs. Unknown versions are valid but never relayed, which leaves a soft-fork path for new signature schemes.",
  "how.versions.caption": "Output versions",
  "how.versions.col.version": "Version",
  "how.versions.col.name": "Name",
  "how.versions.col.program": "Program",
  "how.versions.col.spend": "Spend",
  "how.versions.col.active": "Active on",
  // The output versions table, one row per version: its name, what its program holds, what spends it, where it is active
  "how.versions.v0.name": "Data carrier",
  "how.versions.v0.program": "0–80 bytes of anything",
  "how.versions.v0.spend": "Never: value 0, not added to the UTXO set",
  "how.versions.v1.name": "P2PQH (single key)",
  "how.versions.v1.program": "32-byte hash of an ML-DSA-65 public key",
  "how.versions.v1.spend": "Public key ({key} bytes) and signature ({signature} bytes)",
  "how.versions.v2.name": "P2PQMS (M-of-N multisig)",
  "how.versions.v2.program": "32-byte hash of a policy: M, N (up to 16) and the N public keys",
  "how.versions.v2.spend": "The policy and exactly M signatures",
  "how.versions.v3.name": "P2SLH (hash-based, SLH-DSA)",
  "how.versions.v3.program": "Hash of a SLH-DSA-SHA2-128s public key",
  "how.versions.v3.spend": "Public key (32 bytes) and signature ({signature} bytes)",
  "how.versions.v4.name": "Hybrid (ML-DSA and SLH-DSA)",
  "how.versions.v4.program": "Hash of both public keys",
  "how.versions.v4.spend": "Both signatures",
  "how.versions.reserved.name": "Reserved",
  "how.versions.reserved.program": "0–80 bytes",
  "how.versions.reserved.spend": "Anyone-can-spend by consensus, never relayed: wallets never create them",
  "how.versions.active.every": "Every network",
  "how.versions.active.regtest": "Regtest. Reserved on the testnet and main",
  "how.versions.active.none": "None",
  "how.versions.p2": "Time locks are fields of the transaction: an absolute lock time, and a relative lock for each input. With no script language there are no hash-time-locked contracts, so payment channels would need a later soft fork.",

  "how.blocks.title": "Blocks and proof of work",
  "how.blocks.p1": "A block header is 120 bytes: version, the previous block’s hash, two merkle roots (transaction ids and witness ids), a 64-bit time, the target and a 64-bit nonce. Its RandomX hash, keyed by an earlier block that changes about every three days, must be at or below the target. A block is named by the double SHA-256 of its header. The valid chain with the most work is the active one.",
  "how.blocks.p2": "Merkle trees use tagged hashes and never duplicate an odd leaf. That rules out two known ambiguities, the duplicated leaf and the 64-byte transaction.",
  "how.blocks.p3": "On main, a block may weigh at most {weight} weight units: about {payments} single-input payments.",
  "how.blocks.p4": "RandomX runs random programs over a 2 GiB dataset, the kind of work ordinary processors do best. See [Mining](/mining).",

  "how.minute.title": "One-minute blocks",
  "how.minute.p1": "Main targets a block every {spacing} seconds. A new coinbase output can be spent after {maturity} blocks, about {hours} hours. Compact block relay keeps stale blocks rare: on an emulated network of six nodes on three continents, full blocks went stale at a rate of 0.19% with warm mempools, and 0.48% in a deliberately cold worst case.",
  "how.minute.p2": "Security comes from the work on top of a payment, so the wallet counts confirmations in time, not in blocks. It never calls a payment final.",
  "how.confs.caption": "Confirmations on one-minute blocks",
  "how.confs.col.n": "Confirmations",
  "how.confs.col.time": "Network work on top",
  "how.confs.col.fit": "Enough for",
  "how.confs.1.time": "about 1 minute",
  "how.confs.1.fit": "small payments",
  "how.confs.10.time": "about 10 minutes",
  "how.confs.10.fit": "everyday amounts",
  "how.confs.60.time": "about 1 hour",
  "how.confs.60.fit": "large amounts",

  "how.asert.title": "Difficulty: ASERT, every block",
  // {halflife} is a number of seconds
  "how.asert.p1": "The difficulty is recomputed for every block with ASERT (the aserti3-2d construction), in integer arithmetic. It depends only on an anchor block and the latest block. Every two days ({halflife} s) behind schedule halves the difficulty, and every two days ahead doubles it.",
  "how.asert.p2": "The half-life is one hour until block {height} (about {days} days). Then ASERT re-anchors on that block and uses two days. The fast start keeps any miner from collecting cheap coins while the difficulty finds the real hash rate. See [the launch period](/monetary-policy#launch).",

  "how.addresses.title": "Addresses",
  // {main}, {testnet}, {regtest}: the address prefixes, which stay as code
  "how.addresses.p1": "Addresses are Bech32m and say which network they belong to: `{main}1…` on main, `{testnet}1…` on the testnet, `{regtest}1…` on regtest. Single-key and multisig outputs have addresses on every network. Savings outputs (versions 3 and 4) have addresses only where they are active: on regtest.",

  "how.network.title": "The network",
  "how.network.p1": "Nodes sync headers first, relay blocks in compact form and relay transactions by witness id. Connections are encrypted by default (transport v2) with keys from ML-KEM-768 and X25519 together, and fall back to plain v1 for peers without it. An operator can pin a peer’s identity, an ML-DSA-65 key. Other connections are encrypted but not authenticated. Tor and I2P peers are supported.",
  "how.network.more": "Read the specification",

  // ==== monetary
  "monetary.lede": "Every coin is mined, on a schedule fixed in the consensus rules. Every figure here is computed exactly, in integers, from those rules.",

  // The page's side panel: the schedule's terms, a label and its value each
  "monetary.side.title": "The schedule",
  "monetary.side.unit": "Unit",
  "monetary.side.unit.value": "1 LTR = {units} base units",
  "monetary.side.subsidy": "Subsidy",
  "monetary.side.subsidy.value": "{coins} LTR per block in the first era",
  "monetary.side.halving": "Halving interval",
  "monetary.side.halving.value": "every {blocks} blocks (about {years} years at one block a minute)",
  "monetary.side.last": "Last subsidy",
  // {units} is the last era's subsidy in base units (1)
  "monetary.side.last.value": "era {era} pays {coins} LTR ({units} base unit) a block and ends at height {height}, after about {years} years. After that, miners earn fees only",
  "monetary.side.maturity": "Coinbase maturity",
  "monetary.side.maturity.value": "{blocks} blocks (about {hours} hours) before a mined coin can be spent",
  "monetary.side.claim": "What a miner may claim",
  "monetary.side.claim.value": "at most the subsidy plus the block’s fees",
  // A value that does not exist for these parameters
  "monetary.none": "none",
  // The name plate under the lede, above the total supply figure
  "monetary.plate.label": "The total supply, at most",
  "monetary.plate.source": "The sum of the subsidy over every era, less the launch’s free blocks.",

  "monetary.schedule.title": "The subsidy and the halvings",
  // `h` is the block height; the formula in backticks stays as code
  "monetary.schedule.p1": "The subsidy at height `h` is `{initial} >> (h / {interval})` base units, a right shift in integers. Because {initial} becomes odd after {halvings} halvings, later halvings round down.",
  "monetary.eras.summary": "All {eras} eras with a subsidy",
  "monetary.eras.caption": "The subsidy, era by era (main)",
  "monetary.eras.col.era": "Era",
  "monetary.eras.col.heights": "Heights",
  "monetary.eras.col.starts": "Starts after",
  "monetary.eras.col.subsidy": "Subsidy per block",
  // A range of block heights
  "monetary.eras.heights": "{from} – {to}",
  "monetary.eras.starts.launch": "launch",
  "monetary.eras.starts.years": "about {years} years",
  "monetary.eras.subsidy": "{coins} LTR",
  "monetary.eras.p1": "Era {era} starts at height {height}: height 0 is the genesis block, which pays nothing. Heights 1 to {free} paid nothing either (the launch period below). The rest of the era pays {coins} LTR a block.",

  "monetary.launch.title": "The launch period",
  "monetary.launch.p1": "A new chain starts at its easiest difficulty. Without a rule against it, whoever arrived first with a lot of hash rate would mine many blocks quickly and cheaply before the difficulty caught up. Two rules prevent it: the first has run its course, and the second is still running.",
  "monetary.launch.li1": "Blocks 1 to {free} (about {days} days) paid **no subsidy**, only fees, so there was nothing to win by racing the difficulty. Since block {first}, every block pays the subsidy plus fees.",
  // {halflife} is a number of seconds; {times} how many times faster than with the two-day half-life
  "monetary.launch.li2": "Until block {height} (about {days} days) the difficulty half-life is one hour ({halflife} s), not two days, so a jump in hash rate is absorbed {times} times faster. Then ASERT re-anchors on that block and continues smoothly.",
  "monetary.launch.p2": "In a simulation of the launch, a miner with 1 EH/s gains about 0.03–0.06% of the supply above its fair share, against 1–3% without these rules.",
  "monetary.launch.p3": "The free blocks issued nothing, so the supply is {coins} LTR lower than the plain schedule. The halving heights do not move.",

  "monetary.supply.title": "The total supply",
  "monetary.supply.total.value": "at most {coins} LTR (`{units}` base units)",
  "monetary.supply.cap": "The cap any amount must respect",
  "monetary.supply.cap.value": "{coins} LTR ({units} base units)",
  "monetary.supply.p1": "The figure is the sum of the subsidy over every era, less the {free} free blocks and less height 0, the genesis block, whose only output is worth 0. The node and an independent reference implementation both sum the schedule and reach the same figure.",
  "monetary.supply.p2": "It is a ceiling. A miner may claim less than the subsidy, and what it does not claim is never issued.",
  "monetary.supply.p3": "Three figures to check by hand. The subsidy at height 1 is {first} LTR, at height {height2} it is {second} LTR, and at height {height3} it is {third} LTR.",

  "monetary.fees.title": "What a payment weighs and pays",
  "monetary.fees.p1": "Miners earn the subsidy and the fees. The subsidy halves every era, so over time the fees take its place. An ordinary payment, one input to two outputs, weighs {weight} weight units, most of it the ML-DSA-65 public key and signature, and pays its fee per virtual byte ({vsize} vB).",
  "monetary.fees.label": "Payments and fees",
  "monetary.fees.block": "Payments in a full block",
  "monetary.fees.block.value": "{payments}, as the node builds it, about {perDay} a day",
  "monetary.fees.lowest": "Lowest fee rate relayed",
  "monetary.fees.lowest.value": "1 base unit per vB",
  "monetary.fees.parity": "Fees that match the first era’s subsidy",
  "monetary.fees.parity.value": "{rate} base units per vB, with every block full of ordinary payments",
  "monetary.fees.p2": "Raising the block weight limit later is a hard fork and lowering it a soft fork, so main starts at the lower limit.",
  "monetary.fees.more": "The economics paper, with every formula",

  "monetary.premine.title": "No premine",
  "monetary.premine.li1": "The genesis block’s only transaction has one output, worth 0. It is a data carrier, which cannot be spent and adds nothing to the UTXO set.",
  "monetary.premine.li2": "No founder reward, no token sale, no allocation of any kind. Every coin is mined, and the coinbase rule allows only the subsidy plus fees.",
  "monetary.premine.li3": "No admin key, alert key or kill switch, and no remotely changeable checkpoints.",
  "monetary.premine.p1": "The main network’s genesis block is fixed in the code, not mined, and carries its start time, {date}. Nodes accept main blocks only from two hours before that time onwards.",
  // Before the launch ceremony, in place of monetary.premine.p1: the start time is not known yet.
  "monetary.premine.provisional": "The main network’s genesis block is not mined, and it is published at launch with its start time. Nodes accept main blocks only from two hours before that time onwards.",
  "monetary.premine.more": "The launch principles",

  "monetary.other.title": "Other networks",
  "monetary.other.p1": "The testnet takes main’s subsidy and halving with {spacing}-second blocks, a maturity of {maturity} blocks and no launch period. Regtest pays {coins} LTR a block and halves every {interval} blocks, so tests reach spendable coins after {blocks} blocks. [Run a node](/run-a-node) shows how to start them.",

  // ==== crypto
  "crypto.lede": "Lataris rests on a small set of standardised primitives. Each one protects something specific, on a stated assumption, with a risk that remains.",

  // The table "What protects what": one row per asset, five columns
  "crypto.assurance.title": "What protects what",
  "crypto.assurance.caption": "Asset, threat, protection, assumption and remaining risk",
  "crypto.assurance.col.asset": "Asset",
  "crypto.assurance.col.threat": "Threat",
  "crypto.assurance.col.protection": "Protection",
  "crypto.assurance.col.assumption": "Assumption",
  "crypto.assurance.col.risk": "Remaining risk",

  "crypto.assurance.spend.asset": "Spending a coin",
  "crypto.assurance.spend.threat": "A forged signature, by a classical or a quantum attacker",
  "crypto.assurance.spend.protection": "ML-DSA-65, pure mode, hedged signing, context string `\"LATARIS/tx/v1\"`, strict FIPS 204 decoding",
  "crypto.assurance.spend.assumption": "Module-LWE and Module-SIS are hard (NIST category 3), and the implementation is right",
  "crypto.assurance.spend.risk": "Lattice cryptanalysis, or a flaw in the implementation",

  "crypto.assurance.unspent.asset": "A coin not yet spent",
  "crypto.assurance.unspent.threat": "Shor’s algorithm run against its public key",
  "crypto.assurance.unspent.protection": "The output holds only a 256-bit tagged hash of the key until the coin is spent",
  "crypto.assurance.unspent.assumption": "SHA-256 preimage resistance (about 128 bits against Grover)",
  "crypto.assurance.unspent.risk": "Reusing an address reveals its key. A spend shows the key while it waits in the mempool",

  "crypto.assurance.tx.asset": "Transactions",
  "crypto.assurance.tx.threat": "Replay on another network or another input, or reuse of a signature by another protocol",
  "crypto.assurance.tx.protection": "The signed message commits to the genesis hash, the input index, every spent amount and lock, and a context string",
  "crypto.assurance.tx.assumption": "Tagged SHA-256 is collision resistant",
  "crypto.assurance.tx.risk": "A flaw in the signature-hash design",

  "crypto.assurance.agreement.asset": "Agreement on the chain",
  "crypto.assurance.agreement.threat": "Two implementations disagreeing on which blocks or signatures are valid (a chain split)",
  "crypto.assurance.agreement.protection": "A numbered specification, canonical encodings and strict decoding",
  "crypto.assurance.agreement.assumption": "The specification is unambiguous",
  "crypto.assurance.agreement.risk": "An ambiguity in the specification",

  "crypto.assurance.traffic.asset": "Peer traffic",
  "crypto.assurance.traffic.threat": "Eavesdropping, recording for a future quantum computer, or tampering",
  "crypto.assurance.traffic.protection": "Transport v2: ML-KEM-768 and X25519 together, HKDF-SHA256, ChaCha20-Poly1305, a new key every 224 packets",
  "crypto.assurance.traffic.assumption": "ML-KEM-768 or X25519 holds (either is enough)",
  "crypto.assurance.traffic.risk": "Unpinned connections are not authenticated. An attacker in the path from the start can read them or force plain v1",

  "crypto.assurance.pinned.asset": "A peer the operator trusts",
  "crypto.assurance.pinned.threat": "An attacker sitting between two pinned nodes",
  "crypto.assurance.pinned.protection": "The peer signs the session id with its ML-DSA-65 identity key",
  "crypto.assurance.pinned.assumption": "ML-DSA-65, and the identity key file stays secret",
  "crypto.assurance.pinned.risk": "Only pinned peers are authenticated",

  "crypto.assurance.wallet.asset": "The wallet file",
  "crypto.assurance.wallet.threat": "Theft of the disk, or of a copy of the wallet file",
  "crypto.assurance.wallet.protection": "Argon2id (64 MiB, 3 passes) and XChaCha20-Poly1305, with the header authenticated",
  "crypto.assurance.wallet.assumption": "A strong password",
  "crypto.assurance.wallet.risk": "Keys in memory may be copied by moves, the allocator or swap",

  "crypto.assurance.words.asset": "The 24 recovery words",
  "crypto.assurance.words.threat": "Guessing, with Grover’s search",
  "crypto.assurance.words.protection": "256 bits of entropy and hardened-only key derivation",
  "crypto.assurance.words.assumption": "The words are kept secret and safe",
  "crypto.assurance.words.risk": "Loss or theft of the recovery words",

  "crypto.assurance.pow.asset": "Proof of work",
  "crypto.assurance.pow.threat": "A quantum speed-up of mining",
  "crypto.assurance.pow.protection": "Difficulty adjustment absorbs any change in hash rate",
  "crypto.assurance.pow.assumption": "RandomX",
  "crypto.assurance.pow.risk": "Hash rate rented or built by an attacker, which a young chain may not outweigh",

  "crypto.assurance.break.asset": "Every coin, if ML-DSA breaks",
  "crypto.assurance.break.threat": "Anyone able to sign for a known public key",
  "crypto.assurance.break.protection": "Hash-based and hybrid outputs, active on regtest, and the drafted rescue rule below",
  "crypto.assurance.break.assumption": "Hash functions only",
  "crypto.assurance.break.risk": "Neither is active on the testnet or main: there, a signature break exposes every revealed key",

  "crypto.assurance.more": "The threat model, with the evidence for each protection",

  // The table of primitives: name, what it is used for, its sizes ("B" is bytes)
  "crypto.primitives.title": "The primitives",
  "crypto.primitives.caption": "Cryptographic primitives and where they are used",
  "crypto.primitives.col.name": "Primitive",
  "crypto.primitives.col.use": "Used for",
  "crypto.primitives.col.sizes": "Sizes",
  "crypto.primitives.tagged": "SHA-256, tagged",
  "crypto.primitives.mldsa.use": "Transaction signatures and peer identity",
  "crypto.primitives.mldsa.sizes": "public key {key} B, signature {signature} B",
  "crypto.primitives.slhdsa.use": "Hash-based and hybrid outputs, active on regtest only",
  "crypto.primitives.slhdsa.sizes": "public key 32 B, signature {signature} B",
  "crypto.primitives.mlkem.use": "Peer key exchange, with X25519",
  "crypto.primitives.mlkem.sizes": "key {key} B, ciphertext {ciphertext} B",
  "crypto.primitives.randomx.use": "Proof of work",
  "crypto.primitives.randomx.sizes": "256 MiB cache, 2 GiB dataset",
  "crypto.primitives.sha.use": "Block and transaction ids, merkle trees, output programs",
  "crypto.primitives.hmac.use": "Wallet seeds and hardened key derivation",
  "crypto.primitives.hmac.sizes": "24 words",
  "crypto.primitives.argon.use": "The encrypted wallet file",
  "crypto.primitives.argon.sizes": "64 MiB, 3 passes",
  "crypto.primitives.hkdf.use": "Peer transport packets",
  "crypto.primitives.hkdf.sizes": "new key every 224 packets",
  "crypto.primitives.library": "The ML-DSA library the node uses is young (version 0.1). It is tested against NIST’s test vectors, and fuzzing compares it with a second, independent implementation on every input.",

  // The rescue rule: ξ (xi) is the 32-byte key-generation seed; keep the symbol as it is
  "crypto.rescue.title": "The hash-preimage rescue rule",
  "crypto.rescue.warn": "The rescue rule is a draft, and **not part of consensus**. It activates only through a Lataris Improvement Proposal, on public evidence of a break.",
  "crypto.rescue.p1": "Every key a standard wallet makes is `ML-DSA-65.KeyGen(ξ)`, where ξ is a 32-byte seed derived from the 24 recovery words. Key generation expands ξ through SHAKE-256 before any lattice arithmetic, so even an attacker who could forge ML-DSA signatures, or recover a secret key from a public key, would not learn ξ. Knowing ξ is therefore a second, hash-based proof of ownership, even for keys already revealed.",
  "crypto.rescue.steps": "The draft rule has three steps.",
  "crypto.rescue.commit": "**Commit.** The owner publishes `TaggedHash(\"LTR/rescue\", ξ ‖ outpoint ‖ txid)` in a data-carrier output.",
  "crypto.rescue.wait": "**Wait.** The commitment must be D blocks deep, which is {blocks} blocks, about one day.",
  "crypto.rescue.reveal": "**Reveal.** The spend carries ξ in a data-carrier output. It is valid only if ξ generates the signing key and the commitment is old enough. An attacker who copies ξ has a younger commitment.",
  "crypto.rescue.frozen": "After activation, coins whose ξ cannot be shown, because their recovery words are lost, are frozen: nobody, an attacker included, can move them, and nothing is confiscated or reassigned.",
  "crypto.rescue.every": "Every wallet derives its keys from ξ and imports no raw secret key, so the second proof is possible for every coin a standard wallet holds.",
  "crypto.rescue.more": "Read the rescue draft",

  // SLH-DSA and hybrid outputs; the code block lists output versions (0x03 …), kWU is thousands of weight units
  "crypto.slh.title": "SLH-DSA and hybrid outputs",
  "crypto.slh.p1": "Hash-based signatures (SLH-DSA, FIPS 205) rest only on the hash function, the same assumption as proof of work and addresses. A P2SLH output is spent with one SLH-DSA-SHA2-128s signature. A hybrid output needs **both** an ML-DSA-65 and an SLH-DSA signature, so a hybrid coin stays safe while either scheme holds. Their cost is size, which suits savings that move rarely, not daily payments.",
  "crypto.slh.block.hybrid": "hybrid",
  "crypto.slh.block.p2slh": "SLH-DSA-SHA2-128s key (32 B), signature {signature} B",
  "crypto.slh.block.both": "ML-DSA-65 and SLH-DSA keys; BOTH signatures",
  "crypto.slh.block.p2pqh": "the standard ML-DSA-65 output, for comparison",
  "crypto.slh.block.weight": "about {kwu} kWU per input",
  "crypto.slh.p2": "Output versions 0x03 and 0x04 are active on regtest, where the wallet has a savings account and savings addresses for them. The rules are checked against NIST’s test vectors and an independent verifier written from FIPS 205. On the testnet and main both versions are reserved: anyone-can-spend by consensus, never relayed and never created by wallets.",

  // Benchmarks: times in milliseconds (ms) and microseconds (µs)
  "crypto.bench.title": "How long a worst-case block takes to verify",
  "crypto.bench.p1": "The weight limit bounds the work. Each block below is filled to main’s {weight} weight units with the most expensive spend of one kind, with real signatures, and connected through the node’s full validation path from a cold signature cache: the worst case, a block whose transactions the node has not seen before.",
  "crypto.bench.caption": "Connecting a full block of one kind of spend, in milliseconds ({date})",
  "crypto.bench.col.block": "Block",
  "crypto.bench.col.weight": "Weight",
  "crypto.bench.col.signatures": "Signatures (ML-DSA, SLH-DSA)",
  "crypto.bench.col.cold": "One thread",
  "crypto.bench.col.cores": "Every core (12 threads)",
  "crypto.bench.col.soft": "One thread, software SHA-256",
  "crypto.bench.col.warm": "One thread, transactions seen before",
  "crypto.bench.slowest": "The slowest block on one thread takes {cold} ms ({label}). That is less than a tenth of a percent of main’s one-minute interval. With software SHA-256 the slowest is {soft} ms ({softLabel}).",
  "crypto.bench.raw": "One ML-DSA-65 signature verifies in {mldsa} µs. One SLH-DSA-SHA2-128s signature takes {slhSha} µs with the CPU’s SHA extensions and {slhSoft} µs without. So these outputs do not make the worst block slower where the extensions exist, and no cap on signatures per block is needed.",
  "crypto.bench.machine": "Measured on one machine ({machine}), one run per configuration. The software SHA-256 column is the portable code on that machine, not a CPU without the extensions.",
  "crypto.bench.more": "The full benchmarks",

  // ==== security
  "security.lede": "Security in Lataris rests on open, numbered rules and standardised post-quantum cryptography. Here is what they protect, what they do not, and how to report a problem.",

  // The side panel: the terms of reporting a vulnerability
  "security.terms.title": "Reporting a vulnerability",
  "security.terms.how": "How",
  "security.terms.how.value": "Privately, through GitHub. Never in a public issue",
  "security.terms.ack": "Acknowledged",
  "security.terms.ack.value": "Within 48 hours",
  "security.terms.assessment": "First assessment",
  "security.terms.assessment.value": "Within 7 days",
  "security.terms.disclosure": "Disclosure",
  "security.terms.disclosure.value": "After a fix, normally within 90 days",


  "security.protects.title": "What the cryptography protects",
  "security.protects.spending": "**Spending.** Every spend is signed with ML-DSA-65, designed to resist known quantum attacks on signatures.",
  "security.protects.unspent": "**Coins not yet spent.** An output holds only a hash of its public key, so the key is not on the chain until the coin moves.",
  "security.protects.peers": "**Peer traffic.** Connections are encrypted with ML-KEM-768 and X25519 together, so recorded traffic stays secret while either holds.",
  "security.protects.wallet": "**Your wallet file.** It is encrypted with Argon2id and XChaCha20-Poly1305 under your password.",

  "security.limits.title": "What it does not protect",
  "security.limits.visible": "A coin whose key is already visible: one at a reused address, or one being spent while it waits to be mined.",
  "security.limits.break": "Coins against a break of ML-DSA itself. The hash-based fallbacks are active on regtest only, and the rescue rule is a draft.",
  "security.limits.path": "An ordinary peer connection against an attacker in its path from the start. It is encrypted but not authenticated, unless the operator pins the peer.",
  "security.limits.words": "Recovery words that are lost or stolen.",
  "security.limits.signin": "The sign-in link of the web wallet that your own `ltr-walletd` serves. Until it is used, it works for whoever opens it first, within 10 minutes.",
  "security.limits.memory": "Copies of keys left in memory or swap. Secrets are wiped after use, but not every copy.",
  "security.limits.more": "The threat model",

  "security.report.title": "Report a vulnerability",
  "security.report.p1": "Report a vulnerability privately, through GitHub’s private vulnerability reporting. Do not open a public issue, pull request or discussion.",
  "security.report.include": "Include the affected component and its version or commit, the specification rule involved, what an attacker can do, and a reproduction: a test, a vector or a script, preferably on regtest.",
  "security.report.test": "Test only against nodes and services you run yourself, and never in a way that degrades the public networks.",
  // The button that opens GitHub's private reporting form, and the caption under it
  "security.report.button": "Open a private report",
  "security.report.caption": "On GitHub, read only by the maintainers.",
  "security.report.more": "The security policy",

  // ==== download
  "download.lede": "The desktop app runs a Lataris node and wallet on your computer. It joins the main network by itself, Testnet when you choose it in Settings, and your keys never leave the machine.",
  // {version} is the release's version number; the link goes to its release notes on GitHub
  "download.version": "Version {version}. [Release notes]({url})",
  // Said under the version: the desktop app's own notice (a corrected build is a fix published under the same version number)
  "download.corrected": "The desktop app tells you when a corrected build of your version is out.",

  // Shown instead of the doors' key tag to a visitor on a phone or tablet
  "download.phone.text": "**On a phone, use the wallet in your browser.** The app on this page is for Windows, macOS and Linux computers.",
  "download.phone.button": "Open the web wallet",

  // A badge on the door of the visitor's own operating system
  "download.here": "This computer",

  "download.windows.req": "Windows 10 or 11, 64-bit. Installs for your user account, with no administrator rights.",
  "download.windows.programs": "Command-line programs (.zip)",
  "download.windows.miner": "The miner for the desktop app (.zip)",
  "download.windows.miner.note": "The miner is a separate download because antivirus programs may flag any CPU miner; the desktop app asks for it when you start mining.",
  // "About This Mac", "Chip" and "Processor" are the words macOS itself shows: use the ones of macOS in your language
  "download.mac.req": "macOS {version} or newer. In the Apple menu, About This Mac names a Chip for Apple silicon, a Processor for Intel.",
  "download.mac.arm": "Download for Apple silicon",
  "download.mac.intel": "Download for Intel",
  "download.linux.programs": "Command-line programs (.tar.gz)",
  // The Android app: an .apk file you install yourself. {version} is the oldest Android version it runs on
  "download.android.req": "Android {version} or newer, on a phone or tablet with a 64-bit ARM processor (arm64).",
  "download.android.apk": "Download for Android",
  // The link under the button: the file for the same app on an Intel or AMD processor (x86_64)
  "download.android.x86": "For emulators and Chromebooks: the x86_64 file",
  "download.android.miner": "Lataris Miner for Android (arm64)",
  "download.android.miner.x86": "Lataris Miner for emulators and Chromebooks: the x86_64 file",
  "download.android.miner.note": "Lataris Miner is a separate app that mines on the phone. It is not on Google Play or the App Store, because those stores do not allow mining on the device.",
  // The link goes to the wallet in the browser
  "download.android.browser": "Or use the [wallet in your browser](url:wallet), with nothing to install.",

  // How to check a download against the signed list of SHA-256 hashes. {file} is the list's file name, SHA256SUMS
  "download.check.title": "Check your download",
  "download.check.p1": "Each release lists the SHA-256 of its files in [{file}]({url}), signed by the maintainers. Download it into the folder that holds your file, work out the hash of the file, and compare it with the file’s line in {file}. If they match, you have the file the maintainers built.",
  "download.check.p2": "The command for your computer is beside this text. It prints a long line of letters and figures; the first and last eight are enough to compare by eye.",
  // Where to type the command: PowerShell and Terminal are the names of the programs
  "download.check.windows": "Windows, in PowerShell",
  "download.check.mac": "macOS, in Terminal",
  "download.check.linux": "Linux",
  "download.check.android": "Android, on a computer or in a terminal app",
  // {file} is the Android files' list of hashes, SHA256SUMS.android; the link goes to it
  // {file} is the macOS files' list of hashes, SHA256SUMS.macos; the link goes to it
  "download.check.mac.note": "The macOS files are listed in [{file}]({url}), which the maintainers sign in the same way. Use it in place of SHA256SUMS for the .dmg files.",
  "download.check.android.note": "The Android files are listed in [{file}]({url}), which the maintainers sign in the same way. Use it in place of SHA256SUMS for the .apk files.",
  "download.check.caption": "Files of version {version}",
  "download.check.col.file": "File",
  "download.check.col.for": "For",
  "download.check.signatures": "How to check the maintainers’ signatures",

  // What each file of the release is for, in the table of files
  "download.file.windowsInstaller": "Windows installer",
  "download.file.windowsPrograms": "Windows command-line programs",
  "download.file.windowsMiner": "Windows miner for the desktop app",
  "download.file.macArm": "macOS, Apple silicon",
  "download.file.macIntel": "macOS, Intel",
  "download.file.linuxDeb": "Debian and Ubuntu",
  "download.file.linuxAppImage": "Other Linux distributions",
  "download.file.linuxPrograms": "Linux command-line programs",
  "download.file.androidArm64": "Android phones and tablets (arm64)",
  "download.file.androidX86_64": "Android emulators and Chromebooks (x86_64)",
  "download.file.androidMinerArm64": "Lataris Miner for Android phones and tablets (arm64)",
  "download.file.androidMinerX86_64": "Lataris Miner for Android emulators and Chromebooks (x86_64)",

  // The first run: what Windows and macOS show when an app from the web opens for the first time. The words in
  // **bold** and in quotes are those the system shows: use the ones Windows and macOS use in your language
  "download.first.title": "The first run",
  "download.first.intro": "Your computer meets Lataris for the first time and asks once before it opens it. These are the steps.",
  "download.first.windows.intro": "Windows SmartScreen shows “Windows protected your PC”.",
  "download.first.windows.1": "Select **More info**.",
  "download.first.windows.2": "Check that the app is `{file}`.",
  "download.first.windows.3": "Select **Run anyway**.",
  "download.first.mac.intro": "Gatekeeper stops Lataris the first time, because it was downloaded from the web.",
  "download.first.mac.1": "Drag Lataris from the disk image to Applications, and open it.",
  "download.first.mac.2": "When macOS stops it, choose **Done**.",
  "download.first.mac.3": "Open **System Settings**, then **Privacy & Security**.",
  "download.first.mac.4": "Next to “Lataris was blocked”, choose **Open Anyway** and confirm.",
  "download.first.linux.intro": "Install the .deb with apt, or make the AppImage executable.",
  // Android asks before it installs an app that does not come from an app store. The words in **bold** are the ones
  // Android shows: use the ones of Android in your language
  "download.first.android.intro": "Android asks once before it installs an app that does not come from an app store. These are the steps.",
  "download.first.android.1": "Download the file in your browser, and open it from the download notice or from the Files app.",
  "download.first.android.2": "When Android says it cannot install unknown apps from this source, choose **Settings** and turn on **Allow from this source** for your browser.",
  "download.first.android.3": "Go back, choose **Install**, then **Open**.",
  "download.first.android.4": "Afterwards you can turn **Install unknown apps** off for the browser again.",
  "download.first.after": "Then the app asks for a data folder and a full or a pruned node, and finds peers by itself.",
  // {amount} is the faucet's amount of test coins; **Get test coins** is the button of the app's wallet, which shows on Testnet only
  "download.first.testnet": "On [Testnet](/testnet), **Get test coins** sends you {amount} LTR from the faucet; they arrive in about a minute. Testnet coins have no value.",

  // ==== wallets
  "wallets.lede": "Your keys stay on your own computer. A wallet service runs there, with a web wallet and a command line on top. Every key comes from 24 recovery words.",
  "wallets.desktop.title": "The desktop app",
  "wallets.desktop.tor": "With **Use Tor** on (in Settings, off by default), the app’s own node, its swaps and its update check go through a Tor that is already running. If Tor does not answer, none of them connects directly.",

  "wallets.web.title": "The web wallet: for small amounts",
  "wallets.web.p1": "The web wallet runs in your browser. [Open it at wallet.lataris.com](url:wallet) for the main network, or [testnet-wallet.lataris.com](url:testnetwallet) for Testnet’s test coins. You can also use the one that `ltr-walletd` serves on your own machine, on loopback, and signs you in to with a one-time link. Use it for small, everyday amounts. Keep larger amounts offline or in multisig.",
  "wallets.web.li1": "Create a wallet. The 24 recovery words are shown once, and three of them are checked.",
  "wallets.web.li2": "Receive (a QR code of a payment link), send with a review of the exact transaction, history, labels and an address book.",
  "wallets.web.li3": "Speed up a stuck payment: replace one you sent with a higher fee.",
  "wallets.web.li4": "Print a recovery card.",
  "wallets.web.li5": "The recovery words are not shown again after they are created.",
  "wallets.web.p2": "The web wallet that your own `ltr-walletd` serves can also do this:",
  "wallets.web.li6": "Payment requests with a live status.",
  "wallets.web.li7": "Choose the coins a payment spends, and freeze coins.",
  "wallets.web.li8": "Spend from a payment you received with a fee that pays for both (child pays for parent).",
  "wallets.web.li9": "Move a payment to an offline signer as an animated QR code.",
  "wallets.web.li10": "The browser can unlock the wallet for at most five minutes.",
  "wallets.web.li11": "Every change needs the session cookie, a CSRF token and a same-origin request. Pages from other origins, DNS rebinding and framing are refused.",

  // Swaps: Bitcoin, Ether and USDC are coin names and stay exactly as written, in Latin letters, never declined
  "wallets.swaps.title": "Swaps",
  "wallets.swaps.p1": "Swaps are closed on the main network: there, LTR comes from mining. On Testnet you can swap LTR for Bitcoin, Ether or USDC, or the other way, in the desktop app and in the Android app. A swap started earlier can still be finished or refunded. Both coins are locked to one hash, and nobody holds both sides. Taking one coin reveals the secret that lets the other side take the other, and if anything stops, each side takes its own coins back after a timeout.",
  "wallets.swaps.li1": "The app asks a maker for a quote, valid for {seconds} seconds, and you accept it.",
  "wallets.swaps.li2": "The Swap tab lists the pairs. A pair that is not open on your network shows as not open.",
  "wallets.swaps.li3": "Your swap keys come from your 24 recovery words. If the device is wiped, the app rebuilds your swaps from the words and the chains.",
  "wallets.swaps.more": "The swaps guide",

  "wallets.requests.title": "Payment links and payment requests",
  "wallets.requests.p1": "A payment link is a `lataris:` link: an address, and optionally an amount, a label and a message.",
  "wallets.requests.li1": "The amount is read exactly, in LTR, with at most 8 decimals and no signs or exponents. A label or message is at most 256 characters, without control or text-direction characters. A link is at most {bytes} bytes.",
  "wallets.requests.li2": "A link for another network is refused, never “converted”. So is one with a parameter starting `req-`, since the wallet understands none.",
  // The status words are the ones the web wallet shows.
  "wallets.requests.li3": "A **payment request** is one the wallet keeps, on a fresh address no other request uses. Its status (unpaid, pending, paid, overpaid, underpaid, expired) is computed from the wallet’s transactions each time, so it follows a reorganisation. Only payments in blocks make a request paid, and the wallet never calls a payment final. Payment requests are in the desktop app and in the web wallet that your own `ltr-walletd` serves.",
  "wallets.requests.li4": "Payment requests are not in the recovery words. After a restore, make new requests and tell payers that old links are no longer valid, because an old unpaid request’s address can be handed out again.",
  "wallets.pay.title": "A pay page for shops",
  "wallets.pay.p1": "A shop can take LTR on a pay page of its own, served by its own wallet service, `ltr-walletd`. The shop signs a link for each order. The customer who opens it sees the exact amount, the address, a QR code and the time left to pay, in one of thirteen languages, and the page follows the payment live: waiting, seen, confirmed.",
  "wallets.pay.li1": "**No middleman.** Payments go directly to the shop, and nobody else holds the money.",
  "wallets.pay.li2": "**A server that cannot spend.** The server holds a watch-only wallet with no key, so whoever takes over the server cannot spend.",
  "wallets.pay.li3": "**The shop’s own wallet tells it.** The wallet service tells the shop of payments with signed webhooks. Ship an order when a webhook first reports it confirmed, for the order’s own amount and in time, never because the page or its return link was visited. On the main network, confirmed means {count} confirmations, about ten minutes.",
  "wallets.pay.li4": "**Signed links.** The shop’s server signs them with `signPayLink` of the [TypeScript SDK](/developers#sdks), or with `ltr-wallet-cli invoice pay-link`. A link that was changed, or that the shop never signed, is refused.",
  "wallets.pay.p2": "The pay page is off until you turn it on, and needs a reverse proxy with TLS in front of it. A shared wallet makes no payment requests, so it cannot take orders. WooCommerce shops have a plugin, Lataris Pay, which shows the payment on the shop’s own order pages and works with the shop’s own wallet service.",
  "wallets.pay.more": "The pay page guide",

  "wallets.coins.title": "Coin control, labels and the fee cap",
  // “Choose coins” and “Send it anyway” are the web wallet's own button names.
  "wallets.coins.control": "**Coin control.** Every coin is listed with its label, confirmations and state. A payment can name the coins it spends (“Choose coins”). A frozen coin is never chosen by coin selection, a fee bump or a child payment, and stays frozen across restarts. Coin control is in the desktop app and in the web wallet that your own `ltr-walletd` serves.",
  "wallets.coins.labels": "**Labels** for addresses, transactions and single outputs, exported and imported as BIP-329 JSON Lines, frozen coins included. A whole file is checked before anything changes. Labels are not in the recovery words. Keep the export if you want them after a restore. Exporting and importing them is in the desktop app and in the web wallet that your own `ltr-walletd` serves.",
  "wallets.coins.cap": "**Fee cap.** The wallet builds no payment, fee bump or child payment above {rate} unit/vB, or with a fee above {fee} LTR, unless told to for that payment. No rate above {max} unit/vB is accepted at all. The cap guards against a mistyped rate. A payment that spends many coins can need it raised.",
  "wallets.coins.dust": "**Dust warning.** An output worth less than the fee of spending it later is refused unless you confirm it (“Send it anyway”).",
  "wallets.shared.title": "Shared wallets",
  "wallets.shared.p1": "A shared wallet is one wallet for several people, from 2 to 16. Each has their own keys on their own device, and you choose how many of the devices must sign each payment: M of N. With 2 of 3, for example, any 2 of the 3 devices must sign each payment, and one device alone cannot spend.",
  "wallets.shared.p2": "To make one:",
  "wallets.shared.li1": "**Each device makes its own keys.** It shows 24 recovery words for its person to write down, and saves a key file, which holds public keys only.",
  "wallets.shared.li2": "**The key files are exchanged.** Every device takes the key files of all the others.",
  "wallets.shared.li3": "**Everyone compares the same fingerprint.** Each device shows the fingerprint of the setup, 40 digits. Compare all of them, in person or on a call. Create the wallet only if they are the same on every device.",
  "wallets.shared.keep": "Each person keeps two things: **their own 24 words and the setup file**. Both are needed to restore that person’s wallet: the words alone are not enough. The setup file holds public keys only, so nobody can spend with it, but it shows all the wallet’s addresses. When keys are added, save the new setup file.",
  "wallets.shared.pay": "To pay, one person builds the payment, signs it and passes it on as a file or, if it is small, as QR codes. The next checks what it pays before signing. The payment can be sent once M devices have signed. Give payers addresses from one device only, because two devices can show the same next address.",
  "wallets.shared.where": "Shared wallets are in the desktop app and in the web wallet that your own `ltr-walletd` serves, with one wallet service on each person’s device. The browser wallet ([wallet.lataris.com](url:wallet) and [testnet-wallet.lataris.com](url:testnetwallet)) and the Android app do not make or restore them.",
  "wallets.shared.limits": "A shared wallet has no payment requests, swaps, message signing or recovery card, and a payment on its way cannot be sped up or cancelled from its pages. For watch-only wallets and the command line, see [Watch-only and multisig](/wallets#multisig).",

  "wallets.backup.title": "Recovery words and the recovery card",
  "wallets.backup.p1": "The 24 recovery words, and the passphrase if you set one, restore every key. The wallet file holds them encrypted with Argon2id and XChaCha20-Poly1305. Every key comes from the words and no raw secret key can be imported, which keeps every coin open to the [drafted rescue rule](/cryptography#rescue).",
  // “Split the backup into sheets” is the web wallet's own button.
  "wallets.backup.sheets": "The recovery words can also be kept as sheets that follow the SLIP-39 standard: when you create a wallet, choose “Split the backup into sheets”. By default any 2 of 3 sheets restore the wallet, and one sheet alone reveals nothing. Keep each sheet in a different place. A passphrase is never on a sheet.",
  "wallets.backup.p2": "The recovery card is a printable page with what a restore needs besides the words: the network, the mnemonic scheme (BIP39 English, 24 words), the derivation pattern, the wallet file and software versions, the creation date, the block the wallet scans from, and a self-test address (the receive address at index 0). The browser never receives the words after the wallet is created, so the card has 24 numbered blank lines to write them on by hand.",
  // “Test a restore” and “Receive” are the web wallet's own names.
  "wallets.backup.p3": "With your own wallet service, a restore test derives the self-test address from the words and says whether it matches: run `ltr-wallet-cli call testrestore -` on the computer that runs the service. Nothing is imported or stored. Comparing the card with the Receive page is no test: once the address at index 0 has been paid, Receive shows a newer one.",
  "wallets.backup.shared": "For a [shared wallet](/wallets#shared-wallets), each person restores with their own 24 words and the setup file. No sheets are made for it, and it has no recovery card or restore test.",

  "wallets.confirmations.title": "Confirmations",
  "wallets.confirmations.p1": "The wallet counts confirmations by the work on top of a payment: about a minute of the network’s work for small payments, ten minutes for everyday amounts and an hour for large ones. It never calls a payment final. How hard a payment is to reverse depends on the network’s mining power against what an attacker could rent or build. On a young network, wait longer for large amounts. The browser wallet shows the number of confirmations, not the work.",

  "wallets.cli.title": "The command line",
  "wallets.cli.p1": "`ltr-wallet-cli call …` talks to a running wallet service. `ltr-wallet-cli create`, `restore`, `sign` and others work on a wallet directory directly, with no node. That is what an offline signer needs.",
  // A shell comment after the command `wcli createwallet -`.
  "wallets.cli.create_note": "type the password, Enter, Ctrl-D; prints the 24 words once",
  "wallets.cli.p2": "`createwallet -` reads the password from standard input (with letters in it: one made only of digits is read as a number), which keeps it out of your shell history and the process list.",

  "wallets.offline.title": "Offline signing with PSLT",
  "wallets.offline.p1": "Keep the keys on a machine that never goes online. An online watch-only wallet builds the transaction as a PSLT (partially signed Lataris transaction). The offline signer checks it and signs it, and the online wallet broadcasts it.",
  "wallets.offline.li1": "A signer refuses a PSLT made for another network.",
  "wallets.offline.li2": "It decides which outputs are its own change from its own keys, never from the PSLT’s labels, and refuses a PSLT that calls someone else’s output change.",
  "wallets.offline.li3": "It shows the amount leaving the wallet and the fee, and asks before signing. A fee rate above {max} unit/vB, or a fee larger than the amount sent, needs an explicit override.",

  "wallets.qr.title": "Moving a PSLT by animated QR code",
  "wallets.qr.p1": "A signed input carries an ML-DSA-65 signature and key, about 5 KB, which is too much for one QR code. So a PSLT travels as a series of frames, shown one after another, and no cable or USB stick has to touch the offline machine.",
  "wallets.qr.li1": "The reader takes frames in any order and skips copies. It refuses a frame of another PSLT, and joins them only when the SHA-256 checksum over the whole PSLT matches. The joined PSLT is then reviewed like any other before signing.",
  // “Move a payment”, Pause, Previous and Next are the web wallet's own names.
  "wallets.qr.li2": "In the web wallet that your own `ltr-walletd` serves, “Move a payment” shows a PSLT as an animated QR code (a frame every 0.4 s, with Pause, Previous and Next, paused from the start when the system asks for reduced motion) and reads one with the camera, or from pasted frames. The camera needs a secure context, which `http://127.0.0.1` is.",
  "wallets.qr.li3": "On an offline machine, `ltr-wallet-cli frames encode` and `frames decode` do the same as text.",
  "wallets.qr.more": "The wallet guide",

  "wallets.multisig.title": "Watch-only and multisig",
  "wallets.multisig.p1": "ML-DSA keys cannot be derived from public data, so there are no extended public keys. A watch-only wallet (a merchant’s server, say) holds a versioned bundle of public keys exported by the signing wallet, {keys} per chain by default. It warns when fewer than 100 remain, names the index to export more from, and refuses to reuse an address when it runs out.",
  "wallets.multisig.p2": "An output can require M of N signatures, with N up to 16. On the command line, a multisig wallet is a threshold and one key bundle per cosigner, in an agreed order. It can also be a coordinator, which holds no key: it builds the PSLT and combines the signed copies. Each cosigner recognises change by its own setup, so a coordinator cannot redirect it. A setup that lists one key twice is refused.",

  // ==== node
  "node.lede": "Run Lataris on your own computer: the desktop app, or the node from the command line. A node checks every block and every payment against the rules itself.",
  "node.desktop.title": "Download the desktop app",
  "node.desktop.tor": "To run the app’s own node through a Tor that is already running, turn on **Use Tor** in Settings; it is off by default.",

  "node.networks.title": "Networks",
  "node.networks.caption": "The three networks",
  // The table's column heads.
  "node.networks.col.network": "Network",
  "node.networks.col.blocks": "Blocks",
  "node.networks.col.addresses": "Addresses",
  "node.networks.col.p2p": "P2P port",
  "node.networks.col.rpc": "RPC port",
  "node.networks.col.use": "What for",
  // The networks' names and what each is for.
  "node.networks.testnet": "Testnet",
  "node.networks.testnet.use": "A separate public network for trying the software, with coins that have no value",
  "node.networks.regtest": "Regtest",
  "node.networks.regtest.use": "Tests and development, with blocks mined by command",
  "node.networks.main": "Main",
  "node.networks.main.use": "Real payments, from its launch",
  // The Blocks column: how often a block comes, in seconds (s), or blocks made only when asked for.
  "node.networks.blocks.on_demand": "on demand",
  "node.networks.blocks.target": "{seconds} s (target)",
  "node.networks.blocks.spacing": "{seconds} s",

  "node.build.title": "Build from source",
  "node.build.p1": "Every program builds on Linux, macOS and Windows with the same command. The Rust toolchain is pinned, and rustup installs it. Run the command from the root of the repository.",
  "node.build.linux": "**Linux:** a C compiler and the C library headers (`build-essential` on Debian and Ubuntu).",
  "node.build.macos": "**macOS:** the Command Line Tools (`xcode-select --install`).",
  "node.build.windows": "**Windows:** Visual Studio Build Tools with the C++ workload, and Git for Windows, whose Git Bash runs the commands.",
  "node.build.more": "The build guide for each system",

  "node.start.title": "Start a node",
  // {seeds} is the list of the seeds' host names.
  "node.start.p1": "With no `--network`, a node runs the main network (`--network testnet` runs Testnet). A new node finds its first peers through three DNS seeds: {seeds}. The node writes a fresh RPC cookie (mode 0600) at every start and serves its API on loopback only.",
  "node.start.p2": "`--addnode <host>` adds a peer of your own, and `--noseeds` leaves the seeds out. On regtest (`--network regtest`) the node needs no peers, and blocks are mined by command.",
  "node.start.p3": "For development, one script starts a private network with the testnet’s rules on one machine: three nodes, the miner, the explorer and two web wallets. It prints the explorer’s address and the wallets’ sign-in links.",
  "node.start.more": "The node guide",

  "node.features.title": "What a node does",
  "node.features.li1": "Checks every block and transaction against the specification, and follows the valid chain with the most work.",
  "node.features.li2": "Encrypts peer connections (ML-KEM-768 and X25519) and can pin a peer’s identity with `--addnode <address>#<fingerprint>`.",
  "node.features.li3": "Makes room when every inbound slot is taken. The fastest peers and those that recently brought transactions or blocks are protected. The peer dropped comes from the network range or autonomous system that holds the most connections.",
  "node.features.li4": "Serves compact block filters to light clients (`--blockfilterindex`), keeps a transaction index on request (`--txindex`), and proves that a transaction is in a block (`gettxoutproof`, `verifytxoutproof`).",
  "node.features.li5": "Reads settings from `lataris.toml` in its data folder ([where that is](/run-a-node#data)), with a table per network (`[testnet]`, `[main]`, `[regtest]`).",

  "node.data.title": "Where the node keeps its data",
  "node.data.p1": "With no `--datadir`, the programs keep the node’s data in `%LOCALAPPDATA%\\Lataris` on Windows (`C:\\Users\\<you>\\AppData\\Local\\Lataris`) and in `~/.lataris` on Linux and macOS. Nothing needs to be typed. Each network has a folder of its own inside it, and the settings file `lataris.toml` is in it too.",
  "node.data.p2": "`--datadir \"<folder>\"` moves it; put the path in quotes when it has spaces. `lataris-cli` and `ltr-miner` find the node’s cookie there by themselves, and `ltr-wallet-cli` finds the wallet service’s, when they use the same folder.",
  "node.data.p3": "The desktop app keeps its own data separately: in `%LOCALAPPDATA%\\Lataris Desktop` on Windows, in `~/.lataris-desktop` on Linux and in `~/Library/Application Support/Lataris Desktop` on macOS. It proposes that folder on its first run, and you can keep it.",

  "node.pruning.title": "Pruning and disk space",
  "node.pruning.p1": "The block weight sets an upper bound: if every one-minute block were full, the chain would grow by about {gb} GB a year. `--prune <MiB>` deletes old block and undo files once they take more than that. The least is {least} MiB on main and the testnet, and 0, the default, keeps everything. The node still checks every block and keeps the whole set of unspent coins. It always keeps the last {kept} blocks, and tells peers it serves recent blocks only.",
  // “block not available (pruned data)” is the node's own error message, quoted.
  "node.pruning.li1": "A pruning node cannot use `--txindex` or `--blockfilterindex`, and cannot serve old blocks: `getblock` answers “block not available (pruned data)”.",
  "node.pruning.li2": "A wallet restored from its 24 recovery words reads every block from the start. Restore on a full node, or before the node has pruned.",
  "node.pruning.li3": "It cannot follow a reorganisation deeper than the blocks it kept. It stops and says so.",
  "node.pruning.li4": "It still verifies transaction proofs (`verifytxoutproof`) of blocks it no longer stores, since a proof needs only the header.",

  "node.privacy.title": "Tor, onion and I2P peers",
  "node.privacy.proxy": "`--proxy 127.0.0.1:9050` makes every outbound connection through Tor (or another SOCKS5 proxy), one circuit per peer. The node then stops listening unless you add `--listen`. A listener opened with `--onionbind` or used with `--torcontrol` stays open on the loopback address.",
  "node.privacy.names": "Onion and I2P peers work by name (`--addnode <name>.onion`), with `--onion` and `--i2pproxy` for their proxies.",
  "node.privacy.inbound": "**Inbound over Tor:** `--onionbind 127.0.0.1:<port>` opens a second P2P listener for your onion service to point at. Its peers count as onion peers, kept apart from IP bans, and `--externalip <name>.onion` advertises the service.",
  "node.privacy.torcontrol": "`--torcontrol 127.0.0.1:9051` lets the node set up its own onion service through the control port of a Tor that is already running. The onion address stays the same from one start to the next.",
  "node.privacy.onlynet": "`--onlynet onion` (repeatable: `ipv4`, `ipv6`, `onion`, `i2p`) dials only those networks: seeds, `--addnode` and automatic connections alike, with no DNS lookup unless IPv4 or IPv6 is allowed. It does not close the clearnet listener: for a Tor-only node use `--tor-only`, which is `--onlynet onion` through Tor’s SOCKS5 port with no clearnet listener, no DNS lookups, and a refusal to start with a clearnet `--addnode` or `--connect`; `--i2p-only` does the same on I2P.",
  "node.privacy.asmap": "`--asmap <file>` groups peers by autonomous system instead of by address prefix, so one provider’s addresses fill fewer slots. You supply the prefix list, with a SHA-256 checksum.",
  "node.privacy.deploy": "To run the testnet’s public services yourself, see [Testnet](/testnet#deploy).",

  // ==== mining
  "mining.lede": "Lataris is mined with RandomX, a proof of work designed for ordinary processors, solo or through a pool.",

  "mining.pays.title": "When a block pays",
  "mining.pays.p1": "The first {free} blocks paid no subsidy, only fees: that was the [launch period](/monetary-policy#launch). Since block {first}, every block pays {coins} LTR plus its fees.",
  "mining.pays.p2": "A block’s reward can be spent {blocks} blocks after it. The subsidy halves every {interval} blocks: see [Monetary policy](/monetary-policy).",
  "mining.odds.title": "How often you find a block",
  "mining.odds.p1": "The network finds a block about every minute. Your expected share of the blocks is your hash rate divided by the network’s hash rate. For example, {mine} H/s against a network of {network} H/s finds about one block in {ratio}, about one every {minutes} minutes.",
  "mining.odds.p2": "The [explorer’s mining page](https://explorer.lataris.com/mining) shows the network’s hash rate. A [pool](/mining#pool) pays smaller amounts more often. The [explorer’s network page](url:network) shows how recent blocks were shared among payout addresses, the reorganisations the explorer saw, and counts of node addresses.",

  "mining.randomx.title": "RandomX",
  "mining.randomx.p1": "The proof of work is RandomX: random programs of integer and floating-point instructions over a 2 GiB dataset, the kind of work general-purpose processors do best. Lataris uses version 2 with a salt of its own, so its dataset is its own. The dataset is built from the id of an earlier block and changes about every three days on main, announced about two hours ahead.",
  "mining.randomx.p2": "**Fast mining needs about 2 GB of memory** for the dataset. A computer with less mines in light mode, with a 256 MB cache, several times more slowly. Nodes check blocks in light mode.",

  "mining.software.title": "The software",
  "mining.software.cpu": "**`ltr-miner` on the processor.** It long-polls the node for new work, gives each thread its own extra nonce and its own RandomX virtual machine, and rebuilds the dataset when the key changes. `--mode` chooses fast or light (automatic by default); `--large-pages` uses large memory pages where the system allows them.",
  "mining.software.pool": "**The pool protocol, version 2, and the reference pool** `ltr-pool`. Its jobs carry the 120-byte header and the RandomX key, with PPLNS shares and per-connection difficulty (`ltr-miner --pool`).",
  "mining.software.api": "**The node’s mining API:** `getblocktemplate` with long-poll, and `submitblock`.",
  "mining.software.desktop": "**The desktop app** mines on Windows, macOS and Linux, on main and on the testnet, in fast mode on a computer with 8 GB of memory or more and 3 GB free, and in light mode otherwise. On Windows it uses the miner from [a download of its own](/mining#windows). Once you start it, mining goes on after the computer restarts, until you stop it.",
  // In the example commands: the placeholders a reader replaces with an address ({hrp}1... is how a testnet
  // address begins), and the shell comments after the commands.
  "mining.cli.address": "<a {hrp}1... address>",
  "mining.cli.your_address": "<your {hrp}1... address>",
  "mining.cli.solo": "solo",
  "mining.cli.bench": "this machine’s hash rate, no node needed",

  "mining.windows.title": "On Windows",
  "mining.windows.p1": "The Windows desktop app does not include the miner, because antivirus programs may flag any CPU miner. Download [{file}]({url}), extract `ltr-miner.exe`, and choose it when the app asks for it as you start mining. The app uses it only if it is exactly the file of its own version.",
  "mining.windows.p2": "Antivirus software may still remove or block the file. Before you use it, check the zip’s SHA-256 against its line in the signed `SHA256SUMS`: the [Download page](/download#check) shows how.",
  "mining.phone.title": "On a phone",
  "mining.phone.p1": "**Lataris Miner** is an Android app of its own, separate from the wallet. It mines solo to a payout address you paste, with no wallet and no keys in the app. It is not on Google Play or the App Store, because those stores do not allow mining on the device. The [Download page](/download#android) has the files.",
  "mining.phone.p2": "A phone finds a block rarely when the network is large. By default Lataris Miner mines only while the phone is charging, and it pauses when the phone is warm or battery saver is on. Once you start it, it goes on in the background and after the phone restarts, until you stop it.",

  "mining.rates.title": "Measured hash rates",
  // {machine} is the machine's description, {date} the day of the measurement.
  "mining.rates.p1": "Measured on one machine, {machine}, on {date}, with one run per row. Read them as indications for that machine, not as figures for any other.",
  "mining.rates.caption": "ltr-miner hash rates on one laptop ({date})",
  // The table's column heads: the threads and mode of a run, and the memory the mode needs.
  "mining.rates.col.mode": "Threads and mode",
  "mining.rates.col.memory": "Memory",
  "mining.rates.col.rate": "Hash rate",
  "mining.rates.col.command": "Command",
  "mining.rates.p2": "How long a block takes depends on the network’s total hash rate, which the difficulty follows.",
  "mining.rates.more": "The mining guide",

  "mining.pool.title": "Pools",
  "mining.pool.p1": "A miner keeps one TCP connection to the pool and exchanges one JSON message per line. It subscribes, names its payout address (the address is the account, and there is no password), and receives jobs built from the pool node’s block template, each with a share target the pool tunes for about one share every ten seconds. The miner may choose only the extra nonce, the time within a window and the nonce. The pool rebuilds and checks every share, and submits a block to its node when a share also meets the block target.",
  "mining.pool.p2": "On the testnet the project runs a pool at `{host}` on port {port}.",
  "mining.pool.pplns": "**Pay per last N shares (PPLNS).** A block’s reward, less the pool’s fee, is split over the most recent shares worth two blocks’ work by default. The split adds up to the reward exactly, in integers.",
  "mining.pool.operator": "**The operator holds the coins.** Every block pays the pool’s address. The operator pays miners from the pool’s wallet: `ltr-pool --balances` prints what each address earned from blocks still in the chain and mature, not what is still owed, so the operator keeps a record of what was paid and subtracts it. Choose a pool operator you trust.",
  "mining.pool.tcp": "**Plain TCP, with no miner authentication.** Over an untrusted network, run the connection inside a tunnel (WireGuard, SSH). One pool follows one node.",
  "mining.pool.more": "The pool protocol",

  "mining.launch.title": "The launch, for miners",
  // Plurals follow {count}: the days (or hours) in brackets.
  "mining.launch.free.one": "The first {blocks} blocks (about {days} day) paid no subsidy, only fees. There was no reward for racing the difficulty at the start.",
  "mining.launch.free.other": "The first {blocks} blocks (about {days} days) paid no subsidy, only fees. There was no reward for racing the difficulty at the start.",
  "mining.launch.halflife.one": "For the first {blocks} blocks (about {days} day) the difficulty half-life is one hour, so a large miner who arrives gains little more than its share.",
  "mining.launch.halflife.other": "For the first {blocks} blocks (about {days} days) the difficulty half-life is one hour, so a large miner who arrives gains little more than its share.",
  "mining.launch.maturity.one": "A mined coin can be spent after {blocks} blocks (about {hours} hour).",
  "mining.launch.maturity.other": "A mined coin can be spent after {blocks} blocks (about {hours} hours).",
  "mining.launch.schedule": "See [Monetary policy](/monetary-policy) for the full schedule.",

  // ==== testnet
  "testnet.lede": "Testnet is a separate public network for trying Lataris, with coins that have no value. Join it with the desktop app or a node of your own, get coins from the faucet, and mine. For the main network, [download the app](/download).",
  "testnet.warn": "Testnet coins are for testing and have no value. The testnet **can be reset at any time**: a change of its parameters or genesis block starts a new chain, and every balance on the old one is gone. Use a password and recovery words that you use nowhere else.",

  "testnet.services.title": "Public services",
  "testnet.services.label": "The testnet’s public services",
  "testnet.services.seeds": "Seed nodes",
  "testnet.services.explorer": "Explorer",
  "testnet.services.wallet": "Web wallet",
  "testnet.services.faucet": "Faucet",
  "testnet.services.pool": "Mining pool",
  // {pool} is the pool's host:port; ltr-miner --pool is a command, keep it as written
  "testnet.services.pool.value": "`{pool}`, for [ltr-miner --pool](/mining#pool)",
  "testnet.services.status": "Status",
  "testnet.services.status.value": "[Service status](/status)",

  "testnet.join.title": "Join",
  "testnet.join.p1": "The [desktop app](/download) joins the testnet when you choose Testnet in its settings. From the command line, the join script starts a testnet node that finds its peers through the seeds:",
  // Comment after the command that creates a wallet
  "testnet.join.cmd.createwallet": "type the password, Enter, Ctrl-D; 24 words, once",
  "testnet.join.password": "`createwallet -` reads the password from standard input: type a long password of your own (with letters in it: one made only of digits is read as a number), then Enter and Ctrl-D. That keeps it out of your shell history and the process list. It prints the 24 recovery words once. Write them down.",
  "testnet.join.build": "`--build` compiles `latarisd` and `ltr-walletd`. Later runs can leave it out. The node runs in the background with its data in the `devnet` folder of the script’s data folder, `~/.lataris` (`--datadir` moves it).",
  // <host> is a placeholder the reader replaces with a host name
  "testnet.join.peers": "`--addnode <host>:{port}` adds a peer you know, and repeats. `--listen` accepts inbound peers on every address (the default is loopback only). `--foreground` keeps the node in the terminal.",
  "testnet.join.config": "Peers can also go in `lataris.toml` in the node’s data folder ([where that is](/run-a-node#data)), in a `[testnet]` table, so a plain `latarisd --network testnet` finds them.",
  "testnet.join.desktop": "The desktop app takes extra peers in its settings, as IP addresses only (`ip` or `ip:port`, not a host name).",

  "testnet.params.title": "Parameters",
  "testnet.params.caption": "The testnet’s parameters",
  "testnet.params.parameter": "Parameter",
  "testnet.params.testnet": "Testnet",
  "testnet.params.time": "Block time",
  // s: seconds
  "testnet.params.time.value": "{spacing} s, ASERT difficulty with a {halfLife} s half-life",
  "testnet.params.subsidy": "Subsidy and maturity",
  "testnet.params.subsidy.value": "{subsidy} LTR per block, spendable after {maturity} blocks",
  "testnet.params.addresses": "Addresses",
  "testnet.params.addresses.value": "Start with `{prefix}`",
  "testnet.params.ports": "Ports",
  "testnet.params.ports.value": "P2P {p2p}, node RPC {rpc}, wallet service {wallet}, explorer {explorer}, faucet {faucet}",
  "testnet.params.genesis": "Genesis block",

  "testnet.faucet.title": "The faucet",
  // {host} is the faucet's host name, drawn as a link
  "testnet.faucet.p1": "The faucet at {host} pays {amount} LTR to the address you give. There is no account and no email. Three things protect it instead.",
  "testnet.faucet.pow": "**A proof-of-work stamp.** Your browser finds a nonce whose hash with the faucet’s challenge and your address starts with {bits} zero bits while the faucet is quiet: about four million hashes on average, in a Web Worker. The difficulty rises as the hour’s claims use up the faucet’s budget. A challenge pays once and expires after 10 minutes. How long a stamp takes depends on the device.",
  "testnet.faucet.limits": "**Limits**, kept on disk so a restart does not reset them: {perAddress} claim per address and {perNetwork} per client network (an IPv4 address, or an IPv6 /64) per 24 hours, and at most {hourly} LTR an hour for everyone together. These bound what the faucet can lose.",
  "testnet.faucet.batched": "**Batched payouts.** Once a minute one transaction pays every queued claim, up to {max}. The next is built only once a block holds the previous one.",
  // queued, sending, paid: the states a claim shows on the faucet's page
  "testnet.faucet.states": "A claim shows as *queued*, then *sending* with its transaction id once the faucet has signed and recorded the transaction, then *paid* once a block holds it. *Sending* means signed and being broadcast, with no block holding it yet: it does not mean that a node has accepted it. A claim is paid at most once: the signed transaction is recorded before it is broadcast, a dropped one is broadcast again unchanged, and a replacement spends every coin of the version before it, so only one version can ever confirm.",

  "testnet.deploy.title": "Run the services yourself",
  "testnet.deploy.p1": "The deploy kit runs a testnet node with a faucet and an explorer for others, with Docker Compose or systemd. The faucet pays from a wallet of its own, refuses to start on main, and listens on loopback unless told otherwise.",
  "testnet.deploy.docker": "**Docker Compose:** a testnet node, a wallet service for the faucet, the faucet and the explorer, from an image built from source. The programs run as an unprivileged user with a read-only root file system and no capabilities. The explorer and the faucet are published on 127.0.0.1 only, for a reverse proxy with TLS. P2P ({p2p}) is published on 127.0.0.1 too, unless `LTR_P2P_BIND=0.0.0.0` lets other nodes connect. The node’s RPC and the wallet service are never published.",
  // secrets and recovery are the names of Docker volumes; keep them as written
  "testnet.deploy.wallet": "The faucet’s wallet is made on first start by the one-shot service `faucet-init`. Its random password goes to the `secrets` volume, the only secret the faucet container mounts. The 24 words go to the `recovery` volume, which only `faucet-init` mounts, so a compromise of the internet-facing faucet does not give them away. Whoever can read either volume can spend the faucet’s coins. Copy the words somewhere safe, and keep both volumes to yourself.",
  "testnet.deploy.systemd": "**systemd:** a unit per program, each as its own unprivileged system user, hardened (`ProtectSystem=strict`, no capabilities, a system-call filter). The faucet gets its wallet password as a systemd credential, never in its environment or on its command line.",
  "testnet.deploy.more": "The testnet guide",

  // ==== developers
  "developers.lede": "Lataris is open source, under the MIT licence. The specification comes first: every rule is numbered, and the code cites the rules it enforces.",

  "developers.code.title": "The code",
  "developers.code.p1": "The repository holds the node, the wallet, the miner, the pool, the explorer, the faucet, the web apps, the desktop app and the SDKs, with their tests and documentation. Lataris is written in Rust, with the web apps in React and TypeScript. Every Rust crate of the node, the wallet, the tools and the Rust SDK forbids unsafe code, except two small crates: one Windows-only crate that calls the operating system, and one that calls the RandomX reference implementation, which is written in C++.",
  // The parts of the repository
  "developers.code.consensus": "**Consensus:** encodings, validation, the chain state and storage.",
  "developers.code.crypto": "**Cryptography:** ML-DSA and ML-KEM wrappers, tagged hashes, merkle trees.",
  "developers.code.node": "**The node:** peer-to-peer, the mempool and the APIs.",
  "developers.code.wallet": "**The wallet:** the wallet library, the wallet service and the web wallet.",
  "developers.code.references": "**Independent references:** Python checkers written from the specification alone.",
  "developers.code.repo": "[The repository on GitHub](url:repo)",

  "developers.spec.title": "The specification",
  // BLK-10 is the identifier of a rule; keep it as written
  "developers.spec.p1": "In Specification v0.1, sections 1–6 (hashing, encodings, transactions, outputs, the signature hash, blocks and consensus) are normative, and sections 7–9 (peer to peer, policy, wallet) describe node behaviour outside consensus. Each rule has an identifier, such as BLK-10, and Rust tests that name it. Every rule of sections 3–6 also has test vectors, most of them both a valid and an invalid case. Sections 1–2 and 7–9 have known-answer vectors for some parts.",
  "developers.spec.consensus": "**Consensus vectors:** the rules that are pure functions, and a block for each rule of §3–§6 with its expected verdict, for a second implementation to use.",
  "developers.spec.crypto": "**Cryptographic vectors:** NIST’s test vectors for ML-DSA-65 and ML-KEM-768.",
  "developers.spec.wallet": "**Wallet and peer-to-peer vectors:** BIP39, key derivation, the rescue vectors, the v2 handshake, compact blocks and block filters.",
  "developers.spec.p2": "The specification changes first, then the code, in the same commit.",
  "developers.spec.more": "Read the specification",

  "developers.apis.title": "APIs",
  "developers.apis.node": "**The node’s API:** JSON-RPC 2.0, read-only REST, server-sent events and Prometheus metrics, on loopback, with a cookie or users with roles (read, mining, wallet, admin).",
  "developers.apis.proofs": "**Transaction inclusion proofs:** `gettxoutproof` proves that transactions are in a block (the header and a partial merkle tree), and `verifytxoutproof` checks one with only the header, so a pruned node can verify proofs of blocks it no longer keeps.",
  // PSLT: the format of a partially signed transaction; keep the abbreviation
  "developers.apis.wallet": "**The wallet service’s API**, including payment requests, shared wallets, and PSLT creation, signing and combination.",
  "developers.apis.explorer": "**The explorer’s API:** blocks, transactions, addresses and the mempool as JSON.",
  "developers.apis.more": "The node API reference",

  "developers.sdks.title": "SDKs",
  "developers.sdks.p1": "Three SDKs give the same checks in the same order, tested against the same vectors: exact amounts, addresses and payment links checked as the wallet checks them, and clients for the node’s and the wallet service’s APIs. Each is used from a copy of the repository.",
  "developers.sdks.ts": "**TypeScript:** `@ltr/sdk`, with no runtime dependencies, for Node 22 or later and browsers. In a page it signs in with a one-time token, as the web wallet that your own `ltr-walletd` serves does, so credentials never reach the browser. The point-of-sale app is built on it. On a shop’s server it signs the links of a [pay page](/wallets#pay-page).",
  "developers.sdks.rust": "**Rust:** `lataris-sdk`, with a blocking JSON-RPC client.",
  "developers.sdks.python": "**Python:** `lataris_sdk`, for Python 3.10 or newer, on the standard library alone.",
  "developers.sdks.more": "The SDK guide",

  "developers.building.title": "Building",
  "developers.building.p1": "Every program builds on Linux, macOS and Windows with one command. The Rust toolchain is pinned, and rustup installs it. The web apps and the desktop app need Node.js 22 and pnpm.",
  "developers.building.more": "The build guide for each system",

  "developers.contributing.title": "Contributing",
  "developers.contributing.p1": "Bug fixes go straight to a pull request; features and larger changes start with an issue, so the approach is agreed first. A pull request does one thing, with its tests, and passes the check script, the gate CI runs on every push: formatting, lints, every test, the independent vector check and the web apps. Security problems are never reported in public: see [Security](/security#report).",
  // Comments after the two commands of the check script
  "developers.contributing.cmd.quick": "formatting and lints, before every push",
  "developers.contributing.cmd.full": "the full gate",
  "developers.contributing.more": "How to contribute",

  "developers.proposals.title": "Improvement proposals",
  // LIP: Lataris Improvement Proposal; keep the abbreviation
  "developers.proposals.p1": "Rules change through a Lataris Improvement Proposal (LIP): any change to consensus, the peer protocol, address or wallet formats or PSLT needs one. A LIP gives the exact specification text, the alternatives, compatibility, valid and invalid test vectors checked by the independent references, security considerations, a reference implementation and, for consensus, how it activates. Soft forks use the reserved output versions and activate by height once node software that enforces them is released and adopted; hard forks are avoided.",
  "developers.proposals.more": "The LIP process",

  // ==== community
  "community.lede": "Where to follow Lataris, ask questions and take part. Every official channel is listed here.",
  "community.warn": "Admins never message you first, and never ask for your recovery words (seed phrase), keys or funds. If it is not on this page, it is not official.",

  "community.channels.title": "Channels",
  "community.x.purpose": "News and announcements, in short posts.",
  "community.x.link": "Lataris on X",
  "community.telegram.purpose": "Announcements, and quick chat with other people who use Lataris.",
  "community.telegram.both": "Join both on Telegram: announcements and chat",
  "community.telegram.channel": "Lataris announcements on Telegram",
  "community.telegram.chat": "Lataris chat on Telegram",
  "community.discord.purpose": "Support, development, Testnet and mining, each in a channel of its own.",
  "community.discord.link": "Join the Lataris server on Discord",
  "community.github.purpose": "The code and its releases, proposals and bug reports.",
  "community.github.repo": "Lataris on GitHub: code and releases",
  "community.github.discussions": "Discussions on GitHub: questions and ideas",
  "community.github.issues": "Issues on GitHub: bugs and requests",

  "community.security.title": "Security reports",
  "community.security.p1": "Report a vulnerability privately, through [GitHub’s private vulnerability reporting](url:report). Never post one in a public chat, issue or discussion.",
  "community.security.p2": "[Security](/security#report) says what a report should include, and [the security policy](doc:security) how a report is handled.",

  "community.involved.title": "Get involved",
  "community.involved.mine": "**Mine.** [Mining](/mining) covers the software, the hash rates and when a block pays.",
  "community.involved.node": "**Run a node on Testnet.** [Testnet](/testnet#join) has the commands to join it.",
  "community.involved.contribute": "**Contribute.** For bug fixes, code and documentation, read [how to contribute](doc:contributing) first.",
  "community.involved.propose": "**Propose a change to the rules.** The rules change through a Lataris Improvement Proposal: [Improvement proposals](/developers#proposals) describes the process.",

  // ==== status
  "status.lede": "The state of each public service, from a probe that checks them once a minute.",
  "status.loading": "Loading the latest check…",

  // The overall state, beside the page's title
  "status.nodata": "No status data is available right now.",
  "status.nodata.text": "The status service may be unreachable, or it has not published a check yet. That says nothing about the services themselves. Another attempt follows every minute.",
  "status.stale": "Status unknown",
  "status.stale.text": "The last check is from {date}, {ago}. The services below are shown as they were then.",
  "status.current.text": "Last checked {date}, {ago}.",
  "status.overall.up": "All services are working",
  // {count} is how many services are in that state (one, or more than one)
  "status.overall.degraded.one": "A service is degraded",
  "status.overall.degraded.other": "Some services are degraded",
  "status.overall.down.one": "A service is down",
  "status.overall.down.other": "Some services are down",

  // What a screen reader announces when the overall state changes. {state} is one of `status.overall.*`
  "status.summary.stale": "Status unknown: the last check is from {date}.",
  "status.summary.current": "{state}.",

  // How long ago the last check was. The space before the unit is a non-breaking space
  "status.ago.future": "ahead of your clock",
  "status.ago.now": "less than a minute ago",
  "status.ago.minutes.one": "{n} minute ago",
  "status.ago.minutes.other": "{n} minutes ago",
  "status.ago.hours.one": "{n} hour ago",
  "status.ago.hours.other": "{n} hours ago",
  "status.ago.days.one": "{n} day ago",
  "status.ago.days.other": "{n} days ago",

  // A service's state, beside its lamp
  "status.state.up": "Working",
  "status.state.degraded": "Degraded",
  "status.state.down": "Down",

  // The table of services
  "status.services.title": "Services",
  "status.services.caption": "Services at the last check, {date}",
  "status.services.caption.stale": "The last known state, from {date}",
  "status.col.service": "Service",
  "status.col.state": "State",
  "status.col.state.stale": "Last known state",
  "status.col.details": "Details",
  "status.col.latency": "Response time",
  // Read by screen readers in an empty cell, shown as a dash
  "status.none": "None",
  "status.not_measured": "Not measured",
  // Facts from a service's details: a block height, how many peers or pool workers
  "status.detail.height": "Height {n}",
  "status.detail.peers.one": "{n} peer",
  "status.detail.peers.other": "{n} peers",
  "status.detail.workers.one": "{n} worker",
  "status.detail.workers.other": "{n} workers",
  // A response time in milliseconds
  "status.latency": "{n} ms",

  // The operator's incident notes. {services} is a list of service names
  "status.incidents.title": "Current incidents",
  "status.resolved.title": "Recently resolved",
  "status.incidents.written": "Written by the people who run the services. Last updated {date}.",
  "status.note.started": "Started {date}",
  "status.note.resolved": "Resolved {date}",
  "status.note.updated": "Updated {date}",
  "status.note.affects": "Affects {services}",
  // Where an incident stands
  "status.note.state.investigating": "Investigating",
  "status.note.state.identified": "Identified",
  "status.note.state.monitoring": "Monitoring",
  "status.note.state.resolved": "Resolved",

  "status.checks.title": "What is checked",
  "status.checks.p1": "A probe asks each public service once a minute and publishes the answers, with the time each took to respond. The seed nodes are checked by opening a connection to their peer-to-peer port.",
  "status.checks.p2": "Degraded means a service answers but reports a problem, such as a node without peers or an explorer still catching up. A service that does not answer within a few seconds is shown as down. Results older than five minutes are never shown as current.",

  // ==== faq
  "faq.lede": "Short answers to the questions people ask first.",
  // The heading of the list of questions at the top of the page
  "faq.directory": "The questions",

  "faq.what.q": "What is Lataris?",
  "faq.what.a": "Proof-of-work money whose coins are guarded by post-quantum signatures (NIST ML-DSA) from the first block. Its supply is fixed in the rules, every coin is mined, and there is no premine, token sale or admin key. See [How it works](/how-it-works).",

  "faq.get.q": "How do I get it?",
  "faq.get.a": "Download the [desktop app](/download) for Windows, macOS or Linux: it runs a node and a wallet on your computer and joins the main network by default. You can also open the [wallet in your browser](url:wallet). The project sells no LTR: every coin is mined.",

  "faq.ltr.q": "Where do I get LTR?",
  // Bitcoin, Ether and USDC are coin names: keep them as written. They name what LTR is swapped with
  "faq.ltr.a": "By mining it. [Mine](/mining) on your computer’s processor, solo or through a pool. Swapping Bitcoin, Ether or USDC for LTR is closed on the main network and runs on Testnet, where coins have no value: see [Swaps](/wallets#swaps). The project sells no LTR, and there is no premine, token sale or allocation: every coin is mined.",

  "faq.live.q": "When did the main network start?",
  "faq.live.a": "The main network started at {date}. Its genesis block is fixed in the code and carries that time. The first {blocks} blocks paid no subsidy, so there was no reward for racing the difficulty at the start. Since block {first}, every block pays {coins} LTR plus fees. See [Mining](/mining#launch).",
  // Before the launch ceremony, in place of faq.live.a: the start time is not known yet.
  "faq.live.provisional": "The main network starts at its genesis, published at launch, and nodes accept main blocks only from two hours before its time. The first {blocks} blocks pay no subsidy, so there is no reward for racing the difficulty at the start. See [Mining](/mining#launch).",

  "faq.genesis.q": "What is the main network’s genesis block?",
  // {message} is the message inside the block, quoted as it is, in English; {hash} and {command} are code
  "faq.genesis.a": "Its first block, fixed in the code and in the specification. Its time is {date}, and it carries the message “{message}”. Its one output is a data carrier that cannot be spent, so nobody holds coins that were not mined. Its hash is `{hash}`. A node on the main network prints it with `{command}`, and anyone can rebuild the block and compare.",

  "faq.networks.q": "What is the difference between the main network and Testnet?",
  // {main} and {testnet} are the address prefixes, code
  "faq.networks.a": "The main network is the real one. Testnet is a separate network for trying the software: its coins have no value, a faucet gives them away, and it can be reset at any time. Addresses start with `{main}1` on the main network and `{testnet}1` on Testnet. The desktop app starts on the main network, and its Settings switch between them. See [Testnet](/testnet).",

  "faq.quantum.q": "How is it post-quantum?",
  "faq.quantum.a": "Every spend is signed with ML-DSA-65 (FIPS 204), designed to resist known quantum attacks on signatures. Until a coin is spent, only a hash of its public key is on the chain, and peer connections are encrypted with a post-quantum key exchange. See [Why Lataris](/why).",

  "faq.mine.q": "How do I mine?",
  "faq.mine.a": "On a computer, press Start mining in the desktop app, or run `ltr-miner` solo against your own node or through a pool. On an Android phone, use Lataris Miner. The proof of work is RandomX. Fast mining needs about 2 GB of memory; with less, the miner runs in a slower light mode. See [Mining](/mining).",

  // “No peers yet” is what the desktop app shows: use the app's own words in your language. {port} is a port number
  "faq.no-peers.q": "The app shows no peers. What now?",
  "faq.no-peers.a1": "A new node finds its first peers through the network’s three DNS seeds, and the app says “No peers yet” until one answers. Check that the computer is online and that its firewall or router lets outgoing connections to port {main} (main network) or {testnet} (Testnet) through.",
  "faq.no-peers.a2": "To add a peer of your own, enter its address (`ip` or `ip:port`) in the app’s settings; a node started from the command line takes `--addnode`.",

  "faq.slow-sync.q": "Why is syncing slow?",
  "faq.slow-sync.a": "A new node downloads and checks every block from the first one, so the first start takes as long as the chain is long, and the app shows how far it has got. A pruned node checks as much as a full one and keeps less on disk, so pruning does not shorten the wait. If the count stops moving, look at the peers: with none, see the question above.",

  // “Restore with your recovery words” is the web wallet's own link: use the wallet's words in your language
  "faq.password.q": "I forgot my wallet password.",
  "faq.password.a": "The password only unlocks the wallet file on your computer, and nobody can reset it. Restore the wallet from its 24 recovery words: choose to restore a wallet in the app and type the words, or in the web wallet choose “Restore with your recovery words” under the password field. Without the words, or enough sheets of a split backup, the coins cannot be recovered. A [shared wallet](/wallets#shared-wallets) also needs its setup file.",

  "faq.reset.q": "What happens when the testnet is reset?",
  "faq.reset.a": "A reset starts a new chain: the blocks, balances and history of the old one are gone, and the coins with them. Your recovery words still give you the same addresses on the new chain, where they start empty. Install the newest release, start the app with a new data folder, restore your wallet from its words, and get test coins from the faucet again. A shared wallet also needs its setup file. See [Testnet](/testnet).",

  // What the services keep: a privacy statement, translate it exactly. The DB-IP credit is required by its licence
  "faq.keeps.q": "What do the services keep about me?",
  "faq.keeps.intro": "This website sets no cookies and has no analytics. The services behind it keep this much:",
  "faq.keeps.faucet": "**The faucet** keeps a count of claims for each address and each client network (an IPv4 address or an IPv6 /64) over 24 hours, to apply its limits.",
  "faq.keeps.wallet": "**The wallet service** behind [wallet.lataris.com](url:wallet) and [testnet-wallet.lataris.com](url:testnetwallet) sees the addresses a web wallet asks about, to answer with their coins and history. It keeps no logs of those requests.",
  "faq.keeps.language": "**The language hint** looks up the country of a visitor’s address in a local file and keeps nothing. [IP Geolocation by DB-IP](https://db-ip.com) (CC BY 4.0).",
  "faq.ip.q": "Does the network see my IP address?",
  "faq.ip.a": "The peers your node connects to see your IP address unless the node goes through Tor. In the desktop app, **Use Tor** in Settings (off by default) sends the app’s own node through a Tor that is already running; for the command line, see [Run a node](/run-a-node#privacy). Peers reached through Tor do not see your IP address, and the network you are on sees connections to Tor. Tor does not hide what is sent: every payment is public on the chain, and peers see the transactions your node sends first and the times it is online. The phone apps have no Tor setting.",

  "faq.updates.q": "Does the desktop app check for updates?",
  "faq.updates.a": "Once a day it asks lataris.com for a small signed file that names the newest version. The request carries no cookie and a generic User-Agent, and nothing of yours: no address, key or identifier. When a newer version exists, or a corrected build of your own version, the app shows a notice that links to the [Download page](/download); it never installs anything itself. Switch the check off in the app’s Settings.",

  "faq.report.q": "How do I report a security issue?",
  "faq.report.a": "Privately, through [GitHub’s private vulnerability reporting](url:report), never in a public issue. See [Security](/security#report) for what to include.",

  "faq.code.q": "Where is the code?",
  "faq.code.a": "On GitHub, at [github.com/lataris-network/lataris](url:repo), under the MIT licence. See [Developers](/developers).",

  // ==== misc
  // The not-found (404) page
  "notfound.text": "There is no page at this address.",
  "notfound.home": "The home page",
  "notfound.links.label": "Where to go instead",
  "notfound.links.how": "How it works",
  "notfound.links.faq": "Frequently asked questions",
  "notfound.links.spec": "The specification",

  // The offline page: what the site shows for a page this device has not kept, while there is no connection or
  // the site does not answer. {page} is the name of the page that was asked for, as the navigation names it
  "offline.heading.offline": "You are offline",
  "offline.heading.down": "The site is not answering",
  "offline.retry": "Try again",
  "offline.asked": "{page} is not kept on this device yet. It opens as soon as the connection returns.",
  "offline.unknown": "This page is not kept on this device yet. It opens as soon as the connection returns.",
  "offline.kept": "Kept on this device",

} as const;

export type SiteKey = keyof typeof en;

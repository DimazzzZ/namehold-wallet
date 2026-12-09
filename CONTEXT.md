# Namehold Wallet Domain

The Namehold wallet manages Handshake names and coins on a specific blockchain network. A user creates one or more profiles, each tied to a single immutable network (mainnet, testnet, or regtest), and the wallet reads and broadcasts through a node on that network.

## Language

**Profile**:
A wallet profile is a named container for keys, addresses, and transaction history on one specific Handshake network. Each profile is tied to exactly one network at creation time; the network cannot be changed. A user may create multiple profiles to manage names on different networks (e.g., one mainnet profile and one regtest profile for testing).
_Avoid_: Account, wallet (the app is the wallet; a profile is inside it)

**Network**:
One of `mainnet`, `testnet`, or `regtest`. Immutable per profile. Determines consensus parameters (block time, name auction windows, RPC port defaults, explorer URL).
_Avoid_: Chain (chain is what the node reports; network is what the profile declares)

**Node**:
An hsd instance (full node, SPV, or remote) that the wallet queries for chain state and broadcasts transactions to. A node has a chain (what it reports via `getblockchaininfo`); a profile has a network. They must match for the node to be authoritative.
_Avoid_: Server, RPC endpoint (those are implementation details)

**Chain source** (`chain_source` setting):
Where the wallet reads chain state and broadcasts: `local_node`, `remote_node`, or `explorer`. Only `local_node` can be paired with a node mode (full or SPV).
_Avoid_: Connection mode (that's frontend terminology)

**Node mode** (`node_mode.<network>` setting):
For a `local_node` chain source, whether the network's local node runs as a full node (`full`) or SPV node (`spv`). A setting of the network, not of the app or the profile (a network with no `node_mode.<network>` of its own follows the app-wide `node_mode`): every wallet of a network shares its one local node ([ADR-0005](./docs/adr/0005-one-local-hsd-per-network.md)). Meaningless for remote or explorer sources. `spv` on a loopback node is **light mode** (the connection choice "Light mode"): the node's wallet plugin holds a watch-only **light wallet** per profile, and the wallet sends through that node once the light wallet exists ([light-mode spec](./docs/specs/2026-12-07-light-mode.md)). An SPV node that is not on loopback stays read-only.

**Light mode**:
A wallet whose network's local node is an SPV node on this computer: it keeps block headers only and follows the wallet's addresses through its light wallet. It sends like a full node; what it knows of anything else on the chain it learns from proofs or from the explorer.
_Avoid_: SPV mode (that names the node, not what the user chose), read-only mode

**Light wallet**:
The watch-only wallet of one profile inside its light-mode node: the list of addresses that node follows for the profile. It never holds a key.
_Avoid_: SPV wallet, node wallet, hsd wallet

**Local node of a network**:
The one hsd that serves a network's `local_node` wallets, at `127.0.0.1:<the network's RPC port>`, chain in the network's data directory. Nodes of different networks run side by side; switching wallets stops none of them.
_Avoid_: The node (when more than one network is in play)

**Own node** / **Outside node**:
An own node is a local node the app started: a child of this session, or the process its pid file names when that process has the start time the file recorded. An outside node answers on the network's port on the right chain but was not started by the app (the user's hsd, a test run's). The app uses both and stops only own nodes.
_Avoid_: Sync mode

**Node configuration**:
The tuple `(node_rpc_url, node_rpc_api_key, chain_source)` that tells the wallet how to reach a node. Can be global (applies to all profiles) or per-profile (applies only to that profile). Per-profile overrides the global.
_Avoid_: Connection settings (too vague)

**Per-profile override**:
A per-profile choice of node configuration that takes precedence over the global default. Stored in the `profile_settings` table, one row per key. If an override is set and invalid (unreachable, mismatched network), it is a configuration error for that profile, not a fallback to global.
_Planned, not built_: splitting this per *slot*, so a profile could override its read slot (e.g. read via explorer) while inheriting the write slot from global. The table has no slot column and resolution returns one tuple; see step 8 of the [per-profile node spec](./docs/specs/2026-09-15-per-profile-node-banner-and-preflight.md). Until then "per-slot per-profile override" names something the wallet does not do.
_Avoid_: Profile-specific node, profile node setting

**Preflight**:
A check performed before an operation (sync, read, broadcast) to ensure the node is reachable and on the correct network for the active profile. Returns a status (ready, missing, misconfigured) and optionally a suggested fix.
_Avoid_: Health check (preflight is narrower; it's about readiness for a specific profile)

**Network mismatch**:
The node's reported chain (from `getblockchaininfo`) does not match the profile's network after normalization (`mainnet` ↔ `main`). A positive mismatch is a configuration error and blocks operations.
_Avoid_: Chain mismatch (same thing, but "network" is the profile's term)

**Effective node config**:
The resolved node configuration for a profile after applying the resolution order, evaluated independently per key: per-profile override (if set and non-empty) → global settings (if set) → built-in default. The result is one `(node_rpc_url, node_rpc_api_key, chain_source)` tuple, plus whether the profile's own override supplied any of it. A `local_node` profile with no URL of its own, over a global URL that is only a default (empty, or a loopback URL on a network's default port), takes its own network's port; a global URL that is not a default is kept. A profile that does not resolve is an error, never a fallback to global.
_Avoid_: Resolved config (same meaning, but "effective" emphasizes the resolution order)

### Name sales (Shakedex)

**Listing**:
A Handshake name its owner has put up for sale through Shakedex: the name sits in the seller's lock, and the seller has signed one or more prices at which anyone may take it. Either a Buy Now or a Reverse auction.
_Avoid_: Offer (in this wallet an offer is an Exchange offer), paid swap, sale, auction (on its own — see Reverse auction)

**Pending listing**:
An announcement on a market that a name is on its way to being listed: the name is being transferred into its lock and no price is signed yet, so it cannot be bought.
_Avoid_: Draft listing, listing (a listing has signed prices)

**Buy Now**:
A listing offered at a single price, takeable as soon as it is published. A lower price adds a cheaper step to it.
_Avoid_: Fixed proof, fixed-price auction

**Reverse auction**:
A listing whose price steps fall over time; a buyer takes whichever step is currently valid. Not related to a name auction (OPEN → BID → REVEAL).
_Avoid_: Dutch auction (same mechanism; "reverse auction" is what the Shakedex ecosystem shows), auction

**Price step**:
One price the seller has signed for a listing, with the time from which it is valid. A buyer pays exactly that price.
_Avoid_: Bid (in this wallet a bid is a buyer's sealed offer in a name auction — the opposite direction), presign

**Current step**:
The cheapest price step of a listing that is valid for the next block. It is what this wallet buys at and what it shows as the price.
_Avoid_: Current bid, best bid (see Price step)

**Listing file**:
The portable form of a listing that buyers, markets and other wallets exchange — the Shakedex proof format, version 2.
_Avoid_: Proof, auction file, swap proof

**Lock**:
The state of a name transferred to the seller's own lock address so that it can be sold through a listing. Leaving it again needs the seller's cancel or a buyer's purchase.
_Avoid_: Escrow (nobody else holds it)

**Locking**:
The state of a name between the seller's transfer toward its lock and the finalize into the lock being mined: the name still sits at the seller's own address, waiting out the transfer lockup or the seller's Finalize & sign, and no price step can be bought yet, because the lock coin does not exist until that finalize is mined. The seller can abort with the ordinary Cancel transfer only until the finalize into the lock is broadcast.
_Avoid_: Listed, pending listing (that is the market's announcement, not the name's state)

**Restored lock**:
A name in its lock that the wallet adopted after a restore, by its name: the wallet knows the lock is its own, because the lock key follows from the recovery phrase and the name, but not the price steps or the payment address, which were never on chain. It can be cancelled; importing its listing file makes it a full listing again.
_Avoid_: Recovered listing (the listing is not recovered, only the lock), orphan lock

**Lock key**:
The key that controls a name's lock: it alone can cancel the listing or sign its price steps. Each name has its own, derived from the recovery phrase and the name, so listing the same name again reuses it. The wallet never uses it as a receiving address and uses it for nothing else.
_Avoid_: Listing key, swap key

**Purchase**:
A buyer taking one price step of a listing: one transaction that pays the seller and moves the name toward the buyer. The name becomes the buyer's only after it is finalized.
_Avoid_: Fill (Shakedex's word for the transaction, not for what the buyer does), swap, trade

**Awaiting finalize**:
The state of a purchased name between the purchase and its finalize: the price is paid and the name is committed to the buyer, but it still sits at the seller's lock until the transfer lockup has passed and someone finalizes it.
_Avoid_: Pending, incoming transfer (that is a name sent to one of the wallet's own addresses)

**Unconfirmed purchase**:
A purchase sent to the network but not yet in a block. It becomes awaiting finalize, or it is lost — another buyer or the seller's cancel got there first, or it was never mined — and then nothing was paid.
_Avoid_: Pending purchase, failed purchase

**Market fee**:
An optional payment a listing asks the buyer to make to the market that published it, on top of the price. Nobody signs it — whoever passes the listing on can change it — so paying it is the buyer's choice.
_Avoid_: Commission, network fee (that is the miners' fee for the transaction)

**Sold**:
A listing whose lock was bought: the lock coin was spent by a purchase that paid the seller. Money arriving at the payment address on its own is not a sale.
_Avoid_: Filled, completed

**Cancel**:
The seller taking a locked name back: the lock key moves the name to one of the seller's own addresses, which kills every price step of the listing once it is mined. Until then a buyer can still take the current price.
_Avoid_: Delist (taking a listing off a market does not stop anyone holding the listing file from buying), withdraw

**Lower price**:
Signing a new, cheaper price step on an existing listing. Instant and needs no cancel, because any buyer can take the cheapest valid step and this wallet always does. Raising a price is impossible without a cancel.
_Avoid_: Edit price, reprice

**My listings**:
The place, on the Market page, where a seller sees their own listings and acts on them — Finalize & sign, Lower price, Cancel, export the listing file — and restores a lock by name. Selling a name starts from the name itself, among Owned Names.
_Avoid_: My sales, Sell tab

### Exchange (HNS ⇄ BTC)

**Offer**:
A maker's signed announcement that it will sell or buy HNS for BTC: a side, a price in sats per HNS, the smallest and largest trade, and the maker's offer key. It stays listed only while the maker's Namehold renews it.
_Avoid_: Listing (that is a name for sale through Shakedex), order, ask/bid

**Maker / Taker**:
Who published the offer / who takes it. Either can be the Seller or the Buyer.
_Avoid_: Poster, responder

**Seller / Buyer**:
The Seller pays HNS and receives BTC; the Buyer pays BTC and receives HNS. Named by the HNS side, whoever made the offer.
_Avoid_: Bid side, ask side

**Trade**:
One atomic swap between a maker and a taker, from the take to its completion, refund or expiry. Identified by its terms.
_Avoid_: Order, deal, swap (on its own: every trade is a swap)

**Terms**:
Everything both locks are made from, agreed before any coin moves: the amounts, the secret's hash, both parties' keys and the trade's deadlines.
_Avoid_: Contract, quote

**Commit**:
A party's one confirmation of a trade in the secure window, which signs every transaction of that party's side at once. The Buyer commits first, the Seller second. In the app the button reads "Confirm and sign".
_Avoid_: Accept, sign (on its own), approve

**Reveal**:
The Buyer's claim of the HNS lock. It publishes the secret, with which the Seller then claims the BTC.
_Avoid_: Disclose, unlock

**Claim / Refund**:
Taking the other side's lock with the secret / taking your own lock back after its refund time.
_Avoid_: Redeem (that is reclaiming a losing bid's lockup), withdraw

**Watched lock**:
A trade's HNS lock address once it is in the profile's light wallet, so that a light-mode node follows the lock and its spend. An HNS lock the node was not following when it was mined is not seen until the node rereads the chain from before it.
_Avoid_: Imported address, tracked lock

**Explorer agreement**:
The explorer naming, for a trade's HNS lock, the same block at the same height as the profile's light-mode node. In light mode the Buyer reveals only with it.
_Avoid_: Second witness, witness (a witness is the part of a transaction that carries the secret), confirmation (that is a block on top of the lock's)

**Spend alarm**:
The explorer showing a spend of the Seller's HNS lock that the Seller's light-mode node has not shown. It means the node's peers kept the Buyer's reveal from it, and the secret with it.
_Avoid_: Missed claim, watchdog

**Meeting point**:
Where offers are listed and the two sides of a trade talk: the Nostr relays by default, or a `namehold-relay` someone runs, used instead when it is set.
_Avoid_: Server, exchange (the Exchange is the page and the feature)

**Relay**:
A server that carries offers and trade messages: a public Nostr relay, or a `namehold-relay`. It holds no coin and signs nothing that moves one.
_Avoid_: Exchange server, matching engine, broker

**Watchtower**:
A service, offered by a `namehold-relay`, that holds a party's presigned transactions and sends them at the right time while that party's computer is off. It can fail to send them, never redirect them.
_Avoid_: Backup, guardian

**BTC account**:
The Bitcoin account inside a wallet profile, made from its recovery phrase (BIP 84), which pays the Buyer's locks and receives the Seller's BTC.
_Avoid_: Bitcoin wallet (a separate app), BTC balance (that is one number on it)


# The exchange in light mode leans on the explorer as a second source for the HNS side

Status: accepted (2026-12-08). Amends R8 of the [light mode spec](../specs/2026-12-07-light-mode.md) and §3.6 and R17 of the [HNS ⇄ BTC exchange spec](../specs/2026-11-07-hns-btc-exchange.md), whose own rule for a full node does not change.

The exchange checks the HNS side on the profile's own local node and nothing else: the Buyer reveals the secret on that node's word that the Seller's HNS lock is in the chain, and the Seller learns the secret from the Buyer's claim as that node shows it. In light mode the own node is an SPV node. It proves that a transaction is in a block under a chain of headers, but it does not check the transaction, it takes its blocks only from the peers that serve filters, and what those peers do not hand over it never sees. Light mode therefore refused the exchange.

We will allow the exchange in light mode and, there only, put the explorer beside the node:

- **The Buyer reveals only with explorer agreement.** The explorer must name, for the HNS lock's transaction, the same block at the same height as the node. No answer from the explorer, or another answer, means no reveal; the trade then ends in refunds, which is the safe side. The Buyer's Commit is refused while the explorer does not answer, so a trade that could not be finished is not started.
- **The Seller gets a spend alarm.** The secret is taken from the own node only (the explorer does not serve witnesses). When the explorer shows a spend of the Seller's HNS lock that the node has not shown, the app rereads the chain from before the trade, and if the spend still does not appear it marks the trade as needing attention and notifies: the Seller has the claim window (12 hours on mainnet) to get the node onto honest peers.
- **A trade's HNS lock address is a watched lock** from the moment the terms are kept, before either side locks: an SPV node sees only what it was following when the block came.

Limits and confirmation counts stay those of a full node. In its first release the exchange in light mode is behind a setting that is off.

## Considered options

- **The own SPV node alone**, as a full node is trusted today. Rejected: a full node at least checks the lock's transaction and chooses among all peers; with an SPV node an attacker who controls its few filter-serving peers needs no HNS at all, only the work of six blocks, against a trade of up to 0.1 BTC.
- **Light mode for the Seller only.** Rejected: half of light mode's users would stay without the exchange, and the Seller's risk (both sides of the trade, if the reveal is kept from it) is no smaller than the Buyer's.
- **The explorer beside the node for every trade, full node included.** Not taken now: it would change released behaviour and make full-node trades depend on the explorer's availability. A full node under hostile peers can be shown a private branch too; that gap stays as it is and is written down in the exchange spec.

## Consequences

- In light mode the exchange depends on the explorer being reachable. An explorer that is down stops reveals (trades refund) and silences the spend alarm; one that lies can stop a reveal but cannot cause one by itself, since the node must show the lock too.
- The explorer learns which lock a user is watching, as the Bitcoin sources already do for the BTC side.
- A network without an explorer (regtest, simnet) has no exchange in light mode outside tests that supply one.

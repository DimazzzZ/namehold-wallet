# Testing the non-custodial wallet on regtest

The wallet signs locally and only talks to a node for **reads + broadcast**. To
exercise everything end-to-end you need a local **hsd regtest node with the
address index enabled** (so `getcoinsbyaddress` works).

## TL;DR — automated live suite (canonical)

For an automated, end-to-end check that our tx-building/covenant code is
actually accepted on-chain, use the runner instead of the manual dance below:

```sh
bash scripts/regtest.sh run-it
```

This boots a disposable regtest node (idempotent), points the live-node
integration suite at it (`HNS_IT_NODE_URL`, `HNS_IT_NODE_API_KEY=test`), and
runs `cargo test … live_ -- --test-threads=1`: every test whose path contains
`live_`. That is the whole of `src-tauri/src/tests/live_node_it.rs` (send, the
auction lifecycle, transfers, batches, Shakedex, …) and of the exchange's
`live_exchange_it.rs`, `live_exchange_e2e.rs` and `live_exchange_nostr.rs`,
plus a few offline unit tests whose names contain `live_`. Tests that need
more than this node skip themselves and say why (see the gated tests below).
The node's data dir is the repo-local, git-ignored `.regtest/` — it never
touches your real `~/.hsd` chain.

Other subcommands:

```sh
bash scripts/regtest.sh start            # launch node, wait for RPC (idempotent)
bash scripts/regtest.sh fund <addr> 110  # mine 110 blocks to <addr>
bash scripts/regtest.sh mine 1 <addr>    # advance the chain one block
bash scripts/regtest.sh rpc getnameinfo <name>   # hsd-cli passthrough
bash scripts/regtest.sh stop             # graceful shutdown
bash scripts/regtest.sh reset            # stop the hsd nodes + wipe all of .regtest/
```

`reset` stops the hsd nodes this script starts (the main one, `start-noaddrindex` and `start-cpfp`) and then deletes the whole `.regtest/` directory. That includes the data of the exchange's other local services, which live there too: `.regtest/bitcoin` (`scripts/btc-regtest.sh`) and `.regtest/nostr` (`scripts/nostr-relay.sh`). `reset` does not stop those, so stop them first (`scripts/btc-regtest.sh stop`, `scripts/nostr-relay.sh stop`), or use their own `reset` to wipe only their data.

Mining 110 blocks is about having enough value to spend, not about maturity:
on regtest `coinbaseMaturity` is **2** blocks (mainnet and testnet 100, simnet
6), so the first coinbase is spendable almost immediately.

With no node/env set, the same tests print "skip" — so `cargo test` /
`cargo nextest` stays offline and CI is unaffected. For manual QA of the app
itself, see [docs/qa/README.md](qa/README.md) and
[docs/qa/environment.md](qa/environment.md).

> **Where data lives.** The regtest *chain* data is the repo-local, git-ignored
> `.regtest/` dir (via `hsd --prefix`); a manual `hsd --network=regtest` without
> `--prefix` uses `~/.hsd/regtest/` instead. The *wallet's* own state (profiles,
> portfolio, and the regtest node RPC config you enter in Settings) is not
> per-network — it lives in the single shared `~/.namehold/portfolio.db`. See
> "Where data and node config live" in `NODE_SETUP.md`.

The rest of this doc is the **manual** walkthrough (useful for exercising the
UI by hand); `scripts/regtest.sh` automates steps 1 and 4 for you.

## 1. Start a regtest node

Install hsd if needed (`npm i -g hsd`, or build from source), then:

```sh
hsd --network=regtest \
    --index-address --index-tx \
    --http-host=127.0.0.1 --api-key=test \
    --no-wallet
```

- Node RPC is now at `http://127.0.0.1:14037` (regtest), API key `test`.
- `--index-address` is **required** (the wallet scans coins by address); both indexes
  must be set from the first sync — hsd can't add an index to an existing chain.
- `--no-wallet` is fine — we are non-custodial; we never use hsd's wallet.

Helper CLI (separate terminal): `hsd-cli --network=regtest --api-key=test rpc <method> [args]`.

## 2. Launch the app

```sh
# from the repository root
pnpm install        # first time only
pnpm tauri dev
```

## 3. Configure + create a wallet

1. Onboarding → **Create a new wallet**, network **regtest**. A separate
   **secure window** asks for a passphrase, then shows your recovery phrase —
   confirm backup. (The main React UI never sees the phrase.)
2. **Settings › Connections**: Node RPC URL `http://127.0.0.1:14037`, API key `test`, Chain source **Local full node**; **Save settings** and confirm in the secure window. The wallet's profile network must be regtest.

## 4. Fund it (mine regtest coins to your receive address)

Open **Receive** on the Wallet page and copy **Your address**, then mine to it. On
regtest a coinbase matures after **2** blocks (hsd `coinbaseMaturity`; it is
100 on mainnet/testnet), so mine a comfortable 110 to have plenty of value:

```sh
hsd-cli --network=regtest --api-key=test rpc generatetoaddress 110 <receiveAddress>
```

Back in the app, click **Sync** → the spendable balance should appear.

## 5. Plain send

Wallet → **Send** → address + amount → **Review** (fee/change preview) →
**Sign & Broadcast** (unlock in the secure window if locked). Then:

```sh
hsd-cli --network=regtest --api-key=test rpc generatetoaddress 1 <anyAddress>
```

Sync again; the tx shows under Recent activity.

## 6. Name auction (acquire a fresh name)

On the **Names** page, type a test name (e.g. `testname`) → **Look up** → **Open auction…**:

1. **Open** → broadcast → mine `treeInterval`+1 blocks (regtest treeInterval=5):
   `generatetoaddress 6 <addr>`.
2. **Bid** (e.g. bid `1`, lockup `2`, in HNS) → mine through the bidding
   period (regtest biddingPeriod=5): `generatetoaddress 6 <addr>`.
3. **Reveal** → mine through reveal period (regtest revealPeriod=10):
   `generatetoaddress 11 <addr>`.
4. **Sync**, then **Register** (optionally paste records JSON) → mine 1 block.

Verify on the node: `hsd-cli --network=regtest --api-key=test rpc getnameinfo testname`.

## 7. Migration lifecycle (a name you already own)

For a name the wallet owns (after Register, or after a transfer to you):
Open the name's page → **DNS records** (Update) or **Transfer & sell** (**Renew**, **Start transfer** to another address) → mine `transferLockup` blocks (regtest=10) → **Finalize**. **Cancel transfer** reverts a pending transfer; **Revoke** burns the name.

Records JSON example for Update/Register:

```json
[{"type":"TXT","txt":["hello world"]},{"type":"NS","ns":"ns1.example."}]
```

## Why regtest is the authoritative E2E layer

Unit tests and mockito-backed integration tests validate **logic correctness in isolation** — they prove that the right RPC calls are made, the right DB rows are written, and the right errors are returned for bad inputs. But they cannot prove that:

- A transaction built by our covenant/serialization code is **accepted by hsd's mempool**
- A bid coin is correctly matched during reveal by the real chain state
- A TRANSFER covenant is finalized after the lockup period expires
- The address index (`getcoinsbyaddress`) returns the UTXOs we expect
- Block confirmations advance as expected and trigger the right state transitions

**Only regtest validates on-chain acceptance.** Treat it as the final gate before any release:

1. **Unit tests** — pure logic, no I/O
2. **Integration tests** — mock DB + mockito RPC, prove orchestration
3. **Regtest** — real hsd, real chain, real broadcast, real confirmation

If a flow passes unit + integration tests but fails on regtest, the regtest result is authoritative.

---

## Notes / known caveats

- Covenant **serialization + signing** match hsd 8.0.0 byte-for-byte and are
  unit-tested, but on-chain acceptance of each action is exactly what this
  regtest pass validates — start here before testnet/mainnet.
- If coins never appear, the node was started without `--index-address`: hsd answers `GET /coin/address` with an empty list, not an error.
- REVEAL/REDEEM need the wallet to have **synced** after the BID so it can find
  the bid coin (it matches by the bid address).
- Remote-node broadcast is gated behind `allow_remote_broadcast`; local node
  broadcasts freely.

---

## Mandatory Auction-Lifecycle Validation Scenarios

The following scenarios must be validated against a running regtest node to confirm the full auction lifecycle works end-to-end.

### Prerequisites

1. Start a regtest hsd node:
   ```bash
   hsd --network=regtest --index-address --index-tx --api-key=test --listen
   ```
   Node RPC listens on `127.0.0.1:14037` (regtest's default), NOT the mainnet
   port 12037.

2. Mine an initial set of blocks to the app's receive address (Wallet →
   **Receive**) so names can be opened and bid on:
   ```bash
   scripts/regtest.sh fund <receiveAddress> 200
   # or: hsd-cli --network=regtest --api-key=test rpc generatetoaddress 200 <receiveAddress>
   ```
   `getnewaddress` is an hsd *wallet* RPC, not a node one, so it is no source
   of an address on a node without the hsd wallet.

3. Start the Namehold app with the regtest node configured in Settings.

### Scenario 1: Winner — Open → Bid → Reveal → Register

| Step | Action | Expected Result |
|------|--------|----------------|
| 1 | Open a name (e.g. `newname`) via the Names lookup or `build_open_draft` | OPEN tx broadcasted; phase transitions to `OPENING` |
| 2 | Mine 10+ blocks until BIDDING phase | Phase shows `BIDDING`; countdown shows blocks until reveal |
| 3 | Place a blind bid with `bid > 0` and `lockup ≥ bid` | BID tx broadcasted; bid commitment persisted locally |
| 4 | Mine 10+ blocks until REVEAL phase | Phase shows `REVEAL`; `capabilities.canReveal` is true |
| 5 | Reveal the bid | REVEAL tx broadcasted; reveal coin created |
| 6 | Mine 10+ blocks until CLOSED phase | Phase shows `CLOSED`; task state is `wonNeedsRegister` |
| 7 | Register the name with DNS records | REGISTER tx broadcasted; name ownership finalized |
| 8 | Verify `capabilities.ownsName` is `true` | Backend confirms wallet controls the name |

### Scenario 2: Loser — Open → Bid → Reveal → Redeem

| Step | Action | Expected Result |
|------|--------|----------------|
| 1 | Open a name | OPEN tx broadcasted |
| 2 | Mine to BIDDING phase | Phase transitions |
| 3 | Place a bid | BID tx broadcasted |
| 4 | Mine to REVEAL phase | Phase transitions |
| 5 | Reveal the bid | REVEAL tx broadcasted |
| 6 | Have another wallet place a higher bid and complete the auction | Other wallet wins the name |
| 7 | Phase shows `CLOSED`; task state is `lostNeedsRedeem` | `capabilities.canRedeem` is `true` |
| 8 | Redeem the reveal coin | REDEEM tx broadcasted; funds reclaimed |

### Scenario 3: Transfer → Finalize

| Step | Action | Expected Result |
|------|--------|----------------|
| 1 | Register a name (from Scenario 1) | Name is owned |
| 2 | Transfer the name to another regtest address | TRANSFER tx broadcasted |
| 3 | Finalize the transfer right away | Refused: "the transfer of '…' is still locked for N more blocks" |
| 4 | Mine the transfer lockup (10 blocks on regtest), then finalize | FINALIZE tx broadcasted; name moves to recipient |
| 5 | Verify original wallet no longer `ownsName` | `capabilities.ownsName` is `false` |

### Scenario 4: Missed Reveal (simulated)

A bid that is never revealed loses its whole lockup: it cannot be redeemed. In hsd 8.0.0 a BID coin can only be spent by a REVEAL (`lib/covenants/rules.js`, `verifyCovenants`: "Bid has to go to a reveal"), a REVEAL is accepted only while the name is in the REVEAL phase (`lib/blockchain/chain.js`, `verifyCovenants`: `bad-reveal-state`), and a REDEEM spends only a REVEAL output ("Reveal has to go to a REGISTER, or a REDEEM" in `rules.js`). Once the reveal window closes, the BID coin stays unspent for good and nothing can move it.

| Step | Action | Expected Result |
|------|--------|----------------|
| 1 | Open a name and bid; have another wallet bid and reveal (with no reveal at all the auction lapses: see the variant below) | BID txs broadcasted |
| 2 | Mine through REVEAL phase without revealing yours | Phase transitions to CLOSED |
| 3 | Check the name's capabilities | Task state is `lostUnrevealed` ("Lost — Not Revealed"), not `lostNeedsRedeem`, `ownedNoUrgentAction` or `closedResultUnknown` (the reading without a synced node); `canRedeem` is `false` with "no unspent reveal coin to redeem" |
| 4 | Check the bid's coin on the node | The BID output is still unspent and no transaction the wallet can build spends it: the lockup is lost |

Variant, nobody reveals: hsd expires a name nobody revealed in as soon as it closes (`lib/covenants/namestate.js`, `isExpired`: "If nobody revealed their bids, start over"), and `getnameinfo` answers `info: null`. The name reads `AVAILABLE` ("Available to Open"), and the guided panel names the bid's lockup as stranded, with its amount, once the node confirms the BID coin is still unspent; Reveal and Redeem are not offered. Pinned live by `live_bid_of_an_auction_nobody_revealed_is_a_stranded_lockup`.

### Backend Capability Verification

Run the following command to validate the capability model:
```bash
cd src-tauri && cargo test -- auction_capabilities
```

Expected: all tests pass, covering all task-state derivations and next-action mappings.

### Full Backend Test Suite

```bash
cd src-tauri && cargo test
```

This runs all unit tests including the capability tests, query tests, and other module tests. Integration tests against a live node require additional setup.

## Auto-Run Lifecycle Tests

The regtest lifecycle tests are gated behind the `HNS_IT_NODE_URL` environment variable so
they are skipped during normal `cargo test`. To run them against a local regtest node:

```bash
# Start a regtest hsd node first (see section 1 above), then:
HNS_IT_NODE_URL=http://127.0.0.1:14037 \
HNS_IT_NODE_API_KEY=test \
  cargo test --manifest-path src-tauri/Cargo.toml live_node -- --nocapture --test-threads=1
```

The `live_node` filter matches the module path `tests::live_node_it::`, so this runs every test in `src-tauri/src/tests/live_node_it.rs`, not only the ones listed in this document; the tests that need more than this node skip themselves with the reason. The auction lifecycle tests among them:

| Test | Lifecycle |
|------|-----------|
| `live_auction_open_bid_reveal_register` | Winner: OPEN → BID → REVEAL → REGISTER |
| `live_auction_open_bid_reveal_redeem` | Loser redeem: OPEN → BID, a rival wallet on the same node bids higher → both REVEAL → REDEEM; the redeem spends exactly the losing reveal, returns its value, and the rival's reveal stays the owner |
| `live_auction_register_transfer_finalize` | Post-win: REGISTER → TRANSFER → FINALIZE refused inside the lockup → mine the rest of it → FINALIZE; the owner coin is at the recipient and `transfer` is 0 |
| `live_batch_transfer_two_names` | Batch: acquire 2 → BATCH TRANSFER → lockup → FINALIZE each, syncing in between; both owner coins are at the recipient |

### Send-path money invariants (Group A)

| Test | Asserts |
|------|---------|
| `live_send_builds_broadcasts_and_confirms` | Baseline: build → sign → broadcast → refresh confirms |
| `live_send_insufficient_funds` | Requesting > balance → `insufficient funds` before draft persist |
| `live_send_dust_amount_rejected` | Amount below `DUST_THRESHOLD` → rejected pre-selection |
| `live_send_change_lands_on_change_address` | External recipient → change appears at branch=1/idx=0 |
| `live_send_dust_change_folded_into_fee` | Sub-dust remainder folds into fee (`change==0`), tx accepted |
| `live_send_max_sweeps_all_coins` | `max=true` sweeps every coin, no change, single output |
| `live_send_immature_coinbase_rejected_then_matures` | Guards commit `a520456`: immature coinbase not spendable until `height+maturity ≤ tip+1` |
| `live_send_wrong_network_address_rejected` | Mainnet `hs1q…` on regtest → rejected before signing |
| `live_send_double_spend_is_not_sent` | A draft whose coin another mined draft spent is not sent: hsd answers its txid, the look-up after it finds nothing, the broadcast errors "did not take" and the draft is `broadcast_pending`; it is never mined |
| `live_send_rebroadcast_same_draft_rejected` | A mined draft is not sent again: refused "already sent" before anything reaches the node, still `confirmed` |
| `live_send_estimate_fee_smoke` | `estimate_tx_draft_fee` matches a real build's fee/change/inputs |
| `live_send_txid_matches_node` | Local txid == node-returned txid (sighash/serialization guard) |

### Reservation invariants (Group B)

| Test | Asserts |
|------|---------|
| `live_reservation_excludes_other_draft` | Second build can't select the first draft's reserved coin |
| `live_reservation_ttl_reclaim` | Stale unsigned draft's reservation is reclaimed; broadcasted is NOT |
| `live_delete_draft_releases_and_guards` | `delete_tx_draft` frees unsigned; refuses broadcasted/confirmed |
| `live_release_reservation_command` | `release_tx_draft_reservation` frees coins without deleting draft |

### Confirmation / reorg state machine (Group C)

These drive REAL reorgs via a `#[cfg(test)]` `invalidateblock`/`reconsiderblock` RPC passthrough (`NodeRpcClient`).

| Test | Asserts |
|------|---------|
| `live_confirm_reorg_reverts_to_broadcasted` | Confirmed → invalidateblock → refresh reverts → reconsider → re-confirms |
| `live_confirm_finality_ceiling` | ≥ `CONFIRMATION_FINALITY_DEPTH` confs → refresh stops churning |
| `live_broadcast_pending_promotes` | `broadcast_pending` draft on-chain → refresh promotes via `local_txid_from_summary` |
| `live_coinbase_reorg_immaturity` | Unmine a confirmed coinbase → wallet treats the re-mined one as freshly immature |
| `live_coins_spent_by_another_tx_drop_the_draft_and_say_so` | A draft whose coin another mined transaction spent is not sent (`broadcast_pending`), then `dropped` after the grace window, saying another transaction spent its coins, never "the coins were not moved" |
| `live_dropped_send_mined_after_all_is_confirmed` | A send judged `dropped` (coins released) that is then mined is `confirmed` at its block by the next poll |

### A node without a transaction index (Group C, second node)

hsd finds a transaction by txid only in its mempool and its transaction index, so on a node without `--index-tx` every mined transaction reads as hsd's "Transaction not found.". These tests need a second regtest node started with the address index alone, on ports of its own; they are skipped while `HNS_IT_NOINDEX_NODE_URL` is unset or empty. The node mines its own chain (it does not connect to the first node); `live_noindex_listing_sold_is_detected` also registers a name and runs both lockups on it, about 250 blocks a run:

```bash
hsd --network=regtest --index-address --no-wallet --listen=false \
    --http-host=127.0.0.1 --http-port=24037 --port=24038 \
    --ns-port=25449 --rs-port=25450 --api-key=test --prefix=<a fresh dir> --daemon
HNS_IT_NOINDEX_NODE_URL=http://127.0.0.1:24037 HNS_IT_NOINDEX_NODE_API_KEY=test \
  cargo test --manifest-path src-tauri/Cargo.toml live_noindex -- --test-threads=1
```

| Test | Asserts |
|------|---------|
| `live_noindex_mined_send_is_confirmed_not_dropped` | A mined send is `confirmed` at its block after the grace window, and stays so on the next poll; never `dropped` |
| `live_noindex_mined_pending_broadcast_is_confirmed_not_failed` | A mined `broadcast_pending` draft is `confirmed` with its txid; never `failed` |
| `live_noindex_unsent_draft_with_unspent_coins_is_dropped` | A draft the node never had, its coins unspent, is `dropped` and its coins released |
| `live_noindex_coins_spent_by_another_tx_give_no_verdict` | A draft whose coin another transaction spent is not sent and stays `broadcast_pending`: without the index the wallet cannot tell that from a mined one |
| `live_noindex_dropped_send_mined_after_all_is_confirmed` | A send judged `dropped` that is then mined is `confirmed`, found by its outputs |
| `live_noindex_listing_sold_is_detected` | Namehold sells, a second Namehold profile buys; with the purchase not found by txid, the listing is Sold through the name's owner (the purchase's TRANSFER out of our lock) and our payment coin; a database copy that syncs only after the buyer's FINALIZE is Sold from the block its payment coin was mined in |
| `live_noindex_history_refuses_without_the_tx_index` | hsd lists the coins but not the mined history; `sync_wallet_state` still syncs (the address index is enough), and Activity (`read_action_history`) refuses with "transaction index not enabled", naming the index the node lacks, instead of an empty list |

### A node without the address index (third node)

hsd started without `--index-address` answers `GET /coin/address` and `GET /tx/address` with `200 []` (the mempool included), never an error, and reports its indexes only in `GET /` (`chain.indexers.indexTX`, `chain.indexers.indexAddress`). This test needs the indexed node and a third regtest node started without `--index-tx` and `--index-address`, on ports of its own (34037, 34038, 35449, 35450) with its data under `.regtest/noaddrindex`; it is skipped while `HNS_IT_NOADDRINDEX_NODE_URL` is unset or empty. The node mines its own chain:

```bash
scripts/regtest.sh start                # the indexed node
scripts/regtest.sh start-noaddrindex    # the index-less node
HNS_IT_NODE_URL=http://127.0.0.1:14037 HNS_IT_NODE_API_KEY=test \
HNS_IT_NOADDRINDEX_NODE_URL=http://127.0.0.1:34037 HNS_IT_NOADDRINDEX_NODE_API_KEY=test \
  cargo test --manifest-path src-tauri/Cargo.toml live_noindex_address -- --test-threads=1
scripts/regtest.sh stop-noaddrindex     # `reset` stops it and wipes its data too
```

| Test | Asserts |
|------|---------|
| `live_noindex_address_sync_keeps_the_balance_and_says_why` | The index-less node reports both indexes off and lists neither the coin nor the history of an address it mined a coinbase to, although `getcoin` finds the coin; a profile funded and synced on the indexed node, then pointed at the index-less one: `sync_wallet_state` refuses with "address index not enabled", a full sync run (`run_sync_steps`) leaves every tracked coin unspent and the balance as it was and lists the reason among its errors, `get_write_capability` refuses to send ("isn't address-indexed"), and Activity refuses naming both indexes ("address and transaction indexes not enabled") |

### Speed up on full blocks (fourth node)

Speed up only helps while blocks are full, which a regtest node never is unless its block template is capped. These tests need an indexed regtest node started with `--max-weight=5700` (hsd counts the 4000 weight units it reserves for the coinbase against it, which leaves room for three 1-in-2-out sends of 557 weight units each and not a fourth), on ports of its own (44037, 44038, 45449, 45450) with its data under `.regtest/cpfp`; they are skipped while `HNS_IT_CPFP_NODE_URL` is unset or empty. The node mines its own chain, a dozen blocks a run, and each test first mines until its mempool is empty, so a rerun starts clean. `live_cpfp_child_of_a_vanished_parent_says_so` restarts the node through the script (hsd keeps its mempool in memory only), so run the two tests against this node only:

```bash
scripts/regtest.sh start-cpfp
HNS_IT_CPFP_NODE_URL=http://127.0.0.1:44037 HNS_IT_CPFP_NODE_API_KEY=test \
  cargo test --manifest-path src-tauri/Cargo.toml live_cpfp -- --test-threads=1
scripts/regtest.sh stop-cpfp            # `reset` stops it and wipes its data too
```

| Test | Asserts |
|------|---------|
| `live_cpfp_parent_and_child_confirm_together` | A 1 doo/vB send is left out of `getblocktemplate` while four sends at 20 doos/vB fill the block; after its Speed up child at 50 doos/vB, the parent's `getmempoolentry` counts the child in `descendantsize`, the template takes the parent then the child first, and the next block confirms both while three of the four others wait; a mined send is refused Speed up with hsd's own "not in mempool" answer; a child past hsd's absurd-fee cap is refused naming the cap (about 1.08 HNS) |
| `live_cpfp_child_of_a_vanished_parent_says_so` | A parent and its child forgotten by the node (restarted, as its 72-hour expiry would): past the grace window the poll drops the parent and drops the child with "The transaction it sped up (…) did not confirm, so this one can never confirm. Nothing was paid by either.", its coin released |

### Light mode (an SPV node and its full node)

`live_light_it.rs` drives light mode against real hsd. `scripts/regtest.sh start-light` starts a pair with its own chain: a regtest full node serving BIP37 filters (`--bip37 --index-address --index-tx`, RPC 54037, p2p 54038) and an SPV node that peers only with it (`--spv --only=127.0.0.1:54038`, RPC 64037, wallet plugin on 64039), both with api-key `test`, data under `.regtest/light-full` and `.regtest/light-spv`. When neither node of the pair answers, the start deletes both data directories first, so every start after `stop-light` gets a fresh pair (hsd keeps a wallet per profile id, and the first test's fixed profile id would find an earlier run's key; the exchange's tests make a light wallet of their own, under a new id each). `reset` stops this pair too. The tests are skipped while `HNS_IT_LIGHT_URL` is unset or empty:

```bash
scripts/regtest.sh start-light
HNS_IT_LIGHT_FULL_URL=http://127.0.0.1:54037 HNS_IT_LIGHT_URL=http://127.0.0.1:64037 HNS_IT_LIGHT_API_KEY=test \
  cargo test --manifest-path src-tauri/Cargo.toml live_light -- --test-threads=1
scripts/regtest.sh stop-light
```

| Test | Asserts |
|------|---------|
| `live_light_mode_syncs_sends_and_confirms_through_the_spv_node` | Coins mined on the full node; the first sync against the SPV node makes the watch-only wallet and the node rescans until the wallet holds the coinbases; the second sync has no errors and `get_write_capability` allows sending; a send built, signed and broadcast through the SPV node is `broadcasted`, reaches the full node, and once mined is `confirmed` from the SPV wallet. The wallet's history holds all 101 coinbases, one more than hsd serves a request |
| `live_a_trade_completes_with_both_sides_in_light_mode` | Both profiles in light mode, each with its own light wallet on the SPV node: the Seller's job answers the take and its wallet watches the lock, the Buyer keeps the terms and its wallet watches it too; the Buyer's Commit gate passes; the Seller's lock goes out through the SPV node; the Buyer reveals through the SPV node once the stand-in agrees; the Seller reads the claim from its own light wallet and claims the BTC; both end Completed |
| `live_a_watched_lock_and_its_claim_are_seen_through_the_spv_node` | The exchange's HNS lock address is not the light wallet's: reading it is an error until the wallet is told to follow it, telling it twice is no error, and the wallet then says it watches it. A lock sent through the full node is, once mined, read by `hns_observe::observe` on the SPV node exactly as on the full node (outpoint, one confirmation, no spend); a coinbase output with a lock's script is no lock on either; the Buyer's claim, sent through the full node and mined, is read on the SPV node with a secret that hashes to the trade's hash |
| `live_a_light_mode_seller_and_a_full_node_buyer_complete_a_trade` | A Seller's job on the SPV node (its own light wallet) answers a full-node Buyer's take and its lock address is in the light wallet with the terms; the Buyer commits on an in-memory Bitcoin chain; the Seller's lock goes out through the SPV node and reaches the full node; the Buyer's job reveals on the full node, and once the claim is mined the Seller's job reads it from the light wallet and claims the BTC; both end Completed, and the Seller's node never had to reread |
| `live_a_light_mode_sellers_lock_watched_late_is_found_and_refunded` | A Seller's trade that started two hours ago, its lock sent through the SPV node and mined while the light wallet did not follow the address: the first step adds the address and asks for a reread (recorded once), the reread brings the lock, the next step sends the refund through the SPV node with no error, and once it is mined the trade ends Refunded |
| `live_a_light_mode_buyer_reveals_only_with_explorer_agreement` | A Buyer's job on the SPV node takes a full-node Seller's offer and keeps the terms with the lock address watched; its Commit gate passes against real hsd and an explorer stand-in (a mockito server answering, for the lock, the full node's own `GET /tx/<txid>`); once the Seller's lock is mined, the Buyer does not reveal while the stand-in does not know the lock (a 404), nor while it names another block, and reveals through the SPV node once it names the node's block and height; the Seller claims the BTC and both end Completed |
| `live_a_light_mode_buyer_without_agreement_by_the_deadline_refunds` | A trade that started three hours ago, both sides committed, the stand-in naming another block for the Seller's lock: the light Buyer never reveals and refunds its BTC, the full-node Seller refunds its HNS, and no claim of the lock exists |
| `live_an_announced_lock_the_light_wallet_missed_is_reread_for` | A light Buyer's committed trade whose Seller announced a lock the light wallet missed (its address watched only after the lock was mined): with the stand-in showing it two blocks deep, the Buyer's step asks for a reread and the lock appears in the light wallet |
| `live_a_spend_kept_from_the_light_seller_is_caught_through_the_explorer` | A light Seller's lock mined and confirmed, node and explorer stand-in agreeing (no alarm); the full node then bans the SPV node (`setban` with the peer's address and port) and mines the Buyer's claim; the stand-in lists it (with the full node's confirmation counts), the Seller's step asks for a reread, the next step raises nothing (the node is not back), and a step ten minutes on (its clock set ahead) sets `needsAttention` (`spendNotShown`) with one `SpendNotShown` event; after `setban … remove` the claim reaches the light wallet (by the reread or the ordinary catch-up: the test does not tell them apart), the alarm ends and the Seller claims the BTC |
| `live_a_lock_mined_before_it_was_watched_is_found_by_a_reread` | A lock mined before the light wallet followed its address is not seen two blocks later, and is seen, with its three confirmations, after `POST /rescan` from the height below it |

### Covenant actions (Group D)

| Test | Asserts |
|------|---------|
| `live_update_records` | UPDATE writes records; name stays CLOSED, owner value preserved |
| `live_renew_extends_lease` | RENEW straight after REGISTER is refused (`bad-renewal-premature`: not before `renewal + tree_interval`); after that many blocks it lands, `renewal` moves to the block it was mined in and the value is kept. Guards commit `78bba67`: RENEW uses `getblockhash` UNREVERSED (no `bad-register-renewal`) |
| `live_cancel_reverts_transfer` | CANCEL clears a pending transfer; name still owned |
| `live_revoke_burns_control` | REVOKE → name state REVOKED |

### Batch covenant variants (Group E)

| Test | Asserts |
|------|---------|
| `live_batch_bid_two_names` | Shared-lockup batch bid → both BIDs land, commitments persisted |
| `live_batch_reveal_two_names` | Batch reveal after batch bid → both reveals accepted |
| `live_batch_redeem_two_names` | A rival wallet outbids this one on both names; one batch REDEEM spends both losing reveals, one REDEEM output per name, and the rival's reveals stay the owners |
| `live_batch_renew_two_names` | Batch refused while the last-registered name is too recently renewed; after the tree interval, shared `renewal_block` → both names' `renewal` moves to the block it was mined in |
| `live_batch_large_covenant_count` | 20 names renewed in one transaction once the last one may be renewed; every name's `renewal` moves to that block |
| `live_batch_finalize_two_names` | Single-tx batch finalize after batch transfer + lockup |

### Covenant invariant + timing negatives (Group F)

| Test | Asserts |
|------|---------|
| `live_premature_finalize_rejected` | Finalize before `transfer_lockup` (10) → the builder refuses it ("still locked for 9 more blocks") and persists nothing, as hsd would refuse it (`bad-finalize-maturity`); after → accepted and the name is at the recipient |
| `live_bid_lockup_invariant_and_reveal_value` | On-chain: BID value == lockup; REVEAL value == true bid |
| `live_register_value_is_clearing_price` | REGISTER output value == `getnameinfo.info.value` |
| `live_redeem_when_won_rejected` | Winner cannot `build_redeem_draft` (no losing reveal to reclaim) |
| `live_redeem_of_the_winning_reveal_is_refused` | A lone bidder's reveal, before REGISTER and with the name never tracked, is the owner coin the node reports: `build_redeem_draft` refuses it ("won the auction"), as hsd would (`bad-redeem-owner`), and the coin stays unspent |
| `live_double_open_and_double_bid_guarded` | Second OPEN/BID while first pending → command-level rejection |

### Signing + capability (Group G)

| Test | Asserts |
|------|---------|
| `live_sign_name_message_ownership_gate` | `sign_name_message` signs an owned name; refuses one the wallet does not own |
| `live_signer_profile_mismatch_refused` | Signer unlocked for profile X → refuses to sign profile Y's draft |
| `live_watch_only_send_refused` | Watch-only profile → `build_send_hns_draft` refuses |
| `live_write_capability_downgrades` | Node reachable + local + signer unlocked → `can_write`; flip to Explorer → refused |

### Address window (gap limit)

| Test | Asserts |
|------|---------|
| `live_sync_grows_the_address_window_for_a_second_profile` | Coins mined to receive `gap-1`, `gap+5`, `2*gap+3` and change `gap-1`, `gap+2` of a fresh account; a second profile of the seed with the restore window `[0, gap)` tracks exactly hsd's coins at them after one node sync |
| `live_sync_grows_the_address_window_past_a_spent_address` | A coin at receive `gap+3` is swept away (hsd: no coin, two transactions of history), then coins are mined to receive `gap-1` and `2*gap+3`; the second profile reaches `2*gap+3` only through `gap+3`'s history (needs `--index-tx`), and tracks exactly hsd's two coins |
| `live_sync_grows_the_address_window_to_a_name_for_a_second_profile` | A name the first profile won, registered and moved (TRANSFER, FINALIZE) to its receive `gap+5`, with a coin at receive `gap-1`; the second profile, with the restore window `[0, gap)`, after one node sync and the node's name discovery lists the name through `read_names` and tracks the owner coin hsd names |

The window's growth from the explorer (SPV, or a node that is not authoritative) has no live test here: there is no regtest explorer to run it against. It is covered by mocked-explorer tests in `commands::sync::address_window_tests`.

### A Bob Wallet user moves by the phrase alone

`live_bob_wallet_moves_by_phrase` plays a Bob Wallet user with hsd's own wallet, made from a recovery phrase: profiles restored from that phrase sync to hsd's exact coins and balance, list a name Bob won as owned, and recover and reveal a bid Bob never revealed. It needs the hsd wallet on its default port 14039 and skips without it (`no hsd wallet at http://127.0.0.1:14039`):

```bash
scripts/regtest.sh start --with-wallet
HNS_IT_NODE_URL=http://127.0.0.1:14037 HNS_IT_NODE_API_KEY=test \
  cargo test --manifest-path src-tauri/Cargo.toml live_bob_wallet_moves_by_phrase -- --nocapture --test-threads=1
```

### Other gated tests in `live_node_it.rs`

| Test | Runs only with |
|------|----------------|
| `live_regtest_and_testnet_nodes_run_side_by_side` | `HNS_IT_SPAWN_HSD=1`. It starts its own regtest and testnet hsd under a temporary prefix, so nothing may listen on 14037 or 13037 while it runs, and the testnet node reaches out to testnet peers for the few seconds it lives: `HNS_IT_SPAWN_HSD=1 cargo test --manifest-path src-tauri/Cargo.toml live_regtest_and_testnet_nodes_run_side_by_side -- --nocapture` |
| `learnhns_local_market_pending_upload_and_renewal`, `learnhns_local_market_sale_reorg_and_cancel` | `HNS_IT_LEARNHNS_URL` (LearnHNS Market's own local regtest setup, its `compose.regtest.yaml`), with `HNS_IT_SHAKEDEX=1` and `HNS_IT_NODE_URL` |

## Shakedex purchases against the CLI

These are manual checks that Namehold buys from the real shakedex CLI and meets it as the other party (spec R30, Namehold-buys half, and the R7/R10/R13 chain paths). They are not part of CI: each test is skipped while `HNS_IT_SHAKEDEX` is unset or empty.

Start a throwaway regtest node with the hsd wallet enabled; the default `scripts/regtest.sh start` runs with `--no-wallet`, and the script prints the wallet API port and key (14039, `test`). The node uses the repo-local `.regtest/` data dir and never touches `~/.hsd`. The CLI talks to the node at the regtest default ports, so point the tests at that node.

```bash
scripts/regtest.sh --with-wallet
HNS_IT_NODE_URL=http://127.0.0.1:14037 HNS_IT_NODE_API_KEY=test HNS_IT_SHAKEDEX=1 \
  cargo test --manifest-path src-tauri/Cargo.toml --lib live_node_it::shakedex_ -- --test-threads=1 --nocapture
```

The tests drive the CLI through `scripts/shakedex-cli-sell.sh`, with the node's hsd wallet as the seller and as the other buyer. Each run registers fresh names (open, two bids, reveal, register, mining between the phases), so a used chain works, up to a point: regtest halves the block subsidy every 2500 blocks (`halvingInterval`), and the tests fund their wallets by mining, so a chain some tens of thousands of blocks tall leaves them too little to spend. A full run of the live suite mines about 12 000 blocks from a fresh chain (11 065 measured before the five cancel, lower-price and replaced-cancel tests, which mine about 850 more: about 700 for the first four, about 144 for `shakedex_purchase_replacing_our_mined_cancel_is_sold`), registering names and funding buyers, so start over after two runs; the Shakedex buyer refuses to start on a chain past 30 000 blocks and says why; `scripts/regtest.sh reset` starts over. Each test funds an account of its own (`seeded_conn_regtest` hands out a fresh one): the tests once shared account 0, which gathered thousands of coinbases a run, until a sweep of it outgrew a standard transaction and stalled every later test behind an unmined transaction. The R9 test below mines about 5000 blocks and takes them back out with `invalidateblock` before it asserts anything, so it leaves the chain as tall as it found it. The R31 test (`shakedex_lock_refused_near_expiry`) does the same toward its own name's expiry, mining to an address no profile derives, and a guard takes the blocks back out even if the test panics first; `shakedex_listed_lock_expires_with_its_name` mines about 5000 blocks to its Listed name's expiry under the same guard. The lock tests (`shakedex_lock_*`, `shakedex_lock_finalize_pays_its_fee_rate_on_vsize` among them, `shakedex_cancel_transfer_aborts_the_listing_on_chain`, `shakedex_listing_follows_reorg_of_its_lock_finalize`, `shakedex_finalize_from_another_device_is_a_restored_lock`, `shakedex_listed_lock_expires_with_its_name`, `shakedex_restore_lock_by_name_after_a_fresh_profile`, `shakedex_cancel_mined_brings_the_name_home` and `shakedex_cancel_pays_its_fee_rate_on_vsize`) are gated by `HNS_IT_SHAKEDEX` like the rest, but use no CLI: they register a name with the wallet itself, so they also run against a node at another port. The script clones `shadstoneofficial/shakedex` at the pinned commit `2c4fa04eab68a528e758598d11b5da5666113b11` into `SHAKEDEX_WORK` once and keeps the CLI's database there (the tests default it to `$TMPDIR/namehold-shakedex-cli`; run by hand, the script uses a fresh temp dir unless it is set); nothing is installed globally. Install scripts are off for every package except leveldown, which the CLI's database needs and which is built from the version the shakedex lockfile pins; the CLI runs on bcrypto's JS backend (`NODE_BACKEND=js`). `HNS_IT_SHAKEDEX` set to anything but `1` or empty, or set to `1` without `HNS_IT_NODE_URL`, or with a node URL other than the regtest RPC port (14037), fails the tests instead of skipping them. It can be run by hand too:

| Command | What the CLI does |
|---|---|
| `REGISTER=1 PRICE=5 OUT=listing.json scripts/shakedex-cli-sell.sh` | registers a name, locks it (`transfer-lock`, the lockup, `finalize-lock`) and lists it at a fixed price (`create-fixed`); prints the listing path |
| `REGISTER=1 START_PRICE=10 END_PRICE=5 OUT=auction.json scripts/shakedex-cli-sell.sh auction` | the same, listed as a one-day reverse auction, one step every 15 minutes (`create-auction`, not published) |
| `SHAKEDEX_WORK=<dir> scripts/shakedex-cli-sell.sh cancel <name>` | takes the name back out of its lock (`transfer-lock-cancel`, the lockup, `finalize-lock-cancel`) and checks on the node that it is back in the hsd wallet; refuses to run without the `SHAKEDEX_WORK` the listing was made in |
| `scripts/shakedex-cli-sell.sh fill <listing.json>` | the hsd wallet buys the listing (`fill-auction`) and checks on the node that the name is being transferred |
| `scripts/shakedex-cli-sell.sh register` | registers a fresh name with the hsd wallet and prints it (no CLI needed) |
| `scripts/shakedex-cli-sell.sh lock-to <name> <address>` | the hsd wallet transfers the name to the address and finalizes it there, as the CLI's `transfer-lock`/`finalize-lock` do; prints the owner outpoint (no CLI needed) |

What the tests check:

- `shakedex_cli_listing_is_bought` — a fixed-price listing is bought: unconfirmed in the mempool, awaiting finalize once mined, owned after the lockup and the FINALIZE, with the node's owner coin paying the purchase's destination.
- `shakedex_namehold_buy_now_is_bought_by_the_cli` — Namehold locks a fresh name, waits out the lockup (the listing jobs make the listing ready only at the last block), Finalize & signs a Buy Now, sends and mines the FINALIZE (Listed once the jobs see it mined), exports the listing file, and the CLI's hsd wallet buys that file byte for byte with `fill`; hsd shows the name's owner as the fill's TRANSFER out of our lock coin, committing to an address of that wallet, and the fill paying our payment address exactly the price.
- `shakedex_listing_follows_reorg_of_its_lock_finalize` (no CLI) — a Listed listing's FINALIZE into the lock has its block invalidated; while hsd has it nowhere (`invalidateblock` empties the mempool) the lock TRANSFER is a coin again and the listing is Finalizing; handed back to the node it is a coin in the mempool and the listing stays Finalizing; mined again, it is Listed.
- `shakedex_finalize_from_another_device_is_a_restored_lock` (no CLI) — a copy of the wallet's database, as another device restored from the same recovery phrase, Finalize & signs and mines the FINALIZE; the first wallet's listing, still ReadyToFinalize, becomes a Restored lock with that FINALIZE's lock outpoint, read from hsd's owner coin.
- `shakedex_namehold_listing_sold_to_the_cli_is_sold` — the CLI's hsd wallet buys our exported Buy Now; hsd's owner is the fill's TRANSFER out of our lock, the fill pays our payment address the price, and after a sync the listing is Sold with the fill's txid; the fill's block invalidated, the lock coin is a coin again and the listing Listed; the fill handed back, SalePending with the owner still the lock coin; mined again, Sold.
- `shakedex_listed_lock_expires_with_its_name` (no CLI) — a Listed lock's name is mined to hsd's `renewalPeriodEnd` (the FINALIZE into the lock's block plus the renewal window) to an address no profile derives: one block before, the listing stays Listed; at it hsd reports no live name while the lock coin is still a coin, and the listing is Expired. The blocks are taken back out, by a guard even if the test panics.
- `shakedex_restore_lock_by_name_after_a_fresh_profile` (no CLI) — a fresh profile from the same phrase and account, with a restore's address window, restores the Listed lock by name, as hsd's owner coin, a FINALIZE at the lock address derived from the phrase; a second restore is refused; the first device's saved file, imported after a sync, makes it Listed with that file's payment address. The payment address sits inside the default gap; the window's growth past it is tested by `live_sync_grows_the_address_window_for_a_second_profile`.
- `shakedex_restored_lock_by_name_bought_is_sold` (no CLI) — a fresh profile from the same phrase restores the Listed lock by name, so it knows no payment address; a Namehold buyer buys the first device's file: in the mempool (lock coin hsd's 404, owner still the lock coin) the restored lock stays Restored, and once mined (owner the purchase's TRANSFER out of the lock, linked from the stored outpoint) it is Sold with the purchase's txid.
- `shakedex_cancel_mined_brings_the_name_home` (no CLI) — Namehold cancels its Listed listing: once mined, hsd's owner is the cancel's TRANSFER, spending the lock coin, staying at the lock address and committing to the listing's reserved cancel address, and the listing awaits its finalize with the lockup counted down; the cancel's FINALIZE is refused one block before the lockup ends and built at it; once mined, hsd's owner is that FINALIZE, spending the cancel's TRANSFER, at our cancel address with no transfer in progress, and the listing is Cancelled.
- `shakedex_cancelled_listing_follows_a_reorg_of_its_finalize_home` (no CLI) — Namehold cancels its Listed listing and finalizes the name home: Cancelled, hsd's owner our FINALIZE. The FINALIZE's block is taken out with `invalidateblock` (which empties the mempool, so the FINALIZE is in no block and no mempool) while the cancel's TRANSFER stays mined and is hsd's owner again; after a sync the listing awaits its finalize again, the lockup counted (over) and no FINALIZE draft linked. Finalize home is built again from the app and mined, and the listing is Cancelled with the new FINALIZE the owner at our cancel address; one more block and `reconsiderblock` leave the chain on the new FINALIZE. A deeper reorg then takes the cancel's block out: hsd names the lock coin the owner again and the listing is Cancelling after a sync; the cancel sent again and mined, it awaits its finalize, and finalized home a third time it is Cancelled. A panic after an `invalidateblock` still reconsiders the block (`ReconsiderOnPanic`).
- `shakedex_cli_purchase_beats_our_cancel` — our cancel is signed while the listing is Listed, then the CLI's hsd wallet buys the exported file. The fill's block is taken out with `invalidateblock` (which empties the mempool), the fill is sent back by hand so it sits in the mempool, and only then is our cancel broadcast: the broadcast says "did not take", while hsd's `sendrawtransaction` still answers the cancel with its txid. A block mines the fill again and `reconsiderblock` clears the invalid mark (no reorg). hsd shows the fill as the owner, spending the lock coin and paying our payment address the price, and the cancel in no block and no mempool; after a sync the listing is Sold with the fill's txid, the cancel draft is dropped by the listing job with its reason, and its coins are free again.
- `shakedex_purchase_replacing_our_mined_cancel_is_sold` — our cancel is broadcast and mined, and after the tracker and a sync the listing awaits its finalize with the cancel draft `confirmed` and still holding its fee coins. The cancel's block is taken out with `invalidateblock` (which empties the mempool, so the cancel is in no block and no mempool), the CLI's hsd wallet fills the exported file into a block in its place, one more block makes that chain the longer one, and `reconsiderblock` clears the invalid mark (no reorg). hsd shows the purchase's TRANSFER as the owner, spending the lock coin and paying our payment address the price, and the cancel in no block and no mempool; after a sync, with the tracker not run so the draft still says `confirmed`, the listing job makes the listing Sold with the purchase's txid, clears the cancel's finalize fields, drops the cancel draft with its reason and frees its coins, which hsd still has as coins.
- `shakedex_lowered_price_is_bought_by_the_cli_at_the_lower_price` — a Listed Buy Now at 5 HNS is lowered to 3 HNS; the exported file carries both steps, the CLI's hsd wallet fills it, and the mined fill spends the lock coin and pays our payment address exactly 3 HNS (the CLI takes the cheapest step valid at the median time); after a sync the listing is Sold with the fill's txid.
- `shakedex_market_copy_of_a_lowered_listing_is_bought_by_the_cli` — the market copy of a lowered listing is built from hsd alone, and the CLI buys it: a Listed Buy Now at 5 HNS is lowered to 3 HNS, and the copy the market jobs would upload (every stored step verified over the lock coin at the value hsd reports, the current step at hsd's median time) holds the 3 HNS step only; the same row with that step one doo dearer in its file and its steps does not verify over hsd's coin. No market is contacted (the market is mainnet-only): the test builds the copy with the jobs' node-side builder alone. The CLI's hsd wallet fills the one-step copy; the mined fill spends the stored lock outpoint, pays our payment address exactly 3 HNS, and hsd's owner is the fill's TRANSFER, at the lock address, committing to an address of the CLI wallet. Mines about 143 blocks.
- `shakedex_namehold_reverse_auction_is_bought_by_the_cli_at_the_current_step` — Namehold locks a name as a reverse auction and Finalize & signs its whole schedule (5 to 3 HNS, 3 steps 900 s apart, the first valid at once); once Listed, the node's median time is moved past step 1 and short of step 2. The current stored step and the copy the market jobs would upload (built with the jobs' node-side builder alone; no market is contacted) are step 1 alone at 4 HNS; the CLI's hsd wallet fills the exported file with all three steps, and the mined fill spends the stored lock outpoint, pays our payment address exactly 4 HNS, and hsd's owner is the fill's TRANSFER, at the lock address, committing to an address of the CLI wallet; after a sync the listing is Sold with the fill's txid.
- `shakedex_cli_cannot_buy_a_future_step_of_our_auction` — the step-2 file of a Listed reverse auction, cut from the stored file before its time, is refused by the CLI itself ("No proofs are mature yet") with the name still in our lock. The same step's purchase, built and signed by a Namehold buyer and sent with `sendrawtransaction` (whose answer is not read: hsd returns the txid for a non-final refusal too), is in no mempool and no block after a block is mined, the lock coin unspent and the name's owner unchanged; once the median time passes the step's lock time, the very same raw transaction is mined, spends the lock coin, pays our payment address exactly that step's 3 HNS, and hsd's owner is its TRANSFER committing to the buyer.
- `shakedex_finalized_name_moved_on_before_a_sync_is_owned` — the purchase is finalized and the name then sent elsewhere (TRANSFER, lockup, FINALIZE) before the purchase job runs again; the job finds our FINALIZE as the TRANSFER's spender in the node's history of our destination and marks the purchase owned. The shakedex lock script lets the TRANSFER be spent only into a FINALIZE, so there is no other ending to test.
- `shakedex_cli_buyer_first_loses_ours_with_nothing_paid` — the CLI buys the listing between our review and our broadcast. hsd 8.0.0's `sendrawtransaction` answers with the txid anyway; the look-up after it finds the node did not take the purchase, so the broadcast says "did not take" and the draft waits as `broadcast_pending`. The purchase job then finds the lock coin spent and loses the purchase with nothing paid, its coins free again, and the listing is no longer offered.
- `shakedex_purchase_follows_reorgs_of_its_own_blocks` — the purchase's block is invalidated (hsd's `invalidateblock` empties the mempool too, so the purchase is gone from the node), the app's sync rebroadcasts it once after six blocks missing, and it is mined again; then the FINALIZE's block is invalidated and the purchase awaits finalize again until the same FINALIZE is mined.
- `shakedex_reverse_auction_pays_the_current_step_and_refuses_a_stale_one` — a purchase signed at one step is refused at broadcast once the node's median time makes a cheaper step valid, and built again it pays that step.
- `shakedex_rebroadcast_after_a_price_drop_is_not_sent` — the purchase's block is invalidated, which leaves it nowhere; a cheaper step of the reverse auction becomes valid before its one rebroadcast is due, so the old price is not sent again: the purchase is lost with nothing paid, its coins free, and the node never sees it again.
- `shakedex_cancelled_listing_is_not_offered` — after the seller cancels, the listing is "sold or cancelled" and cannot be bought.
- `shakedex_listing_expiring_before_finalize_is_not_offered` — R9 at the boundary: the chain is mined until the name's expiry (hsd's own `renewalPeriodEnd`) is one block past the margin (tip + 1 + transfer lockup + one day, a day being the lockup on regtest), where the listing is buyable with the expiry warning; one block later it is "expires before it can be finalized" and building the purchase is refused. It mines about 5000 blocks, regtest's renewal window.

Some listings the CLI cannot write: it publishes a market fee only through LearnHNS, starts every listing at the node's median time (so its first step is valid at once), and never writes two steps at one price unless asked to. For those the tests hold the lock key themselves (`OwnLock`): the hsd wallet registers a name and moves it to a Shakedex lock address of a test key with `lock-to`, and the test signs the price steps the way the CLI does.

- `shakedex_accepted_market_fee_is_paid_exactly_on_chain` — a listing with a market fee the buyer accepts: the mined purchase pays the seller the price and the fee address exactly the fee, as hsd reports the outputs.
- `shakedex_listing_not_valid_yet_becomes_buyable` — a step an hour ahead of the median time is "not valid yet" and cannot be bought; once the median time passes it, it is buyable.
- `shakedex_purchase_change_is_held_back_until_seen_mined` — the purchase's change, tracked once mined, stays out of coin selection until the purchase job has seen the purchase mined.
- `shakedex_name_expired_before_finalize_is_lost_with_the_price_paid` — R13 "Lost, paid": the chain is mined to the name's expiry (hsd then reports `info: null`), and the purchase is lost as paid; the blocks are taken back before anything is asserted.
- `shakedex_purchase_at_a_same_price_step_not_valid_is_not_sent` — two steps at one price, the purchase signed at the later; the blocks that moved the median time past it are taken back, so only the earlier step is valid, and the purchase is refused before it is sent. Checking the price alone sent it, and hsd answered with its txid although it could only hold it as non-final.
- `shakedex_purchase_the_node_lost_is_given_up_after_mempool_expiry` — the purchase's block is invalidated (the node then has nothing of it); with the daemon's no-resend rule it waits, still unconfirmed one block before hsd's mempool expiry and lost with nothing paid at it, and nothing is sent again.

`live_send_pays_its_fee_rate_on_vsize` (no CLI needed) checks a send against the rate hsd itself reports for it, worked out on the virtual size. `shakedex_purchase_and_finalize_pay_their_fee_rate_on_vsize` does the same for a purchase and its FINALIZE built at 20 doos/byte, above the 5 doos/byte floor every other test's rate falls under. `shakedex_lock_finalize_pays_its_fee_rate_on_vsize` (no CLI) does it for the seller's FINALIZE into the lock built at 20 doos/byte. `shakedex_cancel_pays_its_fee_rate_on_vsize` (no CLI) does it for the cancel built at 20 doos/byte, its lock witness `[signature, lock script]` counted.

The tests move the node's clock forward with `setmocktime` to make price steps valid. hsd keeps that as an offset that goes on ticking, and the median time never goes back, so the clock is only ever moved forward; never run `setmocktime 0` against this node, which sets its clock to 0 and stalls mining (`scripts/regtest.sh reset` starts over).

The winner of a name pays the second-highest bid, so the preamble places two bids to give the lock coin a non-zero value (0.5 HNS). A name won uncontested has a lock coin worth 0, which Namehold accepts as well. Stop the node with `scripts/regtest.sh stop`, or wipe the chain with `scripts/regtest.sh reset`.

## Exchange (HNS ⇄ BTC)

The HNS side of the exchange runs against the same regtest node. `live_exchange_it.rs` touches only HNS, and `live_exchange_e2e.rs` fakes Bitcoin in memory, so neither needs bitcoind. Both are skipped while `HNS_IT_NODE_URL` is unset, and `run-it` runs them with the rest.

```bash
bash scripts/regtest.sh start
HNS_IT_NODE_URL=http://127.0.0.1:14037 HNS_IT_NODE_API_KEY=test \
  cargo test --manifest-path src-tauri/Cargo.toml live_exchange -- --nocapture --test-threads=1
```

| Test | Asserts |
|------|---------|
| `live_exchange_hns_claim_signed_before_the_lock_is_mined_and_reveals_the_secret` | hsd's mempool and miner accept the Buyer's `0xc1` claim signed before the lock existed, and the node observer finds the lock, its confirmations and the revealed secret |
| `live_exchange_hns_claim_does_not_fit_a_lock_of_another_value` | Against a lock of another value the observer finds no lock and reports a mismatched payment, and hsd refuses the claim |
| `live_exchange_hns_refund_is_refused_before_its_time_and_mined_after` | The refund is refused before its time and mined after it, and carries no secret |
| `live_exchange_a_coinbase_output_is_not_the_lock` | A miner's coinbase with exactly the lock's script and value is listed at the lock's address, hsd refuses its claim, and the observer does not call it the lock |
| `live_exchange_e2e_an_honest_trade_settles_both_sides_through_the_job_alone` (`live_exchange_e2e.rs`) | A whole trade through the code the app and the daemon run: an offer, a take, both answers through the relay, both Commits, and every later step taken by the exchange job alone (`job::tick`). Bitcoin is `exchange_fake_btc::FakeBtc`, an in-memory chain with real headers that runs every transaction through Bitcoin Core's interpreter |

The tests fund their HNS by mining one coinbase at a time to a funder until its coins cover the amount (up to 2000 blocks), then 3 more blocks for maturity. Regtest halves the subsidy every 2500 blocks, so the number of blocks a run mines grows with the chain's height.

`live_exchange_nostr_default_relays_take_and_serve_our_kinds` (`live_exchange_nostr.rs`) is not a regtest test: it is skipped unless `HNS_IT_NOSTR=1`, and then **publishes real, short-lived test events to the public default Nostr relays** (a throwaway key, a random network tag, a 10-minute NIP-40 expiration). `HNS_IT_NOSTR_RELAYS=wss://a,wss://b` points it at other relays instead, such as local ones from `scripts/nostr-relay.sh`:

```bash
HNS_IT_NOSTR=1 cargo test --manifest-path src-tauri/Cargo.toml live_exchange_nostr -- --nocapture --test-threads=1
```

The manual exchange stand (bitcoind from `scripts/btc-regtest.sh`, a local relay, Buyer and Seller profiles) is described in [docs/qa/procedures/exchange-setup.md](qa/procedures/exchange-setup.md), and local Nostr relays in [docs/qa/procedures/nostr-relay.md](qa/procedures/nostr-relay.md).

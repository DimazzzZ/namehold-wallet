# The exchange in light mode

**Status:** proposed (2026-12-08). Step 1 of §6 is in: the light client follows an address and reads a light wallet's whole history, and the live tests of R3, R4 and R6 pass against real hsd; the exchange is still refused in light mode. Decided in [ADR-0007](../adr/0007-exchange-in-light-mode-leans-on-the-explorer.md). Will amend R8 and the known gaps of [2026-12-07 Light mode](./2026-12-07-light-mode.md) ("the exchange stays off") and §3.6 and R17 of [2026-11-07 HNS ⇄ BTC exchange](./2026-11-07-hns-btc-exchange.md) ("a node that cannot check a lock is refused"); every other rule of the exchange holds as written there.

## 1. Summary

A user in light mode can trade HNS for BTC without a full node. The profile's SPV node follows the trade's HNS lock, and the explorer stands beside it: a Buyer reveals the secret only when the explorer names the same block for the Seller's lock as the node does, and a Seller is told when the explorer shows a spend of its lock that its node has not shown. Amounts, deadlines and confirmation counts are those of a full node. In its first release this is behind a setting that is off.

Why it was off: the exchange reads the HNS lock's address through the node, and a light-mode node answers only for the addresses its light wallet follows. Why it can be on: a prototype against hsd 8.0.0 (a regtest full node and an SPV node, 2026-12-08) showed that a watch-only wallet takes an address that is not its own, sees a lock paid to it and the spend of that lock with its witness once they are mined, and that a lock it was not following in time is found by rereading the chain from before it.

hsd facts here are pinned to hsd 8.0.0; paths are relative to its `lib/`.

## 2. Terms

As in `CONTEXT.md`: **Light mode**, **Light wallet**, **Watched lock**, **Explorer agreement**, **Spend alarm**; and the exchange's own (Trade, Terms, Commit, Reveal, Claim, Refund, Seller, Buyer). Here also:

- **Trade start** — `t0` of the terms.
- **Reread** — hsd's wallet rescan from a height (`POST /rescan` on the wallet plugin). On an SPV node it resets the chain to that height and fetches the filtered blocks again (`wallet/nodeclient.js` `rescan`), for every light wallet of the node.
- **The setting** — `exchange_light_mode`, "Exchange in light mode (experimental)".

## 3. Requirements

Only step 1 of §6 is implemented: each requirement names the code that will enforce it and the test that will pin it, and the names of a step that has not landed do not exist yet. When a step lands, `scripts/check-spec-refs.sh docs/specs/2026-12-08-exchange-in-light-mode.md <from> <to>` checks its names, and a renamed test changes its line here in the same PR.

### 3.1 When the exchange is offered

**R1 — Off unless the user turned it on.** `exchange_light_mode` is a protected setting, `false` by default, confirmed in the secure window like every connection setting. With it off, a light-mode profile gets the exchange's refusal with a sentence that names the setting; the sync step reads and sends nothing for it, as today.
*Enforced:* `protected_settings.rs`, `exchange_io/env.rs::{refusal, node_refusal, NEEDS_LIGHT_SETTING}`, `src/lib/exchangeText.ts`. *Pinned:* `exchange_cmd_tests::every_refusal_has_its_own_sentence`, `exchange_light_tests::light_mode_without_the_setting_is_refused_and_nothing_is_read`.

**R2 — On, the exchange asks light mode for what it needs before a trade starts.** With the setting on the exchange is offered to a light-mode profile (its own loopback SPV node, a light wallet) when: the light wallet's first reread has finished (`light_wallet_rescanned.<profile id>`), the node is synced by the shared rule, and the profile's network has an explorer that answers. Each missing one is its own sentence on every exchange button. An SPV node on another machine stays refused as a remote node; a watch-only or Ledger profile stays refused as before.
*Enforced:* `exchange_io/env.rs::{refusal, node_refusal}`, `exchange_io/light.rs::ready`. *Pinned:* `exchange_light_tests::{a_light_wallet_that_has_not_finished_its_first_reread_is_refused, a_network_without_an_explorer_is_refused, an_spv_node_elsewhere_is_still_a_remote_node}`.

### 3.2 The watched lock

**R3 — A trade's HNS lock address is watched from the moment its terms are kept.** When a trade gets its terms (the taker keeping the maker's answer, the maker answering a take), its HNS lock address is added to the profile's light wallet (`POST /wallet/<id>/import`, which hsd takes on a watch-only wallet only), and the app waits out hsd's filter delay before going on (`net/pool.js` `queueFilterLoad`, 100 ms; the app waits `LIGHT_FILTER_SETTLE`, as before the first reread). An address that is already there is not an error: hsd refuses it with "Address already exists.", which the light client reads as "was there". Whether an address is watched cannot be asked on the wallet's key route, which answers 404 for an address the wallet only follows (`wallet/account.js` `derivePath`); the light client asks the plugin's RPC (`getaddressinfo`), in one batch with the wallet's selection before it and the selected wallet's id after it, because that RPC keeps one selected wallet for all its clients. Both sides do this, in the app and in the daemon.
*Enforced:* `noncustodial/spv_wallet.rs::SpvWallet::{watch_address, watches}`, `exchange_io/light.rs::ensure_watched`, `exchange_io/job.rs::{on_take, on_accept}`. *Pinned:* `spv_wallet_tests::{watching_an_address_twice_is_no_error, an_imported_address_is_watched_though_the_wallet_has_no_key_for_it, an_answer_about_another_wallet_is_no_answer, an_answer_about_another_wallet_is_asked_once_more}`, `exchange_light_tests::keeping_terms_watches_the_lock_address_before_anything_else`, and against real hsd `live_light_it::live_a_watched_lock_and_its_claim_are_seen_through_the_spv_node`.

**R4 — Every step makes sure, and a lock watched late is reread for.** A light-mode exchange step first makes sure the lock address of every open trade is watched. If one had to be added when the trade is past its terms by more than the filter delay (a switch to light mode in mid-trade, a wallet made again), the node rereads from below the trade start: a height below the tip by twice the blocks that ten-minute spacing gives for the time since `t0`, plus 12. One reread per trade for this reason, recorded on the trade.
*Enforced:* `exchange_io/light.rs::{ensure_watched, reread_height, reread_once}`. *Pinned:* `exchange_light_tests::{a_lock_address_added_late_is_reread_for_once, the_reread_starts_below_the_trade_start}`, and against real hsd `live_light_it::live_a_lock_mined_before_it_was_watched_is_found_by_a_reread`.

**R5 — The Buyer's Commit waits for a watched lock and an explorer that answers.** The Commit that funds the BTC lock is refused, with its own sentence, while the light wallet does not list the trade's HNS lock address or the explorer does not answer: a trade that could not be finished is not started.
*Enforced:* `commands/exchange.rs::exchange_commit`, `exchange_io/light.rs::ready_to_commit`. *Pinned:* `exchange_light_tests::{the_buyers_commit_is_refused_until_the_lock_address_is_watched, the_buyers_commit_is_refused_while_the_explorer_is_silent}`.

### 3.3 What counts as seen

**R6 — The lock is read as on a full node, from the light wallet.** `hns_observe::observe` runs unchanged over the light client: the wallet's transactions on the lock address stand for the node's address index (light mode R4), with their heights, their coinbase mark and their witnesses. The wallet's history is read to its end: hsd serves it a page a request (`max-history-txs`, 100), the oldest first, a page may be short before the end, and a lock is among the newest; only an empty page ends it, and a page that is not a list is an error. A lock or a spend that is not in a block is not a lock or a spend; nothing is concluded from a transaction's absence. A secret that hashes to `H` counts wherever a witness shows it.
*Enforced:* `exchange_io/hns_observe.rs::observe`, the light arms of `NodeRpcClient`, `SpvWallet::history`. *Pinned:* `exchange_light_tests::{an_unconfirmed_lock_in_the_light_wallet_is_no_lock, the_light_wallet_view_of_a_lock_is_the_full_nodes_view}`, `spv_wallet_tests::{a_history_longer_than_one_page_is_read_to_its_end, a_later_history_page_that_is_not_a_list_is_an_error_not_the_end}`, and against real hsd `live_light_it::live_a_watched_lock_and_its_claim_are_seen_through_the_spv_node` (the lock, a coinbase output that is no lock, and the claim read the same on the SPV node and on the full node).

**R7 — The Buyer reveals only with explorer agreement.** Before a step may reveal, the explorer is asked for the HNS lock's transaction (`/txs/<txid>`): it must name the block hash and the height the light wallet has for it. No answer, an unknown transaction or another block makes the lock unconfirmed for that step, with a line that says the explorer does not confirm it yet; the step is tried again on every sync. Without agreement by the reveal deadline the trade ends in refunds, as any trade whose lock was never confirmed.
*Enforced:* `providers/hnsfans.rs::tx_block`, `exchange_io/light.rs::explorer_agreement`, `exchange_io/runner.rs::run_step`. *Pinned:* `exchange_light_tests::{no_reveal_while_the_explorer_is_silent, no_reveal_when_the_explorer_names_another_block, a_reveal_once_node_and_explorer_name_the_same_block, a_full_node_trade_asks_the_explorer_nothing}`.

**R8 — A lock the Seller announced and the explorer shows, but the node does not, is reread for.** When the Seller's `hns_locked` names a transaction that the explorer shows at least two blocks deep and the light wallet does not have, the node rereads from below the trade start (R4's height), at most once in thirty minutes.
*Enforced:* `exchange_io/light.rs::reread_for_announced_lock`. *Pinned:* `exchange_light_tests::an_announced_lock_the_node_missed_is_reread_for_and_not_more_than_twice_an_hour`.

**R9 — The Seller's spend alarm.** While the Seller's HNS lock is confirmed and the trade is open, each step asks the explorer for the transactions on the lock address (`/txs?address=`). One that is in a block and that the light wallet does not have is a spend the node has not shown: the node rereads from below the trade start (at most once in thirty minutes); if after a reread the wallet still does not have it, the trade's status is "needs attention" with a sentence that says the explorer shows a spend this node has not received and how long the Seller has, and the sync shows an OS notification once.
*Enforced:* `providers/hnsfans.rs::get_address_txids`, `exchange_io/light.rs::spend_alarm`, `exchange_io/job.rs::event_text`. *Pinned:* `exchange_light_tests::{a_spend_only_the_explorer_shows_starts_a_reread, a_spend_still_missing_after_the_reread_needs_attention_and_notifies_once, no_alarm_while_node_and_explorer_show_the_same}`.

### 3.4 Sending

**R10 — A spend goes out again until it is in a block.** An SPV node cannot say whether its peers took a transaction, and its wallet learns its own transaction only once mined. In light mode the claim, the reveal and the refund are sent on every step until the light wallet has them in a block; a send whose fate is not known is a send, not an error, and its first time is recorded as on a full node.
*Enforced:* `exchange_io/runner.rs::send_hns`. *Pinned:* `exchange_light_tests::{a_claim_the_wallet_has_not_seen_mined_is_sent_again, a_send_of_unknown_fate_is_not_an_error}`, and against real hsd `live_light_it::live_a_trade_completes_with_both_sides_in_light_mode`.

**R11 — The daemon applies every rule above.** The exchange step is the same in the app and in the background daemon; with the node refused (R1, R2) neither reads nor sends.
*Enforced:* `exchange_io/env.rs::sync_step`. *Pinned:* `exchange_layering_tests::the_sync_step_applies_the_node_rule_and_sends_only_through_the_gates`.

### 3.5 What the user sees

**R12 — The setting, the refusals and the Commit say what light mode adds.** Settings › Advanced has the switch with one line under it: the node proves a lock is in a block, the explorer must agree before a reveal, and the exchange stops when the explorer is unreachable. The Commit window of a light-mode trade carries a row "Light mode" with the same rule for that party (the Buyer: reveals only when the explorer agrees; the Seller: is warned if the explorer shows a spend this node has not received).
*Enforced:* `Settings.tsx`, `commands/exchange.rs::exchange_commit` (review rows), `src/lib/exchangeText.ts`. *Pinned:* `Exchange.test.tsx`, `exchange_rows_tests::a_light_mode_commit_says_what_the_explorer_is_for`.

## 4. Explicitly not enforced

- **The explorer cannot be checked.** It can stop a reveal by not agreeing and it can stay silent about a spend. It cannot cause a reveal alone: the node must show the lock in a block too.
- **A full node's trades get none of this.** A full node under hostile peers can be shown a private branch as well; its rule stays "the own node alone" (ADR-0007), and the exchange spec says so.
- **Nothing rests on the mempool.** An unconfirmed lock or claim may or may not reach the light wallet; in the prototype the same unconfirmed lock was there in one run and not in the next.
- **The reread is not cheap and not private to one trade.** It resets the node's chain for every light wallet on it, and while it rolls back the node answers no status for a minute or two.
- **The explorer learns which lock a user watches**, as the Bitcoin sources do for the BTC side.

## 5. Known gaps

- **What a reread from a recent height costs on mainnet is not measured.** The first reread of a wallet from height 0 took 48 minutes on one machine; a trade's reread covers hours of blocks, not years.
- **How many mainnet peers serve filters is not known**, so neither is how hard it is to surround an SPV node. The explorer agreement is there for this.
- **Reading a lock walks the whole wallet history.** hsd's wallet has no index by address, so every read of a lock address pages through all of the light wallet's transactions. On the loopback that is one request per hundred transactions, and one more that comes back empty, per open trade, per step.
- **Asking whether an address is watched moves the plugin's selected wallet.** The wallet plugin's RPC keeps one selected wallet for all its clients, and the light client selects the profile's to ask `getaddressinfo`; it does not select the earlier one again. Light mode's node is the app's own, so only someone using `hsw-rpc` on it by hand would notice. A selection of another wallet and back between the light client's two calls is not seen.
- **Shakedex, the Market's listing checks and Speed up stay off in light mode.** They are separate work.

## 6. Implementation plan

Each step is one PR. The setting appears in the last one, so nothing half-built is reachable.

1. **Proof with the real code, on real nodes** (R3, R4, R6 as live tests only): the light client learns to watch an address and to reread from a height; live tests on the regtest light stand put the exchange's real HNS lock through `hns_observe::observe` on the SPV node: watched in time, watched late with a reread, claimed by the other side. No behaviour changes.
2. **The watched lock in a trade** (R3, R4, R5 without the explorer half): `ensure_watched` where terms are kept and at the top of the step, behind the rule that still refuses light mode.
3. **Explorer agreement** (R7, R8, the explorer half of R5), with an explorer the tests supply.
4. **The spend alarm** (R9) and its notification.
5. **Sending, the setting and the screens** (R1, R2, R10, R11, R12), a full trade with both sides in light mode on regtest, the amendments to the light mode and exchange specs, SECURITY.md and the user manual.

## 7. Pointers

- Prototype result (2026-12-08, hsd 8.0.0, regtest full node + SPV node): address imported first and a 1.5 s wait, then the lock: seen once mined, its claim seen once mined with the secret in the witness. Address imported and the lock sent with no wait: the lock was missed for good. Lock mined before the import: not seen, nor its claim. A claim sent through the SPV node reached the full node's mempool in 1.5 s. A reread found every missed transaction.
- hsd: `wallet/http.js` (`POST /wallet/:id/import`, `POST /rescan`, `GET /wallet/:id/key/:address`, `GET /wallet/:id/tx/history` with `after`), `wallet/wallet.js` `_importAddress` ("Cannot import address into non watch-only wallet", "Address already exists."), `wallet/rpc.js` (`selectwallet`, `getaddressinfo`, `getwalletinfo`), `wallet/nodeclient.js` `rescan`, `net/pool.js` `queueFilterLoad`.
- Explorer: `/txs/<hash>` carries `block` and `height`; `/txs?address=<address>` lists an address's transactions; neither carries a witness.
- Code this builds on: `src-tauri/src/exchange_io/{env.rs, hns_observe.rs, runner.rs, job.rs}`, `src-tauri/src/noncustodial/spv_wallet.rs`, `src-tauri/src/providers/hnsfans.rs`.

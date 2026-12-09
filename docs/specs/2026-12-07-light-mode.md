# Light mode

**Status:** implemented (2026-12-07). Amends R10 of [2026-09-11 Remote-node connection & broadcast guard](./2026-09-11-remote-node-connection-and-broadcast-guard.md) ("SPV can never broadcast"): the app's own SPV node with the profile's light-mode wallet sends. Builds on [2026-10-24 Local node per network](./2026-10-24-local-node-per-network.md), whose per-network `node_mode` picks it.

## 1. Summary

People do not want to download a full node and wait a day before the wallet works. Light mode runs hsd as an SPV node on this device (about 150 MB of headers, an hour or two to sync on mainnet) and still sends: the node's own wallet plugin follows the profile's account key as a watch-only wallet, so the wallet's coins and transactions come from blocks the node checked against their headers, not from an explorer. Name state comes from urkel proofs at the node's safe root. Keys and signing stay in the app, as in every mode.

hsd facts here are pinned to hsd 8.0.0; paths are relative to its `lib/`.

## 2. Terms

- **Light mode** — a profile whose chain source is `local_node` and whose network's `node_mode` is `spv` (the connection choice "Light mode"), reaching an SPV node on a loopback address. The backend's `ChainSource::SpvNode` with a light wallet attached.
- **Light wallet** — the watch-only wallet of one profile in the SPV node's wallet plugin, id `nh-<profile id>` (hsd takes ids of 40 characters at the most), following the profile's BIP44 account key with a lookahead of 200 addresses per branch.
- **Wallet plugin** — hsd's wallet HTTP server, on the node's RPC port + 2 (12039 on mainnet), with the node's API key unless `wallet-api-key` is set.
- **SPV node elsewhere** — an SPV node that is not on loopback. It holds no wallet of ours, and nothing proves our coins through it: it stays read-only, reading from the explorer as before.

## 3. Requirements

Every requirement names the code that enforces it and the test that pins it. `scripts/check-spec-refs.sh docs/specs/2026-12-07-light-mode.md 1 10` checks every name.

**R1 — Light mode is the app's own SPV node.** A node client of an SPV profile carries a light wallet only when its node URL is loopback (`127.0.0.1`, `localhost`, `[::1]`); the wallet plugin is reached two ports above the node's RPC port. An SPV node elsewhere gets no light wallet and keeps every SPV refusal.
*Enforced:* `noncustodial/spv_wallet.rs::wallet_url_for_node`, `NodeRpcClient::for_profile`.
*Pinned:* `spv_wallet_tests::the_wallet_plugin_listens_two_ports_above_a_loopback_node`, `light_mode_rpc_tests::an_spv_node_without_a_light_wallet_still_sends_nothing`.

**R2 — One watch-only wallet per profile, under hsd's key prefix.** The light wallet's id is `nh-` and the profile id, with every character hsd's wallet ids refuse dropped and the whole cut to the 40 characters hsd takes at the most (`wallet/common.js` `isName`). The prefix is short because a profile id is 32 characters: under `namehold-` the id was 41 long and hsd refused every real wallet. It is made with `watchOnly`, the account key and a lookahead of 200. The app stores every network's account key under mainnet's BIP32 version bytes; hsd checks them per network (`protocol/networks.js` `keyPrefix.xpubkey`: `rpub` on regtest, `tpub` on testnet) and refuses another network's with "Network mismatch for xpubkey.", so the key is re-encoded with the network's prefix before it is sent.
*Enforced:* `noncustodial/spv_wallet.rs::{wallet_id, WALLET_ID_PREFIX, HSD_WALLET_ID_MAX, hsd_account_key, WATCH_LOOKAHEAD}`, `SpvWallet::create_watch`.
*Pinned:* `spv_wallet_tests::{the_wallet_id_of_a_real_profile_is_one_hsd_accepts, a_wallet_id_keeps_what_hsd_accepts_of_any_profile_id, creating_a_watch_wallet_sends_the_account_key_watch_only, the_account_key_takes_the_prefix_hsd_expects_on_each_network}`.

**R3 — The first light-mode sync makes the wallet and rescans from genesis.** A sync of a light-mode profile first makes sure its light wallet exists. A new wallet starts empty, so the node rescans from height 0 (the app does not know when the wallet first received coins); before the rescan it waits one second, because hsd sends the grown filter to its peers 100 ms after the wallet is made (`net/pool.js` `queueFilterLoad`) and a rescan before that downloads every block under the old filter and finds nothing. On an SPV node a rescan resets the chain to that height and downloads the filtered blocks again (`wallet/nodeclient.js` `rescan`), which takes about half an hour on mainnet; the node is behind meanwhile, so the run's node steps are not authoritative and sending waits (R6). The setting `light_wallet_rescanned.<profile id>` is written only once hsd took the rescan; a wallet without it is rescanned again on the next sync instead of being read with none of its older coins. A wallet that exists but follows another account key is refused rather than read as this profile's.
*Enforced:* `commands/sync_spv.rs::{ensure_light_wallet, light_rescanned_key, LIGHT_FILTER_SETTLE}`, `commands/sync.rs::{run_sync_steps, LIGHT_FIRST_SYNC_LABEL}`.
*Pinned:* `sync_spv_tests::{the_first_light_sync_makes_the_watch_wallet_and_rescans_once, an_existing_light_wallet_is_used_as_it_is, a_light_wallet_whose_first_rescan_never_finished_rescans_again, a_light_wallet_that_follows_another_key_is_refused, an_spv_node_on_another_machine_has_no_light_wallet}`, and against real hsd `live_light_it::live_light_mode_syncs_sends_and_confirms_through_the_spv_node` (it failed without the wait).

**R4 — Coins and transactions come from the light wallet.** Once the wallet exists, a light-mode sync runs the full node's steps (coins, discovery) through the light client: the coins of an address are the wallet's coins on it, its history the wallet's transactions that touch it, mapped to the node's reply shapes. The wallet's history is read to its end, a page at a time (hsd serves `max-history-txs`, 100, a request, the oldest first; the next page starts after the last hash of the one before). An address the wallet does not watch, neither one of its keys nor one it was told to follow, is an error, never an empty list. The client reports both indexes, since the wallet answers what they would.
*Enforced:* `noncustodial/spv_wallet.rs::{details_as_node_tx}`, `SpvWallet::{coins_of_address, txs_of_address, raw_transaction, tx_as_node, history, watches}`, the light arms of `NodeRpcClient`'s `get_coins_by_address`, `get_txs_by_address`, `get_raw_transaction`, `get_tx_by_hash`, `noncustodial/node_rpc.rs::node_indexes`.
*Pinned:* `spv_wallet_tests::{coins_of_an_address_come_from_the_wallet_and_only_that_address, an_address_the_wallet_does_not_watch_is_an_error_never_an_empty_list, a_wallet_transaction_reads_like_a_node_reply, an_address_history_reads_like_the_nodes_and_holds_only_that_address, a_history_longer_than_one_page_is_read_to_its_end, an_address_the_wallet_does_not_follow_is_not_watched}`, `light_mode_rpc_tests::{coins_of_an_address_come_from_the_wallet, an_address_history_comes_from_the_wallet, a_light_wallet_client_serves_address_reads_without_node_indexes}`.

**R5 — Absence from the light wallet is no verdict.** An SPV wallet learns a transaction it broadcast only once it is mined, since peers do not echo it back. A transaction the wallet has not seen is an error (`LIGHT_TX_UNSEEN`), never hsd's "Transaction not found.", which would let the send path judge it dropped; a coin the wallet does not hold is an error (`LIGHT_COIN_UNKNOWN`), never "spent".
*Enforced:* `noncustodial/rpc.rs::{LIGHT_TX_UNSEEN, LIGHT_COIN_UNKNOWN, is_tx_not_found}`.
*Pinned:* `light_mode_rpc_tests::{a_transaction_the_wallet_has_not_seen_is_no_verdict_not_hsds_not_found, a_coin_the_wallet_does_not_hold_is_no_verdict_not_spent, a_mined_wallet_transaction_reads_as_mined}`, `spv_wallet_tests::{a_transaction_the_wallet_never_saw_is_none, a_spent_or_unknown_wallet_coin_is_none}`.

**R6 — Light mode sends once its wallet exists.** The broadcast gates let a light client through when its wallet exists on the node, and hand the signed transaction to the node's `sendrawtransaction`, which relays it to peers. Before the first light sync made the wallet, the gates refuse ("light mode is not set up for this wallet yet") and the write capability says to sync once. The write capability evaluates light mode as the local full node, so the usual probe (reachable, synced, on the wallet's chain) applies. Any other SPV client is refused as before.
*Enforced:* `noncustodial/rpc.rs::broadcast_gates`, `noncustodial/node_rpc.rs` (`light_wallet`, `light_wallet_exists`), `commands/tx.rs::{get_write_capability, apply_light_wallet_probe, LIGHT_WALLET_MISSING_REASON}`.
*Pinned:* `light_mode_rpc_tests::{the_broadcast_gates_let_a_light_wallet_client_send, the_broadcast_gates_refuse_light_mode_before_its_wallet_exists, a_light_wallet_client_hands_a_signed_tx_to_the_spv_node}`, `tx_lifecycle_tests::{light_mode_with_its_wallet_can_send, light_mode_without_its_wallet_asks_for_a_sync, broadcast_refused_in_spv_mode}`, `live_light_it::live_light_mode_syncs_sends_and_confirms_through_the_spv_node`.

**R7 — Name state comes from proofs at the safe root.** On an SPV node `getnameinfo`, `getnamebyhash` and `getnameresource` answer only with `safe` set, through an urkel proof at the safe root, at least 12 confirmations behind the tip. The client asks so for an SPV node and leaves the full node's calls as they were.
*Enforced:* `NodeRpcClient::{get_name_info, get_name_by_hash, get_name_resource}` (through `name_params`).
*Pinned:* `light_mode_rpc_tests::{name_state_on_an_spv_node_asks_for_the_proven_state, a_full_node_client_is_unchanged_by_light_mode}`.

**R8 — Shakedex and Speed up stay off; the exchange is its own spec.** Shakedex and Speed up read coins that are not the wallet's, or need a mempool reply an SPV node does not give. A light-mode sync skips the Shakedex steps; selling and Speed up evaluate the chain source as SPV and refuse as before; the Market cannot verify listings. The HNS⇄BTC exchange in light mode follows [2026-12-08 exchange in light mode](./2026-12-08-exchange-in-light-mode.md): off unless the experimental setting is on, with the explorer beside the node (amended 2026-12-08).
*Enforced:* `commands/sync.rs::run_sync_steps`, `commands/speed_up.rs` (`NEEDS_NODE`), `providers/signer.rs` (`WriteCapability::evaluate`), `commands/shakedex.rs::{BrowseCtx}`.
*Pinned:* `tx_lifecycle_tests::only_the_wallets_own_networks_spv_mode_blocks_writes`.

**R9 — The app calls it light mode and says it sends.** The connection choice offers "Light mode" as a quick start that sends, with its trade-offs; Settings' chain source reads "Light mode — a small SPV node on this device that sends"; the readiness panel reads "Light mode: coins from your SPV node, other reads from the explorer".
*Enforced:* `src/components/Onboarding.tsx`, `src/lib/connectionMode.ts`, `src/components/Settings.tsx`, `src/components/shell/ReadinessPill.tsx`.
*Pinned:* `onboarding-connection.test.tsx`, `ReadinessPill.test.tsx`.

**R10 — While the node rereads the chain the app says so, and never that it failed or is synced.** hsd fails its own `getblockchaininfo` for a minute or two while an SPV node rolls its chain back for the rescan of R3, then answers with blocks equal to headers at a few percent of progress for the rest of the reread. So: `node_status` judges an SPV node by the shared `chain_synced` rule (the progress decides), never by "it answered"; an own node whose process runs is never reported with the log's "hsd failed to start", and one that answered before and does not right now is `busy` (within the ten-minute grace of [Local node per network](./2026-10-24-local-node-per-network.md) R11, after which it is not answering); the status pill and Settings read "<Network> node busy, not answering right now". The wallet page's notice about coins that are not loaded follows the node: a node that is not there is offered to be started, a running one that does not answer, a syncing one (in light mode with "your SPV node is reading the chain" and its progress) and a synced one (with a Sync button) each say what they are.
*Enforced:* `commands/node.rs::node_status`, `ReadinessPill.tsx`, `Settings.tsx`, `WalletView.tsx`, `nodeNetwork.ts`.
*Pinned:* `node_status_tests::{an_spv_node_still_reading_headers_is_not_called_synced, a_running_own_node_has_not_failed_to_start_whatever_its_log_holds}`, `wallet-view.test.tsx`, `ReadinessPill.test.tsx`, `node-status.test.tsx`.

## 4. Explicitly not enforced

- **A light-mode send is not reported refused or dropped.** `sendrawtransaction` returns before the transaction reaches a mempool and an SPV node has no mempool to ask, so a send is `broadcasted` until it is mined. A transaction peers refused keeps its coins held until it is abandoned.
- **Name state is not current.** The safe root is at least 12 blocks behind, and the name tree's root moves only every 36 blocks, so a name's owner, value or covenant can trail the chain by a few hours. Auction phases are computed from the height and do not lag. A name action built right after a change of that name can be built on the old state and, per the item above, is not reported refused.
- **Privacy is not a full node's.** The bloom filter the node sends to its peers tells them which addresses are the wallet's. One node's wallet plugin holds the light wallets of every profile on that network.

## 5. Known gaps

- Fees: an SPV node has no fee estimate, so light mode uses the fixed fallback rate, as a node without one does.
- Screen reads stay on the explorer. The light wallet feeds the sync (R4), so the wallet's coins, balance and history are the node's; the reads a screen makes live (`is_node_ready_for_local_reads` is false on every SPV node) still go to the explorer, because several of them call RPCs an SPV node refuses (`gettxout`, `getblock`). Moving them to the node is a later phase, path by path.
- Shakedex in light mode (R8) is a later phase. The exchange in light mode is built (2026-12-08 spec): it imports each trade's lock address into the light wallet.
- The first light sync's rescan reads the chain from genesis (about half an hour on mainnet); the wallet's birth height is not known, so it is not shortened.

## 6. Pointers

- Code: `src-tauri/src/noncustodial/spv_wallet.rs`, `src-tauri/src/noncustodial/rpc.rs`, `src-tauri/src/commands/sync_spv.rs`, `src-tauri/src/commands/tx.rs`.
- Tests: `src-tauri/src/tests/{spv_wallet_tests,light_mode_rpc_tests,sync_spv_tests,live_light_it}.rs`; the live test runs against `scripts/regtest.sh start-light`.
- Docs: `README.md`, `SECURITY.md` (Light mode), `docs/NODE_SETUP.md`, `docs/USER_MANUAL.md`, `docs/QA_WORKFLOWS.md`.
- CHANGELOG: `## [Unreleased]` → Added, "Light mode".

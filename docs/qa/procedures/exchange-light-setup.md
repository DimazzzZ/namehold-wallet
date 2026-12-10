# exchange-light-setup

Stand up what the light-mode exchange cases ([scenarios/exchange/light-mode.md](../scenarios/exchange/light-mode.md)) assume: the regtest light pair (a full node and an SPV node), a stand-in for the HNSFans explorer, the exchange's Bitcoin Core and relay, and two app instances, a **Seller** in light mode and a **Buyer** on the full node (the Buyer later moves to light mode for [E50](../scenarios/exchange/light-mode.md#e50--a-light-mode-buyer-reveals-only-with-the-explorers-agreement)). Everything else of [exchange-setup](exchange-setup.md) applies; this page says where it differs.

- **Parameters:** none.
- **Blocks mined:** HNS about 15 on the light pair's own chain (not the shared regtest node); BTC as in [exchange-setup](exchange-setup.md).
- **Mode:** B, twice: two isolated dev builds side by side.

## Why two instances

The connection settings (`node_rpc_url`, `node_mode.<network>`) are the whole app's, not a profile's: two profiles of one app share one node. A Seller in light mode and a Buyer on a full node therefore need two app instances, each with its own `HOME`. The app lets only one copy of itself run: on macOS `tauri-plugin-single-instance` keys a socket in `/tmp` by the bundle identifier, so a second `HOME` (or `TMPDIR`) is not enough. Build the second copy with another identifier:

```bash
cd "$REPO/src-tauri"
cargo build --no-default-features --bin namehold-wallet --bin namehold-syncd
cp "$TARGET/debug/namehold-wallet" "$QA_DIR/bin/namehold-wallet"        # the Seller's
cp "$TARGET/debug/namehold-syncd" "$QA_DIR/bin/namehold-syncd"          # both instances' daemon
TAURI_CONFIG='{"identifier":"org.namehold.qa-buyer"}' cargo build --no-default-features --bin namehold-wallet
cp "$TARGET/debug/namehold-wallet" "$QA_DIR/bin/namehold-wallet-buyer"  # the Buyer's
```

(`$TARGET` is the crate's target directory, as in [exchange-setup](exchange-setup.md) step 5.) Run both from copies on the internal disk, with the frontend served by `npx vite` in the checkout: `HOME=$QA_DIR/qa-home "$QA_DIR/bin/namehold-wallet" &` and `HOME=$QA_DIR/qa-home-buyer "$QA_DIR/bin/namehold-wallet-buyer" &`. Each app spawns the `namehold-syncd` next to its binary for its own `HOME`. After replacing that daemon (with `mv`, never `cp` over a running binary), stop both daemons, then untick and tick Settings › Node & tray › `Sync in background` in each app so it starts the new one.

## Steps

1. **The light pair.** `scripts/regtest.sh start-light`: a regtest full node serving BIP37 filters (RPC 54037, p2p 54038, `--index-address --index-tx`) and an SPV node that peers only with it (RPC 64037, wallet 64039), api-key `test`. Its data is wiped at every start. Helpers for the cases: `H() { curl -s -u x:test -d "{\"method\":\"$1\",\"params\":${2:-[]}}" http://127.0.0.1:54037; }` (full node) and the same on 64037 as `HS`; mine to an address with `H generatetoaddress '[n, "<rs1…>"]'`.
2. **The explorer stand-in.** In a run directory of its own: `python3 -I "$REPO/scripts/hnsfans-standin.py" http://127.0.0.1:54037 8790 test &`. It answers `/txs/<hash>` and `/txs?address=` from the full node as api.hnsfans.com does: a transaction in no block is 404. `touch explorer.hide` in that directory makes every transaction unknown; `rm explorer.hide` ends it. Stopping the process makes the explorer silent.
3. **bitcoind and the relay** as [exchange-setup](exchange-setup.md) steps 2–4, with the relay's node `http://127.0.0.1:54037` (the light pair's full node).
4. **The Seller.** First start of the Seller instance: Network `Regtest (local testing only)` (a native menu: the GUI driver cannot pick it in the background, ask the maintainer), card `Light mode`, confirm `Change connection settings` (`Node mode` `full node → SPV (headers only)`). Create the wallet (`QA Light Seller`). Settings › Connections: `Node RPC URL (sending)` `http://127.0.0.1:64037`, `Node RPC API key` `test`, `Explorer base URL (reads)` `http://127.0.0.1:8790` → `Save settings` → confirm. The first Sync makes the profile's light wallet on the SPV node (`nh-<profile id>`) and the node rereads the chain; on a short regtest chain that takes under a minute.
5. **The Buyer.** First start of the Buyer instance: Network `Regtest`, card `Local Full Node`. Create the wallet (`QA Light Buyer`). Settings › Connections: `Node RPC URL (sending)` `http://127.0.0.1:54037`, `Node RPC API key` `test`, `Explorer base URL (reads)` `http://127.0.0.1:8790`.
6. **The exchange on both**, as [exchange-setup](exchange-setup.md) steps 8–11 (enable, Exchange settings with the relay, watchtower, `bitcoind+http://127.0.0.1:18443` and its login, the Buyer's 0.01 BTC). The Seller needs [E48](../scenarios/exchange/light-mode.md#e48--the-switch-the-exchange-in-light-mode-is-off-until-it-is-turned-on) first: with the switch off it cannot enable the exchange.
7. **The Seller's HNS.** Its receive address (Wallet › `Receive`); `H generatetoaddress '[12, "<rs1…>"]'`, then 2 more blocks to any address; Sync. Spendable reads 24,000 HNS on a fresh pair.

## Known quirks of this stand

- The unlock runs out while a case waits; `Confirm and sign` then refuses with the toast "Your signer is locked — click Unlock first." Unlock again first.
- Every `Confirm & Sign` of a trade asks the details to be scrolled to the end: these windows hold more rows than fit.
- The relay's watchtower reads the full node: in [E51](../scenarios/exchange/light-mode.md#e51--the-sellers-spend-alarm) it claims the Seller's BTC as soon as the Buyer's claim is mined there, whatever the SPV node sees. Mine a Bitcoin block only when the case says so.

## End state

The light pair, the stand-in, bitcoind, the relay and both instances running; the Seller in light mode with 24,000 HNS and the exchange enabled; the Buyer on the full node with 0.01 BTC and the exchange enabled. Stop everything at the end; `scripts/regtest.sh stop-light` stops the pair, and its next start wipes it.

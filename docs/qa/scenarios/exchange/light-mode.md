---
area: HNS ⇄ BTC exchange in light mode — the experimental switch, a light-mode Seller trading with a full-node Buyer, a light-mode Buyer that reveals only with the explorer's agreement, the Seller's spend alarm, a silent explorer, light mode's readiness sentences
priority: P1–P3
blocks: HNS ~10 on the light pair, BTC ~6
requires:
  - procedures/exchange-light-setup.md
  - procedures/exchange-setup.md
last_verified: "E48 ✅, E49 ✅, E50 ✅, E51 ◐ (the recovery mixed with the watchtower's claim), E52 ✅ before the refusal lost its 'Invalid input:' prefix, E53 not seen (2026-12-09)"
---

# The exchange in light mode

Spec `docs/specs/2026-12-08-exchange-in-light-mode.md`. A light-mode profile trades through its SPV node's light wallet, which follows each trade's HNS lock address; the explorer must name the same block for the Seller's lock before a light-mode Buyer reveals; a light-mode Seller is warned when the explorer shows a spend its node has not received. Stand: [exchange-light-setup](../../procedures/exchange-light-setup.md). Roles: **Seller** (light mode, SPV node 64037), **Buyer** (full node 54037; light mode in E50).

## E48 — The switch: the exchange in light mode is off until it is turned on

- **Priority:** P1
- **Covers:** R1, R12
- **Preconditions:** the Seller in light mode, `Exchange in light mode (experimental)` never touched.

Steps:

1. Exchange page (sidebar `Exchange`).
2. Settings › `Advanced`: look at the switch, tick it, `Save settings`, read the secure window, `Save settings` in it.
3. Exchange page again.

Expected:

- Step 1: "In light mode the exchange is off: it needs the setting "Exchange in light mode (experimental)", turned on in Settings › Advanced." No `Enable exchange` and no `Settings` button on the page.
- Step 2: the checkbox `Exchange in light mode (experimental)` is unticked, with the line "In light mode your node proves that a trade's HNS lock is in a block; the explorer must agree before Namehold reveals your secret, and as a seller you are warned when it shows a spend your node has not received. While the explorer cannot be reached, no new trade starts." The secure window `Change connection settings` shows one row `Exchange in light mode (experimental)` `off → on`, the row whole and `Save settings` enabled without scrolling. The setting `exchange_light_mode` reads `true`.
- Step 3: the refusal is gone; `Enable exchange` and `Settings` are offered.
- Passes if all three hold.

- **Blocks mined:** 0
- **Evidence:** screenshots of steps 1–3; `select value from settings where key='exchange_light_mode'`.
- **Cleanup / end state:** the switch on.

## E49 — A light-mode Seller and a full-node Buyer complete a trade without a click

- **Priority:** P1
- **Covers:** R3, R6, R11
- **Regression of:** Q3 (a light-mode sync never stepped the exchange; a take waited for `Refresh` on the Seller's page)
- **Preconditions:** E48; the Seller's sell offer published (`Make an offer…`, `5` HNS per trade, price `10000`); both daemons running; the Seller's Exchange page not touched after the offer.

Steps:

1. Buyer: Order book › `Take` on the Seller's offer, `HNS to buy` `5`, `Take offer`. Note the time.
2. Wait without touching the Seller's window until the Buyer's trade shows `Confirm and sign`.
3. Buyer: `Confirm and sign`, scroll the secure window to its end, `Confirm & Sign`. Mine 1 Bitcoin block.
4. Seller: My trades › `Confirm and sign`; read the secure window; scroll to its end; `Confirm & Sign`. Mine 1 HNS block on the full node when its mempool holds the lock.
5. Wait; mine an HNS block when the Buyer's claim is in the full node's mempool and a Bitcoin block when the Seller's claim is in bitcoind's.

Expected:

- Step 2: the Seller's daemon answers the take within about two minutes (relay log: a `POST /v1/messages` from the Seller's side; the Seller's `exchange_trades` gets the trade, `awaitingBuyerCommit`), with no `Refresh` on the Seller's page; `exchange_light_trades` holds the trade with `watched_at` set.
- Step 4: the Seller's window has a row `Light mode` "Your node is a light-mode node: if the explorer shows a spend of your HNS lock that your node has not received, the trade will need you and Namehold notifies you, with the time you have left to claim the BTC." The lock transaction reaches the full node's mempool through the SPV node.
- Step 5: the Seller goes `awaitingReveal` once the lock is mined, `claiming` once the Buyer's claim is mined (read from its light wallet), and both trades end `completed` with no click; the Seller's BTC account shows the amount of its Commit row `You receive`.
- Passes if the trade completes on both sides with the Seller's daemon doing every Seller step.

- **Blocks mined:** HNS 2, BTC 2
- **Evidence:** relay log, both databases' `exchange_trades.status_json` over time, the Seller's Commit window, the BTC account.
- **Cleanup / end state:** one completed trade; the offer still live.

## E50 — A light-mode Buyer reveals only with the explorer's agreement

- **Priority:** P1
- **Covers:** R2, R7
- **Preconditions:** E49's stand; the Buyer moved to light mode: Settings › Connections `Chain source` `Light mode — a small SPV node on this device that sends` (a native menu: the maintainer picks it), `Node RPC URL (sending)` `http://127.0.0.1:64037` → `Save settings`; Advanced › `Exchange in light mode (experimental)` on.

Steps:

1. Buyer takes the offer and commits; mine 1 Bitcoin block; the Seller commits (as E49 steps 1–4, without mining the lock yet).
2. `touch explorer.hide` in the stand-in's directory; mine the lock (1 HNS block).
3. Wait a minute; Buyer: `Refresh`; read the trade.
4. `rm explorer.hide`; wait.

Expected:

- Step 3: the Buyer's trade stays `awaitingHnsLock` (0 of 1 confirmations) and shows "HNS: the explorer does not confirm the seller's lock yet; it is asked again on every sync". No claim in the full node's mempool.
- Step 4: within a minute or two the Buyer reveals (its claim in the mempool), and the trade completes on both sides as in E49 step 5.
- Passes if no reveal happens while the explorer does not name the lock's block, and the reveal follows its agreement.

- **Blocks mined:** HNS 2, BTC 2
- **Evidence:** the Buyer's status line (screenshot), `getrawmempool` at step 3 and after step 4, both databases' statuses.
- **Cleanup / end state:** a completed trade; `explorer.hide` removed.

## E51 — The Seller's spend alarm

- **Priority:** P1
- **Covers:** R9
- **Preconditions:** E49's stand, the Buyer on the full node; a trade whose both Commits are done.

Steps:

1. Mine the Seller's lock. As soon as the Seller's trade reads `awaitingReveal`, cut the SPV node off: `H getpeerinfo` (its `addr`), `H setban '["<addr>", "add"]'`.
2. Wait for the Buyer's claim in the full node's mempool; mine it and 2 more blocks. Mine no Bitcoin block from here on.
3. Wait about 12 minutes; Seller: Exchange › My trades.
4. `H setban '["127.0.0.1", "remove"]'`; mine 1 Bitcoin block; wait.

Expected:

- Step 2–3: within a step or two the Seller asks its node to reread (`exchange_light_trades.alarm_reread_at` set); while it rereads, the trade says the HNS chain cannot be checked (unverified wording); ten minutes after the reread was asked the trade reads "Your node missed the buyer's claim" with "The explorer shows a spend of your HNS lock that your light-mode node has not received, also after reading the chain again (or ten minutes after asking for that): its peers may be keeping the buyer's claim, and the secret in it, from it. Check this computer's connection and Sync, or switch to a full node: the BTC must be claimed before <the BTC refund time>." A notification "Exchange: your node missed the buyer's claim" is sent once (`alarm_notified_at` set; the daemon's log names `SpendNotShown` once).
- Step 4: the SPV node catches up, the alarm ends and the trade completes.
- Passes if the alarm is raised as worded and told once, and ends when the node is back.
- Note: the relay's watchtower reads the full node and claims the Seller's BTC once the Buyer's claim is mined there; with a Bitcoin block mined before step 4 the trade completes through the watchtower and the alarm's end cannot be told from it. The header's readiness pill may read `Ready to send` while the SPV node is cut off: a node that has no peer cannot know it is behind.

- **Blocks mined:** HNS 4, BTC 2
- **Evidence:** status_json over time, `exchange_light_trades`, the daemon's log, a screenshot of the alarm, the notification if the OS shows it.
- **Cleanup / end state:** the SPV node unbanned; a completed trade.

## E52 — A silent explorer: no new trade starts

- **Priority:** P2
- **Covers:** R2
- **Regression of:** Q4 (`Take offer` stayed enabled and the refusal read "Invalid input: …")
- **Preconditions:** the Buyer in light mode (E50), the Seller's offer live.

Steps:

1. Stop the explorer stand-in.
2. Buyer: Exchange › `Refresh`; look at `Take` and `Make an offer…`; hover one.
3. Start the stand-in again; `Refresh`.

Expected:

- Step 2: `Take` and `Make an offer…` are disabled with "The exchange in light mode waits until the explorer answers: it confirms the seller's lock before a reveal." A trade under way, `Refresh` and the BTC account are not disabled.
- Step 3: both are enabled again.
- Passes if no trade can start while the explorer is silent and the sentence has no "Invalid input:" before it.

- **Blocks mined:** 0
- **Evidence:** screenshots of steps 2 and 3.
- **Cleanup / end state:** the stand-in running.

## E53 — Light mode's readiness sentences

- **Priority:** P3
- **Covers:** R2
- **Preconditions:** a new light-mode profile on the Seller instance, or the light pair restarted with a longer chain (mine a few hundred blocks first) so that a reread lasts long enough to be seen.

Steps:

1. Right after the profile's first Sync in light mode (the node rereads the chain), open the Exchange page.
2. Again when the node is back at the tip.

Expected:

- Step 1: one of "Light mode has not read the chain for this wallet yet: Sync once, and the exchange opens when that reading is done." (before the first Sync finished) or "Light mode is still reading the chain: the exchange opens once the node and this wallet have caught up." (during the reread).
- Step 2: no light-mode sentence; the exchange is offered.
- Passes if the page says which of the two it waits for and opens afterwards.

- **Blocks mined:** a few hundred on the light pair (the reread is too short to see otherwise)
- **Evidence:** screenshots.
- **Cleanup / end state:** none.

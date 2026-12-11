# Namehold — User Manual

Your local desktop wallet for **Handshake (HNS)**: hold HNS, run the full name
auction lifecycle, manage the names you own, edit on-chain DNS, buy and sell names through Shakedex, and trade HNS for BTC with other people on the Exchange — all
non-custodially, with your keys encrypted on your own machine.

> **Beta software.** Transactions, transfers and name sales are irreversible. Always
> test with a single name or a small amount before moving everything.

---

## Contents

1. [What Namehold is](#1-what-namehold-is)
2. [Install and first run](#2-install-and-first-run)
3. [Sidebar and header](#3-sidebar-and-header)
4. [Wallet page](#4-wallet-page)
5. [Signer: lock and unlock](#5-signer-lock-and-unlock)
6. [Write capability (when Send and name actions are enabled)](#6-write-capability)
7. [Send HNS](#7-send-hns)
8. [Auctions](#8-auctions)
9. [DNS records editor](#9-dns-records-editor)
10. [Managing names you own](#10-managing-names-you-own)
    - [Buying names on the Market](#buying-names-on-the-market)
    - [Selling names through Shakedex](#selling-names-through-shakedex)
    - [Watching names](#10b-watching-names)
    - [Exchange: HNS ⇄ BTC](#10c-exchange-hns--btc)
    - [Bridge HNS](#10d-bridge-hns)
11. [Node control](#11-node-control)
12. [Import from Namebase](#12-import-from-namebase)
13. [System Tray](#13-system-tray)
14. [Data location and macOS quarantine](#14-data-location-and-macos-quarantine)
15. [Security](#15-security)
16. [Troubleshooting](#16-troubleshooting)
17. [Auto-update](#17-auto-update)

---

## 1. What Namehold is

Namehold is a **non-custodial** Handshake wallet. It holds your keys locally in
an encrypted vault (Argon2id + AES-256-GCM), signs transactions on your device,
and never sends your seed anywhere. There is **no external wallet service** — the
wallet talks directly to the Handshake network:

- **Reads (balances, owned names, name info): no node required.** Data comes from
  the HNSFans explorer by default. When your local hsd is synced, the wallet
  automatically switches to node-authoritative reads (faster, more reliable).
- **Writes (Send HNS, name actions): an address-indexed hsd node required**: one on this device (the app can start it), or a remote hsd you trust with "Allow sending via remote node" turned on. No hosted provider offers this today. The Exchange needs a node on this computer: it refuses a remote node even with that setting on.

Your **secrets never touch the web UI.** Passphrases and recovery phrases are
entered and displayed only inside a small **Rust-owned secure window**.

---

## 2. Install and first run

### Prerequisites

- The Namehold desktop app (macOS `.dmg`, Windows `-setup.exe`, or Linux `.AppImage`, `.deb` or `.rpm`).
- To **send HNS, perform name actions or use the Exchange**, you also need [hsd](https://github.com/handshake-org/hsd)
  — the app can download its own hsd and start it for you on macOS (arm64 and x64), Windows x64 and Linux x64, or run one you installed (see [Which hsd runs](#which-hsd-runs)). Reads work without hsd.

### First launch — Onboarding

On first launch **How do you want to connect?** opens: pick a **Network**, then one of four cards: **Light mode (recommended, quick start)** (see [Light mode](#light-mode); the card says what it does not do and that you can switch to a full node later in Settings › Connections), **Local Full Node (best privacy)**, **Remote Node**, which opens the node's address, API key and **Test connection** under the cards, or **Without a node (read-only)**. Where Namehold cannot start a node of its own (a system other than macOS, Windows or Linux on which it cannot read a process's start time), the first two say "Not available on this system" and cannot be picked. When no hsd is found on this computer and Namehold has its own for this system, both node cards say "Namehold downloads hsd for this (about N MB)", N being the size of this system's download. Picking one opens the secure window with the size, the address and the SHA-256 of the download; confirm it and a bar shows the megabytes received, with **Cancel**. The choice is saved only once hsd is downloaded and checked. A failed download says why (the network, the disk, or "the downloaded file is not the one this version of Namehold expects") and offers **Try again**; Cancel and a declined confirmation keep everything as it was. **Without a node (read-only)** and **Remote Node** stay available throughout. If you install hsd yourself, the line under the cards ("Installing hsd yourself? Continue with Local Full Node or Light mode without the download") saves the choice without downloading. The **Welcome to Namehold** screen follows. Pick one of four flows, enter a **Wallet Name**, check the **Network**, and click the button:

| Flow | Button | What it does |
|------|--------|--------------|
| **Import your wallet** (recommended for existing users) | "Import in secure window" | Opens the secure window; paste your 12/24-word phrase + an optional BIP-39 passphrase. |
| **Watch-only (read-only)** | "Add watch-only wallet" | Adds a wallet from an account xpub. Cannot sign or send. |
| **Create a new wallet** | "Create in secure window" | Opens the secure window; sets a passphrase and displays your recovery phrase for backup. |
| **Connect a Ledger device** | "Import from Ledger" | Imports the account xpub from the device. Keys stay on it; see [LEDGER.md](LEDGER.md). |

The **recovery phrase is only ever shown in the secure window** — the React UI
never sees it. Confirm the backup before continuing.

### Adding more wallets later

Click the wallet card at the top of the sidebar and use **Add wallet** and **Manage wallets…** to switch between wallets, rename one, reveal a wallet's phrase in the secure window, or delete one you no longer need. Delete wallet opens the secure window; for a wallet with a stored recovery phrase, type its label to enable Delete wallet. Cancel deletes nothing. Creating a wallet: it exists only after you tick "I have written down my recovery phrase" and press Done; closing the window saves nothing. The reveal window's clipboard clears when you press Done, or about 30 s after copying while the window stays open. Closing the window with its close button cancels that timer, so the phrase stays in the clipboard until something replaces it: copy something else.

### Background sync (enabled by default)

Out of the box, **Sync in background** is enabled (Settings › Node & tray). This means hsd stays running after you close the app, and a lightweight background daemon keeps your wallet data fresh every 60 seconds. If you'd rather sync only while the app is open, and have hsd stop when you close it, uncheck **Settings › Node & tray › "Sync in background"**. See [Section 11](#11-node-control) for details.

---

## 3. Sidebar and header

The sidebar has seven top-level sections:

| Section | Purpose |
|---------|---------|
| **Wallet** | Balance, send, receive, and what needs you. Default page. |
| **Names** | Names you own, bid on or watch, and finding new ones. |
| **Market** (marked New) | Buy and sell names through Shakedex. |
| **Exchange** (marked New; the page carries a beta banner) | Trade HNS for BTC with other people, as atomic swaps (see [section 10c](#10c-exchange-hns--btc)). |
| **Activity** | Every transaction and name action: To finish, Waiting for a block, and History. |
| **Settings** | Connections, Node & tray, Notifications, Backup & import, Updates and Advanced. |
| **Help** | Step-by-step guides by task: light mode, running a node (Namehold's own hsd or yours), bridging HNS and selling it on another chain, auctions, buying and selling names, the BTC exchange. "How it works" on a screen opens its guide. |

The digit keys `1`–`7` open the sections in this order. Above them, the wallet card switches wallets (Add wallet, Manage wallets…), with the lock button beside it.

At the top right, the readiness pill says which state the wallet is in, for example "Ready to send", "Locked · unlock to send" or "Can't send · node offline" (see [section 6](#6-write-capability)). Click it for Lock or Unlock, the node's Start, Stop and Re-sync, where reads come from, Sync now and the last sync. It is a status, not a toggle; there is no "Write Mode" switch. On testnet or regtest a coloured band at the top names the network.

---

## 4. Wallet page

### Balance card

**Spendable**, in HNS, is the large number; its tooltip gives the confirmed balance. Under it: Unconfirmed, and when not zero, Immature, Locked in auctions and Name value. **Send** and **Receive** sit below.

### Receive

Receive opens a dialog: a QR code, **Your address** with Copy address, New address and (on mainnet) Explorer; **All addresses**, listing every derived address with a used or fresh badge; and **Advanced: account public key (xpub)**, only useful when another service needs to compute your addresses.

### Needs you

One row per task, most urgent first: a bid to reveal, a name to renew, a transfer or purchase to finalize, a name to register, a lost bid to redeem. **Renew all N** appears for two renewable names or more. A watch-only wallet does not show this card.

### Your names

The 5 most urgent names. **All N names** opens Names › Owned.

### Recent activity

The last 5 rows of Activity.

---

## 5. Signer: lock and unlock

Your **signer** is the in-memory decrypted key material used to sign
transactions. It is **locked by default** and unlocks only when you enter the
wallet passphrase.

- **Unlock**: click the lock button beside the wallet card, or Unlock in the readiness pill. If the wallet has a
  passphrase, the secure window opens for entry. If not, it unlocks directly.
- **Lock**: the same lock button, or Lock in the readiness pill, zeroes the signer immediately.
- **Auto-lock**: after a configurable idle timeout (Settings → Advanced → "Signer session timeout", 60 to 3600 s, empty means 900 s), the signer auto-locks, and at the latest one hour after unlock, however often it is used. Saving a change asks you to confirm it in the secure window.

The passphrase is **never** stored on disk — you re-enter it each session. A mainnet wallet needs a passphrase of at least 8 characters: it is what keeps the recovery phrase safe in a copy of the wallet's files (a backup, another program on this computer). A testnet or regtest wallet may be created without one; its phrase is then encrypted under a key that is part of the app, which protects nothing, and it unlocks without a prompt. A mainnet wallet created without a passphrase by an earlier version keeps working, but is just as exposed: move its funds to a new wallet with a passphrase.

### A mainnet wallet without a passphrase

A mainnet wallet created before 0.7.0 may have no passphrase. It still opens, but its recovery phrase is encrypted under a key that is part of the public source, so anyone with a copy of the wallet's files, including an old backup, can take its funds. Importing the same phrase again with a passphrase does not help, because the old copies still reveal the phrase. Use a new recovery phrase:

1. Create a new wallet with a passphrase and write down its recovery phrase.
2. Send your coins to the new wallet.
3. Transfer your names to it and finalize each transfer after the lockup (about 2 days on mainnet).
4. Keep the old wallet until its open bids are revealed and its listings are closed, then delete it.

---

## 6. Write capability

"Write capability" is the app's honest answer to "can I send or do name actions right now?" It's shown in three places: the readiness pill at the top right, next to the **Send** button, and in the "Name actions unavailable." line on a name's page.

You can write when **all** of these hold:

1. **Signer unlockable** — a wallet is loaded and either unlocked or has a
   passphrase you can enter.
2. **Node reachable** — the hsd RPC you configured responds.
3. **Node synced** — the blocks hsd has applied have caught up to the best
   header it knows about; `verification_progress` only corroborates that (see
   "When the wallet calls a node synced" in [NODE_SETUP.md](NODE_SETUP.md)).
4. **Address-indexed** — hsd was started with `--index-address` (required to
   discover your unspent coins). The wallet asks hsd which indexes it runs,
   which hsd reports from version 7.0, so a node you run yourself must be hsd 7.0 or newer; the app refuses to start an hsd older than 8.0.0.

When any condition fails, the reason is shown in plain text (e.g. "Your local node is still syncing (12%). On-chain sends and transfers need a fully-synced node.", "Your node isn't address-indexed — restart hsd with address indexing…", or "Locked · unlock to send" on the pill).

---

## 7. Send HNS

On the Wallet page, click **Send**. The Send HNS dialog has:

1. **Destination Address** — the recipient's Handshake address. Format validated on the fly
   (`hs1…` mainnet, `ts1…` testnet, `rs1…` regtest).
2. **Amount** in HNS, with a **Max** button to sweep the wallet. Amount fields accept plain digits with at most 6 decimals (for example 12.5). Commas, exponents and signs get a message under the field, and the button stays disabled.
3. **Review** button — builds a draft and shows Amount,
   Fee, Change, Inputs, and destination. **No key is touched yet.**
4. **Sign & Broadcast** — unlocks the signer (secure window if locked), signs
   the draft, and broadcasts it. The secure window warns when this wallet has never sent to the address: compare it with the source, because a send cannot be undone.

If the broadcast fails, the dialog stays open with a persistent "Not sent"
error so you don't lose your inputs. On success, the transaction shows up under
Recent activity and transitions Pending → Confirmed as blocks arrive.

### Speed up a sent transaction

Handshake has no way to raise the fee of a transaction already sent: a second transaction spending the same coins is refused. What a transaction that pays too little for full blocks can get is a child: a second transaction that spends its change back to your wallet and pays a fee high enough for both. Miners running hsd take a transaction at the better of its own fee rate and the rate of it together with everything spending it, so the child pulls the original into a block with it.

In Activity, every transaction of yours that was sent and is not confirmed yet has a **Speed up** button; a purchase not yet mined has the same button under Your purchases on the Market. When a transaction cannot be sped up, the button stays visible but disabled, and hovering it says why: it has no change to spend (a send of everything, or a purchase whose change was too small to keep), its change is already spent by another of your transactions, it is already being sped up (or has a Speed up that was never sent, which its Activity row lets you discard), it waits on another unconfirmed transaction (speed that one up, or wait for it to confirm), your node does not hold it in its mempool (send it again instead), it leaves your node's mempool in less than 6 hours, the wallet is watch-only, or the connection is SPV or Explorer, which cannot read the mempool (Speed up needs a local node, or a remote node with "Allow sending via remote node" turned on).

Speed up opens a form with the transaction's size and fee, its fee rate now, the target rate (your node's estimate unless you type one, in doos per vbyte), the child's fee, the change left after it, the rate with it, and the deadline: hsd forgets a transaction 72 hours after it entered your node's mempool, and a child does not extend that. A target your transaction already pays, a change too small to pay the child's fee, or a fee above what your node accepts from one transaction (about 1.08 HNS for a child) is refused there with the reason. **Review and sign** builds the child and opens the secure confirmation, which shows the same numbers and what comes back to your wallet, that the fee goes to the network only (for a purchase: the seller's price and the purchase itself are unchanged), that the original keeps its transaction id, and the deadline; nothing is signed unless you confirm, and a cancelled confirmation discards the child. Just before it is sent, the wallet checks that the original still waits in your node's mempool; if it does not (it was mined meanwhile, or is gone), nothing is sent.

In Activity, the child's row reads "Speeds up" and the original's short transaction id, and the original's row "Sped up by" and the child's. A transaction is sped up once; to try again at a higher rate, wait, or let it expire and send it again. If the original never confirms (it expires, or a purchase loses the name to another buyer), the child can never confirm either: it is marked Not confirmed with "The transaction it sped up (…) did not confirm, so this one can never confirm. Nothing was paid by either."

### Activity

Activity has three lists: **To finish** (drafts still to sign or send), **Waiting for a block** (sent, not mined; Speed up is here) and **History**, with search, an action filter and a status filter. The filters apply to To finish and Waiting for a block too.

---

## 8. Auctions

Handshake name auctions are Vickrey-style sealed-bid auctions. Every unclaimed
name goes through four phases:

| Phase | Duration (mainnet) | What happens |
|-------|--------------------|--------------|
| **Opening** | ~6 hours (37 blocks) | Name enters the auction. No bids accepted yet. |
| **Bidding** | ~5 days (720 blocks) | Anyone can place sealed bids. Bid + lockup can differ to obscure your real bid. |
| **Reveal** | ~10 days (1 440 blocks) | Bids revealed. **Fail to reveal and you lose your lockup.** |
| **Closed** | — | Highest bidder pays the **second-highest** bid and can register the name. |

### Looking up a name

1. Click **Names** in the sidebar.
2. Type the name in "Find a name to open, bid on or watch" and click **Look up** (or press Enter).
3. A name already on your list opens its page. Any other shows a card with Open auction… (Open name if it is already in an auction, or on a watch-only wallet) and Watch.
4. On the name's page (`/names/<name>`), follow the guided action:

| Current state | Guided action | What you provide |
|---------------|---------------|------------------|
| Available | **Open** | Nothing — just confirm. |
| Opening | None: wait for Bidding (a countdown shows) | — |
| Bidding | **Bid** | Bid (HNS) and Lockup (HNS). |
| Reveal | **Reveal** | Nothing — just confirm. |
| Closed (you won) | **Register** | Optional DNS records. |
| Closed (you lost) | **Redeem** | Nothing — reclaim your lockup. |

Each step builds a draft, unlocks the signer if needed (secure window), signs,
and broadcasts. The transaction ID and new phase appear on the next refresh.

### Bid vs. lockup

- **Bid** — the actual value you're willing to pay. If you win, you pay the
  second-highest bid; if you lose you get everything back.
- **Lockup** — the total locked while bidding. `lockup ≥ bid`. Anything above
  your bid is a decoy and is refunded after reveal.

Both are entered in HNS.

### Several bids on one name

You can bid on the same name as many times as you like while it is in
Bidding, each bid with its own value and lockup. Every bid goes to a fresh
address and gets its own commitment, so each is revealed and reclaimed on its
own. The name's page shows "Latest bid … · lockup … · N of yours" in its details, and the bids panel lists every bid on the name with yours tinted.
**Reveal** and **Redeem** act on all of your bids on that name at once, and
the confirm dialog sums every output they carry.

A bid you did not reveal in time loses its whole lockup: Handshake lets a bid be spent only by a reveal, and only a reveal can be redeemed, so the coin stays on-chain where nothing can move it. If you bid on a name again in a later auction, the guided panel names that stranded lockup and its amount, once your synced node confirms the coin is still unspent, so the money is not mistaken for part of the new bid. If nobody reveals at all, the auction lapses and the name reads Available to Open again; the guided panel names your unrevealed bid's lockup as stranded there too, once your node confirms the coin is still unspent. Without a synced node to ask, the wallet does not guess: the panel says that some of your bids on the name could not be checked, and to sync with your node to see whether a lockup was lost. Redeem a losing reveal before the name expires. A name the winner revoked can still be redeemed from, and Redeem stays on offer while it reads Revoked; a revoked name expires a fixed number of blocks after the revoke (about 29 days on mainnet), any other name at the end of its renewal window. Redeem stops at expiry, not when a new auction opens: in the last block before the name expires the wallet no longer offers it, nor shows the name as a lost bid to redeem, since a redeem would be mined after the expiry, and from then on Handshake no longer redeems a reveal of that auction, which the guided panel names as stranded too.

### Names in auction

Names › In auction lists every name you have a position in: pending OPEN, open bids, reveals owed. **Locked in auctions** on the Wallet page mirrors the HNS tied up here.

### Reveal reminder

Needs you on the Wallet page lists any bid in the Reveal phase, with a countdown. **If you don't reveal, you lose your lockup.**

### Recovering a lost bid commitment

Handshake bids need a local "commitment" row (nonce + true value) to reveal.
Namehold stores this automatically when you bid, but if you lose the file
(reinstall without a backup, seed-restore into a fresh install, or import a
bid you made in another hsd-compatible wallet like Bob), the name's page shows a **Recover bid** panel during the REVEAL phase.

You have two options:

1. **Enter the amount** — if you remember what you bid, type the exact HNS
   value and click **Recover bid**. Reconstruction is instant.
2. **Auto-recover** — if you don't remember, click **Auto-recover
   (brute-force)**. Namehold tries "round" values first (whole HNS, 0.1, 0.01
   increments) which almost always wins, then falls back to a full integer
   sweep up to the coin's lockup value. Typical bids under 100 HNS finish in
   seconds. Very large lockups (>1000 HNS) return an error asking for the
   known value instead.

Recovery uses only the account xpub (public) — it never needs your passphrase.
It works for bids made in **any** hsd-compatible wallet, not just Namehold,
because the derivation is the hsd standard.

For the full guide — including recovering bids placed in other hsd-compatible
wallets — see [RECOVER_LOST_BIDS.md](RECOVER_LOST_BIDS.md).

### Advanced actions

A name's page has four tabs: Overview, DNS records, Transfer & sell, and Sign message. Update is in DNS records (Publish changes (Update)); Transfer, Finalize, Cancel transfer, Sell…, Renew and Revoke… are in Transfer & sell, for names you own.

---

## 9. DNS records editor

The DNS editor lives in the guided Register panel and in the name page's DNS records tab.

### Prefilled from the chain

When you open the editor for a name that already has records on-chain, the
wallet fetches them via `getnameresource` and **prefills the editor** so you
can edit rather than re-enter. Prefill needs a synced node; without one, the
editor opens empty.

### Record types

| Type | Fields |
|------|--------|
| **TXT** | One or more text strings |
| **NS** | Nameserver hostname |
| **DS** | Key tag, algorithm, digest type, digest hex |
| **GLUE4** / **GLUE6** | Hostname + IPv4/IPv6 address |
| **SYNTH4** / **SYNTH6** | IPv4/IPv6 address (synthesized) |

Click **+ Add record** to append a row. Records are optional — you can register
a name with no records and add them later via an Update.

### Raw-JSON advanced view

**Advanced (raw JSON)** switches the editor into raw-JSON mode for unusual records or when
you already have a records object you want to paste. Example:

```json
[{"type":"TXT","txt":["hello world"]},{"type":"NS","ns":"ns1.example."}]
```

---

## 10. Managing names you own

On a name's Transfer & sell tab (Update is on its DNS records tab):

| Action | What it does |
|--------|--------------|
| **Update** | Replace the on-chain DNS records (uses the DNS editor). |
| **Renew** | Extend the name's expiry. Not right after the name was registered, renewed or finalized: the network accepts a renewal only 36 blocks (about 6 hours) later on mainnet and testnet, 5 on regtest, and until then the button says how many blocks are left. |
| **Start transfer** | Start a transfer to another Handshake address. Enters a `TRANSFER` covenant. |
| **Finalize** | Complete a transfer after the lockup period (mainnet: ~2 days). |
| **Cancel transfer** | Revert a pending transfer before it's finalized. |
| **Revoke…** | Permanently burn the name (irreversible; type the name to confirm). |

All of these need the signer unlocked and a synced node.

### Signing a message with a name

Sign message opens the secure window with the full text. Cancel signs nothing. The wallet refuses a message longer than 4096 bytes, one with an invisible character (including emoji built with joiners), or one with more than a single blank line or 16 blank characters in a row, and says why. If a confirmation's details do not fit the secure window, scroll to the end; Confirm stays disabled until then, and a line above the buttons says so.

### Batch operations

Select names on the Names page using the checkboxes (or the header checkbox to select all). A batch action bar appears above the list:

- **Renew Selected** — renew all selected names in a single transaction.
- **Reveal Selected** — bulk reveal all selected names' bids (enabled when
  every selected name is in REVEAL phase).
- **Redeem Selected** — bulk sweep losing-bid coins from selected names. A lost auction that is not among your names has no checkbox: use Redeem on its row.
- **Finalize Selected** — bulk finalize outgoing TRANSFERs whose lockup has
  expired.
- **Transfer Selected…** — transfer all selected names to one recipient: press
  it, then enter the address in the dialog it opens and press Review.

Each batch action opens a **confirmation modal** showing the count, the amount
the transaction moves (every output except change — a batch reveal or redeem
carries one per bid), the estimated fee, and a collapsible list of the
selected names. Cancel closes without
broadcasting; Confirm signs + broadcasts the draft in one step. Batch Bid also shows "Locked until you reveal: N × L HNS = T HNS" and a forfeit warning on the check and confirm steps.

Up to 100 names go in one transaction with one txid, so they all land or none do, well under hsd's per-transaction covenant limits (300 OPENs, 600 UPDATEs, 600 RENEWs). A larger selection goes out as a series of transactions of up to 100 after one confirmation; if one fails, the names not yet sent stay selected.

### Names written with look-alike letters

A name can use letters of another alphabet that look Latin: `.аpple` with a Cyrillic `а` is a different name from `.apple`. Its page, Names lookup and a Market listing then say what it reads like and show the name it really is. A name holding characters that do not show, such as a zero-width space, is marked the same way. This covers the common look-alikes only, so no note does not prove a name is what it seems. Check the `xn--` form before paying.

### Buying names on the Market

The Market is the third sidebar section (hotkey `3`, right after Names, marked New). It lists the names that sellers have put up for sale through Shakedex, taken from the LearnHNS Market, and lets you buy one with the wallet you already have.

A listing is either a fixed price (Buy Now) or a reverse auction whose price steps fall over time to a floor. The Browse tab shows them in one list: listings you imported first, then those of the LearnHNS Market. Each row shows the name, the price now (the price the wallet buys at), the next price for a reverse auction ("↓ 1,100 HNS in ~6 h", or "At its floor"; "Fixed price" otherwise) and whether your node checked it. Those times are approximate, because they are measured against your node's median time: a step becomes valid once its lock time, rounded down to a multiple of 512 seconds, is below that median time, so it can be listed as "now" up to about eight and a half minutes before its own lock time. Above the list, "Find a name" searches by name, the All / Fixed price / Price drops buttons filter by kind, and the sort puts the lowest price first (the default), the soonest price drop first, or the newest first (imports, then the market's own order). A row can carry one tag: "Bought" for a name you are buying, "Expires soon" when the name expires about a month after the earliest finalize, or "From file" / "From link" for an import.

Click a row to see it in the panel beside the list (below it in a narrow window); the first verified row is selected for you. The panel shows the price, and for a reverse auction when it drops next, its floor and its price steps from now on; for a fixed price, the seller's listing expiry if it has one. That date is for information only: the signed price stays valid on chain until the name is sold or the listing cancelled, as the panel says. Under "Checked by your node" it lists what was verified: the seller's signature over the locked name, that the lock coin is unspent, and until when the name is registered, or a warning when it expires soon after you can finalize.

Every LearnHNS Market listing is verified against your own node before it can be bought. A listing your node could not answer for (it did not respond, or took too long) stays in the list with no price and "Couldn't check": Retry, in the row or as "Check again" in the panel, asks your node again. Listings that cannot be bought at all are not listed; a line at the foot of the list counts them by reason ("5 unavailable listings hidden: 3 sold, 1 failed the check, 1 not valid yet") and expands to each name with its reason. The market is loaded a hundred listings at a time: Load more adds the next hundred to the same list, until it reads "All LearnHNS listings loaded". While the first listings are being checked, the list shows placeholder rows. With an SPV or Explorer connection, or while your local node is still syncing or not answering, the list says listings can't be checked and why, instead of showing them; listings you imported stay in the list. A listing you just bought stays in the list, tagged Bought, with "Purchase sent" in its panel.

The LearnHNS Market lists mainnet names only. On testnet and regtest the list says there is no LearnHNS Market on this network, and only importing a listing file or pasted JSON works; a market.learnhns.com link is refused there.

You can also buy a listing that is not on the market. Import listing…, at the top right of the page, opens a dialog where you paste the listing JSON or a market.learnhns.com/listing/<name> link, or choose a listing file. The listing is verified the same way; once your node verifies it, the dialog closes and the listing is added to the list, selected, with the search and filter cleared. A listing that cannot be bought is not added: the dialog says why (already sold or cancelled, failed the check, not valid yet, expires before it could be finalized, or your node could not check it). A market.learnhns.com link is the market's own listing, so its market fee is handled exactly as for a row of the market; a file or pasted JSON never pays a market fee. A listing this device locked itself, in any of its profiles, is not bought: its panel says "This is your own listing: cancel it instead (My listings), buying it would only cost you network fees." and Buy stays disabled.

Buying needs a local node, or a remote node with "Allow sending via remote node" turned on in Settings, and a wallet created or restored from a recovery phrase: with a Ledger, a watch-only wallet or one imported from an extended private key, the panel says "Shakedex works with a recovery-phrase wallet for now." and Buy stays disabled. On mainnet, buying also needs "Allow buying and selling names on mainnet through Shakedex (experimental)" ticked in Settings. Until it is, a banner at the top of the Market says buying on mainnet is off, and both its "Turn on buying" button and the panel's button in place of Buy tick that setting; nothing is bought until you then press Buy. Testnet and regtest are always allowed, and Finalize is never gated.

The panel prices the purchase before you buy: the price to the seller, the LearnHNS fee with its share of the price, the network fee and the total, to six decimals. The address the market fee is paid to is shown in the secure confirmation window, not in the panel. A listing whose fee address is unusable on this network still verifies; its fee line says it names no valid fee address, and no market fee is paid. The fee is ticked for you only when it is the fee LearnHNS itself publishes; for any other fee it starts unticked with a warning, and you decide whether to pay it. A fee over 5% of the price is never ticked for you, even when LearnHNS publishes it, and carries its own warning; if you pay it anyway, the warning also appears in the secure window. Your choice is kept for that listing while the app is open. "Fee rate" opens a field for this purchase's fee rate in doos/kvB (empty uses your default; a whole number of at least 1,000). When Buy cannot be pressed, the line above it says why: for example that you have less available than the total, by how much, and for a reverse auction when the price drops next. Buy names the name and the total ("Buy .coffee for 255 HNS"). It opens the secure window, where you unlock the signer as for any other spend. Just before the purchase is sent, the wallet checks the price step against your node's median time again. If a cheaper step has become valid meanwhile, nothing is sent: the panel says the price changed, the prepared transaction is discarded, and the panel shows the new figures for you to buy again. The same happens if your node does not report a median time at that moment. Cancelling the secure window also discards the prepared purchase, and the listing can be bought again straight away. Once the purchase is sent, the panel reads "Purchase sent", the row is tagged "Bought", and the purchase appears under Your purchases.

Your purchases, a card at the top of Browse, lists every purchase bought and not yet finalized: the price paid, how far its transfer lockup is (288 blocks, about two days, on mainnet and testnet; 10 on regtest), how many blocks are left (with roughly how long that is on mainnet and testnet; regtest mines on demand, so no time is given), and Finalize once it is over. Finalize there works whatever the mainnet setting says, and a purchase leaves the card once its finalize is sent. A purchase still waiting to be mined shows Speed up instead, which pays a higher fee for it through a second transaction that spends its change ([Speed up a sent transaction](#speed-up-a-sent-transaction)); until the purchase confirms, that child's output, like the purchase's change, is not spent by ordinary sends.

On the Market, `/` focuses the search, `i` opens Import, `j` and `k` (or the arrow keys) move through the list, and `Enter` presses the panel's button.

A purchase appears on the Names page as Bought, with "waiting for the purchase to confirm" until the transaction confirms, then "awaiting finalize · N blocks left" while the transfer delay runs (288 blocks, about two days, on mainnet and testnet; 10 on regtest; the Market panel states it for your network), then "ready to finalize" with a Finalize button, and "finalize sent" with a "Finalize · waiting for a block" badge once the finalize is sent. The name becomes yours only after you finalize it, and Finalize is never gated by the mainnet setting. When it is done, update the DNS records, because the name keeps the seller's. Finalize before the name expires: the Market panel warns when the name expires soon after the finalize becomes possible. A purchase whose name expires unfinalized is lost: the price was paid, but the name is not yours. The row leaves the Names page, and Activity marks the purchase "Lost" and shows the reason under it; so does any purchase that ends without the name, paid or not.

### Selling names through Shakedex

Sell… is on a name's Transfer & sell tab, in the Sell on the market card. It opens the Lock dialog, the first of a sale's two steps: choose Buy Now (one price) or Reverse auction (the price falls step by step to a floor), and, on mainnet, whether to publish the listing on LearnHNS Market. The price, or a reverse auction's schedule, is not asked here: you set it at Finalize & sign, once the transfer lockup is over (288 blocks, about two days, on mainnet and testnet; 10 on regtest). Lock name builds a transfer of the name to its lock address; the name stays at your own address until that transfer is finalized into the lock. Locking needs the unlocked signer: on a locked wallet Sell is disabled until you unlock it, and if the signer locks while the dialog is open, the dialog asks you to unlock it again and carries on. Sign and send the lock confirms it in the secure window, as for any other spend. Back, or closing the dialog, after the lock is built discards the transaction that was not sent.

The dialog states what locking costs: "Once the name is finalized into the lock, its DNS records cannot be changed and it cannot be renewed; the listing lasts at most one renewal window from that finalize, which renews the name."

"Publish on LearnHNS Market" is ticked by default and is offered on mainnet only. Its note says: "Publishing makes the name, its price and its lock public on LearnHNS Market, and the market sees your IP address every time the wallet checks or uploads the listing." Unticked, the listing is shared as its file only. On testnet and regtest there is no box: the dialog says "Shared as a file only: LearnHNS Market lists mainnet names only".

A name that would expire before its transfer into the lock could be finalized (within the transfer lockup plus a day) is refused when you choose Lock name, with the reason and the advice to renew it first, and nothing is built. A name that expires within about six months can be locked, and the dialog then shows, before anything is signed, how many blocks are left and that Finalize & sign must be done before then; the finalize into the lock renews the name, so that expiry does not cut the listing short.

Selling follows the buying gates. It needs a local node, or a remote node with sending allowed, and a wallet created or restored from a recovery phrase: with a Ledger, a watch-only wallet or one imported from an extended private key, Sell and Lock name are disabled with "Shakedex works with a recovery-phrase wallet for now". On mainnet, selling also needs "Allow buying and selling names on mainnet through Shakedex (experimental)" ticked in Settings; until it is, Sell and Lock name are disabled with "Selling names through Shakedex on mainnet is experimental: enable it in Settings". Testnet and regtest are always allowed. Sell is also disabled, with the reason, whenever the name cannot be transferred, for example while it is already locked for sale.

#### My listings

Market → My listings (the tab next to Browse) lists every listing of the active wallet, one row each: the name, Buy now or Reverse auction (a lock restored by name shows no mode and reads "Locked — listing details unknown"), its state (Locking, Ready to Finalize & sign, Finalizing into the lock, Listed for sale, Sale pending, Sold, Cancelling, Cancelled · finalize to bring it home, Coming home, Cancelled, Lock aborted, Expired in the lock) and where it stands on LearnHNS Market. A Listed row also shows its prices at your node's median time: "Price X HNS" for Buy Now, "Now X HNS · next Y HNS in ~T · floor Z HNS" for a reverse auction with every price step behind "All N price steps", and the listing's "Listed until" date. No other state shows a price. Without a full or remote node the row says the current price was not checked; a node that did not answer, or stored prices that cannot be read, are named with the reason.

A name in the lock cannot be renewed, so a listing lives at most until the name's registration runs out, and buyers stop seeing it earlier: once the name would expire before a purchase could be finalized (the transfer lockup plus a day), the Market hides it. When that is less than 30 days away (15 on testnet, whose names renew every 30 days) for a Listed row or a restored lock, the row says so in one amber line: "Buyers stop seeing this listing in ~N days, when the name gets too close to expiring to finalize a purchase. Cancel it and bring the name home to renew it, then list it again." (on regtest and simnet, where blocks are mined on demand, "in N blocks"). Past that point it reads "Buyers no longer see this listing: the name is too close to expiring to finalize a purchase. Cancel it and bring the name home to renew it." The count is read from your node; without a full or remote node the row says nothing about it.

The market status reads, for a published listing: "On LearnHNS Market as a pending listing", "On LearnHNS Market", "Replaced on the market by someone else's copy — re-uploaded", "Not on market — retrying" with the time of the next try and the market's answer, "LearnHNS Market refused the listing" with its reason (sent again only when the price or expiry changes; refused while still pending, it is uploaded once the finalize into the lock is mined), "Not on market: a signed price does not verify over the lock coin your node reports, so nothing was uploaded", and, once the listing has ended, "LearnHNS Market was told this listing ended". An unpublished listing reads "Not published on LearnHNS Market — shared as a file only" on mainnet, and "Shared as a file only: LearnHNS Market lists mainnet names only" elsewhere.

A published listing goes on LearnHNS Market as a pending listing once its lock is sent, and with its price once the finalize into the lock is mined. The wallet then keeps it there: about hourly it compares the market's copy with the listing's current price and uploads it again when the copy differs, for example after someone else uploaded their own copy, after Lower price, or when a reverse auction's price steps down, since LearnHNS Market shows one price at a time. Once a sale or a cancel is mined, the market is told at the next sync. This runs at every sync of the app and of the background sync daemon (`namehold-syncd`), which publishes listings already signed but never signs or sends a transaction.

When a purchase of the listing reaches your node's mempool, the row reads Sale pending, and Sold once the purchase is mined; Sold names stay in the list. While the purchase is only in the mempool, Cancel listing and Lower price are refused before anything is asked, because the node would not take them.

Each state shows only its own actions: Finalize & sign while Locking or Ready to Finalize & sign; Lower price, Cancel listing, Export listing file and (unpublished, on mainnet) Publish on LearnHNS Market while Listed; Export listing file while a sale is pending or a cancel is under way; Lower price while Cancelling, disabled with "a cancel of this listing is not mined yet: its price cannot be lowered"; Finalize home once a cancel is mined; Cancel listing and Import its listing file for a restored lock. An action that cannot run now is shown disabled with the reason, never hidden. Signing actions need a recovery-phrase wallet and a node that can send, as for buying, and ask you to unlock the signer when it is locked; Export listing file works with any wallet. A listing whose transaction was not sent (for example a lock whose broadcast the wallet refused before sending) offers Send (Sign and send when it was not signed yet) and Discard on its row; Discard puts the listing back where it was and says where, and a Locking listing goes with its lock. A transaction the node did not take, or did not answer for, may still be held by the node: its row offers Send again and no Discard. After a failed send, the error says when the transaction stays in My listings; a lock refused at send time because the name would expire first is deleted with its listing, and the error says why.

Lower price signs one more, lower price after the secure window shows it. A price that is not below the current one is refused before anything is asked: "a price can only be lowered; raising it needs a cancel". The dialog says that the earlier, dearer signatures stay valid until the lock coin is spent, so anyone holding the listing file can still use them.

Cancel listing says, before anything is signed, that anyone holding the listing file can still buy the name at its current price until the cancel is mined (when a cheaper price step is still ahead, as in a falling reverse auction: at any price step valid by then, the cheaper one too); that a purchase already in your node's mempool keeps the node from taking the cancel, although it still answers with a transaction id; that once the cancel is mined and the transfer lockup is over you finalize it to bring the name home; and, for a published listing, when LearnHNS Market is told. Sign and send the cancel signs it in the secure window, which shows the current price and the fee, and sends it. Once it is mined and the lockup is over, Finalize home builds, signs and sends the finalize that brings the name back to your wallet.

Export listing file saves the listing's stored file where you choose, to share with a buyer. Publish on LearnHNS Market turns publishing on later for a Listed listing that was not published, on mainnet only and with the mainnet selling setting on, and never off; it goes on the market at the next sync. Its note is the Lock dialog's: publishing makes the name, its price and its lock public, and the market sees your IP address.

Another device or profile with the same recovery phrase can hold the same listing (one locked and listed it, the other restored the lock and imported its listing file). When both publish it, the wallet notices from LearnHNS Market: before every upload it reads the market's copy, and a price there that your lock key signed but this device never stored can only come from a holder of your recovery phrase. The row then reads, in place of its market status, "Managed from another device: LearnHNS Market shows a price this device never signed, so this device no longer uploads the listing. It still follows the chain.", with "Price set on the other device: N HNS. Anyone can buy at it until the listing is cancelled." under it; the row's own prices are labelled "on this device". This device stops uploading the listing, so the two devices no longer overwrite each other's copy every hour, and it still follows the chain: a sale or a cancel from either device is found here and reported to the market. Lower price is refused with "another device or profile with your recovery phrase manages this listing: lower its price there, or manage it from this device first". Cancel listing stays offered, and its dialog and secure window add that the price set on the other device can be bought too until the cancel is mined; Export listing file stays offered, with a line that the file holds only this device's prices. Manage from this device takes the listing over: after a confirmation that names the other device's price, the wallet checks the lock coin on your node again, verifies that price once more and adds it to this listing's prices and file; nothing is signed, and the listing goes up again at the next sync with that price. A price that pays another address than this listing's is refused ("the price set on the other device pays an address this listing does not know: import that device's listing file, or cancel the listing and list it again"). Import its listing file, on the same row, takes the other device's own file instead, with every price it lowered to; a file that leaves out a price this device signed, carries a price not signed by the lock, or pays another address is refused. A listing your other device sold at a price it set reads "Sold at a price set on another device", and one cancelled from there "Cancelled from another device or profile with your recovery phrase". If you did not expect another device, treat the recovery phrase as exposed.

#### Finalize & sign

Once the transfer lockup is over the row reads Ready to Finalize & sign, and Finalize & sign opens the form where the price is chosen, the last chance to change it before anything is signed. A Buy Now asks for its one price in HNS. A reverse auction asks for its schedule: a start price, a floor price below it, the number of prices (2 to 1000) and the minutes between them (at least 15); the form then sums it up ("6 prices from 10 to 5 HNS, one every 60 min; the last becomes valid ~5 h after the first"). Until every field of the schedule is filled the form says "a reverse auction needs its schedule: a start price, a floor, the number of steps and the time between them". A price or a schedule the wallet would refuse is refused in the form, in the same words, before anything is asked: a price of 0, below the dust limit of 0.001 HNS, above the money supply or with more than 6 decimals; fewer than 2 or more than 1000 prices, prices less than 15 minutes apart, a floor not below the start, or prices that would not strictly fall. No price becomes valid before its time: every price after the first is rounded up to the chain's 512-second unit, so it can become valid up to about eight and a half minutes after its nominal time. A schedule whose last price comes more than a year after the first is allowed, with the warning "The last price comes more than a year after the first, past the listing file's expiry date." The form says that each signature lets anyone buy the name at its price until the listing is cancelled and the cancel is mined, and that a price can be lowered later, never raised. Finalize & sign then shows the secure window, which lists the finalize fee, the lock coin and every price, with when it becomes valid, before anything is signed; the form itself lists no prices. If you discard a signed finalize and sign again before the next block, the wallet refuses and asks you to try after the next block: the finalize would create the same coin that the discarded prices were signed over. That record stays on this device even after the wallet is deleted (public transaction ids, no keys), so the same seed imported again never signs over them. Confirmed, the wallet signs the finalize into the lock and every price at once and sends the finalize; the listing becomes Listed for sale once it is mined. If the send fails, the error says when the signed finalize stays in My listings to be sent from its row. Finalize & sign needs the same wallet and node as the other signing actions, but not the mainnet selling setting, since the listing exists already.

#### Find my locks and Restore a lock by name

A wallet restored from its recovery phrase looks for the names it had locked for sale once, by itself: at the first sync that ends with the wallet unlocked, it reads its own address history from your node and restores every name still in this wallet's lock, as "Locked — listing details unknown" in My listings, with one message saying how many it found ("Found 2 names locked for sale · restored in My listings"). It needs a recovery-phrase wallet, a synced node that can send, with the address index (`--index-tx` and `--index-address`); with the wallet locked, My listings says that names possibly listed from this phrase were found and offers Unlock. A lock still on its way in, a name sold, cancelled or expired, and a lock cancelled or bought are skipped without a message. A node without the index, or one still syncing, runs no search, and it is tried again at the next sync; so is a search that could not read every address or name, or that found history at the newest addresses the wallet watches, before the next sync has gone past them. After one search has finished, it runs again only when you press "Find my locks" in My listings ("No locked names found" when there is nothing new, or "Some addresses or names could not be read from your node. Try again later." when that search could not read everything), so a lock made later from another device of the same phrase is not taken behind your back. Without the index, or for a name the search skipped, use the manual way. Under the list, "Restore a lock by name" takes the name of a listing it had (when the wallet reads the typed name differently, the line under the field says which name it restores, "Restores .<name>"): the wallet checks on your node that the name sits in this wallet's lock, finalized into it, and adopts it as "Locked — listing details unknown"; anything else (an expired or revoked name, a name not in this wallet's lock, a name still on its way into the lock, a lock already cancelled or bought) is refused with the reason. It needs a recovery-phrase wallet, a node that can send and the unlocked signer. A restored lock can be cancelled at once. Import its listing file, on its row, takes the listing file saved for that lock, pasted or chosen on disk, and makes the lock a full listing again, Listed for sale with its prices; a file for another lock key or another lock coin, paying an address that is not this wallet's, or naming a market fee is refused with the reason. A file paying one of this wallet's first 1000 receive addresses is accepted even when that address lies beyond the ones the restore provisioned, and the address is then added to the wallet, so the payment of a sale is seen.

#### On the Names page and in Activity

A name you are selling shows its listing's state on its Names row, in place of what the name needs next: "Locking · N blocks" while the transfer lockup runs (counted once the lock transfer is mined; "Locking" before that), then the states of My listings ("Ready to Finalize & sign", "Listed for sale", "Cancelled · finalize to bring it home", and so on), and "Sold" for a week after a sale. A lock restored by name reads "Locked — listing details unknown". A name in your lock that is no longer a coin at your own addresses still has its row, at the lock address. The row's My listings button opens Market › My listings, where the listing's actions are; while the listing is open, the name's own Update, Transfer, Renew and Revoke are disabled with "this name is locked for sale through Shakedex". Once a cancelled listing's name is home, the row is an ordinary name again.

With deadline notifications on (Settings › Notifications), Namehold sends a "Ready to finalize" notification when a name you bought can be finalized ("<name> is paid for — finalize it to make it yours", once), when a listing's transfer lockup is over ("<name>: the transfer lockup is over — Finalize & sign to lock it in and set its price", repeated daily while it waits) and when a cancel's lockup is over ("<name>: the cancel's transfer lockup is over — finalize it to bring the name home"). These three reminders come from the background sync daemon (`namehold-syncd`) while it runs, so they arrive with the app window closed too, and from the app only while the daemon is not running its reminder step; either way each one is sent once (the listing one once a day).

Activity names the selling transactions while they are drafts: "Lock for sale" (the transfer into the lock), "Finalize into lock" (the finalize Finalize & sign sends), "Cancel listing" (the cancel) and "Finalize cancel" (the finalize that brings the name home). Each can be picked in Activity's action filter.

### Paid name swaps

Not available. The wallet once offered "Sell with payment" and "Buy with
payment"; both were withdrawn on 2026-09-21 because the shape they implemented
could not do what the names promised. A transfer's coin stays at the seller's
address, so only the seller can finalize — which left "Buy with payment"
pressable only by the party with nobody to pay — and nothing about the
transaction was atomic, so "one transaction" meant one wallet funding both
halves of its own trade.

Buying a name that someone has listed through Shakedex is a different mechanism and is available; see "Buying names on the Market" above. So is selling through Shakedex; see "Selling names through Shakedex" above. Selling a name any other way still means transferring it and being paid
separately, with the trust that implies. Offers recorded before the buttons
were withdrawn are listed at the foot of Activity under "Paid swap offers",
read-only: the name, the buyer's address, the price and whether it was
claimed.

`docs/specs/2026-09-21-paid-name-swaps.md` has the consensus rules behind this
and what a working implementation would need.

---

## 10b. Watching names

Names you don't own are tracked on the Names page, under the Watching chip (`/watchlist` redirects there). Press the star on a row, Watch on a Names lookup's card, or Watch in a name page's header; press the star again to stop. Rows have the columns Name, Status, Value / bid and Expires, and a watched row has tags (click to edit a comma-separated list, also in the row's More menu › Edit tags). Import CSV and Export CSV use `name,tags,notes,added_at,state,expiry`; import is additive.

The watchlist is stored in the local SQLite database (`watched_names` table).

### Watchlist notifications (background alerts)

Enable in **Settings › Notifications › Watchlist notifications**. When on, the background sync
daemon (`namehold-syncd`) polls each watched name every ~60 seconds and fires
OS notifications when:

- A name **enters BIDDING** (you can now bid).
- A previously CLOSED name **becomes available again** (re-opened for auction).
- A name in OPENING is **about to start bidding** within the configured lead
  time (default 144 blocks ≈ 1 day).
- The **highest bid** on a name crosses a global threshold you set (in HNS).

Alerts fire even when the Namehold app is closed (as long as background sync
is enabled). Each event fires only once per auction episode; re-auctions on the
same name are treated as fresh episodes.

**Settings fields:**

| Field | Default | Notes |
|-------|---------|-------|
| Enable watchlist notifications | Off | Opt-in; triggers OS permission prompt on first enable |
| Bidding-soon lead time (blocks) | 144 | ~1 day before BIDDING opens |
| Highest-bid threshold (HNS) | (blank = off) | Alert when any watched name's highest bid crosses this value upward |

**macOS note:** The daemon binary runs unbundled, so notifications may show a
generic sender icon rather than the Namehold app icon. The alert text is
unaffected.

### Renewal reminders

With deadline notifications on (Settings › Notifications), the app reminds you when an owned name comes within the lead time you set. Names of one wallet that come due in the same check share one notification: how many, which comes first, and the first three names. On macOS and Linux it has a **Renew all** button, which opens Namehold and the confirmation; nothing is signed from the notification, a locked wallet asks you to unlock first, and a reminder for a wallet other than the active one asks you to switch to it. On Windows, open Namehold yourself. On the Wallet page, **Renew all** in Needs you appears for two names or more and renews every name that can be renewed now after one confirmation. Renewal reminders are sent while the app is running, not by the background daemon.

### Finalize reminders in the background

The "Ready to finalize" reminders of a Shakedex purchase, listing or cancel (see Market › My listings) follow the deadline notifications setting in **Settings › Notifications**. While background sync is enabled and the daemon runs, the daemon checks for them after each background sync cycle (about a minute apart) and sends them itself, also with the app closed; the app then sends none of them, so you get each reminder once. If the daemon stops, or has not finished a cycle for about three minutes, the app sends them again. With background sync off, the app sends them while it is open, every ~10 minutes and at launch. The reveal and renewal reminders are sent by the app only. After a reboot the daemon starts again when the app is opened (or launched at login).

---

## 10c. Exchange: HNS ⇄ BTC

> ⚠️ **Beta.** A mistake in the exchange can cost you coins. Trades are limited to 50 000 sats to 0.1 BTC each on mainnet and testnet; try a small trade first, and keep the computer online until each trade has ended. Report every problem, even a small one, as an issue on [GitHub](https://github.com/DimazzzZ/namehold-wallet/issues): the page's beta banner has a **Report a problem…** button that opens a new one.

The Exchange page (sidebar, hotkey `4`) is an order book where people who want to sell HNS for BTC and people who want to buy HNS with BTC meet. Each trade is an **atomic swap**: both sides get paid, or both get their own coins back. Nobody holds your coins in between. That includes the Nostr relays that carry the offers and messages, any watchtower, and the project, which runs no server for the exchange.

**What you need:**

- A wallet whose recovery phrase is on this computer. A Ledger or watch-only wallet cannot sign a trade.
- A node on this computer (Namehold's own local node, or your hsd with `--index-address --index-tx`), or light mode with **Exchange in light mode (experimental)** turned on (see [Exchange in light mode](#exchange-in-light-mode)). A remote node or an explorer cannot be trusted with a trade.
- **Enable exchange** (the wallet unlocked; no transaction is made). This creates a Bitcoin account from the same recovery phrase (BIP 84: any Bitcoin wallet such as Sparrow or Electrum restores it from the same phrase).
- **Exchange settings** (the page's **Settings** button; saving asks for confirmation in the secure window): where offers and trade messages go, an optional watchtower URL, and Bitcoin sources. Offers and messages go through public **Nostr relays** that other people run; six are set by default on mainnet and testnet, and you can list your own (`wss://…`, one per line). Trade messages are encrypted to the other side, but who talks to whom and when is public, and each relay sees your IP address. **Your own relay** is optional: if someone you trust runs `namehold-relay`, enter its URL and it is used instead of Nostr. For Bitcoin, two public servers are the default on mainnet and testnet, which need at least two; a local Bitcoin Core with `-txindex` can be one of them, as `bitcoind+http://127.0.0.1:8332` with its login. Namehold does not trust the Bitcoin sources: it checks every lock by proof of work and needs every source to agree.

**How a trade goes:**

1. Take an offer in the **Order book** tab, or make your own with **Make an offer…**: the amount of HNS per trade, then the price in sats for 1 HNS. The form shows what one trade locks and brings, and the order book's best prices. The limit is per trade, not per offer: one trade must be worth 0.0005 to 0.1 BTC on mainnet (50,000 to 10,000,000 sats), so at 4 sats per HNS a trade is 12,500 HNS or more; outside the limits the form says which amount or price would fit, and Publish stays off. An offer can be taken many times, each time as a separate trade, so a larger amount is sold (or bought) in several trades. Tick **Let a buyer take part of it** (or **Let a seller fill part of it**) to accept smaller trades down to a smallest part. **In total (HNS, optional)** caps all the offer's trades together (see Making an offer below). Publishing an offer asks for confirmation in the secure window but signs nothing and locks nothing (a buy offer needs the wallet unlocked). Your offers are under **My offers**, your trades under **My trades**, where a trade you have not confirmed yet can still be cancelled with **Cancel**.
2. **The buyer confirms.** One confirmation in the secure window signs every transaction of the buyer's side at once: the BTC into a lock, its refund, and the claim of the HNS. The BTC is locked.
3. **The seller confirms** once that BTC lock has its confirmations, before the seller's deadline the trade card shows. That one confirmation signs everything of the seller's side: the HNS into a lock, its refund, and the claim of the BTC.
4. **The rest happens on its own.** Once the HNS lock is confirmed, the buyer's Namehold claims the HNS. That publishes a secret, and with it the seller's Namehold (or its watchtower) claims the BTC. The background sync does all of this with the app closed. It sends only the transactions you signed when you confirmed, and it signs nothing itself.

**If something goes wrong:**

- **The seller never locks the HNS.** Your BTC comes back automatically after the BTC refund time on the trade card (on mainnet about a day after the start).
- **The buyer never claims the HNS.** Your HNS comes back automatically after the HNS refund time (about 12 hours after the start on mainnet).
- **You are the seller and the buyer has claimed.** Your BTC must be claimed before the BTC refund time. Keep the background sync on until the trade completes, and set a watchtower: it claims for you if your computer is off. Neither can redirect your coins: every transaction it holds pays you.

**Notifications:** unless deadline notifications are turned off (Settings › Notifications), the app and the background sync show a notification when a trade needs your confirmation ("Exchange: your confirmation is needed"), when the buyer took the HNS and your BTC claim is being sent ("Exchange: the buyer took the HNS"), when a trade completes ("Exchange: trade complete"), when its coins came back ("Exchange: coins returned"), and when a trade needs you ("Exchange: a trade needs you").

**Making an offer:**

- Each trade someone starts on it needs your confirmation in the app, so it waits until you open Namehold.
- An offer stays listed only while your Namehold renews it, and can be taken again and again: each take is a separate trade within the per-trade limits, and each asks for your confirmation.
- **In total (HNS, optional)** is the most you want to sell (or buy) on the offer over all its trades, for example 416,000 HNS in trades of up to 20,000 HNS each. It may be far above one trade. Every trade of the offer counts against the total unless it ended with the coins back or never moving (refunded, expired, or declined), and a take larger than what is left is declined with the amount left. Once the confirmed trades leave less than one smallest trade, the offer is withdrawn on its own; trades nobody has confirmed yet only hold their part back, so takes that are never funded cannot close the offer. The total is kept on this computer only: other people's order books do not show it. **My offers** shows how much is left ("12,000 of 416,000 HNS left"). Without a total the offer stays until you withdraw it.
- **Withdraw** (My offers) replaces it with a withdrawal on the relays and asks them to delete it; it disappears from every order book within three minutes.

**The BTC account card:**

- Shows confirmed and unconfirmed BTC, and what is locked in trades.
- Gives a receive address.
- **Withdraw…** opens Withdraw BTC, which sends BTC to any Bitcoin address after the secure window.

Specs: [docs/specs/2026-11-07-hns-btc-exchange.md](specs/2026-11-07-hns-btc-exchange.md) and [docs/specs/2026-11-12-exchange-nostr-transport.md](specs/2026-11-12-exchange-nostr-transport.md). Running your own relay or watchtower: [docs/RELAY.md](RELAY.md).

### Exchange in light mode

Light mode can trade too, as an experiment: turn on **Exchange in light mode (experimental)** in Settings › Advanced and confirm it in the secure window. It is off by default, and while it is off every exchange button says so.

What it rests on: your light-mode node proves that a trade's HNS lock is in a block, but it takes its blocks from a few peers and does not check transactions. So the explorer stands beside it:

- **As the buyer**, Namehold reveals your secret only when the explorer names the same block for the seller's lock as your node. Until then the trade says "the explorer does not confirm the seller's lock yet"; without that by the reveal deadline, the trade ends in refunds.
- **As the seller**, you are warned when the explorer shows a spend of your HNS lock that your node has not received: the node reads the chain again, and if the spend is still missing the trade shows **Your node missed the buyer's claim** with the time you have left, and you get one notification. Check your connection, Sync, or switch to a full node before that time.
- While the explorer cannot be reached, no new trade starts (taking, making an offer, a buyer's Commit); a trade under way goes on. While your node is not synced or is still reading the chain (after the first Sync, about half an hour), the exchange waits altogether: trades under way are stepped again once it is back, and a seller's spend alarm is still judged meanwhile.
- The explorer learns which lock you watch, as the Bitcoin sources do for the BTC side.
- The Commit window has a **Light mode** row that says the same for your side.

## 10d. Bridge HNS

> ⚠️ **Rosen is a third party.** Its guards (6 of 10 must agree) hold the HNS you lock, and Rosen has no refund. Read the minimum and the fees before you confirm.

Bridge HNS sends HNS to Ergo, Ethereum, BNB Chain or Cardano through the Rosen Bridge. You get wrapped HNS at an address you name on that chain. It takes a few hours, up to about 5, while Rosen's guards sign the transfer.

**Why bridge:** HNS has few exchanges left. On other chains, wrapped HNS trades on DEXes; today the one pool with real liquidity is PancakeSwap HNS/WBNB on BNB Chain. The bridge moves HNS one to one, minus its fees. The price is set on the DEX, after the bridge.

**What you need:**

- A wallet with its recovery phrase on this computer, on mainnet. Ledger and watch-only wallets cannot bridge.
- Send enabled.
- A node that has caught up with the chain.

**How to bridge:**

1. On the **Exchange** page, find the **Bridge HNS to other chains** card. Per chain it lists where wrapped HNS trades, its price against HNS and the size of its pool, the network fee and the minimum. Press **Bridge…**. It works without turning the exchange on.
2. Choose the chain and type your address on it. Namehold checks that it is a mainnet address of that chain and refuses one that is not.
3. Type the amount. The dialog shows the bridge fee, the network fee and what you will receive, and, when a price was read for that chain, about what that comes to in dollars. If Rosen may charge more (a fee change is scheduled, or Rosen recently charged more), the dialog says up to how much. The minimum is those highest fees plus 5%, rounded up. Below the minimum it refuses.
4. Confirm in the secure window. The rows show the chain, the address, the fees and the amount locked.
5. Follow the bridge in **Activity**. Its status comes from Rosen.
6. On the other chain, open your wallet there (MetaMask for Ethereum or BNB Chain, for example). To sell, swap on a DEX: PancakeSwap on BNB Chain. You need that chain's coin for its fees, BNB on BNB Chain.

**Good to know:**

- Fees are read live from the Ergo explorer and from Rosen. If any read fails, the bridge refuses instead of guessing. They are read again before you sign and before the bridge is sent: if Rosen's fee changed since you built the bridge, Namehold refuses and asks you to build it again. Rosen can raise its fee before its guards process your transfer, and then you pay more than the dialog showed. There is no refund: HNS locked with too small an amount stays in the lock.
- Each bridge transaction carries 1 to 4 extra outputs of about 0.001 HNS each. They are Rosen's data. Nobody holds a key for them, so they cannot be spent in practice.
- Prices on the card come from DexScreener (wrapped HNS, Rosen's own token only) and CoinGecko (HNS). They are estimates and never change the transaction. A small pool moves when you sell into it, so a large sale gets less than the price shown. Reading the prices tells those services your IP address. The card also reads the fees from Rosen and the Ergo explorer each time the Exchange page opens, at most once every 5 minutes. For Ergo and Cardano the card says **Price not tracked**: Namehold does not look up a price there.
- **Speed up** does not work on a bridge transaction.
- Sending HNS to Rosen's lock address from the Send form is refused. Use Bridge HNS on the Exchange page.
- To bring it back to HNS, bridge it on the other chain with that chain's wallet.

---

## 11. Node control

Connection settings are under **Settings › Connections**: chain source, node RPC URL and API key, remote sending and explorers. The node's own (data directory, hsd binary path, autostart, Sync in background, Start and Stop) are under **Settings › Node & tray**.

### Fields

| Field | Default | Notes |
|-------|---------|-------|
| **Chain source** | **Local full node** | Which node the wallet sends through: **Local full node** (hsd on this device, full indexes), **Light mode — a small SPV node on this device that sends**, **Remote node** (someone else's hsd RPC), or **Read-only (never send)**. Reads are not routed by this selector: they come from the node whenever it is synced and on your wallet's network, and from the explorer otherwise. |
| **Node RPC URL** | `http://127.0.0.1:12037` | Mainnet 12037, testnet 13037, regtest 14037. |
| **Node RPC API key** | (empty) | For remote nodes: match the remote hsd's `--api-key`. For a node the app starts it is that node's key; left empty, and with no `api-key` in the `hsd.conf` of a configured data directory, the app generates a new one at every start and never shows it. With no key configured, that node answers 401 to keyless `hsd-cli` and `hsw-cli` and on its wallet API (12039): to use them, set a key here, then stop and start the node. |
| **Allow sending via remote node** | **off** | When chain source is Remote node, enable this to broadcast signed transactions to the remote node. Off by default for safety. |
| **Explorer base URL** | (network-dependent) | Each network has its own: the field sets the active wallet's network's. Mainnet: `https://api.hnsfans.com`. Testnet/regtest have no default explorer — set one explicitly if you have one. |
| **Explorer fallback URL** | (empty) | The active wallet's network's own too. When the primary explorer is unreachable, automatically tries this URL. Leave empty to disable failover. |
| **Node data directory (`hsd --prefix`)** | (system default) | Use **Browse…** to pick. Local hsd only. |
| **hsd binary path** | (auto) | In the **My own hsd** card (see [Which hsd runs](#which-hsd-runs)). Set, it runs ahead of Namehold's own hsd. Only needed if hsd isn't on PATH. Local hsd only. Must be the full path of an executable file; on macOS and Linux, one that only its owner can change, owned by you or by root; a link is stored as the file it leads to, so for Homebrew leave the path empty, or confirm it again after an upgrade. |
| **Start the mainnet node automatically** (names the active wallet's network) | **on** | Starts that network's hsd when one of its wallets becomes active, and at launch. Each network has its own setting; toggle off to keep that network's hsd manual. Local hsd only. |
| **Sync in background** | **on** | When enabled, a background daemon syncs your wallet every 60 seconds, even when the app is closed. |


Saving a change to the node URL or API key, chain source, node mode, "Allow sending via remote node", explorer URLs, hsd program path, hsd data directory or signer session timeout opens the secure window with one line per change. Cancel saves nothing. An explorer other than `api.hnsfans.com`, `shakeshift.com` or one on this computer gets a warning there: it sees your addresses and names, and its answers are shown when your node cannot answer. You can still save it. If a new node host would receive your stored API key, the window adds a warning naming that host; clear or replace the key in the same save to avoid that. URLs must be https, or http only for this computer, written plainly: no user name or password, no percent-encoding or numeric host spelling such as 127.1, and an international host name in its xn-- form. A node on your local network therefore needs https too. A URL saved earlier keeps working until you change it. A node on another machine needs Remote node and "Allow sending via remote node" selected; until then sending shows as unavailable. "Test connection" on a newly typed URL sends no stored key.

### Background sync

The **Sync in background** checkbox (Settings › Node & tray) keeps your wallet
data fresh without the app being open.

- **When ON (default):** hsd stays running after you close the app. A background
  daemon (`namehold-syncd`) wakes every 60 seconds and syncs all wallet profiles
  (UTXOs, name states, transactions) from hsd into the local database, and runs
  the Exchange's step (renews your offers, answers takes, and sends the reveals,
  claims and refunds you signed). The next
  time you launch the app, it adopts the running hsd and picks up where the daemon
  left off — so your data is always current.
- **When OFF:** hsd is stopped when you close the app (the classic behavior).
  Only manual **Sync**, or the app's built-in auto-sync while the app is running,
  refreshes your data.
- **Crash recovery:** if the daemon dies, the app detects it on the next startup
  and respawns it (as long as the toggle is ON).
- **Never signs:** The background daemon never signs. It publishes listings already signed to LearnHNS Market and, for the Exchange, sends only the transactions you signed at a trade's confirmation. It reads from hsd, writes sync data to the local database and, for a listing you chose to publish on mainnet, keeps it on LearnHNS Market. Your keys stay locked in the encrypted vault.

### Light mode

The **Chain source** selector (Settings → Connections) offers light mode beside the full node:

- **Full node** (default): hsd runs with `--index-address --index-tx`. Requires
  about 125 GB of disk and a day or more for the first sync. Supports sending and full local data.
- **Light mode**: hsd runs with `--spv` on this device. It downloads only block headers (about 150 MB) and takes an hour or two to sync on mainnet, then sends like a full node. The node's own wallet follows your wallet's addresses (it never holds your keys), so your coins and history come from the chain, not from the explorer. Name details (owner, records) come from proofs that trail the chain by a few hours; auction phases do not lag.

When light mode is active:
- The readiness pill's panel reads "Light mode: coins from your SPV node, other reads from the explorer".
- **The first Sync takes about half an hour** on mainnet (longer on a slow disk or connection): the node rereads the chain for this wallet. For the first minute or two its status reads "busy, not answering right now", then "Syncing" with a percentage, and the Wallet page says "Light mode: your SPV node is reading the chain". In the Sync that started it the progress line reads "Light mode: your SPV node is reading this wallet's history from the chain. The first time takes about half an hour; Sync again when it is done." Sync again when it is done to see your balance.
- Until that first Sync has run, sending says "Light mode is not set up for this wallet yet: Sync once so your SPV node starts following its addresses."
- **Sending and name actions** (bid, reveal, transfer and the rest) work. A send shows as sent until it is mined: the app cannot tell in light mode whether peers refused it.
- **Not available:** Shakedex selling and buying, and Speed up. The Market cannot check listings.
- **The HNS⇄BTC exchange** is off in light mode unless you turn on **Exchange in light mode (experimental)** in Settings › Advanced (see [Exchange in light mode](#exchange-in-light-mode)).
- **Privacy:** the node's peers can tell which addresses are yours.
- **Explorer failover** is available — set a fallback URL in Settings; reads come from the explorer while the node is not synced.
- An SPV node on another machine stays read-only and reads from the explorer.

**To enable light mode:**
1. Go to **Settings → Connections**
2. Change **Chain source** from "Local full node" to "Light mode — a small SPV node on this device that sends"
3. **Save settings**, confirm in the secure window, then stop and start the node (Settings › Node & tray); it then runs with `--spv`
4. Wait for the node to sync, then **Sync**; when the first Sync is done, **Sync** again

**To switch back to full node:**
1. Change **Chain source** back to "Local full node"
2. **Save settings**, confirm in the secure window, then stop and start the node; it then runs with `--index-address --index-tx`
3. Full sync begins (may take time if the chain has advanced significantly)

### Which hsd runs

**Settings › Node & tray** has two cards under **Which hsd runs the node**; the one in use is marked **In use**, and the status line under Start names it: "hsd 8.0.0, downloaded by Namehold", "hsd at <path>" or "hsd found on this computer".

- **Namehold's own hsd.** **Download hsd** fetches hsd 8.0.0 built for this computer (51 to 62 MB depending on the system, from the [namehold-hsd](https://github.com/DimazzzZ/namehold-hsd) releases on GitHub) after you confirm it in the secure window. The bar shows the megabytes received; **Cancel** stops it and deletes the partial file; a failure says why and offers **Try again**. Namehold checks the file against the size and SHA-256 written into this version of the app before it unpacks it, and checks the unpacked files again before each start; a changed file stops the start with "the downloaded hsd has changed on disk": press **Download hsd again** (it fetches nothing when every file still matches). **Update hsd** appears when a newer version of Namehold brings a newer hsd. **Remove downloaded hsd** deletes it from `~/.namehold/hsd`; it is refused while a node Namehold started is running (stop it first), says so when another program still uses the files (on Windows, an hsd you started from the download yourself: close it and try again; a new download over it says the same), and it never touches the chain data. Windows on ARM, Linux on ARM and musl-based Linux have no download: install hsd yourself there.
- **My own hsd.** The **hsd binary path** field, or, left empty, an hsd found in the usual places (Homebrew, npm, nvm, `PATH`).

Which runs: a set **hsd binary path** first, then Namehold's own hsd, then an hsd found on this computer. To go back from Namehold's hsd to one you installed, set its path or remove the download. The chain data stays in the node data directory whichever hsd runs, so switching keeps the synced chain.

### When there is no hsd: three ways to a node

Wherever sending needs a node and this computer has no hsd, Namehold offers the same three ways instead of a **Start** that cannot work:

- **Download hsd from Namehold**, with **Light mode (recommended)** picked and its limits said, or **Full node** beside it. The button downloads hsd (secure window), switches the wallet to this computer's node of the picked kind (a second secure window when that changes a setting) and starts it. A failed download says why and offers **Try again**; nothing is saved until hsd is installed. With an hsd already here (a read-only wallet, say) the same card reads **Run a node on this computer**.
- **I have my own hsd** opens Settings › Node, where its path goes.
- **Connect a remote node** opens Settings › Connections.

You find them in the readiness pill's panel (**Set up a node**, on the node row that then reads "No hsd on this computer", or "Read-only: no node to send through"), in the Wallet page's "spending requires a synced node" note, under **Chain source** in Settings › Connections when a node on this computer is picked (there **Use a remote node** switches the selector and **Save settings** keeps it), and on the Exchange page under a refusal that needs a node (with no hsd here, under any refusal but the wallet's own). On the Exchange the full node is picked first and the remote node is not offered: a remote node could show a fake lock and learn your secret; the exchange in light mode needs **Exchange in light mode (experimental)** in Settings › Advanced.

### Start, stop, status

In **Settings › Node & tray**, a panel shows a live status dot (Connected · Starting · Stopped · Syncing %, "Mainnet node busy, not answering right now" for a node that answered before and is silent for a moment, or red "Mainnet node not answering" for a node Namehold started that has not answered for over ten minutes, since its start or its last answer; with **Start the mainnet node automatically** on, Namehold restarts it, otherwise stop it and start it again), the read source (**Local node cache** or **Explorer**), the data directory and hsd version. Buttons:

- **Start mainnet node** (named for the active wallet's network) — spawns that network's hsd with the required flags (`--index-address --index-tx`), listening on 127.0.0.1 only: an `http-host` setting in `hsd.conf` does not apply to a node the app starts. If a node already answers on that network's port, it uses it instead. If something else holds the port, Start refuses and says which port: stop what holds it, or, if it is your own hsd, set its key in Settings. Another network's node keeps running: each network has its own.
- **Stop mainnet node** — stops the active wallet's network's node, if Namehold started it. A node you started yourself is never stopped by Namehold; the button is disabled and says so.
- **Re-sync node data** — appears only when the app detects an
  **index mismatch** (hsd's existing chain was synced without `--index-address`).
  hsd cannot add indexes retroactively, so this moves the old `blocks/`,
  `chain/`, `tree/` aside and resyncs with the right flags. Expect this to
  take hours the first time. The readiness pill also offers Re-sync for a running node.

### Ports

| Network | RPC port |
|---------|---------|
| Mainnet | 12037 |
| Testnet | 13037 |
| Regtest | 14037 |

### Troubleshooting background sync

**The background daemon isn't syncing.** Check that hsd is running (the status
dot is Connected). Restart the app — it respawns the daemon on startup when
"Sync in background" is ON. The daemon writes its process ID to
`~/.namehold/syncd.pid` while alive.

**hsd is still running after I closed the app.** This is expected when "Sync in background" is enabled: every node Namehold started (one per network) stays alive so the daemon can sync in the background, and the next launch still knows they are Namehold's. To stop them, either disable "Sync in background" (they are then stopped on the next app close, including ones left from an earlier session) or switch to a wallet of that network and click **Stop mainnet node** (or the network you are on) in Settings › Node & tray.

**I want to stop background sync.** Uncheck **Settings › Node & tray › "Sync in background"**. The daemon exits immediately, and hsd is stopped the next time you
close the app.

---

## 12. Import from Namebase

The legacy custodial Namebase platform (sunset.namebase.io) closed on 1 October 2026. Every request to it now returns "Namebase has shut down", so the wallet can no longer connect with a session cookie, list your custodial domains, transfer names out or withdraw HNS.

What **Settings › Backup & import › Import from Namebase** does (it was "Move from Namebase" in the sidebar until 0.7.0):

1. Explains the shutdown and links to Namebase's sunset guide. According to Namebase, names and HNS still held there can only be recovered through their manual recovery process, which involves extra verification, longer processing and fees. Contact Namebase for it; the wallet cannot do it for you.
2. Imports an account-history CSV you exported from Namebase before the shutdown (**Upload CSV**), so your past activity stays visible. "Fetch from Namebase" is disabled because there is nothing left to fetch.

If you connected before the shutdown, any remaining call reports the shutdown rather than an expired session; **Logout** clears the stored cookie.

---

## 13. System Tray

Starting with v0.4.0, Namehold places an icon in your system tray (menu bar on
macOS, notification area on Windows/Linux). This keeps the app, hsd node, and
background sync daemon running even after you close the main window.

### Close to tray

Enabled by default (**Settings › Node & tray › System Tray › "Close to tray"**). Clicking the
window's close button hides Namehold to the tray instead of quitting. Click the tray icon and choose **Open Namehold** to restore the window.
Use **Quit Namehold** from the tray menu to fully exit.

### Launch at login

**Settings › Node & tray › System Tray › "Launch at login"** registers Namehold to start
automatically when you log in (LaunchAgent on macOS, Run key on Windows,
`.desktop` on Linux). Pairs well with "Close to tray" for an always-available
menu-bar experience.

### Tray menu

Click or right-click the tray icon for: **Open Namehold**, live **node status** with a
Start/Stop toggle, a **Background sync** checkbox, and **Quit Namehold**. The tray
icon reflects node state (normal / syncing / stopped) and adapts to light/dark
menu bars on macOS.

**macOS: the menu does not open while the window is open.** If the Namehold icon sits among the menu bar items macOS hides behind the « chevron, a click on it reaches Namehold only while its window is hidden to the tray; with the window open nothing happens. Move the icon out of the hidden items: hold Cmd and drag it to the right of «. Then the menu opens either way.

---

## 14. Data location and macOS quarantine

### Data location

All app data lives in one SQLite file in your home folder (pairs with hsd's
`~/.hsd`), on every platform:

```
~/.namehold/portfolio.db
```

It holds your wallet profiles, the encrypted vault, the local chain cache,
sync state, and your Exchange offers and trades, including a buyer's swap secret until the trade reveals it.

When background sync is running, the daemon also writes its process ID to
`~/.namehold/syncd.pid` (removed when the daemon stops).

### macOS quarantine

The macOS and Windows builds are not code-signed, so your system cannot tell you who made them. Check the download yourself before you open it (releases after 0.6.1):

```bash
# Is this the file the release lists? Download SHA256SUMS and SHA256SUMS.sig from the same page.
shasum -a 256 -c SHA256SUMS --ignore-missing

# Is the list signed by Namehold's key? minisign is at https://jedisct1.github.io/minisign/
curl -s https://raw.githubusercontent.com/DimazzzZ/namehold-wallet/main/src-tauri/tauri.conf.json \
  | jq -r .plugins.updater.pubkey | base64 -d > namehold.pub
base64 -d < SHA256SUMS.sig > SHA256SUMS.minisig
minisign -V -m SHA256SUMS -x SHA256SUMS.minisig -p namehold.pub

# Was the file built by this repository's release workflow?
gh attestation verify Namehold_*.dmg --repo DimazzzZ/namehold-wallet
```

Every file on the release except `latest.json`, whose entries carry the signatures, has its own `.sig`, checked the same way. These show that a file matches what the release workflow built and signed. They are made with the key that also signs updates, online in that workflow, so they do not protect against someone who has stolen that key.

On first launch macOS may show:

> "Namehold" can't be opened because Apple cannot check it for malicious software.

Open **System Settings → Privacy & Security** and choose **Open Anyway**. If macOS says the app is damaged and offers no such button, and only if the checks above passed, remove the download flag from this one app:

```bash
xattr -r -d com.apple.quarantine /Applications/Namehold.app
```

Do not do this for a file you could not check: that flag is what makes macOS ask.

Then open the app normally.

---

## 15. Security

- **Non-custodial.** Your keys live on your device, encrypted at rest with
  Argon2id + AES-256-GCM. Nothing is custodied.
- **Secrets never reach the web layer.** Passphrase entry and recovery-phrase
  display happen in a small Rust-owned secure window, and signing happens in
  Rust. Your JavaScript UI never sees them.
- **Local-first.** No cloud, no telemetry. Keys and secrets stay on your
  device. By default, balance/name lookups go to the public HNSFans explorer,
  which therefore sees your wallet addresses and the names you track; running
  your own hsd node keeps those lookups fully local. The only other outbound HTTP is to your configured node, to GitHub Releases for the update check, and, when you use the Market, to LearnHNS Market (browsing and buying, and publishing a listing you chose to publish on mainnet). The Exchange talks to Nostr relays (six public ones by default), to Bitcoin sources (mempool.space and blockstream.info by default) and, if you set them, to a `namehold-relay` and a watchtower; they see your IP address, and the relays also see who trades with whom and when.
- **Localhost-first.** Namehold connects to hsd on `127.0.0.1` by default; another host needs https and your confirmation in the secure window, and sending through it needs "Allow sending via remote node".
- **Auto-lock.** The unlocked signer times out after a configurable idle period (Settings → Advanced → Signer session timeout, default 15 min) and at the latest one hour after unlock.
- **Background sync never signs.** The background daemon never signs. It publishes listings already signed to LearnHNS Market and, for the Exchange, sends only the transactions you signed at a trade's confirmation. When "Sync in background" is enabled, the `namehold-syncd` daemon reads from hsd and writes sync data to the local database; it never has access to key material. Your keys stay locked in the encrypted vault.
- **What Namehold never does.** Never asks for or transmits your seed phrase,
  never logs passphrases or private keys, never talks to a remote wallet
  service.

---

## 16. Troubleshooting

### The pill says "Can't send" or "Locked", and Send is disabled

Click the readiness pill, top right, or hover Send, for the exact reason. Common ones:

- **"Locked · unlock to send"**: press Unlock in the pill, or the lock button beside the wallet card in the sidebar.
- **"Your local node is still syncing (N%)…"**: wait for hsd to finish syncing.
- **"Can't send · node not answering"**: a node Namehold started runs but has not answered for over ten minutes (for example, the disk holding its data went away). The pill's panel says how long. With **Start the mainnet node automatically** on (Settings › Node & tray), Namehold restarts the node by itself (each restart is in the audit log); otherwise press **Stop mainnet node**, then **Start mainnet node**. A node you stopped is never restarted.
- **"Your node isn't address-indexed — restart hsd with address indexing…"**: hsd was started without `--index-address`. Restart it from Settings › Node & tray; the app adds the flag. If your chain was already synced without it, use **Re-sync node data**.
- **"Your node doesn't report its indexes (hsd older than 7.0)…"**: update hsd (8.0 or newer if the app starts it).
- **"Your node's status couldn't be read…"**: check that hsd is running and reachable at the RPC URL, then press Sync.
- **"Start your local node (<url>) to send."**: start it from the pill or Settings › Node & tray (the dot there is grey when stopped), and check that the RPC URL and API key match.

### The balance shows 0 with "Your node can't report this wallet's coins"

The last sync could not read this wallet's coins from your node, so the balance is what the wallet last stored, which is 0 for a wallet never synced through an indexed node. The line under the balance gives the reason the sync recorded: most often hsd was started without `--index-address` (restart it from Settings › Node & tray), or it is older than 7.0 and cannot say whether it has the index (update it). The next sync through a node that can report the coins removes the line.

### Activity says "Your node does not have --index-tx enabled"

Activity reads the history with hsd's address and transaction indexes, and the banner names the one your node lacks (`--index-address`, `--index-tx`, or both). Restart hsd with `--index-address --index-tx`; nodes the app starts already have both.

### The DNS editor opens empty for a name I know has records

Prefill needs a synced node. If you're on Explorer reads only, the editor
starts empty. Start / wait for hsd and re-open the name's DNS records tab.

### "Cannot retroactively enable indexing" from hsd

hsd cannot add an index to an already-synced chain. In Settings the app shows
the **Re-sync node data** button — this moves the old `blocks/`, `chain/`,
`tree/` aside and resyncs with `--index-address --index-tx`. Expect a few
hours on mainnet.

### Balance shows 0 after import

A freshly imported wallet won't show any HNS until:
1. The node is synced,
2. The address index has caught up,
3. **Sync** has been clicked (or the auto-sync loop has run once).

### The wallet says the node is still syncing and its coins do not refresh

While the node is syncing or has been behind for more than about 12 hours, the wallet's coins are not refreshed from it. During a long first sync the "last sync" time does not advance, even when explorer reads succeed, because such a run does not count as clean. It clears once the node catches up.

### Send stops with "could not confirm the node's network"

The node did not answer or did not name its chain. The signed draft stays and can be retried.

### Send fails with "Not sent"

The dialog stays open with the exact error. Common causes: not enough HNS to cover amount + fee, or the node could not be reached mid-broadcast. After sending, the wallet looks the transaction up on the node: if the node does not have it, the dialog says "The node did not take the transaction". hsd does not say why; most often its coins were already spent by another transaction. The coins stay held, and Activity shows the send as waiting until the node is checked again. Fix the issue and click Sign & Broadcast again — the draft is still there. A send already sent, or one marked dropped or failed (its coins were released), cannot be signed or sent again: build a new one. A send marked dropped or failed that is mined after all, within 72 hours, turns confirmed by itself.

### CSV import shows errors

The first column must be the name, and a header row is optional. One row that is not a Handshake name stops the import and nothing is stored. Names already on your list are skipped, not updated.

---

## 17. Auto-update

Starting with **v0.2.0**, Namehold checks for its own updates automatically.
You don't need to visit a website or run a package manager; new signed
builds are delivered and installed in place.

### How it works

- ~30 seconds after launch, the app silently queries GitHub Releases for a
  newer version. If nothing new is available, no UI appears.
- If an update is available, a **banner** appears at the top of the window:
  "Namehold v{version} is available", with **Install now** and **Later** buttons.
- You can also check on demand: **Settings > Updates > Check for updates**.
  The card there also shows your current running version.
- Clicking **Install now** downloads the update with a progress indicator
  ("Downloading... N%"), then reports "Update installed. Restart to finish."
- Click **Restart now** to finish the install. On Windows the app exits
  automatically during install (OS limitation); on macOS and Linux you
  trigger the relaunch yourself.
- The first start after an update may show **Updating Namehold's database** with
  its progress (step, share of the file read, time elapsed) while the update
  changes the database. If it fails, the window reads **The database update did
  not finish**: nothing is lost, and **Try again** starts it over.

### Dismissing an update

Click **Later** on the banner to hide it for that specific version. The
update remains available under **Settings > Updates** if you change your
mind, and the banner will reappear when the next version ships.

### Security

Every update bundle is **Ed25519-signed** at release time. Namehold verifies
the signature against a public key embedded in the app binary before
installing anything; unsigned or tampered bundles are rejected. The private
signing key never touches your machine.

### Checking your current version

Open **Settings › Updates**. Your running version is shown at the top of the card (e.g. "Current version v0.10.0"). It is also in the sidebar's footer and on the About page.

---

*Namehold — non-custodial Handshake wallet. See `CHANGELOG.md` for what's new.*

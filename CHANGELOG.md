# Changelog

## Releases

- [0.8.2](#082---2026-11-30)
- [0.8.1](#081---2026-11-25)
- [0.8.0](#080---2026-11-17)
- [0.7.1](#071---2026-11-06)
- [0.7.0](#070---2026-11-04)
- [0.6.1](#061---2026-10-25)
- [0.6.0](#060---2026-10-23)
- [0.5.0](#050---2026-08-20)
- [0.4.1](#041---2026-08-11)
- [0.4.0](#040---2026-08-07)
- [0.3.0](#030---2026-07-29)
- [0.2.1](#021---2026-07-25)
- [0.2.0](#020)
- [0.1.0](#010---2026-06-30)

## [Unreleased]

### Added
- **Help: "Run a node: Namehold's hsd or your own".** A new guide on the three ways to a node (download Namehold's hsd, your own hsd, a remote node), what the download is checked against, which hsd runs, and what each error means; Settings › Node & tray links to it. "Start quickly in light mode" no longer asks you to install hsd or, on Windows, to set an API key first, and says how to switch to a full node.
- **Namehold's own hsd on the first screen and in Settings** (step 5 of `docs/specs/2026-12-08-bundled-hsd.md`, R7, R13, R14). With no hsd on this computer, Local Full Node and Light mode say "Namehold downloads hsd for this (about N MB)"; picking one downloads hsd after the secure window's confirmation and saves the choice only once it is installed, while a bar shows the megabytes received with **Cancel**. A failed download says why and offers **Try again**, and every choice stays open; a line under the cards saves a node choice without the download for someone who installs hsd themselves. Settings › Node & tray has two cards, "Namehold's own hsd" (**Download hsd**, **Update hsd**, **Download hsd again** for a download the check before a start refused, **Remove downloaded hsd**) and "My own hsd" (the program path), marks the one in use, and the node panel names it: "hsd 8.0.0, downloaded by Namehold", "hsd at <path>" or "hsd found on this computer". Remove is refused while a node Namehold started runs and never touches the chain data. Wherever sending needs a node and there is no hsd (the readiness pill's **Set up a node**, the Wallet page's note, Settings › Connections, the Exchange) the app offers the same three ways: download Namehold's hsd and start it, use your own hsd, or connect a remote node (not for the Exchange). Light mode is offered first and recommended there and on the first screen, with its limits and the way to a full node said beside it. The release smoke test now downloads each system's pinned hsd archive, checks it against the pin and runs it. The user manual, the node setup guide and SECURITY.md describe the download and its checks.
- **Namehold can download its own hsd** (step 4 of `docs/specs/2026-12-08-bundled-hsd.md`, R5, R6, the backend of R7, R10, R11). After the user confirms it in the secure window, which shows the size, the address and the SHA-256, the pinned archive for this system is streamed to a temporary file (only over https and redirected only to GitHub's hosts, cut off past the pinned size, cancellable, its progress sent as `hsd-bundle-progress`), compared with the pinned size and SHA-256 before anything is unpacked, and unpacked refusing any absolute path, `..` component or link. Every file is checked against the bundle's manifest before the folder is moved into `~/.namehold/hsd/` (owner-only on unix) and the manifest's hash recorded beside it. A folder without that record is not an installed bundle; an installed bundle is checked against it before each start and refused with "the downloaded hsd has changed on disk" when anything differs; only the bundle id this version pins is run. No screen offers the download yet (step 5).
- **The app pins the first hsd bundle and says which hsd it runs** (step 2 of `docs/specs/2026-12-08-bundled-hsd.md`, R4, R8, R9). The code holds, per system, the URL, size and SHA-256 of `hsd-bundle-8.0.0-1`, released by `DimazzzZ/namehold-hsd`; no setting, environment variable or server answer can change them. The hsd to run is chosen in one order (the `hsd_path` setting, else the bundle Namehold keeps in its own folder, else an hsd found on this computer), and node status reports which as `binary_source`, with the pinned archive beside it. Nothing downloads the bundle yet: a bundle put into `~/.namehold/hsd/8.0.0-1/` by hand runs as its own Node.js on its own `bin/hsd`.
- **On Windows the app owns and stops its node** (step of `docs/specs/2026-12-08-bundled-hsd.md`, R12). Windows now reads a process's creation time, so the record of the app's own node holds there as on macOS and Linux: the app tells its own node from another program on the port and stops only its own (over RPC first, then the process). A bundled hsd (a Node.js binary beside its script) runs as that Node.js on that script, and only for the app's own bundle. A node the user stopped no longer shows an error under "Stopped" (neither the autostart's "already running" nor "hsd failed to start" over error lines hsd logs while it rereads a light wallet's chain), and the node no longer keeps the app's redirected output files open on Windows. Not yet: the download of the bundle and its checks, and the free-space and process-name reads on Windows.
- **Exchange in light mode (experimental) has its switch** in Settings › Advanced, off by default and saved through the secure window, with one line under it on what the node proves and what the explorer adds. The Commit window of a light-mode trade has a **Light mode** row with the rule for your side. While the explorer cannot be reached, only the take, a new offer and a buyer's Commit are refused, each button saying why; a trade under way, withdrawing an offer and BTC withdrawals go on. The user manual, the Exchange and light mode guides and SECURITY.md say how it works, and a trade with both sides in light mode completes live on regtest.
- **The Seller's spend alarm in light mode.** When the explorer lists a mined transaction on the Seller's HNS lock address that the light wallet does not have, the node rereads the chain from before the trade (at most every thirty minutes); if it is still missing after that reread (or ten minutes on, for a node that does not come back), the trade needs attention with "Your node missed the buyer's claim" and by when the BTC must be claimed, and you get one notification per alarm. Only a transaction the explorer has two blocks deep counts, so a node a block behind raises nothing. The alarm is judged even while the node is rereading or behind, and ends when the claim is seen or the HNS refunded.
- **A Buyer in light mode can trade too, with the explorer's agreement (experimental, same setting).** A Buyer whose wallet is in light mode reveals the secret only once the explorer names, for the Seller's HNS lock, the same block and height as its light wallet; until then the trade shows that the explorer does not confirm the lock yet, and without agreement by the reveal deadline it ends in refunds. Its Commit is refused while the explorer does not answer or the lock address cannot be watched, and the exchange in light mode is refused on a network without an explorer. A lock the Seller announced that the explorer shows two blocks deep, paying the trade's lock address, and the light wallet does not have makes the node reread from before the trade, at most every thirty minutes. Only the take, the offer and the Buyer's Commit wait for the explorer; a Seller's Commit and a BTC withdrawal do not. Full-node trades ask the explorer nothing.
- **A Seller in light mode can trade HNS for BTC (experimental, off by default).** With the protected setting `exchange_light_mode` on, a wallet in light mode may sell HNS: when a trade's terms are kept, its HNS lock address goes into the light wallet before anything else happens to the trade, every exchange step makes sure it is still there (and rereads the chain once from before the trade start for one added late), the light wallet counts only transactions in a block as a lock or a spend, and the Seller's lock and refund go out through the SPV node again on every step until a block holds them. Light mode is refused, each with its own sentence, while the setting is off, before the first Sync's reread, while the node is rereading or its wallets are behind its tip, and while the node is not synced; meanwhile its exchange step reads neither the HNS chain nor the meeting point. An SPV node on another machine is refused as a remote node. (docs/specs/2026-12-08-exchange-in-light-mode.md, step 2.)

### Changed
- **Each network has its own explorer.** `Explorer base URL` and `Explorer fallback URL` were one pair for the whole app: an explorer set while a regtest wallet was active was the one a mainnet wallet read from, and in light mode on mainnet the one that must name a lock's block before a reveal. They are now the active wallet's network's (`explorer_api_url.<network>`), and the secure window names the network. An existing pair moves to the network of the wallet active at the update (mainnet with none; the HNSFans URLs always to mainnet). Spec `docs/specs/2026-12-10-explorer-per-network.md`.

### Fixed
- **Remove downloaded hsd, and a new download over an old one, say why they could not when a program still uses the download.** On Windows a running `node.exe` cannot be deleted, so an hsd started from the download outside Namehold made both fail with a bare "Access is denied", and the download left an unpacked copy behind. Both now say a program still uses the downloaded hsd and to close it and try again, and the download keeps nothing behind. What is left of the old one is never run: the record that makes it an installed bundle is removed first.
- **The node panel no longer starts a Node.js process every few seconds.** It showed the hsd version by running `hsd --version` at every status poll (every 3 s): a quarter of a second and about 50 MB each time, a second `node.exe` that showed up in Windows' process list beside the node. The version is now asked once per program file and asked again when the file changes.
- **The exchange in light mode ran only while its page was open.** A light-mode sync, the background daemon's included, skipped the exchange step with Shakedex, so a light-mode profile's offers were not renewed, a take went unanswered, and reveals, claims, refunds and the spend alarm waited for `Refresh` on the Exchange page. The sync now runs it in light mode as on a full node; Shakedex stays off there. Found in a run of the app on regtest.
- **A confirmation window could not be confirmed.** Choosing Light mode at the first start opened `Change connection settings` with its one row out of sight and `Save settings` disabled for good: when the box of rows was cut even slightly as the window opened, the hint `Scroll to the end of the details to continue.` appeared and took its line from that box, which then had nothing left to scroll. The hint's line is now kept whether it shows or not and the window is sized with it, the box never shrinks below one row, and rows that fit once the window has its final size count as read. On macOS 27 the title bar lies over the page and every secure window showed 32 points less than it was sized for, so short confirmations still asked to be scrolled: the page now tells how much room it lacks and the window grows by that much, never past the size these windows always had. On Linux the backup window's checkbox no longer stretches across the window and squeezes "I have written down my recovery phrase" into a column past its edge.
- **The exchange's refusals no longer start with "Invalid input:".** When the exchange refuses because of the node, light mode or its explorer, the message is the sentence that says why, without "Invalid input:" before it (the user had typed nothing wrong). `Refresh` on the Exchange page now also reads again whether a trade may start, so in light mode an explorer that fell silent while the page was open disables `Take` and `Make an offer` with its sentence instead of refusing only after the click.
- **The header said "Ready to send" after the signer had locked itself.** It read the signer every 30 seconds, and less often in a window in the background, so for a while after the unlock ran out it still said ready while `Confirm and sign` refused with "Your signer is locked". It now reads the signer again the moment the unlock runs out.
- **Test networks no longer show mainnet's explorer or the bridge's refusal twice.** On a regtest or testnet wallet the field `Explorer base URL (reads)` suggested `https://api.hnsfans.com`, though no explorer is read there unless one is set; it now says so. The Bridge HNS card of a wallet that cannot bridge (not mainnet, or not a recovery-phrase wallet) showed "Fees not read: Invalid input: …" under its own refusal; it now shows the refusal alone, with no fees to read.
- **The Windows app opened as a blank window.** On Windows the installed app started, its background sync started, and the window stayed empty: the interface failed while loading, before anything was drawn. Every Windows build from 0.6.0 to 0.9.0 has this (0.5.0 was the last that worked); macOS and Linux do not. The interface's code is split into a few files, and the rule that sorted libraries into them looked at folder names that the package installer writes differently on Windows, so two of the files there each needed the other first. Libraries are now sorted by their own names, which gives the same files on every system, and a build in which two files need each other is refused instead of only warned about.
- **The first screen no longer offers a node it cannot run.** A local full node and light mode both run hsd, which Namehold does not install. When hsd is not found, both choices now say so, and that until it is there the wallet only reads and cannot send; neither is called the default or a quick start. On Windows, where Namehold cannot yet run a node at all, both are turned off with the reason, instead of leading to a Settings page that says "hsd binary not found" and asks for an API key. Settings › Node says the same there in place of "hsd binary not found — install it", with Start turned off. Going on without a node (read-only, from the public explorer) is a choice of its own. The four choices are cards of one size; Remote Node opens its address form under them when picked, and nothing looks chosen before the user picks.
- **The confirmation window is as tall as what it shows.** A secure window that confirms a change or a transaction was always 560 by 620, so one changed setting sat in a tall, mostly empty frame. Its height now follows the rows it lists, up to the old height, past which the rows scroll as before; the passphrase windows shrink to their fields the same way.
- **On Windows the node's default data directory is in the user's folder.** It was `./.hsd`, wherever the app was started from, because only `HOME` was read; `USERPROFILE` is read now too.
- **Light mode read only the first hundred transactions of a wallet.** hsd serves a wallet's history a hundred transactions a request, the oldest first, and light mode asked once: in a wallet with more, everything newer was missing from the history the sync builds. The history is now read to its end.
- **Light mode could not set up its wallet.** The first Sync in light mode asks the SPV node to make a watch-only wallet named after the wallet profile, and hsd takes names of 40 characters at the most. The name was `namehold-` plus the profile's 32-character id, 41 in all, so hsd answered "Bad wallet ID" for every wallet and light mode never got its coins. The name is now `nh-` plus the id. Released in 0.9.0 with the bug; the tests named their wallets with short ids.
- **The first Sync in light mode says what the node is doing.** While the SPV node rereads the chain for a new wallet (about half an hour), Settings showed "hsd failed to start" over a stack trace for the first minute or two, then called the node synced at a few percent, and the Wallet page said "Start your node" with a Start button the whole time, although the node was running. A running node is no longer reported as failed to start; one that answered before and is silent for a moment reads "busy, not answering right now"; an SPV node is judged synced by its progress, like a full node; and the Wallet page's notice names what the node is doing, offering Start only when there is no node and Sync once the node is synced.
- **Only one Namehold runs at a time.** After a restart macOS could open Namehold twice: once to reopen its windows and once more for **Launch at login**. Both copies used the same database and ran every background job twice. Opening Namehold while it is already running now brings the open window to the front instead.

### Docs
- **The bundled-hsd spec moves the bundle to a repository of its own and to Node.js 26** (`docs/specs/2026-12-08-bundled-hsd.md`): the bundles are built and released in `DimazzzZ/namehold-hsd`, because a bundle release in this repository would become its latest release, the one the updater and the Homebrew workflow read. The spec now says why `unbound` must stay out of the bundle (it crashes the node when built without `libunbound`), what the bundle repository's CI showed on all four targets, and that the official macOS `node` loads the bundle's unsigned native modules, quarantined or not.
- **QA cases for the exchange in light mode** (`docs/qa/scenarios/exchange/light-mode.md`, E48–E53, and the stand `docs/qa/procedures/exchange-light-setup.md`): the switch, a light-mode Seller with a full-node Buyer, a light-mode Buyer and the explorer's agreement, the spend alarm, a silent explorer, the readiness sentences; with `scripts/hnsfans-standin.py`, an HNSFans stand-in over a regtest full node. Written from the first GUI run of these paths.
- **A spec and a decision for the HNS ⇄ BTC exchange in light mode** (`docs/specs/2026-12-08-exchange-in-light-mode.md`, ADR-0007): the SPV node follows a trade's HNS lock, a Buyer reveals only when the explorer names the same block for it, and a Seller is warned when the explorer shows a spend its node has not received. Built behind its experimental setting (see Added). `CONTEXT.md` gains Light mode, Light wallet, Watched lock, Explorer agreement and Spend alarm.
- **A spec for a bundled hsd** (`docs/specs/2026-12-08-bundled-hsd.md`, proposed): Namehold would download hsd itself, a bundle built in this project's CI and pinned by its SHA-256 in the app, so that Light mode and a local node need no Node.js or compiler, and Windows gets a node of its own. Nothing of it is implemented yet.

### Tests
- **Light mode's first live test runs again on the same stand.** It made its light wallet under the fixed test profile id, so a second run on one regtest pair met the first run's wallet, which follows another key, and failed; it now uses a profile id of its own each run, as the exchange's light tests already did. The HNSFans tests also say what api.hnsfans.com was seen to answer for a transaction still in its mempool: 404, as for one it does not know.
- **The spend alarm live** (`live_light_it`): the light Seller's SPV node is banned on the full node while the Buyer's claim is mined; the explorer stand-in lists the claim, the Seller's step asks for a reread, raises nothing while the node is not back, and raises the alarm ten minutes on; once the node is back on the network the claim arrives (the test does not tell the reread from the ordinary catch-up), the alarm ends and the Seller claims the BTC.
- **A light-mode Buyer trades live on regtest** (`live_light_it`, with an explorer stand-in that answers what the full node says): no reveal while the explorer does not know the lock (its 404) or names another block, a reveal through the SPV node once it names the node's block, and refunds on both chains when there is no agreement by the deadline.
- **A light-mode Seller trades live on regtest** (`live_light_it`): the Seller's exchange job on the SPV node answers a full-node Buyer's take, reads the Buyer's claim from its light wallet and claims the BTC, and in a second test finds a lock mined before the light wallet followed it through the step's reread and refunds it. The offer, both Commits and the Seller's lock are made by the test as the commands would (the lock is paid from full-node coinbases and sent through the SPV node).
- **The exchange's HNS lock is read through a light-mode node** (`live_light_it`, a regtest full node and an SPV node; step 1 of `docs/specs/2026-12-08-exchange-in-light-mode.md`). The light client can tell the light wallet to follow an address that is not its own and can say whether one is followed. A lock whose address was followed in time is read on the SPV node as on the full node once mined, and so is the Buyer's claim with the secret; a lock mined before its address was followed is found after a reread from below it. What changes for light mode's history is the fix above.

### CI / tooling
- **A pull request runs only the CI its files need.** A new job sorts the changed files (`scripts/ci-changed-groups.mjs`): documentation alone (`*.md`, `docs/**`) runs no build or test unless the app reads it (the Help page's guides), Rust alone skips the frontend jobs, the frontend alone skips the Rust jobs and any other file runs everything; a file one side's tests read from the other side's tree runs that side too. Skipped jobs count as passing for the required checks, and if the sorting job fails everything runs. Push to `main` always runs everything. The frontend's unit tests now run on two runners, and the required check "Frontend (typecheck · build · test)" waits for the checks and both halves. Measured before: every pull request ran about 15 runner-minutes, documentation included; the build caches hit 100 %.
- **The regtest stand's nodes start whatever holds hsd's DNS ports.** `scripts/regtest.sh` started every node with fixed DNS ports the tests never use; when another program held one (macOS's `syslogd` held UDP 55349, the light pair's), the node exited on startup and the script only said it did not answer. The nodes now run with `--no-dns`, and a node that does not come up has the last lines of its log printed.
- **serde 1.0.230.** serde, serde_core and serde_derive 1.0.229 were yanked from crates.io, and the dependency audit (`cargo audit --deny warnings`) failed on `main` and every pull request.
- The release smoke test reads the Windows window. It used to pass when the app stayed running and created its database, which every one of those Windows builds did with an empty window; it now also reads the window the way a screen reader does and fails when the page in it holds nothing (`scripts/check-webview-window.ps1`, which can be run by hand against any running copy). Run against v0.9.0 it fails, as it should.
- **Rust tests run on two runners**, each with half the tests (`nextest --partition hash:N/2`); the required check "Rust tests" is a job that passes only when both halves did.
- **Only `main` writes the build caches.** The Rust caches (`Swatinem/rust-cache` and sccache) are saved from `main` only. A pull request's own cache could be read by that pull request alone, and those copies (about 5 GB) took the repository past its 10 GB limit, where GitHub evicts the least recently used caches, `main`'s included.
- **The AppImage check starts from a warm cache.** It now also runs on `main` when its files change, so pull requests restore `main`'s build instead of compiling the release build from nothing (15 minutes).
- **cargo-audit is a prebuilt, checksummed binary** from `taiki-e/install-action`, instead of being compiled and kept in its own 160 MB cache.

## [0.9.0] - 2026-12-07

### Added
- **Light mode: start in an hour, not a day, and still send.** The SPV choice is now **Light mode**: a small SPV node on this device (about 150 MB, an hour or two to sync on mainnet) that sends like a full node. The node's own wallet follows your account key watch-only, so coins and history come from blocks the node checked, not from an explorer; name details come from proofs a few hours behind the chain. The first sync after choosing it rereads the chain for about half an hour; sync again when it is done. Shakedex, the Exchange and Speed up still need a full node, a send is not reported refused or dropped until it is mined, and the node's peers can tell which addresses are yours. An SPV node on another machine stays read-only. See `docs/specs/2026-12-07-light-mode.md`.
- **Help.** A Help page (last in the sidebar, key `7`) with step-by-step guides: selling HNS on another chain through the Rosen bridge and PancakeSwap, getting a name at auction, buying a listed name, selling a name, trading HNS for BTC, and starting quickly in light mode. "How it works" on the bridge card, the Market and the Exchange opens the matching guide, with a Back button to that screen; on the bid form it opens over the form, so the amounts typed stay. Each guide has a picture of the screen its steps talk about. The guides are also in `docs/guides/`.
- **Bridge HNS.** The Exchange page has a **Bridge HNS** card that sends HNS to Ergo, Ethereum, BNB Chain or Cardano through the Rosen Bridge. The fee is read live from the Ergo explorer and Rosen, any failed read refuses, and the minimum is (bridge fee + network fee) plus 5%. Only mainnet recovery-phrase wallets can bridge, Send refuses Rosen's lock addresses, and Rosen has no refund. See the user manual and SECURITY.md.
- **The bridge card shows why to bridge and where wrapped HNS trades.** **Bridge HNS to other chains** on the Exchange page says what the bridge is for and its three steps, two of which happen outside Namehold, and lists per chain where Rosen's wrapped HNS trades with its price against HNS and its pool size (today PancakeSwap on BNB Chain), the network fee and the minimum, with a link to the guide. The bridge dialog adds about what arrives in dollars. Prices come from DexScreener, for Rosen's own tokens only, and from CoinGecko; they are estimates and never change the transaction.
- **A sync time-left estimate for the own node.** While the node syncs, Settings → Node shows "Syncing · 41% · ~59 min left (estimate)", worked out from how far the node got in the last minutes; it disappears when the node stands still or reaches the tip.
- **The own node starts again when it exits on its own.** A node that Namehold started and that quits without being asked to (a crash, a dropped disk) is started again, at most 3 times in 30 minutes; after that it is left to the user. A node stopped with Stop stays stopped.

### Changed
- **The first mainnet node start checks the disk.** With less than about 150 GB free on the node's data folder the start is refused with "The mainnet node needs about 150 GB free and this disk has N GB. Choose a folder on a larger disk in Settings → Node data directory." instead of failing halfway through the sync.
- **The node's real cost is stated.** Onboarding, Settings, the Exchange banners and the docs now say a full node takes about 125 GB and a day or more for the first sync; they said about 15 GB before.

### Fixed
- **Explorer reads work again.** HNSFans moved its explorer API from `e.hnsfans.com/api/...` to `api.hnsfans.com/...`, and the old address now answers with a web page, so balances, names and history read through the explorer failed. The app uses the new address, and a saved HNSFans URL is moved to it on update; any other explorer URL is left as it is.
- **The bridge says how long Rosen really takes.** The Bridge HNS card, dialog, guide and manual said about an hour; transfers take a few hours, up to about 5, while Rosen's guards sign them.
- **A node start refused in the background now shows in Settings.** When the automatic start at launch or a restart was refused, Settings showed nothing; it now shows the reason until a start succeeds.

### Security
- **serde_json updated to 1.0.157**, past advisories RUSTSEC-2026-0649 (a `RawValue` read from a map skipped JSON validation) and RUSTSEC-2026-0650 (parsing a deeply nested untrusted `Value` could overflow the stack).
- **react-router updated to 7.18.7**, past advisories GHSA-2rq8-3rm6-2w8f, GHSA-qhgm-jj2j-75wj, GHSA-x8j4-g9rr-8j87, GHSA-mjj8-rxh9-q8f5, GHSA-7m2v-44vx-v55w and GHSA-8wpx-2pj4-ggvx.

### CI / tooling
- The Labeler runs again: it moved from `pull_request_target`, which GitHub now blocks in public repositories by default, to `pull_request`. Pull requests from forks and from Dependabot are skipped, since their token cannot write labels.
- CI takes `taiki-e/install-action` 2.90.7 (was 2.90.4).
- `just screenshots` also shoots the Bridge HNS dialog and the Help page for the README, and the guides' pictures in `docs/assets/guides/`: a scene can shoot one part of the screen without the window frame.

## [0.8.2] - 2026-11-30

> **Highlights:** an Exchange offer can say how much it sells or buys in total and is withdrawn once that is reached; a maker's trade keeps going after its offer is withdrawn; the ICANN list drops another 71 withdrawn applications.

### Added
- **An Exchange offer can have a total.** Each trade stays capped at 0.1 BTC on mainnet and an offer is still taken again and again, so a larger amount goes in many trades; **Make an offer** now has an optional "In total (HNS, optional)", the most to sell or buy over all the offer's trades, for example 416,000 HNS in trades of up to 20,000 HNS. Every trade of the offer counts against it unless it was refunded, expired or declined, and a take above what is left is declined with the amount left. Once the confirmed trades leave less than one smallest trade, the offer is withdrawn here and on the relays; takes nobody has funded yet only hold their part back, so they cannot close the offer. The secure window shows the total before you publish, a total below the smallest trade is refused, and **My offers** shows what is left ("12,000.5 of 416,000 HNS left"). The total is kept on this device only, so other people's order books do not show it and 0.8.x wallets still see and take the offer.

### Changed
- **The offer form says the trade limit is per trade.** The amount field is now "Amount per trade (HNS)", and the limits line reads "The limit is per trade: each trade must be worth 50,000 to 10,000,000 sats, … The offer can be taken many times, each time as a separate trade." It read as if 0.1 BTC were the cap of the whole offer. The user manual says the same.
- **The ICANN list drops the applications withdrawn since 25 November:** 1,522 applications on 1,128 strings, 213 with more than one applicant (it was 1,593 on 1,133). `.dpp`, `.industry`, `.kgs`, `.operator` and `.株式会社` lose the ICANN badge, and `.bnb`, `.cap`, `.dns`, `.epic`, `.identity`, `.jet`, `.lab`, `.loop`, `.order`, `.path`, `.soft` and `.zzz` have a single applicant left.

### Fixed
- **A maker's trade keeps going after its offer is withdrawn.** Trade messages were read only through the keys of live offers, so a trade under way on an offer that was withdrawn by hand, had expired or had just sold out missed the other side's lock announcement. Every unfinished trade is now read on its offer's key.
- **The Namebase dashboard no longer goes blank** when Namebase lists a domain transfer or an HNS withdrawal without a destination address; the address shows "—".
- **The imported Namebase history loads its rows only when you open the details table,** instead of reading the whole history each time Settings opened.

### CI / tooling
- A coverage pass over the Rust crate, mostly the exchange (lines 95.87% → 98.08%, 4,440 → 4,747 tests); the live regtest suite passed 154 of 154 with it. The production changes in it change no behaviour: the Commit steps take any Tauri runtime so their checks run under a mock app, a trade step's report always carries its step, and shells no unit test can drive (the webview navigation guard, the metered SQLite file callbacks, the startup migration thread, the Nostr TLS setup) are left out of the coverage count.
- A coverage pass over the frontend: the Namebase dashboard, its history import and queries reach 100% of lines, the Wallet page 99%. It found the two Namebase fixes above, and removed a block-details dialog the Wallet page kept although nothing opened it since the names table moved to the Names page.
- The README screenshots' showcase data carries the offer total, which the screenshot build's type check needed.
- CI takes `taiki-e/install-action` 2.90.4 (was 2.90.2).

## [0.8.1] - 2026-11-25

> **Highlights:** an own node that hangs is restarted by itself; the BTC account reads through a flaky network; Homebrew installs on macOS, and the macOS installer shows where to drag the app.

### Added
- **Install on macOS with Homebrew:** `brew install --cask dimazzzz/tap/namehold`. The cask follows each release.

### Changed
- **The macOS installer shows what to do.** The disk image opened on a blank white window with the two icons in a corner; it now shows Namehold, an arrow and Applications, with "Drag Namehold to Applications to install".
- **The ICANN list drops the applications withdrawn since 17 November:** 1,593 applications on 1,133 strings, 225 with more than one applicant (it was 1,605 on 1,134). `.airliquide` loses the ICANN badge, and `.leo` has a single applicant left.
- **User manual:** how to move the menu-bar icon out of macOS's hidden items, where a click on it reaches Namehold only while the window is hidden.

### Fixed
- **An own node that stopped answering is restarted.** When the disk holding its data dropped for a few seconds, hsd could hang while exiting, keeping its process and port for days and answering nothing, and the wallet fell behind. A node Namehold started that has not answered for over ten minutes is now restarted when its network's **Start the node automatically** is on (ended by force if it ignores the stop), and each restart is in the audit log. The status counts the silence from the node's last answer ("has not answered for 20 hours"), and a long-running node is no longer called stuck because one check missed. A node you stopped is never restarted.
- **The BTC account reads through a flaky network.** One refused address dropped a whole Bitcoin source, so a rate limit on mempool.space and one slip on blockstream.info left the card "Not read" although every address had an answer. Sources are now tried per address, and one that refused moves behind the other for the rest of the read. Every connection gives up on an address that does not answer after its share of 10 seconds and tries the host's next one, instead of using up the whole request; the error says why a source failed and wraps inside the card.

## [0.8.0] - 2026-11-17

> **Highlights:** an **Exchange (beta)** where you trade HNS and BTC with other people by atomic swap, with nobody holding your coins and no server to run; the ICANN badge now follows the strings ICANN confirmed on 17 November; and the window opens at once while an update changes the database.

### Added
- **Exchange: trade HNS and BTC with other people (beta).** A new page after Market in the sidebar, marked New.
  - **Order book and offers.** Offers to sell and to buy HNS, priced in sats per HNS. Take one, or publish your own: publishing signs and locks nothing, and Withdraw takes it down.
  - **An offer form that does the sums.** You enter the amount of HNS and the price; the form shows what a trade locks and brings in sats and BTC, the order book's best prices, and the network's limits. A trade outside them is refused before anything is sent, with the amount and the price that would fit. One amount trades whole unless you let the other side take part of it, down to a smallest part.
  - **Atomic swaps.** Both sides get paid, or both get their own coins back. Nobody holds your coins in between: not the relays, not a watchtower, not the project.
  - **One confirmation per trade.** The secure window shows the amounts, the fees, the addresses and the deadlines, and that one confirmation signs every transaction of your side. The background sync then claims and refunds on its own, with the app closed too, and sends only what you signed.
  - **No server needed.** Offers and trade messages travel over public Nostr relays (six by default on mainnet and testnet, editable in Exchange settings); trade messages are encrypted to the other side. A `namehold-relay` that someone you trust runs can be used instead, and it can also be your watchtower, which claims for you while your computer is off ([docs/RELAY.md](docs/RELAY.md)).
  - **Checked, not trusted.** Every Bitcoin lock is proven by proof of work, and every Bitcoin source must report the same block (two public servers by default; a local Bitcoin Core with `-txindex` can be one). The HNS side needs a node on this computer.
  - **The buyer's secret stays on disk only while it may be needed:** the background sync keeps it to reveal, and to reveal again if a reorg undoes the claim, until a day after the trade ends; then it is removed from the database.
  - **A Bitcoin account** made from your recovery phrase (BIP 84, so any Bitcoin wallet restores it): its balance, what is locked in trades, a receive address, and Withdraw BTC.
  - **Notifications** unless deadline notifications are turned off: a trade needs your confirmation, the buyer took the HNS, a trade completed, or its coins came back.
  - **Limits:** 0.0005 to 0.1 BTC a trade on mainnet. A recovery-phrase wallet is needed; with a Ledger or watch-only wallet, or a remote node, every button says why it cannot be used.
  - **A beta:** a banner asks you to trade small amounts first and to report every problem as a GitHub issue, with a button that opens one.
- **Keys:** `4` opens the Exchange, so Activity and Settings move to `5` and `6`.

### Changed
- **The ICANN list holds the strings ICANN confirmed on String Confirmation Day (17 November):** 1,605 applications on 1,134 strings, 226 of them with more than one applicant (it was 1,614 on 1,214 from the Reveal Day export). The 9 applications withdrawn since and the replacement strings an applicant did not keep no longer count: 238 strings lose the ICANN badge and 158 gain it.

### Fixed
- **A node that stopped answering no longer shows as starting forever.** A node Namehold started kept its process and port after the disk holding its data went away, but answered nothing; the app read "Starting mainnet node…" for days and the tray said the node was running. Ten minutes after its start, a node of Namehold's that does not answer now reads "Mainnet node not answering", says how long it has been silent, and offers Stop, so it can be started again; the tray no longer calls it running.
- **The sync total shows how high the chain really is.** While the node synced, the status read "block 355,682 / 355,682": the total was the node's own height, which hsd reports as its header count. The total is now the highest height the node's peers report, and it is left out until a peer is ahead of the node.
- **The window opens while the database is updated.** An update's database changes ran before the window was created, so after updating to 0.7.1 with a large database Namehold showed no window, or a frozen one, for minutes and macOS reported it as not responding. The window now opens at once and shows the update's progress (step, share of the file read, time elapsed); the app appears when it finishes. If the update fails, the window says why and offers Try again.
- **An update stopped halfway no longer blocks the next start.** Each database change was recorded as applied in a separate step after it, so a Namehold quit between the two ran the change again on the next start, and a change that cannot run twice then failed on every start. A change and its record now commit together.

### Security
- The bundled SQLite is updated (`rusqlite` 0.41, `libsqlite3-sys` 0.39.1) for RUSTSEC-2026-0459 (CVE-2026-119375 in SQLite), and `rustix` to 1.1.6 for RUSTSEC-2026-0486 (its xattr functions could mark unwritten bytes as initialized; reached only through the updater's archive handling).

### CI / tooling
- E2E tests run on Ubuntu 26.04, which renamed the WebDriver package they need; under the old name the package cache installed nothing and every E2E run failed.
- A live test shows that a wallet moves from Bob Wallet to Namehold by its recovery phrase alone: the keys, the coins, the names and an unrevealed bid, which Namehold finds and reveals.
- The live exchange tests fund their locks from as many regtest coinbases as it takes, so they pass at any height of the local chain.
- QA cases for the exchange, over a local `namehold-relay` and over local Nostr relays (`scripts/nostr-relay.sh`), so another agent can check every path of a trade on regtest.
- The dependency audit lists three new advisories with the reason each does not reach the app: two in `zip` (only the Windows updater uses it, on a bundle already checked against the signing key, and it neither streams nor decrypts archives) and `chrono` (unmaintained, not a vulnerability). SECURITY.md has the details; moving to tauri 2.12, whose updater uses zip 9, and off chrono come after this release.

## [0.7.1] - 2026-11-06

> **Highlights:** the database no longer grows to 9 GB with a local node (with a large database, the first start after updating can take about a minute before the window appears); wallets can be renamed; LearnHNS Market listings can be renewed; and a mainnet wallet without a passphrase now says so.

### Security
- **A mainnet wallet without a passphrase says so.** The Wallet page warns that anyone with a copy of its files, including an old backup, can take its funds, and links to the steps for moving to a new wallet.

### Fixed
- **The database no longer grows to 9 GB with a local node.** The list of other people's bids covered the whole chain's history. It now keeps recent auctions, about three weeks, and an existing install shrinks when it next starts. With a large database that first start can take about a minute before the window appears. Bids on older auctions come from the explorer. Your own bids aren't affected.
- **One background sync at a time.** Several `namehold-syncd` processes could run side by side, each syncing every wallet; one was found running for two days next to two others. A second one now exits at start, and a stopping daemon no longer removes the record of another one.
- **A pending listing is sent again once its transfer is confirmed.** LearnHNS Market now takes a pending listing only after the transfer into the lock confirms. Namehold read the earlier answer as a final refusal, so the listing stayed off the market's pending list and My listings warned of a refusal until the finalize. It now tries again, with growing pauses.

### Added
- **Renew a listing on LearnHNS Market.** The market no longer takes a new expiry from an upload, so a listing would have dropped off it after a year. From 30 days before then, My listings says until when buyers see it and offers Renew on market. It is signed with the listing's lock key while the wallet is unlocked, with no transaction.
- **Rename a wallet.** Manage wallets… has a Rename button on each wallet, confirmed in the secure window. Only the name changes; keys, addresses and history stay as they are.

### CI / tooling
- Every published release is installed and started on GitHub's Windows and Linux runners: the Windows installer and the `.deb` must install, the app must still run 45 s after starting with an empty home and create its database, and the AppImage goes through the same check as on pull requests.
- A pre-release's notes come from its version's changelog section instead of GitHub's list of pull requests.
- The Rust tests job is named `Rust tests`, without a test count that changed its name, so branch protection can require it; the release gate accepts both names.

## [0.7.0] - 2026-11-04

> **Highlights:** a redesigned app, with one Names page, a page per name and a wallet that opens on your balance; a security audit's fixes, so settings that decide whom the wallet trusts and what you sign are confirmed in the secure window; batch actions and renewals for wallets with hundreds of names; and warnings for look-alike names, unknown explorers and first sends. **Saving a node URL now needs https unless the node is on this computer, the node the app starts now requires an API key, and values saved earlier, except the hsd program, are not re-checked, so look over Settings once after updating. On Windows, set a node API key in Settings before starting a node from the app.**

### Security
- **What you confirm is what is signed.** A send now signs only the coins it reserved when it was built, so a Max send can no longer sweep coins that arrived after you reviewed it, and signing refuses any transaction whose txid is not the one the secure window showed. Change must go to the wallet's own change address, re-derived from its key, for every signer.
- **A mainnet wallet needs a passphrase.** A new mainnet wallet can no longer be created or imported without a passphrase of at least 8 characters: a wallet without one had its recovery phrase encrypted under a key that is part of the public source, so anyone who could read the wallet's files could take its funds. Test-network wallets may still opt out.
- **If your mainnet wallet already has no passphrase.** It still opens as before and this update does not change that. Its recovery phrase is encrypted under a key that is part of the public source, so anyone with a copy of the wallet's files, including an old backup, can take its funds. To protect it, create a new wallet with a passphrase and move your coins and names there; a name's transfer takes about 2 days to finalize. Keep the old wallet until its open bids are revealed and its listings are closed.
- **Wallet files are private to your account (macOS and Linux).** `~/.namehold` is now readable by its owner only and the database file 0600, tightened on an existing install; deleted data is zero-filled, so a deleted wallet's encrypted seed does not stay in the file.
- **Imports read only name lists, exports never follow links.** Importing a watchlist or a name list refuses a symbolic link, a file that is not text or over 8 MiB, and a watchlist file whose rows are not Handshake names, without repeating the row; exports write through the same checks as the bid backup, so a link cannot redirect them onto another file.
- **A cap on the fee rate.** No transaction except a Speed up child, which keeps the node's own limit, is built at more than 1,000 doos per byte (1 HNS per kB), whether the rate comes from Settings, the transaction's own fee field or the node's estimate; Settings and the fee fields say so before you submit.
- **Name actions refused before signing, not after.** A transaction hsd would refuse after you signed it is now refused when it is built: a bid on a name that is not open for bidding, DNS records over Handshake's 512 bytes, a batch listing a name twice, a payment to an address version nodes do not relay, a name transfer to an address this wallet could not finalize to, and an owner action whose name state the node did not fully report.
- **The secure window shows what a name action does.** Every name action lists its names, a transfer its recipient, a finalize where the name goes, a bid its value and how much is locked until reveal (with the warning that an unrevealed bid loses it), all read from the transaction that is signed. A revoke warns that it burns the name and asks you to type the name first.
- **Trust-root settings need your confirmation.** The renderer can no longer change which hsd program runs, which node or explorer is trusted, where a node API key is sent, or whether a send may go to a remote node without a confirmation in the secure window. `update_setting` now accepts only an explicit list of keys.
- **Node and explorer URLs say where they go.** They must use https, or http only for this computer, and may not hide their real host behind a user name or an encoded spelling. The confirmation warns when a new host would receive your node API key.
- **The hsd program is checked before every run.** A stored path is refused if it is not an absolute path to an executable file; on macOS and Linux, one that only its owner can change.
- **Remote sends always need the opt-in.** A send to a node on another machine needs "Allow sending via remote node" even when the chain source says local node, and sending shows as unavailable before you sign.
- **Deleting a wallet asks first.** The secure window confirms a delete, and a wallet with a stored recovery phrase also asks you to type its label.
- **Signing a message shows the message.** The full text appears in the secure window first; messages over 4096 bytes, with invisible characters, or padded with blank space are refused. When a confirmation's details do not fit, Confirm stays disabled until you scroll to the end.
- **A new wallet exists only after you confirm its phrase.** It is saved once you confirm in the reveal window that the phrase is written down; closing that window creates nothing. Pressing Done clears a copied phrase from the clipboard.
- **The signer session has a hard limit.** The timeout is 60 to 3600 seconds, a session ends at most one hour after unlock, and an expired session's key is dropped from memory within a second. The master private key, passphrases, recovery phrases and the vault's working keys are overwritten when no longer needed. Release builds write no core dumps on macOS and Linux.
- **The node the app starts always has an API key.** It is passed through the node's environment. On macOS and Linux, with no key configured or in the `hsd.conf` of a configured data directory, one is generated: it is new at every start and goes only to the node the app started. On Windows, Start node refuses until you set a key in Settings. With no key of yours configured, that node answers 401 to keyless `hsd-cli` and `hsw-cli` and on its wallet API; set your own key to use them. The app refuses to start a node while something else holds its RPC port, the started node listens on 127.0.0.1 only, whatever `hsd.conf` says, and on macOS and Linux its files and logs are owner-only.
- **The webview is more closed.** It can no longer reach loopback ports by request, submit forms, register workers, or navigate away from the app's own pages.
- **Node and explorer clients keep their requests.** They follow no redirects, cap reply sizes, and keep loopback traffic away from proxies.
- **A node has to prove itself.** A send is refused when the node's network cannot be confirmed, and a node still syncing, or with a tip over 12 hours old on main or testnet, no longer changes which of the wallet's coins are spent.
- **A reused pid is not the daemon (macOS and Linux).** A pid in `syncd.pid` that belongs to another program is no longer signalled or taken for the daemon.
- **Shakedex price steps.** A re-signed Finalize & sign never reuses a lock coin that price steps were signed over; it is refused until the next block, and the prompt names the lock coin. Price-step signatures no longer reach the app's main window. A market fee over 5% of the price is never ticked for you and always carries a warning, whatever rate the market publishes.
- **Amounts are read exactly.** HNS amounts in Send, Bid, Lockup, Batch bid, Recover bid and the Namebase withdrawal refuse a 7th decimal, a sign, an exponent or a thousands separator with a message, instead of rounding or misreading them.
- **Batch Bid and Activity tell the truth about a lockup.** Batch Bid no longer says the lockup comes back as change and only the fee is spent: it says the lockup is locked until reveal and an unrevealed bid forfeits it, with the amounts at stake. Activity calls a bid row's value its lockup, and a draft that was not sent, failed or was dropped says nothing has moved. The bid forfeit warning shows the lockup as read and no longer repeats text the amount field refused.
- **The signing key stays away from builds.** Release signing is a separate job that holds the updater key and runs no build, so build scripts and build tools never see the key. The build job has no key and no write token.
- **Releases compile from scratch.** Release builds restore nothing from the Actions cache and use no compiler cache wrapper.
- **Pinned and locked.** Release and CI workflows pin every action to a commit SHA, stop leaving the job token in `.git/config`, build with `--locked`, and install exact versions of cargo tools. The repository now has a `rust-toolchain.toml`.
- **Releases are checked before they are built.** The release workflow refuses a commit that is not on main with green CI and a version already published, and signing waits for the maintainer's approval.
- **Publishing checks what it publishes.** It stops unless every installer is present, every file's signature verifies against the app's key for this version, and the draft matches what was checked. Releases now include `SHA256SUMS`, a signature for every file including the dmg (`latest.json` carries its entries' signatures instead), and a build provenance attestation.
- **A CI check holds the release jobs as written.** It also refuses the updater signing secrets outside the signing step, however they are written.
- **Fewer install scripts.** The test vector generator has a tracked lockfile, and developer harnesses no longer run dependencies' install scripts, except leveldown for the shakedex CLI.
- **`.har` files are ignored by git,** since a capture of a logged-in session holds its cookies.
- **The secret gate runs earlier.** The repository's gate now runs before a commit, a merge commit and a push, and `pnpm lint:secrets` fails in a clone without the hooks.
- **It reads more formats.** It recognises recovery phrases in lists, tables, comments, HTML, joined tokens, JSON objects and base64, hex seeds and keys beside a key word, and private keys of every Handshake network.
- **Nothing slips past in a ref.** A push of a ref to a blob or tree is refused, and tag messages, authors, file names and ref names are scanned.
- **CI scans everything pushed.** A new workflow scans every branch, tag and pull request, including commits whose secret was removed again.

### Fixed
- **A wallet with more than 200 names had no name actions at all.** The capability check was asked for every name in one call, which the backend refuses above 200; names showed their bare phase and every batch button stayed grey. It is now asked in chunks of 100, and polled every five minutes instead of every thirty seconds on wallets with more than 100 names.
- **Batch actions take any number of names.** A selection over 100 names is sent as a series of transactions of up to 100 after one confirmation, with a progress line while each is built and sent; if one fails, the names not yet sent stay selected. Transfer no longer waits for the capability check: the chain's own facts decide, and the batch bar names every selected name that blocks a transfer, with the reason, and drops them in one click. "Select all transferable" picks every name that can move.
- **Max fills in the amount instead of jumping to the review.** Send's Max now puts your whole spendable balance minus the network fee into the amount field and stays on the form, so you can lower it first; Review sends a full sweep (no change) when the amount is left as Max put it, and that amount otherwise. Nothing is built, so nothing is reserved, until Review.
- **Cancelling a send or a batch left its coins reserved.** Review builds the transaction right away (and Max used to), and the draft reserves the coins it spends; Back, Cancel or Escape on the review, or Cancel on a batch or batch-bid confirmation, closed the dialog and kept the draft, so the next Max read "not enough funds" until the draft was discarded by hand in Activity. Leaving the review now discards the draft, unless a broadcast was already tried (then Activity keeps it for the node to settle). Every flow that builds a draft (Send, batches, batch bids, name actions, purchases, locks, Speed up, a listing's finalize) now ends it through one rule, so no flow can forget it again.
- **One capability chunk the node fails to answer no longer costs every name its actions**, and declining a batch's signature no longer leaves an unhandled error behind (the confirmation stays open for a retry). A name in transfer without a countdown from the node no longer reads "Expires in …; then the name leaves this wallet".
- **The batch confirmation showed a fee of ~0.000000 HNS.** It divided the fee by a million twice; it now shows the fee of every transaction in the series.
- **A lost auction could read as a name you own.** When nobody registered the winning bid, the name's newest event was your later, losing reveal, and an explorer read recorded your address as the owner; the node sync then stored the winner's coin but kept your address, so the name showed as Owned with "owner coin not synced locally". The node sync now drops the address when the owner coin changes, and when that address is the only sign of ownership the node is asked whom the owner coin pays: if it pays someone else, the name is not yours and the stale address is cleared. Your losing reveal is then offered for Redeem as usual.
- **A name in transfer says it once, with when Finalize opens.** Its page used to repeat "transfer in progress, finalize after the lockup" four times (status line, timeline, a transfer card and a guided card that fell back to "Renew is the blue button"), without saying when. It now shows one card with the block it was sent at and "Finalize opens in ~47 h", or that the lockup is over; the status line reads "Transferring · finalize opens in …", and the Names table says the same in the row ("finalize in 282 blocks (~47h)"). The Auction card is hidden for a registered name of this wallet (Details has the price), and a locked wallet is a yellow notice, not a red error.
- **Wallet's Your names said "Transfer ready · finalize it" during the transfer lockup.** It now says "Transferring · finalize in ~2 days", and "ready to finalize" only once Finalize is possible, as the Names page and Needs you already did.
- **A long batch no longer stops when it runs out of free coins.** A sent transaction holds its coin until a sync brings its change, so a series could stop partway with "insufficient funds". It now syncs and tries again, and the same refusal says what the coins are waiting for and that one sync frees them, without waiting for a block. A batch builder also refuses a node behind the chain before it builds.
- **A running series shows it is working.** The batch bar shows a spinner, the names being read from your node and the seconds this step has taken. Transfer's blockers appear only when dropping them would leave a transfer to run.
- **Max and coin selection spend a lost bid's redeemed coin.** It was left out, so Max could leave a redeemed bid's HNS behind and a send could report too little.
- **The Node RPC API key field no longer says "stored" when no key is stored.** An empty setting counted as a stored secret.
- **Settings shows Save only after an edit.** With Launch at login on, opening Settings counted as an edit, and so did the toggles that apply themselves (Launch at login, Close to tray, Sync in background). The save bar also moved as you scrolled or changed section; it now stays on the window's bottom edge.
- **A Ledger wallet can send.** It was always reported as locked, so Send stayed disabled behind an Unlock that could only fail. The device signs, so a Ledger is ready whenever the node is.
- **Upgrading no longer starts a second hsd over the running one's data directory.** The app reaches the node the previous build started.
- **Name pages no longer sit on "Loading name info…" with a synced node.** The check for a usable node asked the app-wide node address rather than the active wallet's, so a leftover address sent every name read the slow way.
- **Details shows the market price of a name you bought on the market.** It showed only that name's original auction, often a second price of 0, with nothing about what you paid.
- **A name whose only task is reclaiming your own outbid reveals counts as owned.** The Reveal step no longer shows a disabled Redeem.

### Added
- **A warning on the first send to an address.** The secure window says when this wallet has never sent to the address, so a pasted or look-alike address gets a second look. Its own addresses and addresses already paid get none.
- **A note on names written with look-alike letters.** A name such as `.аpple`, with a Cyrillic `а`, says what it reads like and that it is a different name, on its page, in Names lookup and on a Market listing. A name holding invisible characters says so too. It covers the common Cyrillic, Greek and Armenian look-alikes, so no note does not prove a name is safe.
- **A warning for an explorer the app does not know.** Saving an explorer URL other than the known ones adds a warning to the confirmation, since an explorer sees your addresses and what it answers is shown when your node cannot answer. Look-alike hosts get it too. You can still save it, to run your own.
- **Renew all from Needs you.** When two or more names on the Wallet page can be renewed now, Renew all renews them in one confirmation, as a series of up to 100 names each.
- **Renew all on a renewal reminder (macOS and Linux).** Its button opens Namehold and the same confirmation; nothing is signed from the notification.
- **Every row on the Names page has a ⋯ menu**, not only watched names. It holds what the name allows right now: Renew, Reveal, Redeem and Finalize run for that name alone, with the same confirmation as a batch and without touching your selection; Transfer or sell…, Edit DNS records, Sign message and Cancel transfer… open the name's page where they live; a watched name also gets Edit tags. Revoke stays on the name's page only.
- **A watchlist star on every Names row**, in its own column: one click watches the name, another removes it. It used to be a menu entry on watched names only.
- **ICANN collision flag.** A name that someone has also applied for as a new gTLD in ICANN's 2026 round (1,614 applications on 1,203 strings as of 3 November 2026) carries a yellow ICANN badge on the Names page and in the header of its own page; the badge's tooltip gives the applicant count and whether the string is in contention. Details opens with an "ICANN 2026 round" row naming the applicants, each a link to the application on ICANN's site, and the date of the list; it shows even for a watched name nobody has opened on-chain. The Filters popover gets an "ICANN 2026 round" switch, kept in the URL as `icann=collision`. The list of strings ships with the app, refreshed by `just icann-strings`; the app never contacts ICANN. An applicant who switched to a replacement string counts only under the string they ended on.

### Changed
- **Renewal reminders come as one notification per wallet.** Names coming due together used to send one notification each; now one says how many, which comes first and names the first three. A single name reads as before.

**A redesigned app**
- **Wallet opens on your balance.** Send and Receive sit right under it, and the reveal, won, lost and expiring banners become one **Needs you** list sorted by urgency. Receiving moves into a dialog with the QR code at once, Copy address, New address, all addresses and the xpub. Your names shows the five most urgent, Recent activity the five newest, and `Q` opens Receive.
- **One Names page.** Owned names, auctions and the watchlist were three pages; `/names` holds them in one table, one row per name, with a lookup and the chips All, Needs you, In auction, Owned and Watching. Sort by a column header, narrow with the Filters popover (expiry, length, kind of name, tags), and everything stays in the URL. The counts equal the rows they open. A click on a row opens the name. Purchases are listed with your names and open the Market. Batch bid, Import CSV and Export CSV sit in the page's header, and a watch-only wallet sees no checkboxes.
- **Every name has its own page,** at `/names/<name>`, in place of the name dialog: one status line with approximate dates, a timeline, one main action, and tabs for Overview, DNS records, Transfer & sell, and Sign message. Details shows short amounts with the exact value in a tooltip, a high bid only once it is known, and "nothing — no second bid" instead of a price of 0. The page stays open after a broadcast, and an unsigned draft is discarded when you leave it.
- **Activity is three lists:** To finish (drafts to sign, send, retry or discard), Waiting for a block (with Speed up on the row, and how long ago it was sent) and History. Search and filters apply to all three. A click on a History row shows its date, exact amount, fee, block and txid. Amounts in lists are short, with the exact value on hover, and spends are no longer red.
- **A simpler frame.** A wallet switcher and the signer lock in the sidebar, five navigation items with counts, and one readiness pill that says whether this wallet can send, with the node's controls in its popover. Testnet, regtest and simnet each have their own colour and a strip across the top, so a test wallet no longer looks like mainnet. Re-sync asks first wherever it is offered, Manage wallets shows each wallet's id with Copy, and icons replace emoji and text glyphs across the app.
- **Settings has six sections** (Connections, Node & tray, Notifications, Backup & import, Updates, Advanced), kept in the URL. When Save is blocked, the bar names the error, a red dot marks its section and Show opens it. Importing your Namebase history moves here from the sidebar, and pages use the full width of the window.
- Unlock is a secondary button with an icon, Sync explains itself in a tooltip, and a name still opening reads "Opening" everywhere.

**On the Names page**
- **The Names batch bar shows its actions only once a name is selected.** With nothing selected it keeps just "Select all N transferable" and the progress of a running action.
- **Transfer Selected asks for the recipient after it is pressed.** It is enabled as soon as the selected names can move and opens a dialog for the address (checked against the wallet's network) with Review, instead of waiting, greyed out, for an address typed in a field before it.

### Removed
- **The Auctions, Watchlist and Move from Namebase pages and the name dialog.** Their work moved to Names, a name's page and Settings › Backup & import; old links go to the new place. The digit hotkeys now run 1 to 5, `/`, `B` and `J`/`K`/`Enter` act on the Names page, and the `A` and `E` watchlist keys are gone.

### CI / tooling
- README screenshots show the redesigned app: Wallet, Names, a name's page, the Market, My listings, Activity and Settings, with the showcase wallet's own history and node. `just screenshots` regenerates them.
- Actions updated by Dependabot, and the tests of testnet's real RPC port run one at a time under nextest.
- Take `async-executor` 1.14.1, since 1.14.0 was yanked. RUSTSEC-2026-0429 (`zip` aborts the process on a crafted symlink entry) is suppressed with the other `zip` advisories: `tauri-plugin-updater` pins `zip` 4.6.1, and extraction runs only on Windows, on a bundle whose signature is already verified. See `SECURITY.md`.
- A pull request's type label comes from the commit type its title starts with.

## [0.6.1] - 2026-10-25

> **Highlights:** wallets on different networks each get their own node, started when you switch to them; the Linux AppImage runs background sync and starts for every user of the machine; and fixes to Speed up in Activity, finalize reminders and testnet nodes.

### Added
- **A node per network, started for the wallet you switch to.** Wallets on different networks no longer share one hsd: switching to a mainnet wallet starts the mainnet node (when it uses a local node and its network starts on its own) and leaves your regtest node running, so switching back is instant. Full or SPV and "Start the node automatically" are now chosen per network, shown for the active wallet's network in Settings; networks you never set keep your current choice. Start and Stop, in Settings, the status bar and the menu-bar icon, name the network they act on, and the status shows "Starting mainnet node…" while it comes up. A node you run yourself is used but never stopped by Namehold, and its Stop is disabled with the reason. With background sync on, quitting leaves every node Namehold started running for the daemon; with it off, quitting stops them all, on macOS and Linux including one left from an earlier session (on Windows a node left running is not recognised after a restart, so it is used but not stopped).

### Fixed

**Linux**
- **AppImage: background sync runs, and the app starts for any user.** The 0.6.0 AppImage shipped the background sync daemon (`namehold-syncd`) without its executable bit, so background sync and the finalize reminders with the app closed could not run from it, and its launcher could be started only by the user who mounted the image, so it failed under firejail and in the AppImage catalog's test ("AppRun.wrapped: Permission denied"). Both files are now executable by everyone. Every build of the AppImage, on each change to its packaging and before each release, is now checked by starting its daemon and the app as another user. The `.deb`, `.rpm`, macOS and Windows builds were not affected.
- **The app starts for a second user of the same machine.** The tray icon's file went to the shared `/tmp/tray-icon` when a session has no `XDG_RUNTIME_DIR`, which the first user to run Namehold created, so for anyone else the app stopped at start with "tray icon error: Permission denied". Each user's icon now goes to their own cache directory.

**Nodes**
- **Switching between wallets of different networks no longer sends one to the other's node.** A wallet using a local node, with no node address of its own, now always reaches its own network's node (mainnet 12037, regtest 14037, testnet 13037, simnet 15037) instead of the address the node started last left in Settings, and starting a node no longer rewrites that address. A node address you set by hand, such as another machine on your network or a custom port, is kept as before.
- **A local testnet node is no longer refused as being on the wrong network.** hsd names testnet `test` in its chain info, and Namehold only knew the spelling `testnet`, so starting or adopting a testnet node failed with "node network mismatch: active profile is testnet, but the node on this port reports chain test".
- **A name the node describes in a shape the app cannot read is no longer shown as available.** When the node answered for a name with on-chain state the app could not parse, the name page treated it as never opened and offered to open an auction. The app now asks the explorer instead, as it does when the node cannot answer.

**Activity, reminders and listings**
- **A Speed up stays a Speed up in Activity once the node reports it.** The child transaction of a Speed up read "Send" as soon as its row came from the node (sent or confirmed), and showed a disabled Speed up button of its own. It now reads Speed up, linked to the transaction it speeds up, with no button. Purchases sped up showed the same.
- **A "Ready to finalize" reminder comes once, not again after a restart.** A purchase, listing or cancel whose lockup a sync briefly saw as still running (as can happen while the app syncs on launch) lost its "already reminded" mark, and the next check sent the same reminder a second time. The mark now stays until the FINALIZE is sent; a FINALIZE that fails or is dropped still reminds again, and a listing still reminds once a day. The background daemon also writes a log at `~/.namehold/syncd.log` (each sync, each reminder sent, a listing going back to Locking, errors), kept under 2 MB.
- **My listings says "Sold at a price set on another device" for a listing sold from another device before this one listed it.** A listing that another device with your recovery phrase finalized and sold, while this device still had it waiting for the lock, carried no price here, and the line was left out. It now shows whenever the wallet's coin in the sale names none of this device's prices, including when this device has none.

### CI / tooling
- Take `zod` `4.6.7` to clear GHSA-mrhx-c7xc-m3w5 (memory exhaustion validating a large array), which failed the `pnpm audit --prod` gate; no 3.x release is patched. The app parses nothing with zod at run time (its schemas give types and tests only), and the schemas needed no change.
- The Linux AppImage is built and checked on every pull request that touches its packaging or the daemon (`appimage.yml`, `scripts/check-appimage.sh`): file modes, the daemon run as another user, and the app started as another user under a virtual display. The release build runs the same check before a release is published.
- A coverage pass over the Rust crate (lines 97.1% → 98.4%), with tests that keep off the developer's real keychain and `~/.hsd`, and a live test that runs a real regtest and testnet hsd side by side (`HNS_IT_SPAWN_HSD=1`, run locally like the rest of the live suite).

## [0.6.0] - 2026-10-23

> **Highlights:** buy and sell Handshake names through Shakedex, speed up a stuck transaction, connect to a remote node or SPV from the first screen, place several bids on one name, and a long round of fixes to bids, reveals, redeems, transfers and fees.

### Added

**Shakedex: buy names**
- **Market** (sidebar, after Auctions; hotkey `4`): LearnHNS Market listings and the listings you import (file, pasted JSON or a market.learnhns.com link) in one list, each verified against your own node before you can buy. Search, filter (fixed price, price drops) and sort, with a panel for the selected listing: price or price schedule, what your node checked, and the full breakdown (price, LearnHNS fee, network fee, total) before Buy.
- The price is checked again just before sending; if it changed, nothing is sent. Names that would expire before a purchase can be finalized cannot be bought, and ones close to it are marked "Expires soon".
- **Your purchases** card shows each name bought and not yet finalized, how far its transfer lockup is, and Finalize when it is over. Owned Names follows the purchase too (Unconfirmed purchase → Awaiting finalize → Ready to finalize), and you get a notification when a name is ready. A purchase that ends without the name reads "Lost" with the reason and whether anything was paid.
- On mainnet, buying and selling stay behind the "Allow buying and selling names on mainnet through Shakedex (experimental)" setting; the Market offers to turn it on. Buying and selling need a recovery-phrase wallet and a node that can send. Keyboard: `/` search, `i` import, `j`/`k` move, `Enter` acts.

**Shakedex: sell names**
- **Sell** (in a name's actions): lock the name as a Buy Now or a reverse auction, optionally published on LearnHNS Market, then set the price or schedule at Finalize & sign. The dialog says what locking costs (no DNS changes or renewals while listed) and warns about a name that expires soon.
- **My listings** shows every listing with its state, market status and current price, and only the actions its state allows: Lower price, Cancel listing and Finalize home, Export listing file, Publish later. Each sync, in the app and in the background daemon, follows the listing on chain through Listed, Sale pending, Sold, Cancelled or Expired, keeps the LearnHNS copy at the current price, and reminds you when a step is ready.
- **Restoring a wallet finds its listings.** The first sync after a restore finds the names still in this wallet's Shakedex lock (needs a node with `--index-tx` and `--index-address`); later searches run only when you press Find my locks. Restore a lock by name and importing a saved listing file cover the rest.
- **Two devices, one listing.** A listing managed from another device of the same recovery phrase is marked "Managed from another device"; this device stops overwriting the market copy and offers Manage from this device to take it over.
- **Expiry warning.** My listings says when buyers will stop seeing a listing because its name nears expiry, and how to renew it.
- Finalize reminders now come from the background daemon, so they arrive with the app closed, and never twice.

**Wallet**
- **Speed up** a sent, unconfirmed transaction or purchase that pays too little: a child transaction spends its change and pays enough for both to reach the rate you choose (hsd has no replace-by-fee). The confirmation shows the rates and fees, and when Speed up is not possible the button says why.
- **Several bids on one name**, each with its own value and lockup; your own bids are highlighted in the bids panel, and Reveal and Redeem take all of them in one transaction.
- **Transfer several names at once:** select owned names and send them to one recipient in a single transaction.
- **Choose how to connect on first run:** pick the network, then a local full node, a remote node (Test connection checks it is reachable, synced and on that network) or SPV. Settings offers the same choices, plus "Allow sending via remote node" (off by default). Your keys never leave the device.

### Fixed

**Linux**
- The AppImage now has a working `.DirIcon` and desktop entry (category and description included), so AppImage installers and the AppImage catalog can read it.

**Balances and nodes**
- A node without the address index no longer shows the wallet as empty (balance 0, sends failing); the wallet says what the node is missing.
- Restored, imported and watch-only wallets now find coins past their first 20 addresses; the address gap limit is 1 to 1000.
- Freshly mined coins are shown as not yet spendable, with the blocks left, and are never picked for a send.
- A reclaimed bid lockup counts as spendable again.
- A testnet or regtest wallet never reads a mainnet node or explorer, and a node on another network is refused for syncing and sending, not only reads. Each wallet profile uses its own node settings.
- Starting a local node on testnet or regtest connects to the right port; a syncing node no longer looks stuck at 99.9%.
- Start hsd and Re-sync chain refuse to run without a known network instead of falling back to mainnet.

**Sending and fees**
- Fees are charged on virtual size: transactions paid up to twice the rate you chose.
- A send the node did not accept says "Not sent" instead of "sent"; a send marked dropped that is mined after all becomes confirmed; a mined send is no longer reported as not sent on a node without a transaction index. A proxy error or a wrong API key no longer fails a broadcast.
- A transaction too large to confirm is refused before signing, and a renewal, finalize or redeem the network would refuse is refused with the reason.
- A sent, dropped or failed send is never signed or sent again.
- SPV never broadcasts, and a remote node sends only with "Allow sending via remote node" on; both are enforced where the transaction is sent, not only in the UI.
- The secure confirmation window refuses a transaction whose summary it cannot read.
- The batch confirmation shows the amount it moves, and every confirmation counts all outputs of a name action.

**Bids, reveals and redeems**
- The bids panel no longer reads "No bids yet" for a name that has bids; bids from a name's earlier auction no longer mix into the current one, and a bid you just placed shows while it waits for a block.
- Lost lockups are named with their amount: an unrevealed bid reads "Lost — Not Revealed", and a lockup stranded in an auction nobody revealed in is shown instead of disappearing.
- A closed auction no longer reads "Owned" for a name that is not yours; without a node that can tell, it says to sync.
- Redeem works on a revoked name, is not offered in the last block before expiry, takes only the current auction's reveals, and is not offered for a reveal that won.
- A name whose auction lapsed can be opened again.

**Names and transfers**
- A freshly registered name can be updated, transferred and renewed again.
- REGISTER, RENEW and FINALIZE are no longer rejected by the node.
- Finalize waits out the transfer lockup; Renew and DNS updates no longer cancel a pending transfer by accident, and Cancel transfer needs a transfer to cancel.
- Update, Transfer, Renew, Revoke and Sign message need the name to be registered.
- A transaction of yours waiting for a block is shown as such ("waiting for a block"), and broadcasting your own register or transfer no longer reads as losing the name.
- Registering says DNS records are optional; renewal countdowns (claimed names included) and the expiring-soon warning are right on every network.

**App**
- A new wallet no longer inherits another wallet's unlocked signer.
- The xpub import asks for an xpub, not a recovery phrase.
- Export bid backup saves the file (readable by you only).
- A sync taken over by another process stops and says so.
- Move from Namebase explains that Namebase has shut down; importing your exported history still works.
- One name dialog instead of two; it shows only the sections the name's stage allows, disabled actions say why, and the bid form appears once.
- A setting stored out of range no longer blocks Save without saying why.
- Activity shows the name and the real amount for every name action; explorer links appear only where the explorer indexes the network.

### Changed
- Market sits right after Auctions in the sidebar, so Watchlist, Move from Namebase and Settings move to hotkeys `5`–`7`.
- Hover hints are the app's own tooltips, visible on disabled buttons too.
- Secondary buttons are white with a border, so each page has one filled main action.

### Removed
- The paid name swap: it could not be atomic. Offers recorded earlier are listed read-only under Activity › Paid swap offers, and the README and manual no longer describe it.
- The file-system plugin, which nothing used any more.

### CI / tooling
- README screenshots are generated by `just screenshots` from the app's browser mock with a showcase wallet, at every release.
- Lints for native `title` attributes and snake_case command arguments, and a test that keeps the file-system plugin out.
- Dependency updates for RUSTSEC-2026-0382, -0383 and -0386 (rustls-webpki, webpki-root-certs, tokio) and the yanked clipboard-win 5.4.1.
- `pnpm version:set` keeps the config files' formatting and bumps `e2e/package.json` with the app.

## [0.5.0] - 2026-08-20

> **Highlights:** Hardware wallet support (Ledger Nano S/S Plus/X), keyboard-first navigation with command palette, receive-address list, fee-rate control, and batch-bid operations.

### Added
- **Hardware wallet support — Ledger Nano S / S Plus / X** — connect a Ledger device and let it sign every transaction. Private keys never leave the device; you confirm each send, bid, or covenant action on-screen. Requires the official [`ledger-app-hns`](https://github.com/handshake-org/ledger-app-hns) firmware. Backend: new `providers/ledger/` module with APDU protocol, HID transport, multi-step signing, and device identity verification. Frontend: hardware wallet profile type in AddWalletForm, secure-window confirmation flow, and error mapping for disconnect/timeout scenarios. Database migration `026_ledger_hardware_profiles.sql`. See [docs/LEDGER.md](docs/LEDGER.md) for the full spec.
- **Fee-rate control** — a global default fee rate in Settings > Advanced (`fee_rate_doos_per_kvb` setting, in doos per 1000 vbytes) plus a per-transaction override widget (`FeeRateOverride`) shown in every transaction flow: Send, Batch Renew/Reveal/Redeem/Finalize, single Bid (Name Actions modal), and Batch Bid. The override is a collapsible "Advanced" disclosure with validation, min-value clamping (1000 doos/kvB = 1 sat/byte), and inline help. The Rust backend's `resolve_fee_rate` now reads the setting before falling through to `estimatesmartfee` or the relay-floor default. New shared library: `src/lib/feeRate.ts` (parseDoosPerKvb, doosPerKvbToSatsPerByte, parseFeeRateArg).
- **Batch bid operations** — select multiple names on the Auctions page and open a batch-bid modal showing the count and estimated total fee with a collapsible name list before signing + broadcasting. Reduces friction for bidding on many names at once.
- **Receive address list.** A "View all addresses" disclosure in the Receive card expands a scrollable list of every derived receive-branch address. Each row shows the derivation index, truncated address (with full-address tooltip), a used/fresh badge, the first-seen date, a copy-to-clipboard button, a QR-code toggle, and a mainnet explorer link. A "Generate new address" button at the bottom allocates the next unused receive index. Backend: new `list_receive_addresses` + `reveal_next_receive_address` Tauri commands. The "used" predicate (UTXO OR bid_commitment) is defined once (`derivation::ADDRESS_USED_PREDICATE`) and shared between address allocation and the list query.
- **Keyboard-first navigation.** A cheatsheet overlay (Shift+?) documents every binding, and every panel now has route-scoped shortcuts so common flows never need the mouse:
  - **Command palette** (⌘K / Ctrl+K) — fuzzy-searchable list of the navigation targets and view actions available on the current page. Type to filter, ↑/↓ to move, Enter to run, Esc to close. Write-only actions (Send, Batch Bid) are hidden on read-only wallets so you can't open a dead-end flow.
  - **Wallet (`/`)** — `s` open Send, `r` refresh (Sync), `u` toggle lock/unlock, `q` toggle the receive QR, `/` focus the name filter, and `j`/`k` + `Enter` to walk the Owned Names list and open the selected row's Name Actions modal without touching the mouse.
  - **Auctions (`/auctions`)** — `/` focus the lookup input, `b` open the Batch Bid modal.
  - **Activity (`/activity`)** — `/` focus the search input.
  - **Watchlist (`/watchlist`)** — `a` focus the add-name input, `e` export CSV.
  All action keys are suppressed while an input is focused or a modal is open (the palette itself layers above dialogs), so shortcuts never hijack typing. The cheatsheet groups bindings by category and filters action/list keys down to the ones that actually work on the current page, keeping the reference honest.
- **DEV: Simulate update flow** — a dev-only "Simulate update available" panel in Settings (gated behind `import.meta.env.DEV && isTauri()`) seeds the shared `useAppUpdate` store from the latest GitHub release (or a synthetic bumped version when offline) so the banner + Settings card show the "available" notice without auto-installing. Clicking "Install now" then runs a fake download loop (10 ticks × 120 ms → installed) via a `simulated` flag on the store, so the full update UX can be exercised without a real signed release. New Rust command: `fetch_latest_release_meta` (debug-gated).

### Fixed
- **Sync no longer wipes balances when the node is unreachable.** If every per-address coin query errors (node missing `--index-address`, or simply offline mid-sync), `sync_node_step` now bails early instead of marking all tracked UTXOs as spent — preventing a false "everything spent" balance wipe and cached-name loss on transient node failures.
- **"Launch at login" no longer starts the wrong build.** If you'd ever enabled launch-at-login from a development build, macOS would keep starting that stale dev binary at login instead of the installed Namehold app — showing a blank window and the wrong Dock icon. Autostart is now registered only in release builds, and the "Launch at login" toggle is disabled in dev builds, so a development session can no longer hijack your login item. (If you hit this, delete `~/Library/LaunchAgents/Namehold.plist`, then re-toggle "Launch at login" from the installed app to re-register it correctly.)
- **Activity page degrades gracefully without an address index.** `read_action_history` now swallows per-address history failures and shows an empty "No activity yet" state instead of surfacing an error toast when the local hsd node lacks `--index-tx` / `--index-address`.
- **Inline draft actions in Activity table.** Draft rows (unsigned, failed, signed-but-unbroadcast) now show contextual "Sign & broadcast" / "Broadcast" / "Retry" and "Discard" buttons directly in the row, so you can act on pending drafts without navigating away. The Txid cell no longer renders a disabled button when there's no txid — it shows a plain dash instead.
- **`S` (and other write-gated) keyboard shortcuts now explain themselves.** Pressing `S` on the Wallet page to open Send used to do nothing at all when the wallet couldn't send yet (read-only wallet, locked signer, or coins not synced) — no modal, no message. It now surfaces the same guidance the disabled Send button shows (e.g. "Unlock your wallet to sign transactions.") as a toast, so the key never silently no-ops.
- **Actions column stays single-line.** The new Actions cell uses `whitespace-nowrap` so buttons never wrap to a second line.

### CI / tooling
- **Fix flaky apt-get update timeout in CI.** The `Refresh apt package index` step was hard-failing when `apt-get update` timed out on a throttled Ubuntu mirror (observed on run 32273872139: rust-lint hit the 90s cap on all 3 retries while rust-test fetched the same 11 MB index in 54s on a healthier mirror). Made the step best-effort (no `exit 1`) so a slow mirror can't flake the job on the common cache-hit path. Per-attempt timeout raised 90s → 120s. Applied to both CI and release workflows.
- **Add libudev-dev to CI for hidapi crate.** The `hidapi` crate (required for Ledger HID transport) needs `libudev` system headers to compile on Linux. Added `libudev-dev` to the apt install step in both rust-lint and rust-test jobs, with cache version bump to invalidate stale cached packages.
- **Add PR auto-labeler workflow** (actions/labeler v7). New `.github/workflows/labeler.yml` + `.github/labeler.yml` ruleset automatically labels PRs by path patterns (rust, frontend, ci, docs, tests, etc.) so reviewers can filter and triage at a glance. Uses actions/labeler v7 (Node.js 24 native, no deprecation warnings on GitHub-hosted runners).
- **Ledger device simulator for testing.** A `mock-ledger` Cargo feature plus the `NAMEHOLD_LEDGER_SIM` env var swap in an in-process simulated HID transport (`src-tauri/src/providers/ledger/simulated_hid.rs`) that scripts reject, timeout, wrong-app, and disconnect scenarios — so Ledger error paths can be exercised in CI and locally without physical hardware.
- **Comprehensive test coverage improvements (PR #50).** Improved test coverage for v0.5.0 across both stacks: (1) **RPC trait injection** — introduced an `async_trait` `NodeRpc` trait as an injection seam, letting us test soft-degrade paths, error branches, and phase-dependent decisions with plain in-memory mocks instead of requiring a live hsd node or HTTP mock server. (2) **Draft-command extraction** — extracted all 9 `build_*_draft` Tauri commands into pure sync `_inner` functions testable without a Tauri runtime, each taking `&Connection` + pre-fetched inputs. This makes the core transaction-building logic directly testable with an in-memory SQLite DB — sub-millisecond per test. (3) **Test suite expansion** — 54 direct unit tests for the 9 draft commands, 78 additional pure-logic and mock-based tests for name-action capabilities, fee-rate, and context helpers, plus 5 new frontend test suites (Watchlist, WalletView action-bus, Settings fee-rate, AuctionsView batch-bid, error_tests wire-up). Total: **1405 Rust tests** (up from 1288) + **745 frontend tests** across 73 files, with **81.28% line coverage** on the Rust backend.

## [0.4.1] - 2026-08-11

A polish release focused on the tray, the auto-updater, and getting
launch-at-login working on macOS.

### Added
- **Cleaner menu-bar mode on macOS.** Close Namehold to the tray and the
  Dock icon disappears — you get a proper menu-bar-only experience while
  the app keeps running in the background. Bring the window back and the
  Dock icon returns. Clicking the Dock icon (or picking Namehold from the
  app switcher) now reliably reopens the window, and Cmd+Tab still works
  the whole time.
- **First-time "still running" hint.** The first time you close Namehold
  to the tray, a native notification lets you know the app is still alive
  in the menu bar and how to get it back. Shown once, then never again.

### Fixed
- **Tray now shows the right node status.** If hsd was already running
  when Namehold launched — say, a previous background-sync session left
  it up, or you started it yourself — the tray used to be stuck on
  "Node: Stopped / Start Node" even though the node was clearly working.
  Clicking "Start Node" would then try to launch a duplicate. The tray
  now watches the node's actual health and stays in sync with reality,
  even when the main window is closed.
- **"Launch at login" actually works now.** Toggling it in Settings used
  to fail with a permissions error. Fixed — the app will now correctly
  start with your Mac / Windows / Linux session when you enable it.
- **Nicer update flow.** The "What's new?" link in Settings now opens the
  same release-notes modal as the top banner (instead of dumping the
  notes inline). Links inside release notes — including relative ones
  like `docs/RECOVER_LOST_BIDS.md` — open in your browser correctly.
  Every button, link, and close-icon in the update flow shows a pointer
  cursor. And once an update is installed, "Restart now" can no longer
  be dismissed away by accident — restart is the only thing left to do.

### Under the hood
- Faster release builds in CI, and fixes to the macOS universal build
  and Windows installer so every release actually makes it out the door.
- Windows build fix for a type-comparison error that was breaking CI.

## [0.4.0] - 2026-08-07

### Added
- **System tray / menu-bar presence** — Namehold now lives in the system tray
  so it keeps running (local hsd node + background sync daemon alive) when the
  main window is closed. The tray menu offers **Open Namehold**, a live node
  status label with a **Start/Stop node** toggle, a **Sync in background**
  checkbox, and **Quit**. A new **System Tray** section in Settings adds two
  toggles: **Close to tray** (default ON — closing the window hides it instead
  of quitting; click the tray icon or use Open to restore) and **Launch at
  login** (registers the app to auto-start, via `tauri-plugin-autostart`:
  LaunchAgent on macOS, Run key on Windows, `.desktop` on Linux). The tray
  icon reflects node state with three variants (normal / syncing / stopped),
  rendered as a macOS template image so it adapts to light/dark menu bars. A
  3-second reconciliation ticker keeps the tray in sync with changes made
  outside it (frontend actions, hsd autostart, sync transitions). New Tauri
  commands: `is_close_to_tray_enabled`, `set_close_to_tray_enabled`. New
  settings keys: `close_to_tray`, `launch_at_login`.

- **Recover lost bids from any hsd wallet** — if you reinstall, seed-restore,
  or import a bid from another hsd-compatible wallet, Namehold can recover the
  bid value without you remembering the exact amount. The Name Actions modal
  shows a **Recover bid** panel during the REVEAL phase with two options:
  enter the amount if you remember it, or click **Auto-recover (brute-force)**
  to sweep candidate values. Recovery uses only the account xpub (public) —
  never needs your passphrase — and works because the nonce derivation is the
  hsd standard, not Namehold-specific. Typical bids under 100 HNS recover in
  seconds. See [docs/RECOVER_LOST_BIDS.md](docs/RECOVER_LOST_BIDS.md) for the
  full guide.

- **Background HSD Sync Daemon** — a separate Rust binary (`namehold-syncd`) that
  syncs wallet profiles (UTXOs, name states, transactions) from the local hsd node
  every 60 seconds, even when the app is closed. Controlled by a Settings checkbox
  **"Sync in background"** (default ON). When enabled, hsd stays running after app
  exit; the next launch adopts it. A cross-process DB lock table (`sync_locks`)
  coordinates the app's manual Sync and the daemon via heartbeats (10s) and
  stale-lock takeover (30s) to prevent concurrent writes. Crash recovery: the app
  respawns the daemon on startup if the toggle is ON and the daemon is dead.
  Bundled as a Tauri sidecar (externalBin).
- **New DB migration `021_sync_locks.sql`** — creates the `sync_locks` table for
  cross-process sync coordination.
- **SPV (Simplified Payment Verification) mode** — an opt-in lightweight alternative
  to the full node mode. SPV downloads only block headers (~几十MB vs ~15GB),
  enabling fast first launch and minimal disk usage. Balance and name data come from
  the explorer; sending is blocked in SPV mode (read-only). Controlled via a
  **"Node mode"** dropdown in Settings → Connections (default: Full node).
- **Explorer failover** — all explorer HTTP requests now support automatic failover
  to a configurable fallback URL. Configured via "Explorer fallback URL" in Settings.
- **SPV UI indicators** — StatusStrip shows "Explorer (SPV)" when in SPV mode to
  explain why reads come from the explorer.
- **SPV-aware write capability** — SPV mode shows a clear "SPV mode cannot send
  transactions" message instead of the generic "node not address-indexed" error.
- **TLD Management P1 — Batch operations** — renew, reveal, redeem, or finalize
  multiple names in one transaction. Multi-select checkboxes on the Owned Names
  table with a batch action bar ("Renew Selected" / "Reveal Selected" /
  "Redeem Selected" / "Finalize Selected"). Each action opens a
  `BatchConfirmModal` showing the count and estimated fee with a collapsible
  name list before signing + broadcasting.
- **TLD Management P2 — Watchlist** — track names you don't own for monitoring.
  New "Watchlist" page in the sidebar with add/remove, tags (comma-separated),
  bulk state fetch via `get_watchlist_status`, CSV import/export (`name,tags,
  notes,added_at,state,expiry`), and an "Add to Watchlist" toggle in both
  `NameActionsModal` and `NameInfoModal`. Database migrations
  `022_watchlist.sql` (base table) and `024_watchlist_tags.sql` (adds `tags`
  column).
- **TLD Management P3 — Atomic paid name swaps** — atomic finalize-with-payment
  covenant: the buyer finalizes a TRANSFER and pays the seller in the same
  transaction, so no party can renege after the lockup expires. Buyer side:
  "Buy with payment" button on names in TRANSFER state. Seller side: "Sell
  with payment" flow with saved offer tracking (`023_paid_swap_offers.sql`)
  and a verify-only `claim_paid_transfer` command that inspects the
  broadcast tx before marking an offer paid.

### Changed
- **Removed the Portfolio page and the "Show Portfolio in the sidebar"
  setting.** The hidden `advanced_mode`-gated Portfolio workspace (Inventory,
  Batches, Renewals, DNS tabs) and its `/portfolio` route have been removed
  entirely, along with the `advanced_mode` setting key. The sidebar no longer
  has any advanced-mode gating.

- **MIT LICENSE** — repo now carries an explicit MIT license file.

- **`get_resource` Tauri command** — returns combined name info + DNS resource
  records from the local hsd node with graceful degradation to the explorer for
  name state. Currently backend-only (no frontend consumer after the DNS page
  removal in a later commit).

- **Watchlist v2 — richer columns + background alerts.** The Watchlist table
  now shows three additional columns pulled from the live name info: a
  **Countdown** to the next phase transition (e.g. "Bidding closes in 42
  blocks (~7h)"), the **Highest bid** so far, and **Expires** (days-until-
  expire, colour-graded like the Renewals view). Names owned by the active
  wallet profile get an inline **Owned** badge next to the name. Combined
  with a new opt-in **Watchlist notifications** section in Settings, the
  background sync daemon (`namehold-syncd`) polls each watched name every
  60s, diffs against the last-seen snapshot in a new `watched_name_states`
  cache table, and fires OS notifications on: entry into **BIDDING**, a
  previously CLOSED name becoming **available again**, **bidding-soon** lead
  time (default 144 blocks / ~1 day), and a configurable **global
  highest-bid threshold** crossing (in HNS). Adaptive polling skips names
  whose next transition is > 300 blocks out when the state was refreshed
  within the last 5 minutes. The daemon is the sole notifier — the in-app
  scanner still owns reveal/renewal deadlines for names you've bid on or own,
  so there's no double-fire. Alerts fire even when the Namehold app is closed
  (as long as background sync is enabled). New Tauri command:
  `get_watched_states` (read-only, hydrates the columns without RPC on first
  page open — currently unwired on the frontend; columns hydrate via
  `read_name_info`). New settings keys: `watchlist_notify_enabled`,
  `watchlist_notify_bidding_soon_lead_blocks`,
  `watchlist_notify_highest_bid_threshold_hns`. New DB migration:
  `025_watched_name_states.sql`. New crate: `notify-rust` (cross-platform
  OS notifications, no Tauri AppHandle required).

- **Unified input/button sizing.** `Input` and `Select` now accept an
  `inputSize` prop (`"sm" | "md"`, default `"md"`) that shares the exact
  padding + text-size tokens with `Button`'s `size` prop, so a control and the
  button beside it render at identical heights. All `Button` variants now carry
  a (transparent) 1px border so bordered inputs and borderless buttons line up
  to the pixel. Replaced ad-hoc raw `<input>`/`<select>` elements across the
  Auctions, Activity, Namebase dashboard/import, wallet name filter, DNS
  records editor, and the DataTable search box with the shared `Input`/
  `Select` components. Fixes the visible ~10px height gap between the
  add-name/look-up inputs and their adjacent buttons.

- **Inline node lifecycle actions.** The StatusStrip node pill now opens a
  popover menu with **Start node** / **Stop node** / **Re-sync chain** actions
  (plus an "Open Settings" escape hatch), replacing the old Settings link. The
  WalletView "needs node sync" callout has an inline **Start node** button
  with an "Open Settings" fallback on failure. The update-installed banner
  shows a **Relaunch now** button instead of directing users to Settings.
  New reusable `Popover` component (`src/components/ui/Popover.tsx`).

### Fixed
- **macOS notification sender identity** — OS notifications from the
  background sync daemon (`namehold-syncd`) now attribute to **Namehold**
  instead of "Terminal" / Finder / a generic sender. Because the daemon runs
  unbundled (no Tauri `AppHandle`), it now claims the Namehold bundle ID via a
  `Once`-guarded `ensure_notify_identity()` before emitting; the Tauri app
  pre-empts the same identity before the notification plugin initializes. A
  new **Debug Notifications** panel in Settings (debug builds only) fires each
  notification path on demand for verification, backed by the
  `#[cfg(debug_assertions)]` `simulate_notification` Tauri command.
- **TldInventory bulk Transfer/Finalize** — bulk actions on N selected names
  now actually operate on all N, not just the first. Transfer loops N single
  transactions (per-name recipient safety); Finalize uses the batch draft
  command for a single atomic transaction. (Historical: the Portfolio/
  TldInventory workspace this fixed is removed in this same release.)
- **Layout badge color inversion** — the wallet capability badge now renders
  CAN SEND in green (safe) and READ-ONLY in neutral gray, matching intuitive
  traffic-light semantics (previously CAN SEND was red).
- **Sync UI view jumping** — automatic sync (every 60s) no longer expands the
  full sync status panel. Auto-sync shows "Syncing…" on the button with a
  spinner; the full progress panel only appears for manual Sync.
- **Stale-data banner suppressed when node is live** — the "Couldn't verify
  urgent auction tasks — data may be stale." banner no longer appears during
  transient query hiccups while the node is synced; it only shows when the
  node is actually offline.
- **Unicode/IDN name lookup** — the "Get a TLD" input now accepts Unicode
  characters (e.g. `сбер`, `münchen`) and encodes them to ACE (Punycode) at
  lookup time, instead of silently stripping non-ASCII input. Added `tr46`
  UTS-46 processing library and `src/lib/idnEncode.ts` module.

### Removed
- **Dead migration UI** — `SyncVerification` and `MigrationAssistant`
  components (plus their test) and the `compare_inventory_with_provider`
  backend command have been removed. These were scaffolding for a one-time
  Namebase migration flow that is no longer needed.

### CI / tooling
- **sccache + mold linker + debuginfo thinning** — CI cold-compile speedup
  via distributed compilation caching (`sccache`), the `mold` linker for
  faster linking, and stripped debuginfo in CI builds.
- **Parallel rust-lint + rust-test jobs, nextest adoption** — lint and test
  run concurrently; `cargo-nextest` replaces `cargo test` for per-test
  parallelism and structured output.
- **Fast/full lane split** — PR pushes run a fast lane (subset of tests);
  pushes to `main` run the full suite. Configured via `nextest.toml`.
- **sccache resilience** — graceful degradation when the GHA cache backend
  is unreachable; CI continues uncached rather than failing.
- **Argon2id test-mode cost reduction** — `cfg(test)` drops KDF from 256 MiB
  to 8 MiB, cutting vault-related tests from ~50s to <0.25s each.
- **Per-process temp DB paths** — fixes nextest parallelism flakes where
  concurrent test processes collided on the same SQLite file.

## [0.3.0] - 2026-07-29

### Changed
- **Unified table design** — all tables (Owned Names, Activity, Auctions, Renewals, Batches, DNS records, TLD inventory, Namebase dashboard) now share compact rows, consistent typography, and monospace values. Activity gained a dedicated Block column.
- **Shakeshift explorer** — all explorer links (names, txids, addresses, block heights) now open on Shakeshift (https://shakeshift.com) instead of HNSFans.
- **Release notes from CHANGELOG** — in-app update banner and GitHub releases now show the CHANGELOG entry instead of auto-generated PR titles.

### Added
- **About page** — reachable from the ℹ️ icon next to the version number. Shows logo, version, description, and a link to report issues or request features on GitHub.
- **Branded startup spinner** — animated spinner with app name instead of a blank white screen on launch.
- **Inline "Unlock" buttons** — locked-wallet notices (name actions, send, bid, finalize) now have an Unlock button so you can unlock in place without navigating away.
- **"What's new?" release notes** — the update banner shows a "What's new?" button that opens the release notes in a formatted modal.
- **Unicode-aware name search** — search by the Unicode form (`.münchen`) or the punycode form (`xn--…`) and find the same name.
- **Reveal in-flight UI** — after broadcasting a reveal, the modal shows a pending-confirmation card with txid and explorer link. Auctions rows update automatically without manual refresh.
- **External link opener** — "View on explorer" buttons open the system browser directly.

## [0.2.1] - 2026-07-25

### Changed
- **Always prefer freshest node data** — a background auto-sync now refreshes
  cached data every 60s while the local node is live and synced (kicked on the
  explorer→local edge and on mount if already live), reusing the idempotent
  `start_full_sync` and skipping while a run is in flight. Balance queries are
  no longer sticky: dropped `staleTime: Infinity`/`gcTime: Infinity`/
  `refetchOnMount: false` in favour of a 15s `staleTime` plus a node-gated 20s
  `refetchInterval` (per-profile query keys preserved, no cross-wallet bleed).
  The DNS editor in the Name Actions modal now seeds and enables UPDATE only
  from a guaranteed-fresh on-chain read (`recordsFresh` gate), so a stale base
  can never overwrite the resource.

### Security
- Encrypt the Namebase session cookie at rest under an OS-keyring-held DEK
  (AES-256-GCM). The cookie is stored as a hex-encoded blob in the new
  `namebase_cookie_v1` setting; the plaintext `namebase_cookie` setting is
  blanked on migration and on disconnect (defense in depth). Existing users'
  plaintext cookies are migrated transparently on first read.
- Add `SECURITY.md` at the repo root documenting the full threat model, per
  attack-surface mitigations, residual risks (honest disclosure), the
  lower-risk manual-transfer alternative, and a reference table mapping each
  concern to the enforcing code + tests.
- Redact sensitive settings (`namebase_cookie`, `node_rpc_api_key`,
  `hsd_api_key`) from `get_settings`; the renderer now sees only
  `__has_<key>` presence markers, never the raw value.
- Enforce a host allowlist on the Namebase API base URL, require HTTPS for
  the real Namebase host (no cleartext), and treat the `namebase_base_url`
  setting as a debug-only test seam — it is ignored in release builds.
- Deny renderer writes to security-critical settings (`namebase_base_url`,
  `namebase_cookie`) via `update_setting`.
- Require explicit user confirmation in the Rust-owned secure window before
  signing any draft (`sign_tx_draft`). The confirmation window shows the
  action, recipient, amount, fee, txid, and any warnings so a compromised
  main webview cannot swap details silently.
- Redact sensitive values in `audit_log`; `get_audit_log` also re-redacts
  legacy plaintext rows on read (defense in depth).
- Refuse to send an RPC api-key over plaintext HTTP to a non-loopback host;
  `NodeRpcClient::new` blanks the key defensively when misused.
- Ship a restrictive Content Security Policy for the Tauri webviews.

### CI / tooling
- Add a CI dependency-audit gate that runs `cargo audit --deny warnings` and
  `pnpm audit --audit-level moderate --prod` on every PR, surfacing
  newly-disclosed advisories in the dependency graph.
- Suppress reviewed, not-applicable/unavoidable advisories with justification:
  frontend via `auditConfig.ignoreGhsas` in `pnpm-workspace.yaml`, backend via
  `[advisories] ignore` in `src-tauri/.cargo/audit.toml`. Each entry is
  documented in `SECURITY.md`; a new advisory not on the list still fails CI.
- Bump `anyhow` to `1.0.104` to clear RUSTSEC-2026-0190 (unsound
  `Error::downcast_mut`) rather than suppress it.
- Pin pnpm to `11.17.0` across CI (`pnpm/action-setup`) and add a
  `packageManager` field so local (Corepack) and CI use the same version.
  Audit config moved out of the (now-ignored) `package.json` `pnpm` field into
  `pnpm-workspace.yaml`, its home under pnpm 11.
- Add a `lint:secure-imports` check ensuring nothing under `src/secure/**`
  imports from the rest of `src/`, keeping the secure-window bundle isolated.
- Harden `.gitignore` with explicit secret patterns (`*.pem`, `*.key`,
  `id_rsa`, `secrets.*`, `credentials.*`).

### Fixed
- README and USER_MANUAL privacy claim: the app is local-first, not
  local-only. The docs now spell out that the HNSFans explorer sees wallet
  addresses and tracked names by default and how to run a local hsd node
  for fully local lookups.

## [0.2.0]

### Added
- **Node-only reads + chain scanner** — owned names, balances, and per-name bid
  history read directly from the local hsd node when synced, eliminating explorer
  dependency for synced wallets. A background chain scanner indexes BID/REVEAL
  outpoints for honest bid display.
- **DNS record prefill** — the Manage DNS editor in the Name Actions modal now
  prefills existing on-chain records (`getnameresource`) so you can edit rather
  than re-enter from scratch.
- **Autostart hsd** — the app starts hsd on launch by default (toggleable in
  Settings → Connections). If hsd is already running, it adopts the existing node.
- **Message signing** — sign an arbitrary message with the wallet key that owns a
  name (proves name ownership off-chain).
- **Richer DNS editor** — real hsd record types (DS, GLUE4/6, SYNTH4/6) with
  multi-field editing; raw-JSON advanced toggle.
- **Owned-names filter** — substring search for the Owned Names list.
- **Per-bid detail in auctions** — `NameBidsPanel` shows individual bids with
  lockup/revealed values, marks your own bids, and computes an honest "highest"
  (only revealed values count).
- **Active Auctions view** — names with an open auction position merged into a
  live-phase list; pending-OPEN surfacing; double-open guard.
- **Auto-update** — the app checks GitHub Releases ~30s after launch (and on
  demand from Settings → Updates), then downloads and installs signed updates
  in place. Update bundles are Ed25519-signed at release time and verified
  against the embedded public key before install. See `docs/RELEASING.md`.

### Changed
- **WalletView density polish** — CopyField, Disclosure, and truncateMiddle
  primitives; xpub collapsed by default; balance cards consolidated.

### Fixed
- Recent transactions Amount now shows net cost (bid value), not the name's
  total locked value.
- Bid commitments now persist `bid_txid`/`reveal_txid` at build time (+ backfill
  for pre-fix commitments) so own-bid marking is reliable.

## [0.1.0] - 2026-06-30

### Added
- Non-custodial wallet: HD key derivation (BIP39/BIP32), transaction building, signing, address generation
- hsd chain backend: direct RPC to hsd node for balance, names, transactions, and mempool
- Name operations: register, transfer, renew, update, redeem, finalize
- Auction flow: bidding, revealing, and domain lifecycle tracking
- Namebase integration: import domains from Namebase, bulk transfers, renewal calendar
- hsd node control: start/stop/restart, one-click re-sync, index-setup adaptation
- Multi-provider read architecture with advanced and onboarding flows
- App shell with navigation, settings, and wallet lifecycle management
- Transaction confirmation tracking and send-max support
- Domain expiry monitoring and renewal reminders
- QR code display for receiving addresses
- CI and release workflows for automated cross-platform builds

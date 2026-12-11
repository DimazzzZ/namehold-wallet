# Bundled hsd

**Status:** proposed (2026-12-08); step 3 implemented (#216); the bundle's build moved to a repository of its own and to Node.js 26, its first release `hsd-bundle-8.0.0-1` is out and pinned, and steps 2, 4 and 5 are implemented (2026-12-10). Builds on [2026-10-24 Local node per network](./2026-10-24-local-node-per-network.md), which owns starting, adopting and stopping a node, and on [2026-12-07 Light mode](./2026-12-07-light-mode.md), the choice this makes reachable for a user without hsd.

## 1. Summary

A user who picks Light mode or a local full node no longer needs Node.js, a compiler and `npm i -g hsd`: Namehold offers to download hsd itself, a few tens of MB once, and runs it. The download is a bundle built in the CI of the [bundle repository](https://github.com/DimazzzZ/namehold-hsd) for Windows, macOS and Linux: an unmodified Node.js binary plus hsd with its native modules already built. The app downloads only the one file whose SHA-256 it carries in its own code, only after the user confirmed it in the secure window, and refuses anything else. With it Windows gets a node of its own for the first time, and the first screen can offer the same choices on every system.

Why: hsd publishes no binaries (the 8.0.0 release holds source tarballs only) and `npm install hsd` needs Python and a C++ toolchain. A first screen that offers "Light mode (new, quick start)" to someone without them led to a wallet that could not send, and on Windows to one that could never start a node at all.

Facts here are pinned to hsd 8.0.0 and Node.js 26.

## 2. Terms

- **Bundle** — one `.tar.gz` archive per target holding `node` (the Node.js executable; `node.exe` on Windows) and `node_modules` with hsd and its dependencies, native modules built. Named by a **bundle id**: `<hsd version>-<build number>`, e.g. `8.0.0-1`.
- **Bundle repository** — [`DimazzzZ/namehold-hsd`](https://github.com/DimazzzZ/namehold-hsd), which holds the bundle's lockfile, build and check scripts and workflow, and publishes the bundles as its releases. It is a repository of its own because this repository's latest release is what the app's updater (`releases/latest/download/latest.json`) and the Homebrew workflow read: a bundle release here would become the latest one and hide the app's.
- **Target** — the system a bundle runs on: `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`.
- **Pin** — what the app's code knows about a bundle: its id, and per target the URL, the size in bytes and the SHA-256 of the archive.
- **Installed bundle** — a bundle unpacked into `<app data>/hsd/<bundle id>/`, checked against its pin.
- **System hsd** — an hsd the user installed, found as today (the `hsd_path` setting, or the usual install places).

## 3. Requirements

R1 to R14 are implemented. R1 to R3 name files of the bundle repository, R4 to R14 files of this one. When a step of this repository lands, `scripts/check-spec-refs.sh docs/specs/2026-12-08-bundled-hsd.md <from> <to>` checks its names (from R4 on; it searches this repository only), and a renamed test changes its line here in the same PR.

### 3.1 The bundle

**R1 — A bundle is a stock Node.js and a locked hsd, nothing else.** `node` is the executable of one pinned Node.js release, as published at nodejs.org and checked in the build against that release's `SHASUMS256.txt`. `node_modules` is what `npm ci` installs from the bundle repository's `package-lock.json` (hsd at one exact version, every dependency with its integrity hash), run by that same `node` so the native modules (`bcrypto`, `bdb`, `goosig`) are built for its ABI. Left out: npm, Node.js's headers, C sources, build intermediates, tests, documentation and the optional `unbound` module. `unbound` must stay out, not only may: built without a system `libunbound` it links with unresolved symbols and crashes the process (SIGSEGV in `node_ub_version`) as the node opens, while without it `bns` falls back to its JavaScript resolver. Every package's licence file stays, and Node.js's. A `manifest.json` at the root lists every file with its SHA-256.
*Enforced (bundle repository):* `versions.env`, `package-lock.json`, `scripts/build.sh`. *Pinned:* the build refuses an archive without the three native modules or with `unbound`; R3.

**R2 — Bundles are built in CI, by hand, and never rebuilt in place.** The bundle repository's release workflow runs on request only, builds every target on a GitHub-hosted runner of that system (macOS arm64 and x64 runners, Linux on the oldest supported Ubuntu image, the one this repository's releases use, for the glibc floor) and publishes the archives with their SHA-256 list to a release of the bundle repository tagged `hsd-bundle-<bundle id>`, with a build provenance attestation. A changed bundle is a new build number and a new tag; assets of an existing tag are never replaced.
*Enforced (bundle repository):* `.github/workflows/release.yml`. *Pinned:* the pin's test (R4), which would fail on a replaced asset's hash at the first download test.

**R3 — A bundle is run before it is published.** On each target, from the archive unpacked into a fresh folder (on macOS with every file marked quarantined, as a browser download would be), with no compiler, Python or system Node on `PATH`, the job requires: `node_modules/hsd/bin/hsd --version` prints the pinned version; a regtest full node started the way `hsd_command` starts one (both indexes) answers 401 over RPC without the key and its info with it, and mines blocks; its wallet plugin lists `primary`; an SPV node on spare ports, peered only with that full node, reports `spv` true and reaches the same height. A target that fails publishes nothing.
*Enforced (bundle repository):* `scripts/smoke.sh` (bash; under Git Bash on Windows). *Pinned:* the build workflow runs it on every push and pull request, the release workflow before it publishes; `release-smoke.yml` here runs the same script, fetched at the pinned tag, against the pinned bundle.

**R4 — The app carries the pin; no URL or hash comes from the network or from settings.** A table in code holds the current bundle id and, per target, URL, size and SHA-256. The URL is under the bundle repository's releases over https (`https://github.com/DimazzzZ/namehold-hsd/releases/download/hsd-bundle-<bundle id>/…`). There is no setting, environment variable or server answer that changes what is downloaded.
*Enforced:* `commands/hsd_bundle_pin.rs::{BUNDLE_ID, pinned_bundle}` (the table alone, with no IO; `hsd_bundle` re-exports it). *Pinned:* `every_pin_is_an_https_asset_of_the_bundle_repository_with_a_full_hash`, `no_setting_names_a_bundle_url`.

### 3.2 Getting it

**R5 — Nothing is downloaded without the user's confirmation in the secure window.** The download starts from two places only: picking a node choice on the first screen when no hsd is there, and **Download hsd** in Settings › Node. Either opens the secure window with what will happen: "Download hsd 8.0.0 for this computer", the size, the address, the SHA-256, and that Namehold will run this program as the node. Cancel leaves everything as it was.
*Enforced:* `commands/hsd_bundle.rs::install_bundled_hsd`, `hsd_bundle::confirm_rows`. *Pinned:* `a_declined_confirmation_downloads_nothing`, `the_confirmation_names_the_size_the_address_and_the_hash`.

**R6 — Download, check, unpack, switch; a file that fails the check never runs.** The archive is streamed to a temporary file under `<app data>/hsd/`, following no redirect off GitHub's hosts and stopping past the pinned size. Size and SHA-256 are compared with the pin before one byte is unpacked; a mismatch deletes the file and reports "the downloaded file is not the one this version of Namehold expects". Unpacking refuses an entry with an absolute path, a `..` component or a link, writes into a temporary folder, checks every file against `manifest.json`, and only then renames the folder to `<app data>/hsd/<bundle id>/`. On unix the folders are the owner's alone (0700). A folder that is not complete is never an installed bundle.
*Enforced:* `hsd_bundle::{download_to, verify_archive, unpack_checked}`. *Pinned:* `an_archive_with_another_hash_is_deleted_and_nothing_is_unpacked`, `an_archive_past_the_pinned_size_is_cut_off`, `an_entry_that_leaves_the_folder_is_refused`, `a_half_unpacked_folder_is_not_an_installed_bundle`.

**R7 — The download shows its progress and fails in the open.** Bytes received over the pinned size are shown while it runs; Cancel stops it and removes the partial file. A network error, a full disk or a failed check says which, keeps the screen where it was and offers to try again; on the first screen the read-only choice stays available throughout.
*Enforced:* `hsd_bundle::install_progress`, `hsdBundle.ts::useHsdBundleDownload`, `HsdDownloadStatus.tsx`, `Onboarding.tsx`, `HsdSourceChoice.tsx`. *Pinned:* `a_failed_download_keeps_the_choice_open_and_says_why` (`onboarding-connection.test.tsx`), `cancel_removes_the_partial_file`.

### 3.3 Running it

**R8 — Which hsd runs, in order.** The `hsd_path` setting when set (unchanged, a protected setting). Else the installed bundle whose id the app accepts (R11). Else a system hsd found in the usual places (unchanged). `node_status` says which in `binary_source`: `configured`, `bundled`, `system` or `none`.
*Enforced:* `commands/node.rs::hsd_binary_to_run`. *Pinned:* `a_configured_path_outranks_the_bundle`, `the_bundle_outranks_a_system_hsd`, `node_status_names_the_source_of_its_hsd`.

**R9 — The bundle runs as its own `node` on its own `bin/hsd`, with the arguments every started node gets.** The command is `<bundle>/node <bundle>/node_modules/hsd/bin/hsd` followed by exactly what `hsd_command` passes today (`--prefix`, `--no-auth=false`, `--http-host=127.0.0.1`, `--spv` or the two indexes, `--network`, `--log-level=info`), the api-key in `HSD_API_KEY`. `bin/hsd` loads the SPV or the full node in the same process, so the started process is the node. On Windows it opens no console window.
*Enforced:* `commands/node.rs::hsd_command`. *Pinned:* `the_bundled_command_is_node_then_bin_hsd_then_the_usual_arguments`, and the fake-hsd lifecycle tests run against a two-part program.

**R10 — A bundle is checked before each start.** The files of the installed bundle are compared with `manifest.json`, and the manifest with the hash recorded when the archive was checked. A difference refuses the start with "the downloaded hsd has changed on disk" and offers the download again. This catches a damaged or half-removed bundle (an antivirus quarantine, a failed disk); it is no defence against another program of the same user, which could as well change the app.
*Enforced:* `hsd_bundle::verify_installed`. *Pinned:* `a_bundle_with_a_changed_file_is_not_started`.

**R11 — The app runs the bundle it pins, and an older one only while it is still accepted.** The pin table names the current bundle id and the earlier ids still accepted. An installed accepted earlier bundle keeps running, and Settings › Node offers **Update hsd**; an id the table no longer names is not run, and the node choices ask for the download again.
*Enforced:* `hsd_bundle::{BUNDLE_ID, ACCEPTED_EARLIER}`. *Pinned:* `an_installed_bundle_the_table_does_not_name_is_not_run`.

**R12 — On Windows the app owns and stops its node like on macOS and Linux.** The process's start time and program name are read from Windows, so the own-node record of [Local node per network](./2026-10-24-local-node-per-network.md) R6 holds there and `own_node_supported` is true. Stop asks the node to close over its RPC and ends the process after the same wait the other systems give a SIGTERM. The free-space check reads the disk. The first screen's "cannot start a node on this system" branch stays for a system without these.
*Enforced:* `commands/local_node.rs::{process_start_time, process_executable_name, terminate, kill_hard, free_bytes}`. *Pinned:* the own-node tests of that spec run on the Windows CI job; `release-smoke.yml` starts and stops the bundled SPV node on every system.

### 3.4 What the user sees

**R13 — The first screen offers a node on every system.** When no hsd is found, Local Full Node and Light mode say "Namehold downloads hsd for this (about <size> MB)", the size the pin names for this target, in place of today's "hsd is not installed" note, and picking one runs R5 to R7 before the choice is saved. A line under the cards saves either choice without the download, for a user who installs hsd themselves. Light mode is the first card and the recommended one, with what it does not do and the way to a full node said on it; the full node follows as "best privacy". When an hsd is there, nothing else changes. Everywhere else sending needs a node and there is no hsd (the readiness pill, the Wallet page's note, Settings › Connections with a node on this computer picked, the Exchange's node refusals), the same three ways are offered in place of a Start that cannot work: download Namehold's hsd (light mode picked, full node beside it; then the wallet is switched to that node and it starts), your own hsd (Settings › Node), a remote node (Settings › Connections; not on the Exchange, which refuses one). A read-only wallet is offered them in the pill too.
*Enforced:* `Onboarding.tsx`, `NodeSetupChoice.tsx`, `ReadinessPill.tsx`, `WalletView.tsx`, `HsdSourceChoice.tsx::NoHsdForLocalNode`, `ExchangePage.tsx::exchangeNeedsNodeSetup`. *Pinned:* `onboarding-connection.test.tsx`, `node-setup-choice.test.tsx`, `settings-connection-mode.test.tsx`.

**R14 — Settings › Node names the hsd in use and manages the bundle.** It shows "hsd 8.0.0, downloaded by Namehold", "hsd at <path>" or "hsd found on this computer", and offers **Download hsd**, **Update hsd**, **Download hsd again** (for a bundle R10 refused; one that still checks out is kept and nothing is fetched) and **Remove downloaded hsd**. Two cards, "Namehold's own hsd" and "My own hsd" (the program path), mark the one in use; neither is a setting of its own, the order of R8 decides, so a user goes back to a system hsd by setting its path or removing the download. Remove is refused while a node Namehold started runs on any network (it may be running the bundle), removes the records before the folders, and never touches the chain data. `node_status` sends `installed_bundle` (`{id, current}`), from which Update is offered.
*Enforced:* `Settings.tsx::NodeControl`, `HsdSourceChoice.tsx`, `hsd_bundle::{remove_installed, installed_bundle_status, remove_bundled_hsd}`. *Pinned:* `node-status.test.tsx`, `remove_is_refused_while_the_bundled_node_runs`, `remove_takes_the_bundle_and_leftovers_and_nothing_beside_its_folder`, `the_installed_bundle_is_named_with_whether_it_is_the_pinned_one`.

## 4. Explicitly not enforced

- **The bundle is not reproducible from source by a third party.** The pin fixes the bytes the app accepts, not the path from hsd's source to those bytes; the lockfile, the build script and the provenance attestation are what a reviewer has.
- **Namehold does not review hsd or Node.js.** It runs the versions the lockfile and the workflow name. A fix in either reaches users with a new bundle id in a new app version.
- **No automatic update of the bundle.** A new bundle arrives with a new app version and is downloaded when the user accepts it.
- **No protection from a program running as the same user** (see R10).
- **A system hsd keeps working and is not checked.** Its version and build are the user's.
- **Other targets** (Windows on ARM, Linux on ARM, musl) get no bundle; there the choices behave as they do today.

## 5. Known gaps

- **macOS quarantine.** The smoke test marks every file quarantined and the node runs. A bundle the app downloads itself carries no `com.apple.quarantine` attribute at all (checked on macOS 27.2, arm64, 2026-12-10: 0 files), and the app started a light-mode node from it whose process was the bundle's own `node`.
- **GitHub's macOS arm64 runners can be short.** On 2026-12-10 one such job waited about 15 minutes and was cancelled twice with "not acquired by Runner" while the other targets passed. The release workflow publishes nothing until every target passed (R3), so a release may need a rerun.
- **Unsigned files on Windows.** `node.exe` carries Node.js's signature; the three native modules carry none. Antivirus products may hold them back. Accepted: code signing costs money this project does not spend.
- **GitHub is the only source.** Where it is unreachable the download fails and the user installs hsd by hand, as today.
- **A slow first start.** The download adds a minute or two before the node's own sync (an hour or two in light mode).

## 6. Implementation plan

Each step is one PR, useful on its own.

1. **The bundle and its workflow** (R1 to R3), in the bundle repository: the layout, the manifest and the full checks of R3 in its scripts, its release workflow; first release `hsd-bundle-8.0.0-1`. No app change. Done (DimazzzZ/namehold-hsd#1, released 2026-12-10).
2. **A two-part program and the pin** (R4, R8, R9): `hsd_command` runs `node` + script; the pin table; `binary_source` in `node_status`. Behind no UI yet: an installed bundle put there by hand runs. Done; `node_status` also sends the pinned archive (`bundle`) for the screens of step 5.
3. **Windows owns its node** (R12). Done in #216.
4. **Download, check, unpack** (R5 to R7, R10, R11) with the secure confirmation. Done: the commands `install_bundled_hsd` and `cancel_bundled_hsd_download`, the progress event `hsd-bundle-progress`, the check before each start. The screens of R7 (the progress shown, Cancel, try again) come with step 5. Besides the tests R5 to R11 name, `a_confirmed_download_is_checked_unpacked_and_installed`, `a_redirect_off_github_is_refused` and `an_archive_whose_files_do_not_match_its_manifest_is_not_installed` pin the whole path, the redirect rule and the manifest check; an installed bundle's record is `<id>.verified` beside its folder, the manifest's SHA-256, written last.
5. **The screens** (R13, R14), the user manual, the node setup guide, a section in SECURITY.md, and the smoke test. Done: the screens of R7, R13 and R14, the command `remove_bundled_hsd`, `installed_bundle` in `node_status`, and the job `bundled-hsd` of `release-smoke.yml`, which on every published release downloads the archive each system's pin names, checks it against the pin in the release's own code and runs the bundle repository's `scripts/smoke.sh` at the bundle's tag.

## 7. Pointers

- What was measured on Windows 11 x64 (2026-12-08): with Node.js 22.12.0, Python 3.12 and the Visual Studio 2022 C++ build tools, `npm install hsd@8.0.0` builds in three minutes; the native modules import nothing beyond Windows' own libraries and `node.exe`. The pruned bundle is 101 MB unpacked (79 MB of it `node.exe`) and 41 MB as a zip; with only `C:\Windows\System32` on `PATH` it prints its version, syncs as an SPV node and serves the wallet plugin. A fresh SPV node synced mainnet's headers (height 359,222) in about 25 minutes, 142 MB on disk.
- What the bundle repository's CI showed (2026-12-10, Node.js 26.15.0, hsd 8.0.0, unpruned archives): darwin-arm64, darwin-x64 (`macos-15-intel`), linux-x64 (`ubuntu-22.04`) and win-x64 each build in a few minutes on a stock runner and pass the smoke test from a fresh folder — a regtest full node with both indexes mines five blocks, an SPV node peered only with it reaches five headers, both stop on a signal. The `.tar.gz` archives are 62, 64, 62 and 74 MB. Run 48610806637 (all but Windows, which then lacked `unzip`) and run 48613397326 (all but darwin-arm64, which found no runner).
- The official macOS `node` is signed with the hardened runtime and the entitlements `com.apple.security.cs.allow-jit` and `com.apple.security.cs.disable-library-validation`, so it loads native modules built in CI that carry only the linker's ad-hoc signature. With every file of the unpacked bundle marked `com.apple.quarantine`, it still loads them and runs the node (checked from a shell on macOS 27, arm64).
- `bin/node` ignores `--spv` and runs a full node; `bin/hsd` picks `bin/spvnode` for `--spv` and loads it in the same process (no child unless `--daemon`).
- Code this changes: `src-tauri/src/commands/node.rs` (`hsd_command`, `hsd_binary_to_run`, `hsd_candidates`), `src-tauri/src/commands/local_node.rs` (`own_node_supported` and the process helpers), `src/components/Onboarding.tsx`, `src/components/Settings.tsx`.

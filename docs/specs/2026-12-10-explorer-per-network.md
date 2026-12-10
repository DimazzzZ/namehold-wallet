# The explorer, per network

**Status:** implemented (2026-12-10); the placeholder of R2 comes with the test-network fixes of the same day (`explorerPlaceholder`). Amends the explorer read fallback of [2026-09-14 Network-derived behaviour](./2026-09-14-network-derived-behaviour.md) (its "Explorer read fallback is network-gated" item).

## Summary

Each network has its own explorer setting. Today `explorer_api_url` and `explorer_fallback_url` are one pair for the whole app: an explorer typed in while a regtest wallet was active is the explorer a mainnet wallet reads from, and, in light mode on mainnet, the one that must name a lock's block before Namehold reveals a secret (2026-12-08 Exchange in light mode, R7). With this change a regtest explorer stays regtest's, as `node_mode.<network>` and the exchange's settings already are.

## Terms

- **Network's explorer**: `explorer_api_url.<network>` (`main`, `testnet`, `regtest`, `simnet`), else the network's default (`Network::default_explorer_base_url`: HNSFans on mainnet, none elsewhere).
- **Network's fallback explorer**: `explorer_fallback_url.<network>`, else none.

## Requirements

**R1 — Reads use the network's explorer.** `providers::explorer_client_from_settings(settings, network)` reads `explorer_api_url.<network>` and `explorer_fallback_url.<network>` only. The app-wide keys are not read. The existing refusal of the mainnet HNSFans URL off mainnet stays.
*Enforced:* `providers::{explorer_client_from_settings, explorer_setting_key}`. *Pinned:* `provider_hnsfans_tests::{a_networks_explorer_is_read_by_that_network_alone, the_app_wide_explorer_keys_are_read_no_more, the_setting_keys_are_spelled_as_the_networks_are}`.

**R2 — Settings edits the active wallet's network.** The Connections fields show and save the active wallet's network's pair; with no active wallet, mainnet's. The field labels name the network ("Explorer base URL for regtest (reads)"), and the placeholder says what an empty field means there (HNSFans on mainnet, none elsewhere).
*Enforced:* `Settings.tsx` (`ofExplorer`, the save), `lib/nodeNetwork.ts::networkExplorerSettingKey`. *Pinned:* `explorer-settings.test.tsx` ("shows and saves a regtest wallet's own explorer, not mainnet's"; a save with no wallet goes to mainnet).

**R3 — The secure window names the network.** Changing a network's explorer or fallback is a protected change as today, and its confirmation row names the network ("Explorer URL (regtest)", "the network's default explorer → http://…").
*Enforced:* `protected_settings.rs::{is_explorer_key, label, shown}`, `security.rs::PROTECTED_SETTING_KEYS`. *Pinned:* `protected_settings_tests`, `protected_settings_rows_tests`, `security::tests::the_trust_root_covers_the_binary_the_node_the_explorer_and_their_secrets`.

**R4 — The existing pair moves to one network, once.** A migration moves `explorer_api_url` and `explorer_fallback_url` to the network of the profile active at that moment (mainnet when none is), and deletes the app-wide keys. The known HNSFans URLs (`https://api.hnsfans.com`, `https://e.hnsfans.com`) always go to mainnet, whichever profile is active. A network key that already exists is not overwritten.
*Enforced:* `sql/051_explorer_per_network.sql`. *Pinned:* `migration_tests::{migration_051_moves_the_pair_to_the_active_profiles_network, migration_051_gives_hnsfans_to_mainnet_and_an_unowned_pair_to_mainnet, migration_051_keeps_a_networks_own_explorer_and_drops_empty_values}`.

**R5 — Nothing else reads the app-wide keys.** The frontend's defaults (`settingsDefaults.ts`) and the protected-settings lists (`security.rs`, `protectedSettings.ts`) name the per-network keys; the app-wide ones are gone from the frontend's `Settings` type.
*Pinned:* the frontend's protected-settings contract test (it reads `security.rs`).

## Explicitly not enforced

- A URL is not checked to serve the network it is set for: an explorer is an HTTP API, and a regtest stand-in answers like a mainnet one. The setting decides which network it is for.
- Profile-level overrides (`profile_settings`) are not added: the explorer stays a per-network setting of the app.

## Known gaps

- The migration guesses for a URL typed before this change: the active profile's network is where the Settings page showed and saved it, but a user who typed it for another network's wallet and switched since finds it under the wrong network and must move it.

## Pointers

- `src-tauri/src/providers/mod.rs` (`explorer_client_from_settings`), `src-tauri/src/protected_settings.rs`, `src-tauri/src/security.rs`, a new `src-tauri/src/sql/051_explorer_per_network.sql`.
- `src/components/Settings.tsx`, `src/lib/settingsDefaults.ts`, `src/lib/protectedSettings.ts`.
- Tests: `provider_hnsfans_tests`, `protected_settings_tests`, `migration_tests`, `explorer-settings.test.tsx`.
- CHANGELOG under Changed.

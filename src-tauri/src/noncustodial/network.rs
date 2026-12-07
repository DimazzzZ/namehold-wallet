//! Handshake network parameters.
//!
//! All constants verified against the canonical `hsd` source:
//!   - lib/protocol/networks.js  (HRP, coinType, BIP32 key prefixes)
//!   - lib/primitives/address.js (address = blake2b-160(pubkey), bech32 v0)
//!   - lib/hd/mnemonic.js        (standard BIP39 PBKDF2-HMAC-SHA512, 2048 iters)

/// Handshake network selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Network {
    #[default]
    Main,
    Testnet,
    Regtest,
    /// Implemented for parity with hsd, but unreachable from the app: the TS
    /// `WalletNetwork` union, the only network `<select>` (`AddWalletForm`),
    /// `commands::secure_wallet::validate_network` and the `wallet_profiles`
    /// SQL `CHECK` all exclude it. Kept so the per-network tables here stay a
    /// faithful mirror of `networks.js` rather than a subset that silently
    /// disagrees with it.
    Simnet,
}

impl Network {
    /// Bech32 human-readable prefix for addresses (hsd `addressPrefix`).
    pub fn address_hrp(self) -> &'static str {
        match self {
            Network::Main => "hs",
            Network::Testnet => "ts",
            Network::Regtest => "rs",
            Network::Simnet => "ss",
        }
    }

    /// BIP44 coin type (hsd `keyPrefix.coinType`).
    pub fn coin_type(self) -> u32 {
        match self {
            Network::Main => 5353,
            Network::Testnet => 5354,
            Network::Regtest => 5355,
            Network::Simnet => 5356,
        }
    }

    /// Coinbase maturity: number of blocks a coinbase output must age before
    /// it can be spent (hsd `coinbaseMaturity`). Spending an immature coinbase
    /// is a consensus violation (`bad-txns-premature-spend-of-coinbase`), so
    /// coin selection must exclude coinbase coins younger than this.
    pub fn coinbase_maturity(self) -> i64 {
        match self {
            Network::Main => 100,
            Network::Testnet => 100,
            Network::Regtest => 2,
            Network::Simnet => 6,
        }
    }

    /// Days before a name's renewal deadline at which the UI starts warning.
    /// Scales with this network's renewal window (see
    /// [`EXPIRING_SOON_WINDOW_FRACTION`]), so the warning means the same
    /// proportion of the lease everywhere: ~30 days on mainnet, ~1.2 on
    /// testnet, ~1.4 on regtest, ~0.7 on simnet.
    pub fn expiring_soon_threshold_days(self) -> f64 {
        let window_days = self.name_params().renewal_window as f64 / BLOCKS_PER_DAY;
        window_days * EXPIRING_SOON_WINDOW_FRACTION
    }

    /// Whether blocks on this network arrive on a wall-clock schedule.
    ///
    /// Every network sets `pow.targetSpacing` to 600s, but only main and
    /// testnet have miners producing blocks against it. Regtest and simnet mine
    /// on demand, so "10 minutes have passed, therefore one block was found" is
    /// false there — a wallet idle for an hour would invent six blocks it can
    /// see for itself never happened. Callers that age a stored height by wall
    /// time must check this first.
    pub fn has_wall_clock_block_timing(self) -> bool {
        match self {
            Network::Main | Network::Testnet => true,
            Network::Regtest | Network::Simnet => false,
        }
    }

    /// Default hsd RPC port (`networks.js` `rpcPort`). hsd picks this from the
    /// network flag it was started with, so a wallet whose profile is regtest
    /// must talk to 14037 even though the settings default is the mainnet
    /// 12037 — see `commands::node::start_hsd`, which passes `--regtest`.
    pub fn default_rpc_port(self) -> u16 {
        match self {
            Network::Main => 12037,
            Network::Testnet => 13037,
            Network::Regtest => 14037,
            Network::Simnet => 15037,
        }
    }

    /// Default node RPC URL for this network, on loopback — the address
    /// `start_hsd` makes hsd listen on.
    pub fn default_rpc_url(self) -> String {
        format!("http://127.0.0.1:{}", self.default_rpc_port())
    }

    /// Default read-only explorer base URL for this network, or `None` when no
    /// public explorer is known. Only mainnet has a documented HNSFans host
    /// (`api.hnsfans.com`); testnet/regtest/simnet have none, so the explorer
    /// fallback is *disabled* there rather than silently pointing a non-mainnet
    /// wallet at mainnet data (which produced false "no data" results). See
    /// [`crate::providers::explorer_client_from_settings`], which returns
    /// `None` when neither an explicit `explorer_api_url` nor this default is
    /// available.
    pub fn default_explorer_base_url(self) -> Option<&'static str> {
        match self {
            Network::Main => Some(crate::providers::hnsfans::DEFAULT_EXPLORER_URL),
            Network::Testnet | Network::Regtest | Network::Simnet => None,
        }
    }

    /// BIP32 xprv version bytes (hsd `keyPrefix.xprivkey`).
    pub fn xprv_version(self) -> u32 {
        // hsd uses the same value across networks for the binary prefix; the
        // mainnet value 0x0488ade4 matches Bitcoin's BIP32 mainnet xprv.
        match self {
            Network::Main => 0x0488_ade4,
            // testnet/regtest/simnet share the mainnet-style prefix in hsd's
            // binary HD serialization; only the bech32 address HRP differs.
            _ => 0x0488_ade4,
        }
    }

    /// BIP32 xpub version bytes (hsd `keyPrefix.xpubkey`).
    pub fn xpub_version(self) -> u32 {
        0x0488_b21e
    }

    /// The name a person reads: as a wallet profile spells it (`mainnet`,
    /// not hsd's `main`).
    pub fn display_name(self) -> &'static str {
        match self {
            Network::Main => "mainnet",
            other => other.as_str(),
        }
    }

    /// Every network, for code that acts on each network's node in turn.
    pub const ALL: [Network; 4] = [
        Network::Main,
        Network::Testnet,
        Network::Regtest,
        Network::Simnet,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Network::Main => "main",
            Network::Testnet => "testnet",
            Network::Regtest => "regtest",
            Network::Simnet => "simnet",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Network> {
        match s {
            "main" | "mainnet" => Some(Network::Main),
            "testnet" => Some(Network::Testnet),
            "regtest" => Some(Network::Regtest),
            "simnet" => Some(Network::Simnet),
            _ => None,
        }
    }
}

/// True when two network names refer to the same Handshake network, tolerating
/// the `"main"` ↔ `"mainnet"` and `"test"` ↔ `"testnet"` spelling differences
/// between hsd (`getblockchaininfo.chain`) and the wallet profile schema.
///
/// Deliberately string-based rather than `Network::from_str_opt(a) ==
/// Network::from_str_opt(b)`: two *different* unknown strings must not compare
/// equal, and `""` must never match a known network.
pub fn network_name_matches(profile_network: &str, node_chain: &str) -> bool {
    fn canonical(s: &str) -> &str {
        match s {
            "mainnet" => "main",
            // hsd's getblockchaininfo names testnet `test`
            // (lib/node/rpc.js: `type !== 'testnet' ? type : 'test'`).
            "test" => "testnet",
            other => other,
        }
    }
    canonical(profile_network) == canonical(node_chain)
}

/// Compare the wallet profile's network (`expected`) with the chain a node
/// reports (`reported`). `Some(bool)` only when both sides are known; `None`
/// when either is missing — no active profile yet (onboarding), or a node that
/// doesn't report `chain`. Callers treat `None` as "cannot validate", never as
/// a mismatch. This is the single "None skips" rule shared by the read gate
/// (`commands::read`) and the connection probe (`commands::node`).
pub fn network_check(expected: Option<&str>, reported: Option<&str>) -> Option<bool> {
    match (expected, reported) {
        (Some(want), Some(got)) => Some(network_name_matches(want, got)),
        _ => None,
    }
}

/// Handshake's block target on every network (hsd `networks.js`
/// `pow.targetSpacing` = 600s). Exact only in expectation, and only where
/// blocks are mined on a schedule (see `has_wall_clock_block_timing`).
pub const TARGET_SPACING_SECS: u64 = 600;

/// Nominal blocks per day at [`TARGET_SPACING_SECS`]. Used to convert block
/// distances into human days; exact only in expectation.
pub const BLOCKS_PER_DAY: f64 = (24 * 60 * 60 / TARGET_SPACING_SECS) as f64;

/// Fraction of a name's renewal window at which "expiring soon" starts. Chosen
/// so mainnet keeps its established 30-day warning: mainnet's window is 105,120
/// blocks ≈ 730 days, and 30/730 is this fraction.
///
/// Expressed as a fraction rather than a fixed number of days because the
/// window itself is per-network. A flat 30 days is the WHOLE window on testnet
/// (4320 blocks ≈ 30 days) and more than it on simnet, so every owned name
/// there would sit permanently in "expiring soon" — an alarm that is always on
/// is an alarm nobody reads.
const EXPIRING_SOON_WINDOW_FRACTION: f64 = 30.0 / 730.0;

/// Name-auction consensus parameters (hsd `networks.js` `names`). Block counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NameParams {
    pub tree_interval: u32,
    pub bidding_period: u32,
    pub reveal_period: u32,
    pub renewal_window: u32,
    pub transfer_lockup: u32,
    pub revocation_delay: u32,
    /// hsd `renewalMaturity`. `getRenewalBlock` uses `height - 2*renewal_maturity`.
    pub renewal_maturity: u32,
    /// hsd `claimPeriod`: height before which claimed names do not expire.
    pub claim_period: u32,
}

impl NameParams {
    /// Blocks until a FINALIZE of a TRANSFER mined at `transfer_height` is
    /// accepted, 0 once it is. hsd refuses one while `height < transfer +
    /// transfer_lockup` (`bad-finalize-maturity`), and a transaction built now
    /// is judged at the next block's height, `tip + 1`.
    pub fn blocks_until_finalize(self, transfer_height: i64, tip: i64) -> i64 {
        (transfer_height + i64::from(self.transfer_lockup) - (tip + 1)).max(0)
    }

    /// Blocks until a RENEW of a name last renewed (registered, renewed or
    /// finalized) at `renewal_height` is accepted, 0 once it is. hsd refuses
    /// one while `height < renewal + tree_interval` (`bad-renewal-premature`),
    /// and a transaction built now is judged at `tip + 1`.
    pub fn blocks_until_renew(self, renewal_height: i64, tip: i64) -> i64 {
        (renewal_height + i64::from(self.tree_interval) - (tip + 1)).max(0)
    }

    /// R9's "one day" in blocks: 144, or the transfer lockup where that is
    /// shorter (regtest 10, simnet 5), whose blocks are mined on demand.
    pub fn margin_day(self) -> u32 {
        self.transfer_lockup.min(BLOCKS_PER_DAY as u32)
    }

    /// The highest expiry end refused — a day's margin past the earliest
    /// FINALIZE hsd accepts — for a transfer judged now: the next block
    /// (`tip + 1`), the `lockup_left` still to run, and R9's day (R9, R31). A
    /// name whose expiry end is at or below this is refused.
    pub fn finalize_margin(self, tip: i64, lockup_left: i64) -> i64 {
        tip + 1 + lockup_left + i64::from(self.margin_day())
    }

    /// Blocks until a listing of a name expiring at `expiry_end` stops being
    /// buyable (R9, R35): how far the expiry end lies past
    /// [`Self::finalize_margin`] of a purchase built now, 0 once it does not.
    pub fn blocks_until_unbuyable(self, expiry_end: i64, tip: i64) -> i64 {
        (expiry_end - self.finalize_margin(tip, i64::from(self.transfer_lockup))).max(0)
    }

    /// R9's warning window, "30 such days" in blocks: 4320 on mainnet, 300
    /// on regtest. A buyer is warned within it (R9).
    pub fn expiry_warn_blocks(self) -> u32 {
        30 * self.margin_day()
    }

    /// R35's window, within which My listings says when buyers stop seeing
    /// a listing: R9's 30 days, or half the renewal window where that is
    /// shorter (testnet's 4320-block window would otherwise warn for a
    /// listing's whole life). 4320 on mainnet, 2160 on testnet, 300 on
    /// regtest.
    pub fn unbuyable_warn_blocks(self) -> u32 {
        self.expiry_warn_blocks().min(self.renewal_window / 2)
    }

    /// The height at which a name last renewed at `renewal` expires: the end
    /// of its renewal window, or for a `claimed` (reserved) name not before
    /// the claim period is over. hsd `NameState.isExpired`: "Claimed names can
    /// only expire once the claim period is over" (`isClaimable`; no network
    /// sets `noReserved`), then "if we haven't been renewed in two years".
    pub fn expiry_end(self, renewal: i64, claimed: bool) -> i64 {
        let end = renewal + i64::from(self.renewal_window);
        if claimed {
            end.max(i64::from(self.claim_period))
        } else {
            end
        }
    }
}

impl Network {
    /// Per-network name params. Mainnet/testnet `blocksPerDay` = 144.
    pub fn name_params(self) -> NameParams {
        match self {
            Network::Main => NameParams {
                tree_interval: 36,
                bidding_period: 720,
                reveal_period: 1440,
                renewal_window: 105_120,
                transfer_lockup: 288,
                revocation_delay: 2016,
                renewal_maturity: 4320,
                claim_period: 210_240,
            },
            Network::Testnet => NameParams {
                tree_interval: 36,
                bidding_period: 144,
                reveal_period: 288,
                renewal_window: 4320,
                transfer_lockup: 288,
                revocation_delay: 576,
                renewal_maturity: 144,
                claim_period: 12_960,
            },
            Network::Regtest => NameParams {
                tree_interval: 5,
                bidding_period: 5,
                reveal_period: 10,
                renewal_window: 5000,
                transfer_lockup: 10,
                revocation_delay: 50,
                renewal_maturity: 50,
                claim_period: 250_000,
            },
            Network::Simnet => NameParams {
                tree_interval: 2,
                bidding_period: 25,
                reveal_period: 50,
                renewal_window: 2500,
                transfer_lockup: 5,
                revocation_delay: 25,
                renewal_maturity: 25,
                claim_period: 75_000,
            },
        }
    }
}

export type MigrationStatus =
  | "not_started"
  | "namebase_transfer_requested"
  | "waiting_transfer_tx"
  | "transfer_seen_on_chain"
  | "waiting_finalize"
  | "finalized_owned"
  | "failed_or_stuck"
  | "do_not_touch_staked";

/** Node operating mode — determines sync behavior and data sources. */
export type NodeMode = "full" | "spv";

/** An offer recorded by the withdrawn paid swap flow (`commands::paid_swaps`), read-only. */
export interface PaidSwapOffer {
  name: string;
  buyerAddress: string;
  priceDoos: number;
  transferTxid: string | null;
  claimed: boolean;
  createdAt: string;
}

/**
 * Persisted `chain_source` setting. SPV is NOT a value here: the backend
 * derives `ChainSource::SpvNode` from `chain_source` + `node_mode` — see
 * `src/lib/connectionMode.ts` for the UI-facing mode that folds both together.
 */
export type ChainSource = "local_node" | "remote_node" | "explorer";

/** Result of a connectivity check against a candidate remote node RPC. */
export interface NodeConnectionCheck {
  reachable: boolean;
  height: number | null;
  headers: number | null;
  synced: boolean;
  network: string | null;
  /**
   * `false` when the node reports a chain that doesn't match the active
   * wallet's network. Such a node is refused throughout: reads don't treat it
   * as authoritative, syncing from it is refused, it reports as unable to
   * send, and broadcasting through it is refused before the signed
   * transaction leaves the device.
   * `null` when there is nothing to compare (no wallet profile yet, or the
   * node didn't report its chain).
   */
  networkMatches: boolean | null;
  error: string | null;
}

export interface Asset {
  id: number;
  tld: string;
  status: MigrationStatus;
  is_staked: boolean;
  category: string | null;
  tags: string[];
  notes: string | null;
  hns_received: number | null;
  transfer_tx_hash: string | null;
  finalize_tx_hash: string | null;
  name_state: string | null;
  expires_at_height: number | null;
  days_until_expire: number | null;
  last_synced_at: string | null;
  created_at: string;
  updated_at: string;
}

export type BatchStatus = "planned" | "in_progress" | "completed" | "paused" | "cancelled";

export interface Batch {
  id: number;
  name: string;
  description: string | null;
  status: BatchStatus;
  asset_count: number | null;
  created_at: string;
  updated_at: string;
}

export interface BatchWithAssets extends Batch {
  assets: Asset[];
}

export interface HsdBalance {
  confirmed: number;
  unconfirmed: number;
  locked_unconfirmed: number | null;
  locked_confirmed: number | null;
}

/**
 * One row in the receive-address list. `used` is computed dynamically by the
 * backend (JOIN over tracked_utxos + bid_commitments), so it matches exactly
 * what address allocation skips over.
 */
export interface ReceiveAddressRow {
  /** BIP44 child index within the receive branch (branch = 0). */
  index: number;
  address: string;
  /** True when a tracked UTXO or bid commitment references this address. */
  used: boolean;
  /** ISO 8601 timestamp of when this address was first derived. */
  firstSeenAt: string;
}

export interface HsdName {
  name: string;
  /**
   * The name's on-chain auction state: AVAILABLE, OPENING, BIDDING, REVEAL,
   * CLOSED, TRANSFER, REVOKED, etc.  The backend synthesizes `"AVAILABLE"`
   * for names that have never been opened (node confirms the name is valid
   * but `getnameinfo.info` is null, or the explorer returns 404).
   */
  state: string | null;
  height: number | null;
  renewal: number | null;
  owner: { hash: string; index: number } | null;
  value?: number | null;
  highest?: number | null;
  /**
   * Auction state stats from hsd `getnameinfo` (camelCase, as the Rust `HsdName`
   * serializes). All optional: only the fields for the name's current phase are
   * present, and the explorer path may omit the auction ones entirely.
   */
  stats: HsdNameStats | null;
  /** Non-zero block height while the name is mid-transfer (0/null otherwise). */
  transfer?: number | null;
  /** True when the name is registered (CLOSED + owned). */
  registered?: boolean | null;
  /** True when the name's registration has expired. */
  expired?: boolean | null;
  /**
   * Present only on a purchased name still on its way (an unconfirmed
   * purchase, or one awaiting finalize). `blocksRemaining` is the blocks left
   * in the transfer lockup, null until known.
   */
  shakedex?: ShakedexNameState;
  /**
   * Present on a name with a listing of ours (`db::queries::ListingNameState`):
   * open, or sold within the re-check window. `blocksUntilFinalize` is the
   * lockup left while Locking, null otherwise or until known.
   */
  listing?: ShakedexNameListing;
  /**
   * Present on a name this wallet bought on the market and now owns
   * (`read_name_info`): what was paid to the seller, and the purchase's block.
   * The auction fields above describe the name's original auction, not this.
   */
  purchase?: { priceDoos: number; height: number | null } | null;
}

export interface ShakedexNameState {
  state: "unconfirmed" | "awaitingFinalize";
  blocksRemaining: number | null;
  purchaseId: string;
  /** The purchase's draft, the parent Speed up names. */
  purchaseDraftId: string;
  /** The price paid to the seller. */
  priceDoos: number;
  /** The network's whole transfer lockup, which `blocksRemaining` counts down. */
  lockupBlocks: number;
  /** Blocks keep time on this network, so the wait may be shown as one (R10); false on regtest and simnet. */
  wallClockTiming: boolean;
}

export interface HsdNameStats {
  renewalPeriodStart?: number | null;
  renewalPeriodEnd?: number | null;
  blocksUntilExpire?: number | null;
  daysUntilExpire?: number | null;
  // Auction phase windows + countdowns (present only in the relevant phase).
  openPeriodStart?: number | null;
  openPeriodEnd?: number | null;
  bidPeriodStart?: number | null;
  bidPeriodEnd?: number | null;
  revealPeriodStart?: number | null;
  revealPeriodEnd?: number | null;
  blocksUntilOpen?: number | null;
  blocksUntilBidding?: number | null;
  blocksUntilReveal?: number | null;
  blocksUntilClose?: number | null;
  hoursUntilOpen?: number | null;
  hoursUntilBidding?: number | null;
  hoursUntilReveal?: number | null;
  hoursUntilClose?: number | null;
}

export interface WalletConnection {
  connected: boolean;
  info?: unknown;
  error?: string;
}

/**
 * Full DNS resource object from `getnameresource` (returned by
 * `read_name_records`). Contains the records array plus resource-level
 * metadata (TTL, serial). The backend guarantees `records` is always present
 * as an array (never null/missing), even on degrade paths.
 */
export interface NameResource {
  records: Record<string, unknown>[];
  /** Resource-level TTL (seconds), if set by the name owner. */
  ttl?: number | null;
  /** Resource serial number. */
  serial?: number | null;
  /** Any additional fields hsd may include in future versions. */
  [key: string]: unknown;
}

/**
 * Compact block details from `read_block_info` (node-only). The backend
 * soft-degrades to `null` when no synced node is reachable, so the frontend
 * must handle a nullable query result.
 */
export interface BlockInfo {
  height: number;
  /** Block hash (display-order hex). */
  hash: string;
  /** Unix timestamp (seconds since epoch). */
  time: number;
  /** Number of transactions in the block. */
  txCount: number;
  /** Miner reward in doos (coinbase output sum = subsidy + fees). */
  minerReward: number;
  /** Block difficulty. */
  difficulty: number;
}

/**
 * Compact transaction details from `read_tx_info` (node-only). The backend
 * soft-degrades to `null` when no synced node is reachable or the tx is
 * unknown, so the frontend must handle a nullable query result. All amounts
 * are in doos (backend converts hsd's HNS floats to doos so the frontend
 * amount contract stays uniform).
 */
export interface TxInfo {
  txid: string;
  confirmations: number;
  /** Block height, or -1 when unconfirmed. */
  height: number;
  /** Confirming block hash, or null when unconfirmed. */
  block: string | null;
  /** Unix timestamp (seconds); 0 when unconfirmed. */
  time: number;
  /**
   * Fee in doos, or `null` when the node couldn't determine it (coinbase
   * transactions, or an hsd response with unresolved input coins). The modal
   * renders `null` as `—`; a real `0` fee wouldn't happen on a normal HNS
   * tx, so a displayed `0` was always the misleading case.
   */
  fee: number | null;
  inputsCount: number;
  outputsCount: number;
  /** Sum of output values in doos. */
  totalOut: number;
}

/**
 * Discriminated-error result `read_tx_info` returns when the node can respond
 * but is missing a capability required to fill the response shape. Currently
 * only `tx_index_disabled` (the node lacks `--index-tx`). Kept as a distinct
 * shape so the modal can show a targeted hint instead of the generic
 * "requires synced node" message.
 */
export interface TxInfoError {
  error: "tx_index_disabled";
}

/** Narrows a `read_tx_info` result to the error shape. */
export function isTxInfoError(v: TxInfo | TxInfoError | null | undefined): v is TxInfoError {
  return v != null && typeof v === "object" && "error" in v;
}

export interface DashboardStats {
  total: number;
  staked: number;
  unstaked: number;
  status_counts: Record<string, number>;
  recent_audit: AuditEntry[];
}

export interface AuditEntry {
  id: number;
  timestamp: string;
  action: string;
  entity: string | null;
  entity_id: number | null;
  detail: string | null;
  created_at: string;
}

export interface ImportResult {
  imported: number;
  skipped: number;
  errors: string[];
}

export interface SyncResult {
  matched: number;
  wallet_count: number;
  extra_count: number;
  extra_names: string[];
  missing_count: number;
  missing_names: string[];
  errors: string[];
}

export interface SyncReport {
  matched: string[];
  missing: string[];
  extra: string[];
}

export interface WalletSnapshot {
  id: number;
  snapshot_at: string;
  wallet_name: string;
  balance: number;
  address: string | null;
  name_count: number;
}

/**
 * The single non-custodial settings model. Reads come from the explorer
 * (`explorer_api_url`); sending uses one hsd node (`node_rpc_url`). Keys are
 * local; there is no legacy hsd-wallet / connection-mode config.
 */
export interface Settings {
  /** hsd node RPC used for sync + broadcast (sending). */
  node_rpc_url: string;
  node_rpc_api_key: string;
  /** hsd data directory ("prefix") used when the app starts hsd. Empty = ~/.hsd. */
  hsd_prefix: string;
  /** Explicit path to the hsd binary. Empty = auto-discover (common dirs + PATH). */
  hsd_path: string;
  /**
   * "true" | "false" — start hsd automatically when the app launches. Default
   * "true". Honored only at app-launch time (a runtime toggle affects the next
   * launch, not the current process).
   */
  autostart_hsd: string;
  /** HNSFans explorer used for node-free reads (balance + names). */
  explorer_api_url: string;
  /** Integer string, default "20". */
  address_gap_limit: string;
  /** Integer string seconds, default "900". */
  signer_session_timeout_seconds: string;
  /** "true" | "false" — marks first-run onboarding as complete. */
  onboarding_complete: string;
  /**
   * "true" | "false" — OS notifications for reveal/renewal deadlines (I1).
   * Opt-in: off by default so no OS permission prompt fires unasked.
   */
  deadline_notify_enabled: string;
  /** Integer string, blocks of lead time before a reveal window closes. */
  deadline_notify_reveal_lead_blocks: string;
  /** Float string, days of lead time before a renewal is due. */
  deadline_notify_renewal_lead_days: string;
  /**
   * "true" | "false" — OS notifications for WATCHED (non-owned) names,
   * emitted by the background daemon (namehold-syncd) on phase transitions
   * (→BIDDING), name re-open/availability, bidding-soon lead-time, and a
   * global highest-bid threshold crossing. Opt-in; default off.
   */
  watchlist_notify_enabled: string;
  /** Integer string, blocks of lead time before BIDDING opens (~144/day). */
  watchlist_notify_bidding_soon_lead_blocks: string;
  /**
   * Decimal HNS string; empty = disabled. Alert when a watched name's highest
   * bid crosses this value upward.
   */
  watchlist_notify_highest_bid_threshold_hns: string;
  /**
   * "1" | "0" — run the background sync daemon (`namehold-syncd`) so wallet
   * state keeps updating even when the app is closed. Default "1" (on). When
   * enabled, hsd is left running on app exit instead of being killed, so the
   * daemon has a node to talk to.
   */
  background_sync_enabled: string;
  /**
   * "full" | "spv" — hsd node operating mode. Default "full".
   * - "full": full node with --index-address --index-tx (current behavior)
   * - "spv": SPV mode with --spv (faster sync, less disk, explorer-dependent)
   * Only relevant when chain_source is "local_node" or "remote_node".
   */
  node_mode: NodeMode;
  /** Fallback explorer URL used when primary explorer_api_url is unreachable. */
  explorer_fallback_url: string;
  /**
   * "local_node" | "remote_node" | "explorer" — which data source to use.
   * Edited together with node_mode via the Chain source selector (see connectionMode.ts).
   */
  chain_source: ChainSource;
  /**
   * "true" | "false" — allow sending via a remote node. Only relevant when
   * chain_source is "remote_node". Default "false". Enforced by the backend in
   * `broadcast_tx_draft`, not just by the UI write-capability gate.
   */
  allow_remote_broadcast: "true" | "false";
  /**
   * "1" | "0" — closing the main window hides it to the system tray (menu bar
   * on macOS) instead of quitting the app. Default "1" (on). Turn off to get
   * classic "close = quit" behavior. Applies immediately (no restart needed).
   */
  close_to_tray: string;
  /**
   * "1" | "0" — whether the first-time "app is hidden in tray" notification
   * has already been shown. Default "0" (not shown). Set to "1" the first
   * time the user closes the main window while `close_to_tray` is on, so the
   * hint fires once and never again. macOS-only in practice — non-macOS
   * platforms don't hide the Dock icon and typically don't need the hint.
   */
  tray_hint_shown: string;
  /**
   * "1" | "0" — start Namehold automatically when you log in to your OS.
   * Default "0" (off). Persisted through `tauri-plugin-autostart`, which uses
   * the OS's native mechanism: LaunchAgent plist (macOS), HKCU Run key
   * (Windows), or .desktop entry (Linux). Independent of `close_to_tray`; the
   * usual pairing is both on for a "always-there menu-bar app" experience.
   */
  launch_at_login: string;
  /**
   * Integer string, dollarydoos per kvB (per 1000 vbytes) — the global fee
   * rate applied when a `build_*_draft` command is called without an
   * explicit `fee_rate` override. Matches hsd's `rate` convention and the
   * backend `noncustodial::send::MIN_FEE_RATE_PER_BYTE` floor (== 1000
   * doos/kvB). Empty / missing means "use backend default" (1 sat/byte).
   */
  fee_rate_doos_per_kvb: string;
  /**
   * "true" | "false" — allow Shakedex purchases on mainnet (experimental).
   * Default "false". Testnet and regtest purchases never need it, and
   * finalizing an already-bought name ignores it.
   */
  shakedex_experimental: string;
  /**
   * "true" | "false" — the HNS ⇄ BTC exchange in light mode (experimental).
   * Default "false". A protected setting, saved through the secure window;
   * the backend refuses the exchange in light mode while it is off.
   */
  exchange_light_mode: "true" | "false";
  /**
   * "true" | "false" — OS notifications when a new app version is available
   * (I2). Opt-in; default off. When enabled, the Rust background loop checks
   * for updates every ~4 hours and fires an OS notification if one is found,
   * deduped against `last_notified_update_version`.
   */
  update_notify_enabled: string;
}

// ---------------------------------------------------------------------------
// Non-custodial wallet types (secret-free; mirror src-tauri noncustodial::types)
// ---------------------------------------------------------------------------

export type WalletNetwork = "mainnet" | "testnet" | "regtest";
export type WalletProfileKind =
  "mnemonic_hot" | "xpriv_hot" | "watch_only_xpub" | "ledger_hardware";

export interface WalletProfileSummary {
  id: string;
  label: string;
  kind: WalletProfileKind;
  network: WalletNetwork;
  accountXpub: string;
  accountIndex: number;
  receiveDepth: number;
  changeDepth: number;
  receiveAddress: string | null;
  lastSyncedHeight: number | null;
  lastSyncedAt: string | null;
  /** Stamped once at the end of a clean explorer-driven sync run (repair +
   *  discover), separately from `lastSyncedAt` (which only the node-RPC
   *  step advances). In explorer-only mode (no local node) this is the
   *  only freshness signal that ever moves. */
  lastExplorerSyncAt: string | null;
  watchOnly: boolean;
  /** False when the wallet was created without a passphrase (kdf='none'); the
   *  signer then unlocks in one click with no passphrase prompt. */
  hasPassphrase: boolean;
  active: boolean;
}

export interface SignerSessionSummary {
  walletProfileId: string | null;
  unlocked: boolean;
  unlockedUntilEpochMs: number;
}

export interface TxSummary {
  action: string;
  sendTotalDoos: number;
  feeDoos: number;
  changeDoos: number;
  inputTotalDoos: number;
  numInputs: number;
  recipientAddress: string | null;
  txid: string | null;
  warnings: string[];
  /** The name a name-covenant action (open/bid/reveal/…) applies to. Written
   *  by the backend for name-action drafts; absent for plain sends. */
  name?: string | null;
  /** Full list of names when this draft covers more than one (batch-bid,
   *  batch-renew, etc.). Present only for batch actions; `name` in that
   *  case is a composite display label like "alpha + 1 more" that the UI
   *  MUST NOT treat as a real name — see `MergedRow.nameList`. */
  nameList?: string[] | null;
  /** The Shakedex purchase a purchase finalize draft finalizes; absent on
   *  every other draft. */
  purchaseId?: string;
  /** The transaction a Speed up child speeds up (`speed_up` drafts only). */
  parentTxid?: string;
}

/** Where a Speed up target rate came from (`speed_up.rs::TargetSource`). */
export type SpeedUpTargetSource = "estimate" | "setting" | "fallback" | "typed";

/**
 * A Speed up child's numbers as the backend builds them
 * (`speed_up.rs::SpeedUpSummary`). Rates are hsd's `getRate`, doos per kB.
 */
export interface SpeedUpSummary extends TxSummary {
  parentTxid: string;
  parentDraftId: string;
  parentIsPurchase: boolean;
  targetRatePerVbyte: number;
  targetSource: SpeedUpTargetSource;
  parentSize: number;
  parentFeeDoos: number;
  packageSize: number;
  packageFeesDoos: number;
  childSize: number;
  packageRateBefore: number;
  packageRateAfter: number;
  /** The parent's mempool deadline, unix seconds. */
  expiresAt: number;
}

/** Whether a draft can be sped up now (`commands/speed_up.rs::SpeedUpCheck`). */
export interface SpeedUpCheck {
  available: boolean;
  reason: string | null;
  expiresAt: number | null;
}

export interface TxDraftSummary {
  id: string;
  walletProfileId: string;
  action: string;
  status:
    "draft" | "signed" | "broadcast_pending" | "broadcasted" | "confirmed" | "dropped" | "failed";
  summary: TxSummary | null;
  errorMessage: string | null;
  txid: string | null;
  /** Block height the tx was mined at, once `status` is "confirmed". */
  confirmationHeight: number | null;
  createdAt: string;
  /**
   * Why the Shakedex purchase this draft sent was lost, whatever `status`
   * says: a purchase lost after it paid stays "confirmed". Null otherwise.
   */
  purchaseLostReason: string | null;
}

export interface BroadcastResult {
  draftId: string;
  txid: string;
  status: string;
}

export interface WriteCapability {
  signerUnlocked: boolean;
  broadcasterAvailable: boolean;
  canWrite: boolean;
  reason: string | null;
}

/**
 * Result of `sign_name_message`: an hsd `signmessagewithname`-compatible
 * signature over an exact message, produced with the wallet key that owns a
 * name — used for third-party domain-claim verification (e.g. Namebase).
 * Not a spend; the private key never leaves the backend.
 */
export interface NameSignature {
  /** base64 of a 64-byte compact (low-S, non-recoverable) ECDSA signature. */
  signature: string;
  /** hex-encoded 33-byte compressed public key of the owning key. */
  publicKey: string;
  /** The owner address the key derives to, for cross-checking. */
  address: string;
}

export interface WalletBalances {
  /** Spendable now — already excludes immature coinbase, like coin selection. */
  liquidDoos: number;
  nameControlDoos: number;
  nameLockupDoos: number;
  /**
   * Coinbase value the wallet owns but cannot spend yet (mined too recently for
   * the network's `coinbaseMaturity`). Included in `totalDoos`, excluded from
   * `liquidDoos`.
   */
  immatureDoos: number;
  /**
   * Blocks until the earliest immature coin becomes spendable, or `null` when
   * there are none.
   */
  immatureInBlocks: number | null;
  totalDoos: number;
}

// ---------------------------------------------------------------------------
// Read model (explorer-backed, node-free)
// ---------------------------------------------------------------------------

export interface WalletReadModel {
  address: string | null;
  watchAddresses: string[];
  balance: HsdBalance | null;
  names: HsdName[];
  transactions: WalletTransactionRow[];
  lastUpdatedAt?: string | null;
}

// ---------------------------------------------------------------------------
// Frontend UI-facing types (routing, shell status, workspace tabs, view models)
// ---------------------------------------------------------------------------

/** A name on the watchlist (`list_watchlist`). */
export interface WatchedName {
  name: string;
  addedAt: string;
  notes: string;
  tags: string;
}

/** A name's watchlist membership and cached state (`get_watchlist_status`). */
export interface WatchlistStatus {
  name: string;
  watched: boolean;
  tags: string;
  state: string | null;
  expiry: number | null;
}

/** The primary nav sections. */
export type NavKey = "wallet" | "names" | "market" | "exchange" | "activity" | "settings" | "help";

export type StatusTone = "default" | "info" | "success" | "warning" | "error";

export interface PageAction {
  label: string;
  /** Hover hint (the app's Tooltip). */
  tooltip?: string;
  /** A Lucide icon before the label. */
  icon?: import("lucide-react").LucideIcon;
  testId?: string;
  variant?: "primary" | "secondary" | "danger" | "ghost";
  disabled?: boolean;
  loading?: boolean;
  to?: string;
  onClick?: () => void;
}

export interface WorkspaceTab<T extends string> {
  key: T;
  label: string;
  description?: string;
  badge?: string | number;
  /** A muted dot after the label, explaining why the tab is mostly empty. */
  hint?: string;
}

export interface WalletTransactionRow {
  hash: string;
  direction: "send" | "receive" | "other";
  amountDoos: number;
  amountHns: number;
  address: string;
  confirmed: boolean;
  confirmations: number | null;
  height: number | null;
  timestamp: string | null;
  tone: StatusTone;
}

// ---------------------------------------------------------------------------
// Auction capability / task-state types
// ---------------------------------------------------------------------------

export type AuctionTaskState =
  | "availableToOpen"
  | "waitingForBidding"
  | "readyToBid"
  | "readyToReveal"
  | "revealBroadcastPending"
  | "revealDoneWaitingForClose"
  | "wonNeedsRegister"
  | "lostNeedsRedeem"
  | "lostUnrevealed"
  | "closedResultUnknown"
  | "transferPendingFinalize"
  | "ownedNoUrgentAction"
  | "expiringSoon"
  | "unavailableOther";

export interface NameActionCapability {
  allowed: boolean;
  reason: string | null;
}

export interface NameActionCapabilities {
  name: string;
  phase: string;
  taskState: AuctionTaskState;
  ownsName: boolean;
  /**
   * Whether the name is actually REGISTERED — an owner coin at COV_REGISTER or
   * later. `ownsName` is NOT this: during REVEAL hsd already reports the
   * highest revealer as the owner, so a wallet merely leading its own auction
   * reads as an owner while holding nothing but a REVEAL coin. The backend
   * states it so the UI stops re-deriving a wrong answer.
   */
  nameIsRegistered: boolean;
  /**
   * Whether a TRANSFER is in flight — the same `transfer_has_items` the
   * capability gates use. The phase string is a different question and the two
   * can disagree, which would leave the records section open on a name whose
   * Update is refused (editing records mid-transfer cancels the transfer).
   */
  transferPending: boolean;
  hasBidCommitment: boolean;
  /** Unspent COV_BID coin for this name — what a REVEAL actually spends.
   * Gates `canReveal`. Backend fix (Task 6 / I2 Part 3): `hasRevealCoin`
   * (below) only ever becomes true AFTER a reveal, so it can never gate
   * revealing itself — it gates `canRedeem` instead. */
  hasBidCoin: boolean;
  hasRevealCoin: boolean;
  hasOwnerCoin: boolean;
  /** The txid of the wallet's reveal broadcast, if any. Feeds the reveal
   * card's explorer link + copy button. Null until a reveal is broadcast
   * (or observed on-chain by chain scan). */
  revealTxid: string | null;
  /** The wallet's true bid value (doos) from the local commitment row, so the
   * confirm-before-broadcast panel can show the amount. Null when unknown. */
  bidValueDoos: number | null;
  /** The lockup value (doos) the wallet locked in its own BID output — the
   * amount the network sees on-chain before reveal (the true bid stays hidden
   * inside the blind). OUR own value, so the modal can show it pre-reveal
   * instead of the on-chain 0. Null when we hold no commitment for this name. */
  lockupValueDoos: number | null;
  /** How many bid commitments THIS wallet holds for this name. Multi-bid: can
   * be > 1. `bidValueDoos`/`lockupValueDoos` above are the LATEST of these,
   * shown in the modal header; this count drives the "(N of yours)" hint. */
  myBidCount: number;
  canOpen: NameActionCapability;
  canBid: NameActionCapability;
  canReveal: NameActionCapability;
  canRedeem: NameActionCapability;
  canRegister: NameActionCapability;
  canUpdate: NameActionCapability;
  canTransfer: NameActionCapability;
  canFinalize: NameActionCapability;
  canCancelTransfer: NameActionCapability;
  canRenew: NameActionCapability;
  canRevoke: NameActionCapability;
  nextActionKey: string | null;
  nextActionLabel: string | null;
  nextActionReason: string | null;
  countdownLabel: string | null;
  countdownBlocks: number | null;
  countdownHours: number | null;
  /**
   * How long this network's auction phases run, in blocks. Static per network,
   * but needed before an auction exists — to say what opening one commits to.
   * `null` when the backend could not determine the network.
   */
  auctionBiddingBlocks: number | null;
  auctionRevealBlocks: number | null;
  /**
   * The action this wallet has broadcast for the name that is still waiting
   * for a block (`"open"`, `"reveal"`, …). Until it is mined the chain reports
   * the name's previous state, so nothing phase-derived can describe it.
   */
  pendingBroadcastAction: string | null;
  /**
   * Bids placed in an EARLIER auction of the same name whose lockup is
   * stranded: never revealed, or revealed and never redeemed, and the name has
   * moved on to another auction, so it can be neither revealed nor redeemed.
   * Scoping the bids panel by auction hid these, which leaves money missing
   * with nothing on screen to explain it.
   */
  strandedBidCount: number;
  strandedLockupDoos: number;
  /**
   * Candidates for a stranded lockup that no node could be asked about
   * (offline, an unsynced node, or one that did not answer): neither stranded
   * nor cleared. Not a loss verdict; the UI says it could not check them.
   */
  strandedUncheckedCount: number;
  /**
   * Our losing reveals can no longer be redeemed: the name expires with the
   * next block and nothing else of ours sets a task. `nextActionReason` says
   * why; the modal shows it on this flag.
   */
  redeemWindowClosing: boolean;
  /**
   * Losing reveals a REDEEM would reclaim on this name, and what they are
   * worth. "Redeem" is a covenant name, not an explanation — the button says
   * what it reclaims, and this is where the figure comes from.
   */
  redeemableRevealCount: number;
  redeemableValueDoos: number;
  /**
   * The name is locked for sale through Shakedex (R27): an open listing of
   * this wallet holds it, its owner coin may sit at the lock address, and
   * every owner action is refused for the sale.
   */
  lockedForSale: boolean;
}

// ---------------------------------------------------------------------------
// Name bids (explorer-backed per-bid detail, Task 1 / Task 2)
// ---------------------------------------------------------------------------

export interface NameBid {
  txid: string | null;
  index: number | null;
  /** The public LOCKUP (doos) — an upper bound, NOT the true bid. */
  lockup: number | null;
  /** The revealed true bid (doos); null/absent pre-REVEAL for others. */
  value: number | null;
  /** Whether THIS bid has been revealed on-chain. */
  revealed: boolean | null;
  /** Winner flag (meaningful at CLOSED). */
  win: boolean | null;
  reveal: unknown | null;
  time: number | null;
  /** True iff this bid matches one of MY local bid_commitments. */
  mine: boolean;
  /** MY plaintext true bid (doos) — present only when `mine` is true. */
  myValue: number | null;
  /**
   * True for one of MY bids the chain scanner has not seen yet — still in the
   * mempool, or mined but not scanned. The index only holds BID outputs found
   * in blocks, so without this entry a just-placed bid is missing from the
   * list entirely.
   */
  pending?: boolean;
}

export interface NameBids {
  name: string;
  state: string | null;
  /** Top-level high bid (doos), populated at REVEAL/CLOSED. */
  highest: number | null;
  value: number | null;
  bids: NameBid[];
  myBidCount: number;
}

// ---------------------------------------------------------------------------
// Renewals (chain-driven, Task 3 / C3)
// ---------------------------------------------------------------------------

/** Where a renewal row's expiry data comes from. */
export type RenewalSource = "chain" | "csv-import";

/** Where the current chain height used for the computation comes from. */
export type HeightSource = "node" | "explorer" | "unknown";

/** One name in the Renewals view (`read_renewals`). */
export interface RenewalRow {
  name: string;
  state: string | null;
  renewalHeight: number | null;
  expiresAtHeight: number | null;
  blocksUntilExpire: number | null;
  daysUntilExpire: number | null;
  source: RenewalSource;
  expiringSoon: boolean;
}

/** Response of `read_renewals`. */
export interface RenewalsResponse {
  walletProfileId: string | null;
  currentHeight: number | null;
  heightSource: HeightSource;
  expiringSoonThresholdDays: number;
  names: RenewalRow[];
}

/** Result of a successful `recover_bid_commitment` call. Non-secret. */
export interface RecoveredBidCommitment {
  name: string;
  address: string;
  bidValueDoos: number;
  lockupValueDoos: number;
}

/** Result of a successful `brute_force_recover_bid` call. */
export interface BruteForcedBidCommitment extends RecoveredBidCommitment {
  /** "round" (Tier-1) or "sweep" (Tier-2 full scan). */
  tier: string;
}

// --- Shakedex (mirrors `commands/shakedex.rs` and `noncustodial/shakedex/verify.rs`) ---

/** Why a listing is not buyable (`Hidden`, tagged by `kind`). */
export type ShakedexHidden =
  | { kind: "soldOrCancelled" }
  | { kind: "failedVerification"; reason: string }
  | { kind: "expiresBeforeFinalize" }
  | { kind: "notYetValid"; firstValidInSecs: number }
  | { kind: "couldNotCheck"; reason: string }
  | { kind: "unverified" };

/** A buyable listing's verification result (`Buyable`). */
export interface ShakedexBuyable {
  currentStep: number;
  nextStep: number | null;
  lockValue: number;
  nameHeight: number;
  expiryEnd: number;
  warnExpiry: boolean;
  mtp: number;
  tip: number;
}

/** `Verdict`, tagged by `verdict`; the payload is flattened into the object. */
export type ShakedexVerdict =
  ({ verdict: "buyable" } & ShakedexBuyable) | ({ verdict: "hidden" } & ShakedexHidden);

export interface PriceStepView {
  price: number;
  lockTime: number;
  /** Seconds of the node's MTP until the step is valid (0: now), by the backend's R3 rule; null when the row is not buyable. */
  validInSecs: number | null;
}

export interface MarketRow {
  listingJson: string;
  name: string;
  verdict: ShakedexVerdict;
  kind: "buyNow" | "reverseAuction";
  currentPrice: number | null;
  nextPrice: number | null;
  nextValidInSecs: number | null;
  floorPrice: number;
  steps: PriceStepView[];
  expiresAt: number | null;
  /** Locked to one of this device's own lock addresses (R33): Buy shows disabled, with `OWN_LISTING`. */
  own: boolean;
}

export interface HiddenCounts {
  soldOrCancelled: number;
  failedVerification: number;
  expiresBeforeFinalize: number;
  notYetValid: number;
  couldNotCheck: number;
}

export interface HiddenRow {
  /** The listing's name; null when the row carries none. */
  name: string | null;
  reason: ShakedexHidden;
  /** The listing file, so a row that could not be checked can be checked again; null when it did not parse. */
  listingJson: string | null;
}

export interface MarketPage {
  rows: MarketRow[];
  hidden: HiddenCounts;
  /** False in SPV and Explorer modes, where listings cannot be checked. */
  verified: boolean;
  /** LearnHNS Market exists on mainnet only. */
  networkHasMarket: boolean;
  /** Every hidden listing with its reason, behind the counter. */
  hiddenRows: HiddenRow[];
  /** This page's number, from 1. `rows` and `hidden` count this page only. */
  page: number;
  /** How many pages the market has, at least 1. */
  pageCount: number;
}

/**
 * One price step of our listing (`commands/shakedex.rs::ListingStep`): its price and lock time.
 * The signature stays in the backend and leaves the wallet only in the listing file, once the
 * finalize into the lock is mined.
 */
export interface ShakedexListingStep {
  price: number;
  lockTime: number;
}

/** One of our listings (`commands/shakedex.rs::ListingSummary`). */
/** Every spelling of Rust's `ListingState` (`db::queries::ListingState::ALL`), camelCase as serde sends it. */
export type ShakedexListingState =
  | "locking"
  | "readyToFinalize"
  | "finalizing"
  | "listed"
  | "salePending"
  | "sold"
  | "cancelling"
  | "cancelAwaitingFinalize"
  | "cancelFinalizing"
  | "cancelled"
  | "aborted"
  | "restored"
  | "expired";

/** Rust's `MarketStatus` (where a published listing stands on LearnHNS Market), camelCase. */
export type ShakedexMarketStatus =
  | "pending"
  | "listed"
  | "replacedReuploaded"
  | "retrying"
  | "refused"
  | "stepsUnverified"
  | "reported";

/** Rust's `ListingMode`, camelCase. */
export type ShakedexListingMode = "buyNow" | "reverseAuction";

/** The `listing` object on an Owned Names row (`db::queries::ListingNameState`). */
export interface ShakedexNameListing {
  listingId: string;
  state: ShakedexListingState;
  blocksUntilFinalize: number | null;
}

/** What one search for our own locks did (R34). */
export interface FindLocksReport {
  /** False when it did not run: done already and not forced, or the node still syncing. */
  ran: boolean;
  /** The names adopted as Restored locks. */
  adopted: string[];
  /** Whether the search is now done for the profile. */
  done: boolean;
  /**
   * Whether this run read every address, judged every candidate and saw no
   * lookahead address with history: `done` stays once stamped, so only this
   * tells a run that found nothing from one that could not look.
   */
  complete: boolean;
}

/** What My listings needs to offer the search while the signer is locked (R34). */
export interface LockSearchStatus {
  done: boolean;
  /** False on a node without the address index: no search can run. */
  addressIndex: boolean;
  /** Candidates in the address history, read from the xpub alone. */
  candidates: number;
}

export interface ShakedexListingSummary {
  id: string;
  name: string;
  mode: ShakedexListingMode;
  /** Rust's `ListingState`, in camelCase. */
  state: ShakedexListingState;
  lockTxid: string | null;
  lockVout: number | null;
  paymentAddress: string | null;
  steps: ShakedexListingStep[];
  expiresAt: number | null;
  /** The signed FINALIZE into the lock; `broadcast_tx_draft` sends it. */
  finalizeDraftId: string | null;
  /** The signed cancel draft; `broadcast_tx_draft` sends it (R28). */
  cancelDraftId: string | null;
  /** The cancel's FINALIZE home, once built (R28). */
  cancelFinalizeDraftId: string | null;
  /** Blocks left until the cancel's FINALIZE is valid, at the last sync. */
  cancelBlocksRemaining: number | null;
  /** Blocks left in the transfer lockup while Locking, counted as the Owned Names row counts them; null before the lock is seen mined and in every other state. */
  blocksUntilFinalize: number | null;
  /** R35: blocks until buyers stop seeing the listing, because the name would expire before a purchase could be finalized (R9); 0 once they no longer see it. Listed and Restored rows of My listings only, counted on a node; null when unknown. */
  blocksUntilUnbuyable: number | null;
  /** Where the listing stands on LearnHNS Market; null while our current listing is not yet told. */
  marketStatus: ShakedexMarketStatus | null;
  /** The market's own refusal, or why it gave no answer. */
  marketError: string | null;
  /** RFC 3339 UTC: when the next market action on the listing is due. */
  marketRetryAt: string | null;
  /** Unix seconds: the expiry LearnHNS Market showed when last read, which can be earlier than the file's; null when not read. */
  marketExpiresAt: number | null;
  /** R23: "Publish on LearnHNS Market" was ticked (or the listing was published later from My listings). */
  publish: boolean;
}

/** One action of My listings (`commands/shakedex.rs::ListingAction`): the command's own sentence when it is refused now. */
export interface ShakedexListingAction {
  allowed: boolean;
  reason: string | null;
}

/** What a listing can do now (`ListingActions`), from the refusal function each command runs. */
export interface ShakedexListingActions {
  finalizeAndSign: ShakedexListingAction;
  lowerPrice: ShakedexListingAction;
  cancel: ShakedexListingAction;
  finalizeCancel: ShakedexListingAction;
  export: ShakedexListingAction;
  /** Turn publishing on later (`publish_refusal`): mainnet, Listed, not published, own file without a market fee. */
  publish: ShakedexListingAction;
  /** Import a Restored lock's saved listing file, or the other device's file of a listing managed elsewhere (`import_refusal`, R32, R45). */
  importFile: ShakedexListingAction;
  /** "Manage from this device" (`take_over_refusal`, R44): a Listed listing managed elsewhere. */
  manageHere: ShakedexListingAction;
}

/**
 * The listing's own draft never sent, or whose send the node may not hold
 * (`PendingSend`); `signed`: only the broadcast is left; `discardable`: never
 * sent, so `delete_tx_draft` takes it.
 */
export interface ShakedexPendingSend {
  draftId: string;
  action: string;
  signed: boolean;
  discardable: boolean;
}

/**
 * A row's prices (`ListingPrices`, tagged by `kind`), or why it has none:
 * no steps here, no node that can say the median time, a node that did not
 * say it, or a corrupted row (every action refused in the same words).
 */
export type ShakedexListingPrices =
  | { kind: "noSteps" }
  | { kind: "unverified" }
  | { kind: "couldNotCheck"; reason: string }
  | { kind: "unreadable"; reason: string }
  | {
      kind: "at";
      currentPrice: number | null;
      nextPrice: number | null;
      nextValidInSecs: number | null;
      floorPrice: number;
    };

/**
 * A reverse auction's schedule as the seller typed it (`commands/shakedex.rs::ScheduleInput`):
 * prices in HNS as text, so the backend refuses what it cannot represent.
 */
export interface ShakedexScheduleInput {
  startPrice: string;
  floorPrice: string;
  steps: number;
  intervalSecs: number;
}

/** One row of My listings (`shakedex_list_listings`). */
export interface ShakedexMyListing {
  listing: ShakedexListingSummary;
  actions: ShakedexListingActions;
  prices: ShakedexListingPrices;
  pendingSend: ShakedexPendingSend | null;
  /** R42: another device or profile of the phrase manages the listing; this device no longer uploads it. */
  managedElsewhere: boolean;
  /** R42: the price (doos) of the step seen from the other device, when it reads. */
  foreignStepPriceDoos: number | null;
  /** R43: sold at a price none of this device's steps names. */
  soldElsewhere: boolean;
  /** R43: its mined cancel is not this device's own. */
  cancelledElsewhere: boolean;
  /** R35: the window, in the network's blocks, within which `listing.blocksUntilUnbuyable` is shown (R9's 30 days, at most half the renewal window: 4320 on mainnet, 2160 on testnet, 300 on regtest). */
  unbuyableWarnBlocks: number;
  /** Blocks keep time on this network, so that count may be shown as days; false on regtest and simnet. */
  wallClockTiming: boolean;
}

export type ImportSource =
  { kind: "file"; path: string } | { kind: "text"; json: string } | { kind: "link"; url: string };

export interface MarketFeeLine {
  valueDoos: number;
  /** "1.99%", as the secure window shows it; null when the fee is no meaningful share of the price. */
  percentText: string | null;
  published: boolean;
  /** A fee output would actually be added (valid address, not dust). */
  payable: boolean;
  warning: string | null;
}

export interface PurchasePreview {
  name: string;
  priceDoos: number;
  marketFee: MarketFeeLine | null;
  networkFeeDoos: number;
  totalDoos: number;
  /** "after a finalize, 288 blocks (about 2 days) after the purchase is mined", for the profile's network. */
  finalizeWait: string;
  /** The network's transfer lockup, which the purchase waits out. */
  lockupBlocks: number;
  /** Whether that wait may be shown as a time: false on regtest and simnet. */
  wallClockTiming: boolean;
  warnExpiry: boolean;
}

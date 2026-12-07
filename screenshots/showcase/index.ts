/**
 * Bundled into the page before the app starts (see shoot.ts): answers the
 * browser mock's reads from the showcase wallet through the mock's
 * `__webqa_overrides` hook. Everything not listed here keeps the mock's own
 * answer (the market's listings among them).
 */
import * as world from "./world";
import * as exchange from "./exchange";

const now = new Date();

globalThis.__webqa_overrides = {
  list_wallet_profiles: world.profiles(now),
  get_signer_session: {
    walletProfileId: world.profiles(now)[0]!.id,
    unlocked: true,
    unlockedUntilEpochMs: now.getTime() + 3_600_000,
  },
  list_receive_addresses: world.receiveAddresses(now),
  get_wallet_balances: world.balances(),
  read_balance: world.legacyBalance(),
  read_names: world.names(),
  read_action_history: world.history(),
  // The mock's chain sits at 100,000; the showcase's names count from this tip.
  node_status: {
    binary: "hsd",
    binary_found: true,
    version: "8.0.0",
    data_dir: "",
    network: "mainnet",
    process_alive: true,
    ownership: "own",
    starting: false,
    connected: true,
    synced: true,
    height: world.HEIGHT,
    verification_progress: 1,
    headers: world.HEIGHT,
    last_error: null,
    index_mismatch: false,
    read_source: "local",
    running: true,
    tip: "0".repeat(64),
    peers: 8,
    error: null,
  },
  // The name page reads one name; the showcase's owned names answer it, so
  // Details shows their heights and values instead of "Nothing on-chain yet."
  read_name_info: (args?: Record<string, unknown>) =>
    world.names().find((n) => n.name === String(args?.name)) ?? null,
  read_name_records: (args?: Record<string, unknown>) => world.records(String(args?.name)),
  read_renewals: world.renewals(),
  read_auction_position_names: world.auctionPositionNames(),
  get_name_action_capabilities: (args?: Record<string, unknown>) =>
    world.capabilities(String(args?.name)),
  get_names_action_capabilities: (args?: Record<string, unknown>) =>
    ((args?.names as string[]) ?? []).map(world.capabilities),
  shakedex_list_listings: world.myListings(now),
  get_namebase_history_summary: world.namebaseSummary(),
  get_namebase_history: world.namebaseHistory(),
  // The exchange, enabled on mainnet over the default Nostr relays.
  exchange_overview: exchange.exchangeOverview(),
  exchange_list_offers: exchange.marketOffers(now),
  exchange_my_offers: exchange.myOffers(now),
  exchange_list_trades: exchange.trades(now),
  exchange_refresh: exchange.trades(now),
  exchange_btc_balance: exchange.btcBalance(now),
  // Rosen's quote for BNB Chain at the browser mock's own fees (its
  // `rosen_markets`, today's real ones), not its token 2 HNS quote.
  rosen_bridge_quote: (args?: Record<string, unknown>) => {
    const amount = Number(args?.valueDoos ?? 0);
    const bridgeFee = 9_531_434_672;
    const networkFee = 10_519_654;
    return {
      target: args?.target ?? "binance",
      amount,
      bridgeFee,
      networkFee,
      worstBridgeFee: bridgeFee,
      worstNetworkFee: networkFee,
      minimum: 10_019_051_043,
      receive: Math.max(0, amount - bridgeFee - networkFee),
    };
  },
};

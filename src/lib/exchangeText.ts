/**
 * The Exchange page's shared sentences, and the one predicate every button
 * on it asks whether it may act (R17).
 *
 * The backend decides whether the exchange can be used on the active profile
 * (`exchange_overview.available`) and says why not in `refusal`; that sentence
 * is shown verbatim, as the banner and as the hint of every disabled button,
 * so the page never words a refusal of its own that could drift from the
 * backend's.
 */
import type { ExchangeOverview, OfferRow, OfferSide, TradeRole } from "../types/exchange";

export const EXCHANGE_TITLE = "Exchange";
export const EXCHANGE_SUBTITLE =
  "Trade HNS for BTC with other people. Each trade is an atomic swap: both sides get paid, or both get their coins back.";

/** While `exchange_overview` has not answered (or failed): nothing may act yet. */
export const EXCHANGE_CHECKING =
  "Namehold has not finished checking whether the exchange can be used with this wallet.";
/** `available` is false but the backend sent no sentence: never leave a disabled button unexplained. */
export const EXCHANGE_UNAVAILABLE =
  "The exchange cannot be used with this wallet. Namehold did not say why.";
/** Before `exchange_enable`. */
export const EXCHANGE_NOT_ENABLED = "Enable the exchange first.";
/** The enable call to action. */
export const ENABLE_LEAD = "The exchange is off for this wallet.";
export const ENABLE_TEXT =
  "Enabling it stores the public keys of a Bitcoin account made from this wallet's recovery phrase (any BIP 84 wallet restores it from the same phrase) and of the keys your trades use. It needs the wallet unlocked and makes no transaction.";
export const ENABLED_TOAST = "Exchange enabled";

/** The beta notice at the top of the page, shown whatever the gate says. */
export const BETA_LEAD = "The exchange is in beta.";
export const BETA_TEXT =
  "A mistake in it can cost you coins. Trade small amounts first, keep this computer online until each trade has ended, and report every problem, even a small one, as a GitHub issue.";
export const REPORT_PROBLEM = "Report a problem…";

/**
 * Why nothing on the page may act, or null when it may: the backend's own
 * sentence when the exchange is unavailable here. The Enable button asks this.
 */
export function exchangeRefusal(overview: ExchangeOverview | null | undefined): string | null {
  if (overview == null) return EXCHANGE_CHECKING;
  if (!overview.available) return overview.refusal ?? EXCHANGE_UNAVAILABLE;
  return null;
}

/**
 * Why a trading action (take, create, withdraw, commit, cancel, refresh) may
 * not run, or null: the exchange's refusal, else not enabled yet.
 */
export function exchangeActionRefusal(
  overview: ExchangeOverview | null | undefined,
): string | null {
  const refusal = exchangeRefusal(overview);
  if (refusal !== null) return refusal;
  if (!overview?.enabled) return EXCHANGE_NOT_ENABLED;
  return null;
}

// --- The relay and the settings ---

/** Neither Nostr relays nor a relay are set (only on regtest and simnet, which have no default relays): the order book cannot be read, and no offer can be taken, made or withdrawn. */
export const NO_RELAY =
  "No meeting point is set. Name Nostr relays or a relay in Exchange settings to see and publish offers.";

/** Offers and messages have somewhere to go: Nostr relays or a relay. */
export function hasRelay(overview: ExchangeOverview | null | undefined): boolean {
  return overview != null && overview.meetingPoint !== "none";
}

/** Why an offer action (take, make, withdraw) may not run, or null: the gate, else no relay. */
export function offerActionRefusal(overview: ExchangeOverview | null | undefined): string | null {
  return exchangeActionRefusal(overview) ?? (hasRelay(overview) ? null : NO_RELAY);
}

/**
 * Why an action that starts a trade (a take, a new offer) may not run, or
 * null: the offer gate, else light mode's explorer refusal (`startRefusal`).
 * Withdrawing an offer does not start a trade and does not wait for it.
 */
export function startActionRefusal(overview: ExchangeOverview | null | undefined): string | null {
  return offerActionRefusal(overview) ?? overview?.startRefusal ?? null;
}

export const SOURCES_HINT =
  "Bitcoin sources are not trusted: Namehold checks every lock by proof of work and needs every source to agree.";
export const SETTINGS_SAVED_TOAST = "Exchange settings saved";
export const URL_INVALID = "Enter a URL that starts with http:// or https://";
export const SOURCE_INVALID = (line: string) =>
  `"${line}" is not a Bitcoin source: use an Esplora URL (https://…) or bitcoind+http://host:port`;
export const SOURCES_EMPTY = "Enter at least one Bitcoin source";
export const NOSTR_HINT =
  "Offers and trade messages go through these public Nostr relays, which other people run; messages are encrypted to the other side. Leave empty to use the defaults.";
export const NOSTR_INVALID = (line: string) => `"${line}" is not a Nostr relay: use wss://host`;
export const RELAY_HINT =
  "Only if you trust someone who runs namehold-relay: when set, it is used instead of the Nostr relays.";
export const AUTH_INVALID = "Enter the RPC login as user:password";
export const AUTH_SET = "A user:password is set. Leave the field empty to keep it.";
export const AUTH_CLEARED = "The stored user:password is removed when you save.";

// --- The order book ---

/** Section titles: `sell` offers are people selling HNS (the user buys), `buy` the reverse. */
export const SIDE_TITLE: Record<OfferSide, string> = { sell: "Sell HNS", buy: "Buy HNS" };
export const SIDE_SUBTITLE: Record<OfferSide, string> = {
  sell: "People selling HNS for BTC. Take one to buy HNS.",
  buy: "People buying HNS with BTC. Take one to sell HNS.",
};
export const SIDE_EMPTY: Record<OfferSide, string> = {
  sell: "Nobody is selling HNS right now.",
  buy: "Nobody is buying HNS right now.",
};
/** The user's role when taking an offer of this side. */
export function takerRole(side: OfferSide): TradeRole {
  return side === "sell" ? "buyer" : "seller";
}
/** The user's role in an offer they make. */
export function makerRole(side: OfferSide): TradeRole {
  return side === "sell" ? "seller" : "buyer";
}

export const OWN_OFFER = "This is your own offer.";
export const OFFER_UNREADABLE =
  "This offer's price or limits cannot be read, so it cannot be taken.";

/** Why an offer's Take button is disabled, or null. */
export function takeRefusal(
  overview: ExchangeOverview | null | undefined,
  offer: OfferRow,
): string | null {
  return startActionRefusal(overview) ?? (offer.own ? OWN_OFFER : null);
}

export const TAKE_BELOW_MIN = (min: string) => `This offer takes at least ${min} HNS`;
export const TAKE_ABOVE_MAX = (max: string) => `This offer takes at most ${max} HNS`;
export const TAKE_ZERO_SATS = "At this price that amount is worth less than 1 sat";
/** A take whose trade is outside the network's limits, and the amount that fits. */
export const TAKE_OUTSIDE_LIMITS = (t: {
  worth: string;
  min: string;
  max: string;
  price: string;
  tooSmall: boolean;
  hns: string;
}) =>
  `This trade is worth ${t.worth}, and a trade must be worth ${t.min} to ${t.max}. ` +
  `At ${t.price} take at ${t.tooSmall ? "least" : "most"} ${t.hns}.`;
export const TAKEN_TOAST = "Trade started · it is under My trades";

// --- Creating an offer ---

export const SMALLEST_ABOVE_AMOUNT = "The smallest part cannot be larger than the amount";
/** Under the amount fields: the network's limits, before anything is typed. */
export const TRADE_LIMITS = (min: string, max: string) =>
  `The limit is per trade: each trade must be worth ${min} to ${max}, so Bitcoin fees cannot eat it. ` +
  "The offer can be taken many times, each time as a separate trade.";
/** Under the offer's optional total. */
export const OFFER_TOTAL_HINT: Record<"sell" | "buy", string> = {
  sell: "Sell up to this much in total, in as many trades as buyers take; the offer is withdrawn when it is sold.",
  buy: "Buy up to this much in total, in as many trades as sellers take; the offer is withdrawn when it is bought.",
};
export const TOTAL_BELOW_SMALLEST = "The total cannot be smaller than the smallest trade";
/**
 * A trade below the floor: what it is worth, the floor, and what would reach
 * it (all already formatted: "4,000 sats", "4 sats/HNS", "12,500 HNS").
 */
export const TRADE_TOO_SMALL = (t: {
  worth: string;
  limit: string;
  price: string;
  hns: string;
  amount: string;
  needPrice: string;
}) =>
  `Too small: this trade is worth ${t.worth}, and a trade must be worth at least ${t.limit}. ` +
  `At ${t.price} that is ${t.hns} or more; for ${t.amount} the price would have to be at least ${t.needPrice}.`;
/** A trade above the ceiling, in the same terms. */
export const TRADE_TOO_LARGE = (t: {
  worth: string;
  limit: string;
  price: string;
  hns: string;
  amount: string;
  needPrice: string;
}) =>
  `Too large: this trade is worth ${t.worth}, and a trade can be worth at most ${t.limit}. ` +
  `At ${t.price} that is ${t.hns} or less; for ${t.amount} the price would have to be at most ${t.needPrice}.`;
/** Under the price: the order book's best prices (either part may be missing). */
export const MARKET_PRICES = (sellFrom: string | null, buyUpTo: string | null) =>
  "Order book: " +
  [sellFrom && `sell offers from ${sellFrom}`, buyUpTo && `buy offers up to ${buyUpTo}`]
    .filter(Boolean)
    .join(" · ");
export const OFFER_CREATED_TOAST = "Offer published";
export const OFFER_WITHDRAWN_TOAST = "Offer withdrawn";
export const SECURE_WINDOW_WAIT = "Confirm in the secure window…";

// --- Trades ---

export const TERMS_NOT_AGREED = "The terms are not agreed yet.";
export const COMMITTED_TOAST = "Confirmed and signed";
export const CANCELLED_TOAST = "Trade cancelled";
export const NO_TRADES = "No trades yet. Take an offer in the order book, or make your own.";
export const NO_OFFERS = "You have no offers. Make one to let others trade with you.";

// --- The BTC account ---

/** An amount of the BTC account the Bitcoin source did not give. */
export const BTC_NOT_READ_TEXT = "Not read";
export const BTC_NOT_ENABLED_TEXT =
  "Enable the exchange to get a Bitcoin account made from this wallet's recovery phrase.";
export const WITHDRAW_NO_ADDRESS = "Enter a Bitcoin address";
export const WITHDRAW_ABOVE_BALANCE = (balance: string) =>
  `That is more than your confirmed balance of ${balance}`;
export const BTC_SENT_TOAST = "BTC sent";

// --- The exchange in light mode (spec 2026-12-08 R12) ---

/** The Settings › Advanced switch. Its name is the backend's refusal's name for it. */
export const LIGHT_MODE_SWITCH = "Exchange in light mode (experimental)";
/** The one line under it. */
export const LIGHT_MODE_SWITCH_HELP =
  "In light mode your node proves that a trade's HNS lock is in a block; the explorer must agree before Namehold reveals your secret, and as a seller you are warned when it shows a spend your node has not received. While the explorer cannot be reached, no new trade starts.";

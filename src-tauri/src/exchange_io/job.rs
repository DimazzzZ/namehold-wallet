//! The exchange's background step (spec §3.3), run by the sync in the app
//! and in the daemon. What it does, and what it never does:
//!
//! - renews this profile's live offers on the relay (the heartbeat);
//! - reads the relay keys' inboxes and answers a take with this profile's
//!   **public** keys (from the stored swap-branch public key) or a pooled
//!   hash: no private key and no secret is used;
//! - records the counterparty's answer and lock announcements, after
//!   checking them against the offer, the request and the policy;
//! - runs one engine step per trade (`runner::run_step`), which sends only
//!   transactions the user signed at a Commit;
//! - hands each committed side to the watchtower, without the secret.
//!
//! It holds no signing key: `tests::exchange_layering_tests` fails if this
//! file names one.

use rusqlite::Connection;

use crate::error::AppError;
use crate::exchange_io::btc_source::BtcSource;
use crate::exchange_io::meeting::{MeetingPoint, Watchtower};
use crate::exchange_io::runner;
use crate::exchange_io::store::{self, Trade};
use crate::noncustodial::exchange::engine::{Holdings, Role, SentLog, Status};
use crate::noncustodial::exchange::keys;
use crate::noncustodial::exchange::policy::Policy;
use crate::noncustodial::exchange::relay_msg::{
    self, Body, Envelope, LockAnnouncement, Message, Side, SignedOffer, TakeRequest,
};
use crate::noncustodial::exchange::terms::{OfferView, Terms, TermsDraft};
use crate::noncustodial::exchange::watch::WatchJob;
use crate::noncustodial::network::Network;
use crate::noncustodial::node_rpc::NodeRpc;

/// How long a live offer may go without a heartbeat before it is renewed.
pub const HEARTBEAT_SECS: u64 = 60;

/// The most one tick spends on the meeting point (inboxes, announcements,
/// the heartbeat): the call under way finishes, the rest waits for the next
/// tick, so a slow relay holds back neither another profile's step nor the
/// next sync.
pub const MEETING_BUDGET_SECS: u64 = 90;
/// At most this many trades of one offer may be negotiating or awaiting the
/// Buyer's Commit at once.
pub const MAX_OPEN_PER_OFFER: usize = 3;
/// Why a maker in light mode declines a take whose lock address its light
/// wallet did not take.
pub const LIGHT_CANNOT_WATCH: &str =
    "the maker's light-mode node cannot follow this trade's HNS lock right now";

/// A trade is followed this long after it ended.
pub const FOLLOW_AFTER_END_SECS: u64 = 24 * 3600;

pub struct Ctx<'a> {
    pub conn: &'a Connection,
    pub profile_id: &'a str,
    pub network: Network,
    pub policy: Policy,
    pub node: Option<&'a dyn NodeRpc>,
    pub sources: &'a [Box<dyn BtcSource>],
    pub relay: Option<&'a dyn MeetingPoint>,
    pub watchtower: Option<&'a dyn Watchtower>,
    pub now: u64,
}

/// Something the person should hear about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A trade waits for this person's Commit until `deadline`.
    NeedsCommit {
        trade_id: String,
        deadline: u64,
    },
    Completed {
        trade_id: String,
    },
    Refunded {
        trade_id: String,
    },
    NeedsAttention {
        trade_id: String,
    },
    /// Light mode's spend alarm (spec 2026-12-08 R9): the explorer shows a
    /// spend of the Seller's HNS lock its node has not received; the BTC
    /// claim must be mined before `claim_by`.
    SpendNotShown {
        trade_id: String,
        claim_by: u64,
    },
    /// The Buyer revealed: the Seller's BTC claim must be mined before
    /// `claim_by` (spec §3.4).
    Revealed {
        trade_id: String,
        claim_by: u64,
    },
}

/// What an OS notification says about `e`.
pub fn event_text(e: &Event) -> (String, String) {
    let when = crate::noncustodial::exchange::review::time_text;
    match e {
        Event::NeedsCommit { deadline, .. } => (
            "Exchange: your confirmation is needed".into(),
            format!("Open Namehold and confirm the trade before {}.", when(*deadline)),
        ),
        Event::Revealed { claim_by, .. } => (
            "Exchange: the buyer took the HNS".into(),
            format!(
                "Namehold is claiming your BTC. Keep the background sync on until the trade completes: the claim must be mined before {}.",
                when(*claim_by)
            ),
        ),
        Event::Completed { .. } => ("Exchange: trade complete".into(), "Both sides are paid.".into()),
        Event::Refunded { .. } => (
            "Exchange: coins returned".into(),
            "The trade did not happen and your coins came back.".into(),
        ),
        Event::NeedsAttention { .. } => (
            "Exchange: a trade needs you".into(),
            "Open the Exchange page to see what happened.".into(),
        ),
        Event::SpendNotShown { claim_by, .. } => (
            "Exchange: your node missed the buyer's claim".into(),
            format!(
                "The explorer shows a spend of your HNS lock that your light-mode node has not received. Check your node's connection and Sync: the BTC must be claimed before {}.",
                when(*claim_by)
            ),
        ),
    }
}

#[derive(Debug, Default)]
pub struct TickReport {
    pub events: Vec<Event>,
    pub errors: Vec<String>,
}

/// One tick for one profile. Best effort: an error on one offer, message or
/// trade is reported and the rest go on.
pub async fn tick(ctx: &Ctx<'_>) -> TickReport {
    tick_with(ctx, None).await
}

/// [`tick`] with the explorer light mode asks (spec 2026-12-08 R7, R8).
pub async fn tick_with(
    ctx: &Ctx<'_>,
    explorer: Option<&dyn crate::exchange_io::light::LockExplorer>,
) -> TickReport {
    let mut report = TickReport::default();
    let Ok(Some(account)) = store::account(ctx.conn, ctx.profile_id) else {
        return report; // the exchange is not enabled for this profile
    };
    // The chains first: a claim or a refund never waits on the meeting
    // point, which may be a public relay that holds the connection.
    step(ctx, explorer, &mut report).await;
    if let Some(relay) = ctx.relay {
        let until =
            tokio::time::Instant::now() + std::time::Duration::from_secs(MEETING_BUDGET_SECS);
        match read_inboxes(ctx, relay, &account, until).await {
            // What arrived (terms, a lock's announcement) moves its trade
            // in this tick, not the next.
            Ok(handed) if handed > 0 => step(ctx, explorer, &mut report).await,
            Ok(_) => {}
            Err(e) => report.errors.push(e.to_string()),
        }
        if let Err(e) = reannounce(ctx, relay, until).await {
            report.errors.push(e.to_string());
        }
        if let Err(e) = heartbeat(ctx, relay, until).await {
            report.errors.push(e.to_string());
        }
    }
    if let Some(w) = ctx.watchtower {
        if let Err(e) = register_watch_jobs(ctx, w).await {
            report.errors.push(e.to_string());
        }
    }
    report
}

async fn step(
    ctx: &Ctx<'_>,
    explorer: Option<&dyn crate::exchange_io::light::LockExplorer>,
    report: &mut TickReport,
) {
    match step_trades(ctx, explorer).await {
        Ok(ev) => report.events.extend(ev),
        Err(e) => report.errors.push(e.to_string()),
    }
}

/// Whether the tick's time on the meeting point is spent.
fn spent(until: tokio::time::Instant) -> bool {
    tokio::time::Instant::now() >= until
}

async fn heartbeat(
    ctx: &Ctx<'_>,
    relay: &dyn MeetingPoint,
    until: tokio::time::Instant,
) -> Result<(), AppError> {
    // Only trades past the Buyer's Commit sell an offer out for good: takes
    // still negotiating or awaiting the Commit cost a stranger nothing, and
    // counting them would let a few unfunded takes withdraw the offer and
    // then expire. They still refuse a take above what is left (`on_take`).
    let settled: Vec<Trade> = store::trades(ctx.conn, ctx.profile_id)?
        .into_iter()
        .filter(|t| !holds_a_slot(t))
        .collect();
    for o in store::offers(ctx.conn, ctx.profile_id)? {
        if !o.live || o.network != ctx.network.as_str() {
            continue;
        }
        if o.signed.offer.expires_at <= ctx.now {
            store::withdraw_offer(ctx.conn, ctx.profile_id, &o.id)?;
            continue;
        }
        if let Some(total) = o.total_hns {
            if offer_hns_left(total, &settled, &o.id) < o.signed.offer.min_hns {
                // Sold: no whole trade is left. Withdrawn here, and on the
                // meeting point as the Withdraw command does (best effort,
                // and skipped once the tick's budget is spent: an offer that
                // is not renewed leaves it within three minutes anyway).
                store::withdraw_offer(ctx.conn, ctx.profile_id, &o.id)?;
                if !spent(until) {
                    let _ = relay
                        .withdraw_offer(
                            &o.signed,
                            &relay_msg::sign_withdraw(&o.relay_key, &o.id),
                            &o.relay_key,
                        )
                        .await;
                }
                continue;
            }
        }
        if o.last_published_at
            .is_some_and(|t| t + HEARTBEAT_SECS > ctx.now)
        {
            continue;
        }
        if spent(until) {
            break;
        }
        let err = relay
            .publish_offer(&o.signed, &o.relay_key)
            .await
            .err()
            .map(|e| e.to_string());
        store::set_offer_published(ctx.conn, &o.id, ctx.now, err.as_deref())?;
    }
    Ok(())
}

/// Whether a trade takes one of its offer's [`MAX_OPEN_PER_OFFER`] slots:
/// it is still negotiating or awaiting the Buyer's Commit. A trade that
/// ended frees its slot at once, not when it stops being followed
/// ([`FOLLOW_AFTER_END_SECS`] later): three takes left to expire would
/// otherwise close the offer to everyone for a day (QA 2026-11-10, Q5).
pub fn holds_a_slot(t: &Trade) -> bool {
    !t.finished
        && !t.status.as_ref().is_some_and(Status::is_terminal)
        && t.holdings.as_ref().is_none_or(|h| !h.committed)
}

/// What is left of an offer's `total` (doos): every trade of the offer
/// counts, unless its coins came back or never moved (refunded, expired,
/// declined), so the maker never trades more than the total.
pub fn offer_hns_left(total: u64, trades: &[Trade], offer_id: &str) -> u64 {
    trades
        .iter()
        .filter(|t| t.offer.offer.id() == offer_id)
        .filter(|t| t.declined.is_none())
        .filter(|t| {
            !matches!(
                t.status,
                Some(Status::Refunded { .. }) | Some(Status::Expired)
            )
        })
        .fold(total, |left, t| left.saturating_sub(t.hns_amount))
}

/// Every relay key this profile reads: its live offers' and its open
/// trades'. A maker's trade uses its offer's key, and is read on it even
/// after the offer was withdrawn (by hand, expired, or sold out with this
/// very trade still under way), or the counterparty's lock announcement
/// would go unread.
fn inbox_keys(ctx: &Ctx<'_>) -> Result<Vec<secp256k1::SecretKey>, AppError> {
    let mut keys = Vec::new();
    for o in store::offers(ctx.conn, ctx.profile_id)? {
        if o.live {
            keys.push(o.relay_key);
        }
    }
    for t in store::trades(ctx.conn, ctx.profile_id)? {
        if !t.finished {
            keys.push(t.relay_key);
        }
    }
    keys.sort_by_key(relay_msg::relay_pubkey_hex);
    keys.dedup();
    Ok(keys)
}

/// Reads the inboxes in turn, from where the order stands this minute, until
/// the tick's budget is spent; returns how many messages were handed over.
async fn read_inboxes(
    ctx: &Ctx<'_>,
    relay: &dyn MeetingPoint,
    account: &store::Account,
    until: tokio::time::Instant,
) -> Result<usize, AppError> {
    let mut keys = inbox_keys(ctx)?;
    if !keys.is_empty() {
        let turn = (ctx.now / 60) as usize % keys.len();
        keys.rotate_left(turn);
    }
    let mut handed = 0;
    for secret in keys {
        if spent(until) {
            break;
        }
        let key = relay_msg::relay_pubkey_hex(&secret);
        let cursor = store::inbox_cursor(ctx.conn, &key)?;
        let (msgs, next) = relay
            .inbox(&secret, ctx.network.as_str(), cursor.as_deref())
            .await?;
        handed += msgs.len();
        for m in msgs {
            if let Err(e) = handle(ctx, relay, account, &m).await {
                eprintln!("exchange: message {} dropped: {e}", m.message.trade_id);
            }
        }
        store::set_inbox_cursor(ctx.conn, ctx.profile_id, &key, next.as_deref())?;
    }
    Ok(handed)
}

fn offer_view(o: &SignedOffer) -> OfferView<'_> {
    OfferView {
        offer_id: "",
        network: &o.offer.network,
        price_msat_per_hns: o.offer.price_msat_per_hns,
        min_hns: o.offer.min_hns,
        max_hns: o.offer.max_hns,
    }
}

fn reply(
    ctx: &Ctx<'_>,
    from: &secp256k1::SecretKey,
    to: &str,
    offer_id: &str,
    trade_id: &str,
    body: Body,
) -> Result<Envelope, AppError> {
    Message {
        version: relay_msg::MSG_VERSION,
        network: ctx.network.as_str().to_owned(),
        offer_id: offer_id.to_owned(),
        trade_id: trade_id.to_owned(),
        from: relay_msg::relay_pubkey_hex(from),
        to: to.to_owned(),
        sent_at: ctx.now,
        body,
    }
    .sign(from)
}

async fn handle(
    ctx: &Ctx<'_>,
    relay: &dyn MeetingPoint,
    account: &store::Account,
    e: &Envelope,
) -> Result<(), AppError> {
    let m = &e.message;
    match &m.body {
        Body::Take(req) => on_take(ctx, relay, account, m, req).await,
        Body::Accept { terms } => on_accept(ctx, m, terms).await,
        Body::BtcLocked(a) => on_btc_locked(ctx, m, a),
        Body::HnsLocked(a) => on_hns_locked(ctx, m, a),
        Body::Decline { reason } => on_decline(ctx, m, reason),
    }
}

/// A take of one of our offers: answer with our public half of the terms.
async fn on_take(
    ctx: &Ctx<'_>,
    relay: &dyn MeetingPoint,
    account: &store::Account,
    m: &Message,
    req: &TakeRequest,
) -> Result<(), AppError> {
    let offers = store::offers(ctx.conn, ctx.profile_id)?;
    let Some(o) = offers.into_iter().find(|o| o.id == m.offer_id && o.live) else {
        return Err(AppError::InvalidInput(
            "a take of an offer that is not ours or not live".into(),
        ));
    };
    if relay_msg::relay_pubkey_hex(&o.relay_key) != m.to {
        return Err(AppError::InvalidInput("a take sent to another key".into()));
    }
    if store::trade(ctx.conn, ctx.profile_id, &m.trade_id)?.is_some() {
        return Ok(()); // already answered
    }
    let decline = |reason: &str| {
        reply(
            ctx,
            &o.relay_key,
            &m.from,
            &m.offer_id,
            &m.trade_id,
            Body::Decline {
                reason: reason.into(),
            },
        )
    };
    let trades = store::trades(ctx.conn, ctx.profile_id)?;
    if let Some(total) = o.total_hns {
        let left = offer_hns_left(total, &trades, &o.id);
        if req.hns_amount > left {
            let reason = format!(
                "only {} are left on this offer",
                crate::noncustodial::types::doos_to_hns_string(left)
            );
            relay.send(&decline(&reason)?, &o.relay_key).await?;
            return Ok(());
        }
    }
    let open = trades
        .iter()
        .filter(|t| t.offer.offer.id() == o.id && holds_a_slot(t))
        .count();
    if open >= MAX_OPEN_PER_OFFER {
        relay
            .send(
                &decline("the maker has too many trades open on this offer")?,
                &o.relay_key,
            )
            .await?;
        return Ok(());
    }
    let role = match o.side {
        Side::Sell => Role::Seller,
        Side::Buy => Role::Buyer,
    };
    let parse_pk = |s: &str| -> Result<[u8; 33], AppError> {
        let mut b = [0u8; 33];
        hex::decode_to_slice(s, &mut b)
            .map_err(|_| AppError::InvalidInput("a key in the take is malformed".into()))?;
        Ok(b)
    };
    let taker_hns = parse_pk(&req.hns_pubkey)?;
    let taker_btc = parse_pk(&req.btc_pubkey)?;
    let taker_relay = parse_pk(&m.from)?;
    let maker_relay = parse_pk(&m.to)?;
    let (index, hash, secret_nonce) = match role {
        Role::Seller => {
            let Some(h) = req.hash.as_deref() else {
                relay
                    .send(&decline("a buyer's take carries the hash")?, &o.relay_key)
                    .await?;
                return Ok(());
            };
            let mut hb = [0u8; 32];
            hex::decode_to_slice(h, &mut hb)
                .map_err(|_| AppError::InvalidInput("the take's hash is malformed".into()))?;
            (
                store::take_trade_indexes(ctx.conn, ctx.profile_id, 1)?,
                hb,
                None,
            )
        }
        Role::Buyer => {
            if req.hash.is_some() {
                relay
                    .send(&decline("a seller's take carries no hash")?, &o.relay_key)
                    .await?;
                return Ok(());
            }
            match store::take_hash(ctx.conn, ctx.profile_id)? {
                Some((i, h, n)) => (i, h, Some(n)),
                None => {
                    relay
                        .send(
                            &decline(
                                "the maker has no trade left on this offer; it must renew it",
                            )?,
                            &o.relay_key,
                        )
                        .await?;
                    return Ok(());
                }
            }
        }
    };
    let (my_hns, my_btc) = keys::trade_pubkeys(&account.swap_xpub, index)?;
    let draft = match role {
        Role::Seller => TermsDraft {
            network: ctx.network.as_str(),
            offer_id: &o.id,
            trade_id: &m.trade_id,
            hns_amount: req.hns_amount,
            price_msat_per_hns: o.signed.offer.price_msat_per_hns,
            hash,
            seller_hns_refund_pubkey: my_hns,
            buyer_hns_claim_pubkey: taker_hns,
            buyer_btc_refund_pubkey: taker_btc,
            seller_btc_claim_pubkey: my_btc,
            seller_relay_pubkey: maker_relay,
            buyer_relay_pubkey: taker_relay,
            start: ctx.now,
        },
        Role::Buyer => TermsDraft {
            network: ctx.network.as_str(),
            offer_id: &o.id,
            trade_id: &m.trade_id,
            hns_amount: req.hns_amount,
            price_msat_per_hns: o.signed.offer.price_msat_per_hns,
            hash,
            seller_hns_refund_pubkey: taker_hns,
            buyer_hns_claim_pubkey: my_hns,
            buyer_btc_refund_pubkey: my_btc,
            seller_btc_claim_pubkey: taker_btc,
            seller_relay_pubkey: taker_relay,
            buyer_relay_pubkey: maker_relay,
            start: ctx.now,
        },
    };
    let terms = Terms::from_draft(&draft, &ctx.policy)?;
    let view = OfferView {
        offer_id: &o.id,
        ..offer_view(&o.signed)
    };
    if let Err(e) = terms.check(&ctx.policy, &view, ctx.now) {
        relay.send(&decline(&e.to_string())?, &o.relay_key).await?;
        return Ok(());
    }
    // Light mode: the lock address is watched before the terms are kept
    // (spec 2026-12-08 R3), or there is no trade.
    let light = ctx.node.filter(|n| n.light_wallet());
    if let Some(n) = light {
        if let Err(e) = crate::exchange_io::light::ensure_watched(n, &terms).await {
            eprintln!(
                "exchange: take {}: lock address not watched: {e}",
                m.trade_id
            );
            relay
                .send(&decline(LIGHT_CANNOT_WATCH)?, &o.relay_key)
                .await?;
            return Ok(());
        }
    }
    let mut t = Trade {
        profile_id: ctx.profile_id.to_owned(),
        trade_id: m.trade_id.clone(),
        network: ctx.network.as_str().to_owned(),
        role,
        maker: true,
        offer: o.signed.clone(),
        trade_index: index,
        relay_key: o.relay_key,
        counterparty_key: Some(m.from.clone()),
        hns_amount: terms.hns_amount,
        btc_sats: terms.btc_amount,
        price_msat: terms.price_msat_per_hns,
        terms: Some(terms.clone()),
        holdings: Some(uncommitted(role, &terms)),
        status: None,
        declined: None,
        last_error: None,
        watchtower: "none".into(),
        hns_lock: None,
        request: None,
        secret_nonce,
        terminal_at: None,
        finished: false,
        version: 0,
        created_at: ctx.now,
        updated_at: ctx.now,
    };
    store::insert_trade(ctx.conn, &t)?;
    store::update_trade(ctx.conn, &mut t, ctx.now)?;
    if light.is_some() {
        store::mark_light_watched(ctx.conn, ctx.profile_id, &t.trade_id, ctx.now)?;
    }
    let accept = reply(
        ctx,
        &o.relay_key,
        &m.from,
        &o.id,
        &m.trade_id,
        Body::Accept {
            terms: Box::new(terms),
        },
    )?;
    relay.send(&accept, &o.relay_key).await
}

pub fn uncommitted(role: Role, terms: &Terms) -> Holdings {
    Holdings {
        role,
        terms: terms.clone(),
        committed: false,
        secret: None,
        hns_claim: None,
        btc_funding_hex: None,
        btc_refunds: Vec::new(),
        hns_funding_hex: None,
        hns_refund_hex: None,
        btc_claims: Vec::new(),
        btc_lock: None,
        hns_lock: None,
        sent: SentLog::default(),
    }
}

/// The maker's answer to our take: keep it only if it is exactly what we
/// asked for, under the offer we took and the policy, and in light mode only
/// once its lock address is watched (spec 2026-12-08 R3).
async fn on_accept(ctx: &Ctx<'_>, m: &Message, terms: &Terms) -> Result<(), AppError> {
    let Some(mut t) = store::trade(ctx.conn, ctx.profile_id, &m.trade_id)? else {
        return Err(AppError::InvalidInput(
            "an answer to a trade we do not have".into(),
        ));
    };
    if t.maker || t.terms.is_some() {
        return Ok(());
    }
    let refuse = |why: &str| {
        Err(AppError::InvalidInput(format!(
            "the maker's terms are refused: {why}"
        )))
    };
    if m.from != t.offer.offer.maker_relay_pubkey {
        return refuse("not from the offer's maker");
    }
    let Some(req) = &t.request else {
        return refuse("we have no record of our request");
    };
    let mine = relay_msg::relay_pubkey_hex(&t.relay_key);
    let (my_relay, their_relay) = match t.role {
        Role::Buyer => (&terms.buyer_relay_pubkey, &terms.seller_relay_pubkey),
        Role::Seller => (&terms.seller_relay_pubkey, &terms.buyer_relay_pubkey),
    };
    if *my_relay != mine || *their_relay != m.from {
        return refuse("the relay keys are not ours and the maker's");
    }
    let (my_hns, my_btc) = match t.role {
        Role::Buyer => (
            &terms.buyer_hns_claim_pubkey,
            &terms.buyer_btc_refund_pubkey,
        ),
        Role::Seller => (
            &terms.seller_hns_refund_pubkey,
            &terms.seller_btc_claim_pubkey,
        ),
    };
    if *my_hns != req.hns_pubkey || *my_btc != req.btc_pubkey {
        return refuse("our keys were changed");
    }
    if t.role == Role::Buyer && Some(&terms.hash) != req.hash.as_ref() {
        return refuse("our hash was changed");
    }
    if terms.trade_id != t.trade_id || terms.hns_amount != req.hns_amount {
        return refuse("another trade or amount");
    }
    let offer_id = t.offer.offer.id();
    let view = OfferView {
        offer_id: &offer_id,
        ..offer_view(&t.offer)
    };
    terms.check(&ctx.policy, &view, ctx.now)?;
    let light = ctx.node.filter(|n| n.light_wallet());
    if let Some(n) = light {
        crate::exchange_io::light::ensure_watched(n, terms).await?;
    }
    t.counterparty_key = Some(m.from.clone());
    t.btc_sats = terms.btc_amount;
    t.holdings = Some(uncommitted(t.role, terms));
    t.terms = Some(terms.clone());
    if store::update_trade(ctx.conn, &mut t, ctx.now)? && light.is_some() {
        store::mark_light_watched(ctx.conn, ctx.profile_id, &t.trade_id, ctx.now)?;
    }
    Ok(())
}

fn counterparty_trade(ctx: &Ctx<'_>, m: &Message, terms_id: &str) -> Result<Trade, AppError> {
    let Some(t) = store::trade(ctx.conn, ctx.profile_id, &m.trade_id)? else {
        return Err(AppError::InvalidInput(
            "a message about a trade we do not have".into(),
        ));
    };
    let Some(terms) = &t.terms else {
        return Err(AppError::InvalidInput(
            "a lock announced before the terms".into(),
        ));
    };
    let theirs = match t.role {
        Role::Buyer => &terms.seller_relay_pubkey,
        Role::Seller => &terms.buyer_relay_pubkey,
    };
    if *theirs != m.from || terms.id() != terms_id {
        return Err(AppError::InvalidInput(
            "a lock announced by someone else or for other terms".into(),
        ));
    }
    Ok(t)
}

/// The Buyer's BTC lock: recorded so the Seller's step can check it on
/// Bitcoin (proven there, never on this message's word).
fn on_btc_locked(ctx: &Ctx<'_>, m: &Message, a: &LockAnnouncement) -> Result<(), AppError> {
    let mut t = counterparty_trade(ctx, m, &a.terms_id)?;
    if t.role != Role::Seller {
        return Ok(());
    }
    crate::noncustodial::exchange::btc_htlc::parse_txid(&a.txid)?;
    if let Some(h) = t.holdings.as_mut() {
        if h.btc_lock.is_none() {
            h.btc_lock = Some(crate::noncustodial::exchange::engine::LockRef {
                txid: a.txid.clone(),
                vout: a.vout,
            });
        }
    }
    store::update_trade(ctx.conn, &mut t, ctx.now).map(|_| ())
}

/// The Seller's HNS lock: shown on the trade; the Buyer's step finds the
/// lock by its address on its own node.
fn on_hns_locked(ctx: &Ctx<'_>, m: &Message, a: &LockAnnouncement) -> Result<(), AppError> {
    let mut t = counterparty_trade(ctx, m, &a.terms_id)?;
    // The counterparty's word goes into requests (the explorer's path, R8):
    // a transaction id and nothing else.
    if a.txid.len() != 64 || !a.txid.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(AppError::InvalidInput(
            "an HNS lock announced with a malformed transaction id".into(),
        ));
    }
    if t.role == Role::Buyer && t.hns_lock.is_none() {
        t.hns_lock = Some((a.txid.clone(), a.vout));
        // Preferred, never trusted: the Buyer's observer takes this coin
        // only if it is exactly the lock, and the earliest one otherwise.
        if let Some(h) = t.holdings.as_mut() {
            h.hns_lock = Some(crate::noncustodial::exchange::engine::LockRef {
                txid: a.txid.clone(),
                vout: a.vout,
            });
        }
        store::update_trade(ctx.conn, &mut t, ctx.now)?;
    }
    Ok(())
}

/// A decline ends a trade only before our Commit: after it, the chains
/// decide.
fn on_decline(ctx: &Ctx<'_>, m: &Message, reason: &str) -> Result<(), AppError> {
    let Some(mut t) = store::trade(ctx.conn, ctx.profile_id, &m.trade_id)? else {
        return Ok(());
    };
    let expected = t
        .counterparty_key
        .clone()
        .unwrap_or_else(|| t.offer.offer.maker_relay_pubkey.clone());
    if m.from != expected {
        return Err(AppError::InvalidInput("a decline from someone else".into()));
    }
    if t.holdings.as_ref().is_some_and(|h| h.committed) {
        return Ok(());
    }
    t.declined = Some(reason.chars().take(200).collect());
    t.status = Some(Status::Expired);
    t.terminal_at = Some(ctx.now);
    t.finished = true;
    store::update_trade(ctx.conn, &mut t, ctx.now).map(|_| ())
}

/// The status to store after a step. A trade that already ended keeps its
/// final status when this step could not read a chain: "refunded" must not
/// fall back to "can't check" for the length of a source outage, count its
/// coins as locked again and announce the refund a second time once the
/// source is back (QA 2026-11-10, Q7). `read_failed` is the runner's: a chain
/// was not read, so `now` rests on missing data; a failed send does not
/// count. A step that read every chain decides as before, so a reorg can
/// still reopen a trade, and only such a step ends the following of one.
pub fn settled_status(before: Option<&Status>, now: Status, read_failed: bool) -> Status {
    match before {
        Some(b) if read_failed && b.is_terminal() && !now.is_terminal() => b.clone(),
        _ => now,
    }
}

async fn step_trades(
    ctx: &Ctx<'_>,
    explorer: Option<&dyn crate::exchange_io::light::LockExplorer>,
) -> Result<Vec<Event>, AppError> {
    let mut events = Vec::new();
    // The send gates read the remote-node opt-in from the settings.
    let settings = crate::db::queries::get_settings(ctx.conn)?;
    // Light mode: every open trade's lock address watched first (spec
    // 2026-12-08 R4). A node that was asked to reread shows less than the
    // chain until it is done: this step then reads nothing of HNS.
    let mut node = ctx.node;
    if let Some(n) = ctx.node.filter(|n| n.light_wallet()) {
        match crate::exchange_io::light::prepare_step(
            ctx.conn,
            ctx.profile_id,
            ctx.network,
            n,
            explorer,
            ctx.now,
        )
        .await
        {
            Ok(p) => {
                for e in p.errors {
                    eprintln!("exchange: {}: {e}", ctx.profile_id);
                }
                if p.reread {
                    node = None;
                }
            }
            Err(e) => {
                eprintln!("exchange: {}: light mode: {e}", ctx.profile_id);
                node = None;
            }
        }
    }
    let hns_io = node.map(|n| runner::HnsIo {
        node: n,
        settings: &settings,
        network: ctx.network,
    });
    for mut t in store::trades(ctx.conn, ctx.profile_id)? {
        if t.finished || t.network != ctx.network.as_str() {
            continue;
        }
        let Some(mut h) = t.holdings.clone() else {
            // Negotiating: give up after the Buyer's funding window.
            if t.created_at + ctx.policy.buyer_fund_window < ctx.now {
                t.status = Some(Status::Expired);
                t.terminal_at = Some(ctx.now);
                t.finished = true;
                store::update_trade(ctx.conn, &mut t, ctx.now)?;
            }
            continue;
        };
        let stored = t.clone();
        let rep = runner::run_step_with(
            hns_io.as_ref(),
            explorer,
            ctx.sources,
            &mut h,
            ctx.now,
            &ctx.policy,
        )
        .await;
        let mut step = rep.step;
        let mut alarm_told = false;
        // Light mode: the Seller's spend alarm (spec 2026-12-08 R9), asked
        // after the step's own sends, so it stops nothing.
        if let (Some(n), Some(terms)) = (node.filter(|n| n.light_wallet()), t.terms.as_ref()) {
            if t.role == Role::Seller && h.committed {
                if let Some((s, tell)) =
                    seller_alarm(ctx, n, explorer, &t.trade_id, terms, &step.status).await
                {
                    step.status = s;
                    alarm_told = tell;
                }
            }
        }
        let before = t.status.clone();
        step.status = settled_status(before.as_ref(), step.status, rep.read_failed);
        let mut new_events = Vec::new();
        if before.as_ref() != Some(&step.status) {
            match (&step.status, t.role) {
                (Status::AwaitingBuyerCommit { deadline }, Role::Buyer)
                | (Status::AwaitingSellerCommit { deadline }, Role::Seller) => {
                    new_events.push(Event::NeedsCommit {
                        trade_id: t.trade_id.clone(),
                        deadline: *deadline,
                    })
                }
                (Status::Claiming { .. }, Role::Seller)
                    if !matches!(before, Some(Status::Claiming { .. })) =>
                {
                    new_events.push(Event::Revealed {
                        trade_id: t.trade_id.clone(),
                        // A trade with no terms has no Revealed event to
                        // time; 0 reads as "now" in the notification.
                        claim_by: t.terms.as_ref().map(|x| x.btc_refund_time).unwrap_or(0),
                    })
                }
                (Status::Completed, _) => new_events.push(Event::Completed {
                    trade_id: t.trade_id.clone(),
                }),
                (Status::Refunded { .. }, _) => new_events.push(Event::Refunded {
                    trade_id: t.trade_id.clone(),
                }),
                (
                    Status::NeedsAttention {
                        reason: crate::noncustodial::exchange::engine::Attention::SpendNotShown,
                        ..
                    },
                    _,
                ) => {
                    // Told once per alarm, whatever the status did between
                    // two syncs (`alarm_told`).
                }
                (Status::NeedsAttention { .. }, _) => new_events.push(Event::NeedsAttention {
                    trade_id: t.trade_id.clone(),
                }),
                _ => {}
            }
        }
        if alarm_told {
            new_events.push(Event::SpendNotShown {
                trade_id: t.trade_id.clone(),
                // A trade with no terms has no alarm; 0 reads as "now".
                claim_by: t.terms.as_ref().map(|x| x.btc_refund_time).unwrap_or(0),
            });
        }
        if step.status.is_terminal() {
            let at = *t.terminal_at.get_or_insert(ctx.now);
            // Only a step that read both chains may stop following a trade:
            // an ending kept through a failed read is not a fresh fact.
            if !rep.read_failed && at + FOLLOW_AFTER_END_SECS < ctx.now {
                t.finished = true;
            }
        } else {
            t.terminal_at = None;
        }
        t.last_error = (!rep.errors.is_empty()).then(|| rep.errors.join("; "));
        t.status = Some(step.status);
        t.holdings = Some(h);
        // A step that changes nothing writes nothing: every write moves the
        // trade's version, and a Commit window open across such a write
        // would be refused for a change that never happened (QA 2026-11-15).
        if t.status == stored.status
            && t.holdings == stored.holdings
            && t.last_error == stored.last_error
            && t.terminal_at == stored.terminal_at
            && t.finished == stored.finished
        {
            continue;
        }
        // Only the writer whose step was stored tells the person, so the app
        // and the daemon do not both notify.
        if store::update_trade(ctx.conn, &mut t, ctx.now)? {
            events.extend(new_events);
        }
    }
    Ok(events)
}

/// The Seller's spend alarm for one trade (spec 2026-12-08 R9): the status
/// that replaces `status` when it is raised, and whether the Seller is to be
/// told now (the first time only), or `None`. Judged while the lock waits for
/// its spend (confirmed, the reveal or the refund ahead) and, once a reread
/// was asked for it, whatever a rolled-back node shows meanwhile: a reread
/// resets the node's chain, so a node kept from the Buyer's claim shows the
/// lock unconfirmed again, which is no end of the alarm. A claim seen or a
/// refund ends it. It replaces only a status that waits; another reason for
/// attention keeps its own.
async fn seller_alarm(
    ctx: &Ctx<'_>,
    node: &dyn NodeRpc,
    explorer: Option<&dyn crate::exchange_io::light::LockExplorer>,
    trade_id: &str,
    terms: &Terms,
    status: &Status,
) -> Option<(Status, bool)> {
    use crate::exchange_io::light;
    use crate::noncustodial::exchange::engine::{Attention, Chain};
    let ended = matches!(
        status,
        Status::Claiming { .. }
            | Status::Completed
            | Status::Refunding { .. }
            | Status::Refunded { .. }
            | Status::Expired
    );
    let lock_confirmed = matches!(
        status,
        Status::AwaitingReveal { .. }
            | Status::AwaitingRefund {
                chain: Chain::Hns,
                ..
            }
    );
    let waiting = lock_confirmed
        || matches!(
            status,
            Status::AwaitingHnsLock { .. }
                | Status::CannotCheck { chain: Chain::Hns }
                | Status::NeedsAttention {
                    reason: Attention::SpendNotShown,
                    ..
                }
        );
    let active = store::light_marks(ctx.conn, ctx.profile_id, trade_id)
        .map(|m| m.alarm_reread_at.is_some())
        // A record that cannot be read: judged as on a first sighting.
        .unwrap_or(false);
    if ended {
        if let Err(e) = light::clear_spend_alarm(ctx.conn, ctx.profile_id, trade_id) {
            eprintln!("exchange: {trade_id}: spend alarm: {e}");
        }
        return None;
    }
    if !waiting || (!lock_confirmed && !active) {
        return None;
    }
    match light::spend_alarm(
        ctx.conn,
        ctx.profile_id,
        ctx.network,
        node,
        explorer,
        trade_id,
        terms,
        ctx.now,
    )
    .await
    {
        Ok(light::SpendAlarm::Raised) => {
            let tell = store::mark_light_alarm_told(ctx.conn, ctx.profile_id, trade_id, ctx.now)
                // Not recorded: told now, and maybe once more.
                .unwrap_or(true);
            Some((
                Status::NeedsAttention {
                    reason: Attention::SpendNotShown,
                    chain: Chain::Hns,
                },
                tell,
            ))
        }
        Ok(_) => None,
        Err(e) => {
            eprintln!("exchange: {trade_id}: spend alarm: {e}");
            None
        }
    }
}

/// The spend alarm alone, for a light-mode profile whose node is not ready
/// for a step (it rereads, or is behind): the step does not run, but a
/// Seller whose node is kept from the Buyer's claim must still hear of it.
/// Only trades whose alarm already asked for a reread are judged; nothing is
/// read from the node but whether its wallet has the explorer's
/// transactions, and nothing is sent. Returns the events to tell.
pub async fn alarm_pass(
    ctx: &Ctx<'_>,
    explorer: Option<&dyn crate::exchange_io::light::LockExplorer>,
) -> Result<Vec<Event>, AppError> {
    let Some(node) = ctx.node.filter(|n| n.light_wallet()) else {
        return Ok(Vec::new());
    };
    let mut events = Vec::new();
    for mut t in store::trades(ctx.conn, ctx.profile_id)? {
        if t.finished || t.role != Role::Seller || t.network != ctx.network.as_str() {
            continue;
        }
        let (Some(terms), Some(status)) = (t.terms.clone(), t.status.clone()) else {
            continue;
        };
        if store::light_marks(ctx.conn, ctx.profile_id, &t.trade_id)?
            .alarm_reread_at
            .is_none()
        {
            continue;
        }
        let Some((raised, tell)) =
            seller_alarm(ctx, node, explorer, &t.trade_id, &terms, &status).await
        else {
            continue;
        };
        if t.status.as_ref() != Some(&raised) {
            t.status = Some(raised);
            store::update_trade(ctx.conn, &mut t, ctx.now)?;
        }
        if tell {
            events.push(Event::SpendNotShown {
                trade_id: t.trade_id.clone(),
                claim_by: terms.btc_refund_time,
            });
        }
    }
    Ok(events)
}

async fn register_watch_jobs(ctx: &Ctx<'_>, w: &dyn Watchtower) -> Result<(), AppError> {
    for mut t in store::trades(ctx.conn, ctx.profile_id)? {
        if t.finished || t.watchtower == "registered" {
            continue;
        }
        let Some(h) = &t.holdings else { continue };
        if !h.committed {
            continue;
        }
        let job = WatchJob::from_holdings(h);
        t.watchtower = match w.watch(&job).await {
            Ok(_) => "registered".into(),
            Err(e) => {
                eprintln!("exchange: watchtower refused {}: {e}", t.trade_id);
                "failed".into()
            }
        };
        store::update_trade(ctx.conn, &mut t, ctx.now)?;
    }
    Ok(())
}

/// How often a lock is announced again while the other side waits for it.
pub const REANNOUNCE_EVERY_SECS: u64 = 300;

/// Announce our lock again while the counterparty still waits for it (QA
/// finding: a relay down at the Commit lost the only announcement, and the
/// Seller cannot find the Buyer's BTC lock without it).
async fn reannounce(
    ctx: &Ctx<'_>,
    relay: &dyn MeetingPoint,
    until: tokio::time::Instant,
) -> Result<(), AppError> {
    for t in store::trades(ctx.conn, ctx.profile_id)? {
        let (Some(h), Some(terms)) = (&t.holdings, &t.terms) else {
            continue;
        };
        if t.finished || !h.committed {
            continue;
        }
        let waiting = |s: &Option<Status>| {
            matches!(
                s,
                Some(Status::AwaitingBtcLock { .. })
                    | Some(Status::AwaitingSellerCommit { .. })
                    | Some(Status::AwaitingHnsLock { .. })
                    | Some(Status::AwaitingReveal { .. })
                    | Some(Status::CannotCheck { .. })
                    | Some(Status::NeedsAttention {
                        reason: crate::noncustodial::exchange::engine::Attention::SpendNotShown,
                        ..
                    })
            )
        };
        if !waiting(&t.status) {
            continue;
        }
        let (to, body) = match t.role {
            Role::Buyer => {
                let Some(l) = &h.btc_lock else { continue };
                (
                    terms.seller_relay_pubkey.clone(),
                    Body::BtcLocked(LockAnnouncement {
                        terms_id: terms.id(),
                        txid: l.txid.clone(),
                        vout: l.vout,
                    }),
                )
            }
            Role::Seller => {
                let Some(l) = &h.hns_lock else { continue };
                (
                    terms.buyer_relay_pubkey.clone(),
                    Body::HnsLocked(LockAnnouncement {
                        terms_id: terms.id(),
                        txid: l.txid.clone(),
                        vout: l.vout,
                    }),
                )
            }
        };
        let key = (ctx.profile_id.to_owned(), t.trade_id.clone());
        let last = announced().lock().ok().and_then(|m| m.get(&key).copied());
        if !announce_due(last, ctx.now) {
            continue;
        }
        if spent(until) {
            break;
        }
        let e = reply(
            ctx,
            &t.relay_key,
            &to,
            &t.offer.offer.id(),
            &t.trade_id,
            body,
        )?;
        // Recorded only once the relay took it: an announcement that failed
        // is tried again on the next step, not a period later.
        relay.send(&e, &t.relay_key).await?;
        if let Ok(mut m) = announced().lock() {
            m.insert(key, ctx.now);
        }
    }
    Ok(())
}

/// When this process last announced each trade's lock. In memory only: a
/// restart announces again at once, which is what a restart should do.
fn announced() -> &'static std::sync::Mutex<std::collections::HashMap<(String, String), u64>> {
    static LAST: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(String, String), u64>>,
    > = std::sync::OnceLock::new();
    LAST.get_or_init(Default::default)
}

/// Whether a lock is announced on this step: never yet by this process, or
/// a period ago. It used to be "on a step that falls in the first minute of
/// a period", which a step every 70 to 130 seconds can miss: after a relay
/// outage the next announcement came 8 min 39 s later, out of the Seller's
/// 20 minutes (QA 2026-11-11, Q8).
pub fn announce_due(last: Option<u64>, now: u64) -> bool {
    last.is_none_or(|t| now >= t.saturating_add(REANNOUNCE_EVERY_SECS))
}

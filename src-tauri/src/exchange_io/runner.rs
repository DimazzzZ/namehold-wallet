//! One engine step with its IO (spec R13): read both chains, ask the engine,
//! send what it returns, record when each kind was first sent. The daemon,
//! the app and the watchtower all call [`run_step`]; none of them signs.
//!
//! Sending is honest (spec 2026-10-07): hsd answers `sendrawtransaction`
//! with the txid whatever its mempool does, so an HNS send is reported sent
//! only once the node has the transaction (`taken_by_node_with_client`).
//! A Bitcoin send goes to every source, and is sent once one accepts it.
//!
//! Every HNS send passes `rpc::broadcast_gates` first, like every other send
//! of the wallet (CODING_STANDARDS §Rust layering): a read-only source, a
//! remote node without the opt-in, or a node on another chain sends nothing.

use std::collections::HashMap;

use crate::error::AppError;
use crate::exchange_io::btc_source::BtcSource;
use crate::exchange_io::{btc_observe, hns_observe};
use crate::noncustodial::exchange::engine::{self, Action, Holdings, SpendKind, Step};
use crate::noncustodial::exchange::policy::Policy;
use crate::noncustodial::network::Network;
use crate::noncustodial::node_rpc::NodeRpc;
use crate::noncustodial::rpc;
use crate::noncustodial::tx_evidence::{taken_by_node_with_client, Taken};

/// The HNS node a step reads and sends through, with what the send gates
/// need: the settings (the remote-node opt-in) and the trade's network.
pub struct HnsIo<'a> {
    pub node: &'a dyn NodeRpc,
    pub settings: &'a HashMap<String, String>,
    pub network: Network,
}

/// What a step did, for the trade's record and the screen.
#[derive(Debug)]
pub struct StepReport {
    pub step: Step,
    /// Why a chain could not be read, or a send failed.
    pub errors: Vec<String>,
    /// A chain was not read this step (its node or every source failed, or
    /// no node may be used): the status then rests on missing data. A send
    /// that failed does not set it.
    pub read_failed: bool,
    /// Kinds sent and taken in this step.
    pub sent: Vec<SpendKind>,
}

/// Send one HNS transaction; `Ok(true)` when the node took it. Refused by
/// the gates before anything reaches the node.
///
/// Light mode (spec 2026-12-08 R10): an SPV node cannot say whether its
/// peers took a transaction, and its wallet learns one only once it is mined.
/// A transaction the light wallet has in a block is not sent again; any other
/// is sent, and `Ok(true)` then means the node took it to relay, whatever
/// its peers do. The engine asks for it again on every step until it is
/// mined, since in light mode a transaction in no block is no lock or spend.
pub async fn send_hns(io: &HnsIo<'_>, tx_hex: &str) -> Result<bool, AppError> {
    rpc::broadcast_gates(io.node, io.settings, Some(io.network.as_str())).await?;
    let node = io.node;
    let raw = hex::decode(tx_hex).map_err(|_| AppError::InvalidInput("tx is not hex".into()))?;
    let txid = crate::noncustodial::tx::Transaction::decode(&raw)?.txid();
    if node.light_wallet() {
        // Any answer but the wallet's own transaction in a block (none, an
        // error, a reply without a block hash) sends it again: a resend
        // costs nothing, and only a mined one may stop them.
        let mined = node
            .get_raw_transaction(&txid)
            .await
            .is_ok_and(|t| t.get("blockhash").is_some_and(|b| b.is_string()));
        if !mined {
            node.send_raw_transaction(tx_hex).await?;
        }
        return Ok(true);
    }
    // Already known (mempool or chain): nothing to send.
    if node.get_raw_transaction(&txid).await.is_ok() {
        return Ok(true);
    }
    node.send_raw_transaction(tx_hex).await?;
    Ok(matches!(
        taken_by_node_with_client(node, tx_hex, &txid).await,
        Taken::Yes | Taken::Mined(_)
    ))
}

/// Send one Bitcoin transaction to every source; `Ok` once one accepts it.
pub async fn send_btc(sources: &[Box<dyn BtcSource>], tx_hex: &str) -> Result<(), AppError> {
    let mut last = None;
    let mut ok = false;
    for s in sources {
        match s.broadcast(tx_hex).await {
            Ok(_) => ok = true,
            Err(e) => last = Some(e),
        }
    }
    if ok {
        Ok(())
    } else {
        Err(last
            .unwrap_or_else(|| AppError::InvalidInput("no Bitcoin source is configured".into())))
    }
}

/// Read, decide, send. `h.sent` is updated for every kind the chains took;
/// the caller stores `h` and the report.
pub async fn run_step(
    hns_io: Option<&HnsIo<'_>>,
    sources: &[Box<dyn BtcSource>],
    h: &mut Holdings,
    now: u64,
    p: &Policy,
) -> StepReport {
    run_step_with(hns_io, None, sources, h, now, p).await
}

/// [`run_step`] with the explorer a light-mode Buyer's step asks (spec
/// 2026-12-08 R7). A full node's step asks it nothing.
pub async fn run_step_with(
    hns_io: Option<&HnsIo<'_>>,
    explorer: Option<&dyn crate::exchange_io::light::LockExplorer>,
    sources: &[Box<dyn BtcSource>],
    h: &mut Holdings,
    now: u64,
    p: &Policy,
) -> StepReport {
    let mut errors = Vec::new();
    let mut sent = Vec::new();
    let hns = match hns_io {
        Some(io) => match hns_observe::observe(
            io.node,
            &h.terms,
            h.hns_lock.as_ref(),
            h.role == crate::noncustodial::exchange::engine::Role::Seller,
        )
        .await
        {
            Ok(mut v) => {
                // Light mode: a Buyer's lock counts as confirmed only with
                // the explorer's agreement (spec 2026-12-08 R7); without it
                // the step waits, and refunds after the reveal deadline as
                // any trade whose lock was never confirmed.
                if crate::exchange_io::light::needs_agreement(io.node, h) {
                    if let Some(l) = v.lock.as_mut() {
                        if l.spend.is_none()
                            && l.confirmations >= h.terms.hns_confirmations
                            && !crate::exchange_io::light::explorer_agreement(
                                io.node,
                                explorer,
                                &l.outpoint.txid,
                            )
                            .await
                        {
                            l.confirmations = 0;
                            errors.push(crate::exchange_io::env::EXPLORER_NOT_CONFIRMING.into());
                        }
                    }
                }
                Some(v)
            }
            Err(e) => {
                errors.push(format!("HNS: {e}"));
                None
            }
        },
        None => None,
    };
    let btc = match btc_observe::observe(sources, h).await {
        Ok(v) => Some(v),
        Err(e) => {
            errors.push(format!("Bitcoin: {e}"));
            None
        }
    };
    let read_failed = hns.is_none() || btc.is_none();
    let step = engine::step(h, hns.as_ref(), btc.as_ref(), now, p);
    for a in &step.actions {
        match a {
            Action::SendHns { kind, tx_hex } => {
                let Some(io) = hns_io else { continue };
                // The secret may be public the moment the claim leaves: record
                // the reveal before sending, so no later step refunds BTC on
                // the belief that it never left.
                if *kind == SpendKind::HnsClaim {
                    record(h, *kind, now);
                }
                match send_hns(io, tx_hex).await {
                    Ok(true) => {
                        record(h, *kind, now);
                        sent.push(*kind);
                    }
                    Ok(false) => errors.push(format!("HNS: the node did not take the {kind:?}")),
                    Err(e) => errors.push(format!("HNS: sending the {kind:?} failed: {e}")),
                }
            }
            Action::SendBtc { kind, tx_hex, .. } => match send_btc(sources, tx_hex).await {
                Ok(()) => {
                    record(h, *kind, now);
                    sent.push(*kind);
                }
                Err(e) => errors.push(format!("Bitcoin: sending the {kind:?} failed: {e}")),
            },
        }
    }
    StepReport {
        step,
        errors,
        read_failed,
        sent,
    }
}

fn record(h: &mut Holdings, kind: SpendKind, now: u64) {
    match kind {
        SpendKind::HnsClaim => {
            h.sent.hns_claim_at.get_or_insert(now);
        }
        SpendKind::HnsRefund => {
            h.sent.hns_refund_at.get_or_insert(now);
        }
        SpendKind::BtcClaim => {
            h.sent.btc_claim_first_at.get_or_insert(now);
        }
        SpendKind::BtcRefund => {
            h.sent.btc_refund_first_at.get_or_insert(now);
        }
        SpendKind::HnsFunding | SpendKind::BtcFunding => {}
    }
}

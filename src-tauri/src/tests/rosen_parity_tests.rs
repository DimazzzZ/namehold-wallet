//! Parity of `crate::noncustodial::rosen` with completed production bridges:
//! each vector is a mainnet Handshake transaction Rosen bridged, with the
//! destination Rosen's API reported for it (`tests/vectors/rosen/`).

use crate::noncustodial::actions::PlanOutput;
use crate::noncustodial::address;
use crate::noncustodial::network::Network;
use crate::noncustodial::rosen::{
    chunk_outputs, decode_outputs, encode_address, payload, Target, LOCK_ADDRESS,
};
use crate::noncustodial::tx::Transaction;
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    source_tx_id: String,
    to_chain: String,
    to_address: String,
}

fn vectors_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/rosen")
}

/// Every event with its transaction's outputs in the form the app plans
/// them (a version-0 20-byte hash as its `hs1q…` address).
fn vectors() -> Vec<(Event, Vec<PlanOutput>)> {
    let events: Vec<Event> =
        serde_json::from_str(&std::fs::read_to_string(vectors_dir().join("events.json")).unwrap())
            .unwrap();
    assert_eq!(events.len(), 8, "every production bridge is a vector");
    events
        .into_iter()
        .map(|ev| {
            let raw =
                std::fs::read_to_string(vectors_dir().join(format!("{}.hex", ev.source_tx_id)))
                    .unwrap();
            let tx = Transaction::decode(&hex::decode(raw.trim()).unwrap()).unwrap();
            assert_eq!(tx.txid(), ev.source_tx_id, "the fixture is its event's tx");
            let outputs = tx
                .outputs
                .iter()
                .map(|o| PlanOutput {
                    value: o.value,
                    address: match <[u8; 20]>::try_from(o.address.hash.as_slice()) {
                        Ok(h) if o.address.version == 0 => {
                            address::encode_p2wpkh(Network::Main, &h).unwrap()
                        }
                        _ => format!("v{}:{}", o.address.version, hex::encode(&o.address.hash)),
                    },
                    covenant_type: o.covenant.covenant_type,
                    covenant_items_hex: o.covenant.items.iter().map(hex::encode).collect(),
                })
                .collect();
            (ev, outputs)
        })
        .collect()
}

fn value_address(outputs: &[PlanOutput]) -> Vec<(u64, String)> {
    outputs
        .iter()
        .map(|o| (o.value, o.address.clone()))
        .collect()
}

fn key(o: &PlanOutput) -> (u64, &str, u8, &[String]) {
    (o.value, &o.address, o.covenant_type, &o.covenant_items_hex)
}

#[test]
fn rosen_parity_every_production_bridge_decodes_to_its_event() {
    for (ev, outputs) in vectors() {
        let decoded = decode_outputs(Network::Main, &value_address(&outputs))
            .unwrap_or_else(|e| panic!("{}: {e}", ev.source_tx_id));
        let target = Target::from_api_name(&ev.to_chain).unwrap();
        assert_eq!(decoded.target, target, "{}", ev.source_tx_id);
        assert_eq!(
            hex::encode(&decoded.addr_bytes),
            hex::encode(encode_address(target, &ev.to_address).unwrap()),
            "{} ({})",
            ev.source_tx_id,
            ev.to_chain
        );
    }
}

#[test]
fn rosen_parity_our_outputs_equal_the_production_outputs() {
    for (ev, outputs) in vectors() {
        let target = Target::from_api_name(&ev.to_chain).unwrap();
        let decoded = decode_outputs(Network::Main, &value_address(&outputs)).unwrap();
        let ours = chunk_outputs(
            Network::Main,
            &payload(
                target,
                decoded.bridge_fee,
                decoded.network_fee,
                &encode_address(target, &ev.to_address).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        // The chunks precede the lock; a production bridge may also put its
        // change there, which is not part of the payload. Every chunk value
        // (1000..=1003) is kept, so an extra production chunk would show.
        let lock = outputs
            .iter()
            .position(|o| o.address == LOCK_ADDRESS)
            .unwrap();
        assert_eq!(outputs[lock].covenant_type, 0, "{}", ev.source_tx_id);
        assert_eq!(
            ours.iter().map(key).collect::<Vec<_>>(),
            outputs[..lock]
                .iter()
                .filter(|o| (1000..1004).contains(&o.value))
                .map(key)
                .collect::<Vec<_>>(),
            "{} ({})",
            ev.source_tx_id,
            ev.to_chain
        );
    }
}

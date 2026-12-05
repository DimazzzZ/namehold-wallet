//! Rosen's fee config, route gate and event status (`providers/rosen.rs`).
//!
//! The fixtures are **recorded** on 2026-12-05: `rosen_fee_box.json` is the
//! Ergo explorer's whole page of unspent boxes holding the MinFeeNFT
//! (`/api/v1/boxes/unspent/byTokenId/e2ed4d64…`, 59 boxes, one of them also
//! holding the HNS token), `rosen_assets.json` is
//! `app.rosen.tech/api/v1/assets?chain=handshake` and `rosen_events.json` is
//! `app.rosen.tech/api/v1/events?fromChain=handshake&limit=50` (all 8 Handshake
//! events of that day).

use serde_json::{json, Value};

use crate::noncustodial::rosen::{Target, LOCK_ADDRESS};
use crate::providers::rosen::{
    event_for_tx, fee_config_from_box, highest_declared_fee, quote, quote_for_lock, route_open,
    select_fee_box, worst_fee_config, FeeConfig, RosenClient,
};

const FEE_BOX_PAGE: &str = include_str!("fixtures/rosen_fee_box.json");
const ASSETS: &str = include_str!("fixtures/rosen_assets.json");
const EVENTS: &str = include_str!("fixtures/rosen_events.json");

const MIN_FEE_NFT: &str = "e2ed4d64393222db666f20e67803e9e6fbe6d64531e14ff52ddd95615b0cbf17";

fn json_of(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

fn fee_box() -> Value {
    select_fee_box(&json_of(FEE_BOX_PAGE)).unwrap()
}

fn cfg(bridge_fee: u64, network_fee: u64, ratio_bp: u64) -> FeeConfig {
    FeeConfig {
        target: Target::Binance,
        start_height: 357_734,
        bridge_fee,
        network_fee,
        ratio_bp,
    }
}

#[test]
fn rosen_provider_selects_the_one_box_holding_the_hns_token() {
    let b = fee_box();
    assert_eq!(
        b["boxId"],
        "a7cfc6874cb9c444c5ecd4e615961a3da431b913b7b6aeecf410457519b46488"
    );
}

#[test]
fn rosen_provider_refuses_no_fee_box_or_two_of_them() {
    let page = json_of(FEE_BOX_PAGE);
    let hns = fee_box();
    let others: Vec<Value> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["boxId"] != hns["boxId"])
        .cloned()
        .collect();
    let err = select_fee_box(&json!({ "items": others })).unwrap_err();
    assert!(err.to_string().contains("fee could not be read"), "{err}");

    let two = json!({ "items": [hns.clone(), hns.clone()] });
    assert!(select_fee_box(&two).is_err());

    // Rosen's own reader takes a box only if it holds exactly these two tokens.
    let mut third = hns.clone();
    third["assets"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "tokenId": "00", "amount": 1 }));
    assert!(select_fee_box(&json!({ "items": [third] })).is_err());

    assert!(select_fee_box(&json!({})).is_err());
}

#[test]
fn rosen_provider_config_in_force_is_chosen_by_handshake_height() {
    let b = fee_box();
    // Rosen takes a config once the source height is strictly above its start.
    let first = fee_config_from_box(&b, Target::Cardano, 357_735).unwrap();
    assert_eq!(
        first,
        FeeConfig {
            target: Target::Cardano,
            start_height: 357_734,
            bridge_fee: 9_531_434_672,
            network_fee: 558_050_250,
            ratio_bp: 50,
        }
    );
    assert_eq!(
        fee_config_from_box(&b, Target::Cardano, 358_745).unwrap(),
        first
    );

    let second = fee_config_from_box(&b, Target::Cardano, 358_746).unwrap();
    assert_eq!(second.start_height, 358_745);
    assert_eq!(second.network_fee, 461_958_138);

    // The network fee is the target chain's column.
    assert_eq!(
        fee_config_from_box(&b, Target::Ergo, 357_735)
            .unwrap()
            .network_fee,
        40_057_961
    );
    assert_eq!(
        fee_config_from_box(&b, Target::Ethereum, 357_735)
            .unwrap()
            .network_fee,
        7_140_145
    );
    assert_eq!(
        fee_config_from_box(&b, Target::Binance, 357_735)
            .unwrap()
            .network_fee,
        10_519_654
    );

    // At or below every config's start there is no config in force.
    let err = fee_config_from_box(&b, Target::Cardano, 357_734).unwrap_err();
    assert!(err.to_string().contains("fee could not be read"), "{err}");
    assert!(fee_config_from_box(&b, Target::Cardano, 1).is_err());
}

#[test]
fn rosen_provider_config_is_not_chosen_by_box_order_alone() {
    // Configs out of start order: Rosen would take the last-listed one that
    // starts below the height (here the older), not the newest; refused.
    let mut b = fee_box();
    let regs = &mut b["additionalRegisters"];
    for r in ["R5", "R6", "R7", "R9"] {
        let v: Vec<Value> =
            serde_json::from_str(regs[r]["renderedValue"].as_str().unwrap()).unwrap();
        let swapped = json!([v[1], v[0]]).to_string();
        regs[r]["renderedValue"] = json!(swapped);
    }
    assert!(fee_config_from_box(&b, Target::Cardano, 358_746).is_err());
}

#[test]
fn rosen_provider_refuses_a_box_without_handshake_or_the_target() {
    let b = fee_box();
    let mut no_target = b.clone();
    no_target["additionalRegisters"]["R6"]["renderedValue"] =
        json!("[[9531434672,9531434672,-1,9531434672,9531434672,9531434672],[9531434672,9531434672,-1,9531434672,9531434672,9531434672]]");
    assert!(fee_config_from_box(&no_target, Target::Cardano, 358_746).is_err());
    assert!(fee_config_from_box(&no_target, Target::Ergo, 358_746).is_ok());

    let mut no_hns_height = b.clone();
    no_hns_height["additionalRegisters"]["R5"]["renderedValue"] = json!(
        "[[136187718,977916,14258509,1926469,26512390,357734],[137525752,978850,14288494,1931479,26562545,-1]]"
    );
    assert!(fee_config_from_box(&no_hns_height, Target::Ergo, 358_746).is_err());

    let mut garbled = b;
    garbled["additionalRegisters"]["R7"]["renderedValue"] = json!("not json");
    assert!(fee_config_from_box(&garbled, Target::Ergo, 358_746).is_err());
}

#[test]
fn rosen_provider_ratio_wins_for_a_large_amount() {
    let amount = 3_000_000_000_000;
    let q = quote(
        &cfg(9_531_434_672, 40_057_961, 50),
        &cfg(9_531_434_672, 40_057_961, 50),
        None,
        amount,
    );
    assert_eq!(q.bridge_fee, amount * 50 / 10_000);
    assert_eq!(q.network_fee, 40_057_961);
    assert_eq!(q.receive, amount - q.bridge_fee - q.network_fee);

    // A small amount pays the flat fee.
    let q = quote(
        &cfg(9_531_434_672, 40_057_961, 50),
        &cfg(9_531_434_672, 40_057_961, 50),
        None,
        20_000_000_000,
    );
    assert_eq!(q.bridge_fee, 9_531_434_672);
}

#[test]
fn rosen_provider_a_higher_declared_fee_is_a_floor_and_a_lower_one_is_ignored() {
    let c = cfg(9_531_434_672, 40_057_961, 50);
    let amount = 20_000_000_000;
    // The floor raises what may be charged and the minimum, never what the
    // payload declares or what arrives.
    let q = quote(&c, &c, Some(9_900_000_000), amount);
    assert_eq!(q.bridge_fee, 9_531_434_672);
    assert_eq!(q.worst_bridge_fee, 9_900_000_000);
    assert_eq!(
        q.minimum,
        ((9_900_000_000u64 + 40_057_961) * 105).div_ceil(100)
    );
    assert_eq!(q.receive, amount - 9_531_434_672 - 40_057_961);
    let q = quote(&c, &c, Some(3_899_836_597), amount);
    assert_eq!(q.worst_bridge_fee, 9_531_434_672);
    assert_eq!(q, quote(&c, &c, None, amount));

    let events = json_of(EVENTS);
    assert_eq!(highest_declared_fee(&events, 357_734), Some(9_531_434_672));
    // Only events at or after the config's start count.
    assert_eq!(highest_declared_fee(&events, 358_679), Some(9_531_434_672));
    assert_eq!(highest_declared_fee(&events, 358_680), None);
    let mut items = events["items"].as_array().unwrap().clone();
    items.push(
        json!({ "fromChain": "handshake", "height": 358_700, "bridgeFee": 12_000_000_000u64 }),
    );
    items.push(json!({ "fromChain": "ergo", "height": 358_700, "bridgeFee": "99000000000" }));
    items.push(json!({ "fromChain": "handshake", "height": 358_000, "bridgeFee": "99000000000" }));
    let events = json!({ "items": items });
    assert_eq!(highest_declared_fee(&events, 358_100), Some(12_000_000_000));
}

#[test]
fn rosen_provider_minimum_has_a_five_percent_margin() {
    let q = quote(
        &cfg(9_531_434_672, 10_519_654, 50),
        &cfg(9_531_434_672, 10_519_654, 50),
        None,
        1,
    );
    let sum: u64 = 9_531_434_672 + 10_519_654;
    // ceil(1.05 × 9_541_954_326) = 10_019_052_042.3 → 10_019_052_043
    assert_eq!(q.minimum, 10_019_052_043);
    assert_eq!(q.minimum, (sum * 105).div_ceil(100));
    assert_eq!(q.receive, 0);
    assert_eq!(q.amount, 1);
    assert_eq!(q.target, Target::Binance);

    // An exact multiple needs no rounding.
    assert_eq!(
        quote(&cfg(100, 0, 0), &cfg(100, 0, 0), None, 0).minimum,
        105
    );
    // The ratio may push the fee past u64 without wrapping.
    let q = quote(&cfg(1, 1, 10_000), &cfg(1, 1, 10_000), None, u64::MAX);
    assert_eq!(q.bridge_fee, u64::MAX);
    assert_eq!(q.minimum, u64::MAX);
    assert_eq!(q.receive, 0);
}

#[test]
fn rosen_provider_quote_serializes_in_camel_case() {
    let q = quote(&cfg(1, 2, 0), &cfg(1, 2, 0), None, 10);
    let v = serde_json::to_value(&q).unwrap();
    assert!(v.get("bridgeFee").is_some() && v.get("networkFee").is_some());
}

#[test]
fn rosen_provider_route_is_open_only_at_the_pinned_lock() {
    let assets = json_of(ASSETS);
    assert!(route_open(&assets));

    let mut moved = assets.clone();
    moved["items"][0]["lockedPerAddress"][0]["address"] =
        json!("hs1qqcxmzq37dzfhgpdaa2hjf5znm3rssxw5hj9myc");
    assert!(!route_open(&moved));

    let mut renamed = assets.clone();
    renamed["items"][0]["id"] = json!("hns2");
    assert!(!route_open(&renamed));

    let mut not_native = assets.clone();
    not_native["items"][0]["isNative"] = json!(false);
    assert!(!route_open(&not_native));

    assert!(!route_open(&json!({ "items": [] })));
    assert_eq!(
        assets["items"][0]["lockedPerAddress"][0]["address"],
        LOCK_ADDRESS
    );
}

#[test]
fn rosen_provider_event_status_is_found_by_source_txid() {
    let events = json_of(EVENTS);
    let full = events["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| {
            e["sourceTxId"]
                .as_str()
                .unwrap()
                .starts_with("dc9789973b30")
        })
        .unwrap()["sourceTxId"]
        .as_str()
        .unwrap()
        .to_string();
    let s = event_for_tx(&events, &full).unwrap();
    assert_eq!(s.status, "COMPLETED");
    assert_eq!(s.to_chain, "binance");
    assert_eq!(
        s.payment_tx_id.as_deref(),
        Some("0xb2117d17f16838d5a7d4144c5327d96a8991d97dcd119d17851a249dbfd596fa")
    );
    assert!(
        s.url.starts_with("https://app.rosen.tech/events/") && s.url.len() == 30 + 64,
        "an event with an id links its own page: {}",
        s.url
    );
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["toChain"], "binance");
    assert!(v.get("paymentTxId").is_some());

    assert!(event_for_tx(&events, &"00".repeat(32)).is_none());

    let pending = json!({ "items": [{ "sourceTxId": "ab", "status": "PENDING", "toChain": "ergo", "paymentTxId": null }] });
    let s = event_for_tx(&pending, "ab").unwrap();
    assert_eq!(s.payment_tx_id, None);
    assert_eq!(s.url, "https://app.rosen.tech/events");
}

#[tokio::test]
async fn rosen_provider_client_reads_through_mockito() {
    let mut ergo = mockito::Server::new_async().await;
    let mut rosen = mockito::Server::new_async().await;
    let box_path = format!("/api/v1/boxes/unspent/byTokenId/{MIN_FEE_NFT}");
    let _boxes = ergo
        .mock("GET", box_path.as_str())
        .match_query(mockito::Matcher::Any)
        .with_body(FEE_BOX_PAGE)
        .create_async()
        .await;
    let _assets = rosen
        .mock("GET", "/api/v1/assets")
        .match_query(mockito::Matcher::UrlEncoded(
            "chain".into(),
            "handshake".into(),
        ))
        .with_body(ASSETS)
        .create_async()
        .await;
    let _events = rosen
        .mock("GET", "/api/v1/events")
        .match_query(mockito::Matcher::UrlEncoded(
            "fromChain".into(),
            "handshake".into(),
        ))
        .with_body(EVENTS)
        .create_async()
        .await;

    let client = RosenClient::new(&ergo.url(), &rosen.url());
    let b = client.fee_box().await.unwrap();
    assert_eq!(b["boxId"], fee_box()["boxId"]);
    assert!(route_open(&client.assets().await.unwrap()));
    assert_eq!(
        client.handshake_events().await.unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        8
    );

    let mut down = mockito::Server::new_async().await;
    let _err = down
        .mock("GET", box_path.as_str())
        .match_query(mockito::Matcher::Any)
        .with_status(500)
        .create_async()
        .await;
    let _err2 = down
        .mock(
            "GET",
            mockito::Matcher::Regex("^/api/v1/(assets|events)".into()),
        )
        .with_status(500)
        .create_async()
        .await;
    let client = RosenClient::new(&down.url(), &down.url());
    let err = client.fee_box().await.unwrap_err();
    assert!(err.to_string().contains("fee could not be read"), "{err}");
    let err = client.assets().await.unwrap_err();
    assert!(
        err.to_string().contains("bridge status could not be read"),
        "{err}"
    );
    assert!(client.handshake_events().await.is_err());
}

#[tokio::test]
async fn rosen_provider_fee_box_pages_through_the_explorer() {
    // Two pages: the HNS box sits on the second one.
    let page = json_of(FEE_BOX_PAGE);
    let items = page["items"].as_array().unwrap();
    let hns_at = items
        .iter()
        .position(|b| b["boxId"] == fee_box()["boxId"])
        .unwrap();
    let mut rest: Vec<Value> = items.clone();
    let hns = rest.remove(hns_at);
    let first = json!({ "items": rest, "total": 59 });
    let second = json!({ "items": [hns], "total": 59 });

    let mut ergo = mockito::Server::new_async().await;
    let box_path = format!("/api/v1/boxes/unspent/byTokenId/{MIN_FEE_NFT}");
    let _p1 = ergo
        .mock("GET", box_path.as_str())
        .match_query(mockito::Matcher::UrlEncoded("offset".into(), "0".into()))
        .with_body(first.to_string())
        .create_async()
        .await;
    let _p2 = ergo
        .mock("GET", box_path.as_str())
        .match_query(mockito::Matcher::UrlEncoded("offset".into(), "58".into()))
        .with_body(second.to_string())
        .create_async()
        .await;
    let client = RosenClient::new(&ergo.url(), "http://127.0.0.1:9");
    assert_eq!(client.fee_box().await.unwrap()["boxId"], fee_box()["boxId"]);
}

#[test]
fn rosen_provider_default_mainnet_builds() {
    let _ = RosenClient::default_mainnet();
}

#[test]
fn rosen_provider_lock_takes_the_max_with_a_config_starting_within_the_lookahead() {
    let b = fee_box();
    // Tip 358_700: the first config is in force, the second (start 358_745)
    // begins within 72 blocks. Ethereum's network fee rises, Cardano's falls.
    let eth = worst_fee_config(&b, Target::Ethereum, 358_700).unwrap();
    assert_eq!(eth.start_height, 357_734);
    assert_eq!(eth.network_fee, 131_206_210);
    assert_eq!(eth.bridge_fee, 9_531_434_672);
    assert_eq!(eth.ratio_bp, 50);
    let ada = worst_fee_config(&b, Target::Cardano, 358_700).unwrap();
    assert_eq!(ada.network_fee, 558_050_250);
    // 358_673 + 1 + 72 = 358_746: the second start is just inside.
    assert_eq!(
        worst_fee_config(&b, Target::Ethereum, 358_673)
            .unwrap()
            .network_fee,
        131_206_210
    );
}

#[test]
fn rosen_provider_lock_ignores_a_config_starting_beyond_the_lookahead() {
    let b = fee_box();
    // 358_672 + 1 + 72 = 358_745: the second start is not below it.
    let eth = worst_fee_config(&b, Target::Ethereum, 358_672).unwrap();
    assert_eq!(
        eth,
        fee_config_from_box(&b, Target::Ethereum, 358_673).unwrap()
    );
    assert_eq!(eth.network_fee, 7_140_145);
}

#[test]
fn rosen_provider_lock_lands_one_block_past_the_tip() {
    let b = fee_box();
    // Tip 357_733: the lock lands at 357_734, not above the first start.
    assert!(worst_fee_config(&b, Target::Ergo, 357_733).is_err());
    assert_eq!(
        worst_fee_config(&b, Target::Ergo, 357_734)
            .unwrap()
            .start_height,
        357_734
    );
    // Tip 358_745: the lock lands at 358_746, so the second config alone.
    let eth = worst_fee_config(&b, Target::Ethereum, 358_745).unwrap();
    assert_eq!(eth.start_height, 358_745);
    assert_eq!(
        worst_fee_config(&b, Target::Cardano, 358_745)
            .unwrap()
            .network_fee,
        461_958_138
    );
    // Tip 358_744: lands at 358_745, still the first, maxed with the second.
    assert_eq!(
        worst_fee_config(&b, Target::Cardano, 358_744)
            .unwrap()
            .start_height,
        357_734
    );
    // A later config that drops the target refuses the lock.
    let mut b = b;
    b["additionalRegisters"]["R6"]["renderedValue"] =
        json!("[[9531434672,9531434672,9531434672,9531434672,9531434672,9531434672],[9531434672,9531434672,-1,9531434672,9531434672,9531434672]]");
    assert!(worst_fee_config(&b, Target::Cardano, 358_700).is_err());
}

#[test]
fn rosen_provider_a_forged_fee_box_at_another_address_is_ignored() {
    let mut page = json_of(FEE_BOX_PAGE);
    let real = fee_box();
    let mut forged = real.clone();
    forged["boxId"] = json!("f".repeat(64));
    forged["address"] = json!("9hagwneHKMBJHN7pnR8WLwD2ne5NQpWWECLEdwxbS9Bm3iigmkZ");
    page["items"].as_array_mut().unwrap().push(forged.clone());
    assert_eq!(select_fee_box(&page).unwrap()["boxId"], real["boxId"]);

    // The real box alone, moved to another address, is no fee box.
    let mut moved = real;
    moved["address"] = forged["address"].clone();
    let err = select_fee_box(&json!({ "items": [moved] })).unwrap_err();
    assert!(err.to_string().contains("fee could not be read"), "{err}");
}

/// `count` Handshake events numbered from `first`, oldest first as Rosen
/// lists them; event `i` has source txid `i` as 64 hex digits.
fn numbered_events(first: u64, count: u64, total: u64) -> String {
    let items: Vec<Value> = (first..first + count)
        .map(|i| {
            json!({
                "id": i, "fromChain": "handshake", "toChain": "ergo", "height": 1000 + i,
                "bridgeFee": (i * 10).to_string(), "sourceTxId": format!("{i:064x}"),
                "status": "COMPLETED", "paymentTxId": null
            })
        })
        .collect();
    // Rosen sends the count as a string.
    json!({ "items": items, "total": total.to_string() }).to_string()
}

fn events_query(offset: &str, limit: &str) -> mockito::Matcher {
    mockito::Matcher::AllOf(vec![
        mockito::Matcher::UrlEncoded("fromChain".into(), "handshake".into()),
        mockito::Matcher::UrlEncoded("offset".into(), offset.into()),
        mockito::Matcher::UrlEncoded("limit".into(), limit.into()),
    ])
}

#[tokio::test]
async fn rosen_provider_reads_the_newest_events_not_the_oldest() {
    let mut rosen = mockito::Server::new_async().await;
    let _head = rosen
        .mock("GET", "/api/v1/events")
        .match_query(events_query("0", "1"))
        .with_body(numbered_events(0, 1, 120))
        .create_async()
        .await;
    let last = rosen
        .mock("GET", "/api/v1/events")
        .match_query(events_query("20", "100"))
        .with_body(numbered_events(20, 100, 120))
        .create_async()
        .await;
    let client = RosenClient::new(&rosen.url(), &rosen.url());
    let events = client.handshake_events().await.unwrap();
    last.assert_async().await;
    let ids: Vec<u64> = events["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, (20..120).collect::<Vec<_>>());
    // The newest bridge is found, and its declared fee is the floor.
    let s = event_for_tx(&events, &format!("{:064x}", 119)).unwrap();
    assert_eq!(s.status, "COMPLETED");
    assert_eq!(highest_declared_fee(&events, 0), Some(1190));
}

#[tokio::test]
async fn rosen_provider_refuses_a_failed_or_short_events_page() {
    // The last page fails.
    let mut rosen = mockito::Server::new_async().await;
    let _head = rosen
        .mock("GET", "/api/v1/events")
        .match_query(events_query("0", "1"))
        .with_body(numbered_events(0, 1, 120))
        .create_async()
        .await;
    let _last = rosen
        .mock("GET", "/api/v1/events")
        .match_query(events_query("20", "100"))
        .with_status(500)
        .create_async()
        .await;
    let err = RosenClient::new(&rosen.url(), &rosen.url())
        .handshake_events()
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("bridge status could not be read"),
        "{err}"
    );

    // No count, or a last page with fewer events than the count promises.
    for (head, last) in [
        (
            json!({ "items": [] }).to_string(),
            numbered_events(20, 100, 120),
        ),
        (numbered_events(0, 1, 120), numbered_events(20, 99, 120)),
        (
            numbered_events(0, 1, 120),
            json!({ "total": 120 }).to_string(),
        ),
    ] {
        let mut rosen = mockito::Server::new_async().await;
        let _head = rosen
            .mock("GET", "/api/v1/events")
            .match_query(events_query("0", "1"))
            .with_body(head)
            .create_async()
            .await;
        let _last = rosen
            .mock("GET", "/api/v1/events")
            .match_query(events_query("20", "100"))
            .with_body(last)
            .create_async()
            .await;
        let err = RosenClient::new(&rosen.url(), &rosen.url())
            .handshake_events()
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("bridge status could not be read"),
            "{err}"
        );
    }
}

/// The fee box with Ethereum's column of config `row` set in `register`.
fn with_eth_cell(mut b: Value, register: &str, row: usize, v: i64) -> Value {
    let text = b["additionalRegisters"][register]["renderedValue"]
        .as_str()
        .unwrap();
    let mut rows: Vec<Vec<i64>> = serde_json::from_str(text).unwrap();
    rows[row][4] = v; // R4 lists ethereum fifth
    b["additionalRegisters"][register]["renderedValue"] =
        json!(serde_json::to_string(&rows).unwrap());
    b
}

#[test]
fn rosen_provider_worst_config_takes_a_later_bridge_fee_and_ratio() {
    // Only the later config (start 358_745, inside the lookahead from tip
    // 358_700) charges more; the max of each field must carry it.
    let b = with_eth_cell(fee_box(), "R6", 1, 9_900_000_000);
    let b = with_eth_cell(b, "R9", 1, 80);
    let worst = worst_fee_config(&b, Target::Ethereum, 358_700).unwrap();
    assert_eq!(worst.bridge_fee, 9_900_000_000);
    assert_eq!(worst.ratio_bp, 80);
    assert_eq!(worst.network_fee, 131_206_210);
}

#[test]
fn rosen_provider_payload_declares_the_config_in_force_and_the_minimum_covers_a_scheduled_rise() {
    // Tip 358_700: the config in force charges 7.140145 HNS on Ethereum; the
    // one starting at 358_745 charges 131.20621 HNS and, here, a higher flat
    // fee and ratio.
    let b = with_eth_cell(fee_box(), "R6", 1, 9_900_000_000);
    let b = with_eth_cell(b, "R9", 1, 80);
    let no_events = json!({ "items": [] });
    let amount = 20_000_000_000;
    let q = quote_for_lock(&b, &no_events, Target::Ethereum, 358_700, amount).unwrap();
    assert_eq!(
        q.bridge_fee, 9_531_434_672,
        "declared: the flat fee in force"
    );
    assert_eq!(
        q.network_fee, 7_140_145,
        "declared: the network fee in force"
    );
    assert_eq!(q.receive, amount - 9_531_434_672 - 7_140_145);
    assert_eq!(q.worst_bridge_fee, 9_900_000_000);
    assert_eq!(q.worst_network_fee, 131_206_210);
    assert_eq!(
        q.minimum,
        ((9_900_000_000u64 + 131_206_210) * 105).div_ceil(100)
    );
    // A large amount: the later ratio (0.8 %) beats both flat fees.
    let big = 3_000_000_000_000;
    let q = quote_for_lock(&b, &no_events, Target::Ethereum, 358_700, big).unwrap();
    assert_eq!(q.bridge_fee, big * 50 / 10_000);
    assert_eq!(q.worst_bridge_fee, big * 80 / 10_000);
}

#[test]
fn rosen_provider_an_events_floor_raises_the_minimum_not_the_declared_fee() {
    let b = fee_box();
    let events = json!({ "items": [
        { "fromChain": "handshake", "height": 358_000, "bridgeFee": "12000000000" },
    ] });
    let amount = 20_000_000_000;
    // Tip 358_600: no later config inside the lookahead.
    let q = quote_for_lock(&b, &events, Target::Ethereum, 358_600, amount).unwrap();
    assert_eq!(q.bridge_fee, 9_531_434_672);
    assert_eq!(q.network_fee, 7_140_145);
    assert_eq!(q.worst_bridge_fee, 12_000_000_000);
    assert_eq!(q.worst_network_fee, 7_140_145);
    assert_eq!(
        q.minimum,
        ((12_000_000_000u64 + 7_140_145) * 105).div_ceil(100)
    );
    assert_eq!(q.receive, amount - 9_531_434_672 - 7_140_145);
}

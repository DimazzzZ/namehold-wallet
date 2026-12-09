//! Light mode (spec 2026-12-07): a node client of the app's own SPV node reads
//! the profile's coins and transactions from its watch-only wallet, and name
//! state through the urkel-proof path (`safe`), never as "no coins" or "not
//! found" about what the wallet cannot see.

use crate::noncustodial::node_rpc::{node_indexes, NodeRpc};
use crate::noncustodial::rpc::{is_tx_not_found, ChainSource, NodeRpcClient};
use crate::noncustodial::spv_wallet::SpvWallet;

async fn servers() -> (mockito::ServerGuard, mockito::ServerGuard) {
    (
        mockito::Server::new_async().await,
        mockito::Server::new_async().await,
    )
}

fn light(node: &mockito::ServerGuard, wallet: &mockito::ServerGuard) -> NodeRpcClient {
    NodeRpcClient::new(&node.url(), "", ChainSource::SpvNode).with_spv_wallet(SpvWallet::new(
        &wallet.url(),
        "",
        "p1",
    ))
}

#[tokio::test]
async fn name_state_on_an_spv_node_asks_for_the_proven_state() {
    let (mut node, wallet) = servers().await;
    let m = node
        .mock("POST", "/")
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "method": "getnameinfo", "params": ["alice", true]
        })))
        .with_body(r#"{"result":{"info":{"name":"alice"}},"error":null,"id":null}"#)
        .create_async()
        .await;
    let c = light(&node, &wallet);
    let info = c.get_name_info("alice").await.unwrap();
    assert_eq!(info["info"]["name"], "alice");
    m.assert_async().await;
}

#[tokio::test]
async fn a_light_wallet_client_serves_address_reads_without_node_indexes() {
    let (node, wallet) = servers().await;
    // No GET / mock: the node is not asked about indexes it does not have.
    let c = light(&node, &wallet);
    let idx = node_indexes(&c).await.unwrap();
    assert!(idx.address && idx.tx);
}

#[tokio::test]
async fn coins_of_an_address_come_from_the_wallet() {
    let (node, mut wallet) = servers().await;
    wallet
        .mock("GET", "/wallet/nh-p1/key/hs1qa")
        .with_body("{}")
        .create_async()
        .await;
    wallet
        .mock("GET", "/wallet/nh-p1/coin")
        .with_body(
            serde_json::json!([{"hash": "aa", "index": 0, "value": 5, "address": "hs1qa",
                                "height": 9, "coinbase": false,
                                "covenant": {"type": 0, "action": "NONE", "items": []}}])
            .to_string(),
        )
        .create_async()
        .await;
    let c = light(&node, &wallet);
    let coins = NodeRpc::get_coins_by_address(&c, "hs1qa").await.unwrap();
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].value, 5);
}

#[tokio::test]
async fn a_transaction_the_wallet_has_not_seen_is_no_verdict_not_hsds_not_found() {
    let (node, mut wallet) = servers().await;
    wallet
        .mock("GET", "/wallet/nh-p1/tx/t9")
        .with_status(404)
        .create_async()
        .await;
    let c = light(&node, &wallet);
    let err = NodeRpc::get_raw_transaction(&c, "t9").await.unwrap_err();
    // hsd's "Transaction not found." would let the send path judge the tx
    // dropped; the wallet only learns a broadcast tx once it is mined.
    assert!(!is_tx_not_found(&err), "{err}");
}

#[tokio::test]
async fn a_mined_wallet_transaction_reads_as_mined() {
    let (node, mut wallet) = servers().await;
    wallet
        .mock("GET", "/wallet/nh-p1/tx/t1")
        .with_body(
            r#"{"hash":"t1","height":50,"block":"b50","confirmations":2,"tx":"00","inputs":[],"outputs":[]}"#,
        )
        .create_async()
        .await;
    let c = light(&node, &wallet);
    let tx = NodeRpc::get_raw_transaction(&c, "t1").await.unwrap();
    assert_eq!(tx["blockhash"], "b50");
    assert_eq!(tx["confirmations"], 2);
}

#[tokio::test]
async fn a_coin_the_wallet_does_not_hold_is_no_verdict_not_spent() {
    let (node, mut wallet) = servers().await;
    wallet
        .mock("GET", "/wallet/nh-p1/coin/aa/1")
        .with_status(404)
        .create_async()
        .await;
    let c = light(&node, &wallet);
    // `None` is "spent" to the broadcast evidence; the wallet cannot tell a
    // coin it spent from one that was never its own.
    assert!(NodeRpc::get_coin(&c, "aa", 1).await.is_err());
}

#[tokio::test]
async fn an_address_history_comes_from_the_wallet() {
    let (node, mut wallet) = servers().await;
    wallet
        .mock("GET", "/wallet/nh-p1/key/hs1qa")
        .with_body("{}")
        .create_async()
        .await;
    wallet
        .mock("GET", "/wallet/nh-p1/tx/history")
        .with_body(
            r#"[{"hash":"t1","height":10,"block":"b","confirmations":1,"tx":"00","inputs":[],"outputs":[{"value":1,"address":"hs1qa"}]}]"#,
        )
        .create_async()
        .await;
    wallet
        .mock("GET", "/wallet/nh-p1/tx/history?after=t1")
        .with_body("[]")
        .create_async()
        .await;
    let c = light(&node, &wallet);
    let txs = NodeRpc::get_txs_by_address(&c, "hs1qa").await.unwrap();
    assert_eq!(txs[0]["hash"], "t1");
    assert_eq!(txs[0]["height"], 10);
}

#[tokio::test]
async fn a_full_node_client_is_unchanged_by_light_mode() {
    let (mut node, _wallet) = servers().await;
    let m = node
        .mock("POST", "/")
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "method": "getnameinfo", "params": ["alice"]
        })))
        .with_body(r#"{"result":{"info":null},"error":null,"id":null}"#)
        .create_async()
        .await;
    let c = NodeRpcClient::new(&node.url(), "", ChainSource::LocalNode);
    c.get_name_info("alice").await.unwrap();
    m.assert_async().await;
}

fn chain_main() -> String {
    r#"{"result":{"chain":"main","blocks":100,"headers":100,"verificationprogress":1,"mediantime":1},"error":null,"id":null}"#.to_string()
}

#[tokio::test]
async fn the_broadcast_gates_let_a_light_wallet_client_send() {
    let (mut node, wallet) = servers().await;
    node.mock("POST", "/")
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"method": "getblockchaininfo"}),
        ))
        .with_body(chain_main())
        .create_async()
        .await;
    let mut wallet = wallet;
    wallet
        .mock("GET", "/wallet/nh-p1")
        .with_body("{}")
        .create_async()
        .await;
    let c = light(&node, &wallet);
    let settings = std::collections::HashMap::new();
    crate::noncustodial::rpc::broadcast_gates(&c, &settings, Some("main"))
        .await
        .unwrap();
}

#[tokio::test]
async fn the_broadcast_gates_refuse_light_mode_before_its_wallet_exists() {
    let (node, mut wallet) = servers().await;
    wallet
        .mock("GET", "/wallet/nh-p1")
        .with_status(404)
        .create_async()
        .await;
    // No node mock: nothing reaches the SPV node.
    let c = light(&node, &wallet);
    let settings = std::collections::HashMap::new();
    let err = crate::noncustodial::rpc::broadcast_gates(&c, &settings, Some("main"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not set up"), "{err}");
}

#[tokio::test]
async fn an_spv_node_without_a_light_wallet_still_sends_nothing() {
    let (node, _wallet) = servers().await;
    // A remote SPV node: no wallet of ours there, nothing proves our coins.
    let c = NodeRpcClient::new(&node.url(), "", ChainSource::SpvNode);
    let settings = std::collections::HashMap::new();
    assert!(
        crate::noncustodial::rpc::broadcast_gates(&c, &settings, Some("main"))
            .await
            .is_err()
    );
    assert!(c.send_raw_transaction("00").await.is_err());
}

#[tokio::test]
async fn a_light_wallet_client_hands_a_signed_tx_to_the_spv_node() {
    let (mut node, wallet) = servers().await;
    let m = node
        .mock("POST", "/")
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "method": "sendrawtransaction", "params": ["00ff"]
        })))
        .with_body(r#"{"result":"t1","error":null,"id":null}"#)
        .create_async()
        .await;
    let c = light(&node, &wallet);
    assert_eq!(c.send_raw_transaction("00ff").await.unwrap(), "t1");
    m.assert_async().await;
}

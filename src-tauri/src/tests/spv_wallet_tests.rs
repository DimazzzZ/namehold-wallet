//! The light-mode wallet client (spec 2026-12-07 light mode): the hsd wallet
//! plugin of the app's own SPV node, one watch-only wallet per profile.

use crate::noncustodial::spv_wallet::{wallet_id, wallet_url_for_node, SpvWallet};

fn coin_json(hash: &str, index: u32, address: &str, height: i64) -> serde_json::Value {
    serde_json::json!({
        "version": 0, "height": height, "value": 2_000_000, "address": address,
        "covenant": {"type": 0, "action": "NONE", "items": []},
        "coinbase": false, "hash": hash, "index": index
    })
}

/// hsd's `isName` (`lib/wallet/common.js`, 8.0.0): what it takes for a wallet id.
fn hsd_accepts(id: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_');
    let edge = |c: Option<char>| !matches!(c, Some('-' | '.' | '_'));
    !id.is_empty()
        && id.len() <= 40
        && id.chars().all(allowed)
        && edge(id.chars().next())
        && edge(id.chars().last())
}

#[test]
fn the_wallet_id_of_a_real_profile_is_one_hsd_accepts() {
    // A profile id as the app makes it: 16 random bytes in hex.
    let profile = crate::commands::secure_prompt::random_id();
    assert_eq!(profile.len(), 32);
    let id = wallet_id(&profile);
    assert_eq!(id, format!("nh-{profile}"));
    assert!(hsd_accepts(&id), "{id}");
    // The old prefix made it one character too long.
    assert!(!hsd_accepts(&format!("namehold-{profile}")));
}

#[test]
fn a_wallet_id_keeps_what_hsd_accepts_of_any_profile_id() {
    let uuid = wallet_id("1b4e28ba-2fa1-11d2-883f-0016d3cca427");
    assert_eq!(uuid, "nh-1b4e28ba-2fa1-11d2-883f-0016d3cca427");
    assert!(hsd_accepts(&uuid));
    // Anything hsd's `isName` refuses is dropped, and the id never ends in `-`.
    assert_eq!(wallet_id("a b/c_"), "nh-abc");
    // An id past hsd's 40 characters is cut, and a cut that lands on `-` loses it.
    let long = wallet_id(&format!("{}-{}", "a".repeat(36), "b".repeat(30)));
    assert_eq!(long, format!("nh-{}", "a".repeat(36)));
    assert!(hsd_accepts(&long));
    assert_eq!(wallet_id(&"c".repeat(60)).len(), 40);
}

#[test]
fn the_wallet_plugin_listens_two_ports_above_a_loopback_node() {
    assert_eq!(
        wallet_url_for_node("http://127.0.0.1:12037").as_deref(),
        Some("http://127.0.0.1:12039")
    );
    assert_eq!(
        wallet_url_for_node("http://localhost:14037/").as_deref(),
        Some("http://localhost:14039")
    );
    // Another machine's node is not our own SPV node: no wallet client.
    assert_eq!(wallet_url_for_node("https://10.0.0.5:12037"), None);
    assert_eq!(wallet_url_for_node("not a url"), None);
}

#[tokio::test]
async fn creating_a_watch_wallet_sends_the_account_key_watch_only() {
    let mut server = mockito::Server::new_async().await;
    let put = server
        .mock("PUT", "/wallet/nh-p1")
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "watchOnly": true, "accountKey": "xpubABC", "lookahead": 200
        })))
        .with_body(r#"{"id":"nh-p1","watchOnly":true}"#)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    w.create_watch("xpubABC").await.unwrap();
    put.assert_async().await;
}

#[tokio::test]
async fn a_missing_wallet_is_reported_as_absent_not_as_an_error() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1")
        .with_status(404)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    assert!(!w.exists().await.unwrap());
}

#[tokio::test]
async fn coins_of_an_address_come_from_the_wallet_and_only_that_address() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/key/hs1qa")
        .with_body(r#"{"address":"hs1qa"}"#)
        .create_async()
        .await;
    server
        .mock("GET", "/wallet/nh-p1/coin")
        .with_body(
            serde_json::json!([
                coin_json("aa", 0, "hs1qa", 100),
                coin_json("bb", 1, "hs1qb", 101)
            ])
            .to_string(),
        )
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let coins = w.coins_of_address("hs1qa").await.unwrap();
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].txid, "aa");
    assert_eq!(coins[0].address.as_deref(), Some("hs1qa"));
}

#[tokio::test]
async fn an_address_the_wallet_does_not_watch_is_an_error_never_an_empty_list() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/key/hs1qforeign")
        .with_status(404)
        .create_async()
        .await;
    server
        .mock("POST", "/")
        .match_body(address_info_request("nh-p1", "hs1qforeign"))
        .with_body(address_info_reply("nh-p1", false))
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let err = w.coins_of_address("hs1qforeign").await.unwrap_err();
    assert!(err.to_string().contains("does not watch"), "{err}");
}

#[tokio::test]
async fn a_wallet_transaction_reads_like_a_node_reply() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/tx/t1")
        .with_body(
            serde_json::json!({
                "hash": "t1", "height": 50, "block": "b50", "confirmations": 3,
                "tx": "00ff", "inputs": [], "outputs": []
            })
            .to_string(),
        )
        .create_async()
        .await;
    server
        .mock("GET", "/wallet/nh-p1/tx/t2")
        .with_body(
            serde_json::json!({
                "hash": "t2", "height": -1, "block": null, "confirmations": 0,
                "tx": "00ee", "inputs": [], "outputs": []
            })
            .to_string(),
        )
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let mined = w.raw_transaction("t1").await.unwrap().unwrap();
    assert_eq!(mined["txid"], "t1");
    assert_eq!(mined["hex"], "00ff");
    assert_eq!(mined["blockhash"], "b50");
    assert_eq!(mined["confirmations"], 3);
    let pending = w.raw_transaction("t2").await.unwrap().unwrap();
    assert!(pending["blockhash"].is_null());
    assert_eq!(pending["confirmations"], 0);
}

#[tokio::test]
async fn a_transaction_the_wallet_never_saw_is_none() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/tx/t9")
        .with_status(404)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    assert!(w.raw_transaction("t9").await.unwrap().is_none());
}

#[tokio::test]
async fn a_spent_or_unknown_wallet_coin_is_none() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/coin/aa/0")
        .with_body(coin_json("aa", 0, "hs1qa", 100).to_string())
        .create_async()
        .await;
    server
        .mock("GET", "/wallet/nh-p1/coin/aa/1")
        .with_status(404)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    assert_eq!(w.coin("aa", 0).await.unwrap().unwrap().vout, 0);
    assert!(w.coin("aa", 1).await.unwrap().is_none());
}

#[tokio::test]
async fn a_rescan_asks_the_wallet_plugin_from_the_given_height() {
    let mut server = mockito::Server::new_async().await;
    let m = server
        .mock("POST", "/rescan")
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"height": 17000}),
        ))
        .with_body(r#"{"success":true}"#)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    w.rescan(17000).await.unwrap();
    m.assert_async().await;
}

/// hsd's reply to a second `POST /wallet/<id>/import` of the same address
/// (8.0.0 `wallet.js` `_importAddress`, seen on a regtest SPV node).
const ALREADY_EXISTS: &str = r#"{"error":{"message":"Address already exists."}}"#;

#[tokio::test]
async fn watching_an_address_twice_is_no_error() {
    let mut server = mockito::Server::new_async().await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let mut import = |status: usize, body: &'static str| {
        server
            .mock("POST", "/wallet/nh-p1/import")
            .match_body(mockito::Matcher::Json(serde_json::json!({
                "account": "default", "address": "rs1qlock"
            })))
            .with_status(status)
            .with_body(body)
            .expect(1)
    };
    let first = import(200, r#"{"success":true}"#).create_async().await;
    assert!(
        w.watch_address("rs1qlock").await.unwrap(),
        "the first import adds the address"
    );
    first.assert_async().await;
    first.remove_async().await;
    let second = import(500, ALREADY_EXISTS).create_async().await;
    assert!(
        !w.watch_address("rs1qlock").await.unwrap(),
        "an address that is there was not added now"
    );
    second.assert_async().await;
}

#[tokio::test]
async fn a_wallet_that_takes_no_address_is_an_error_not_a_watched_address() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("POST", "/wallet/nh-p1/import")
        .with_status(500)
        .with_body(r#"{"error":{"message":"Cannot import address into non watch-only wallet."}}"#)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let err = w.watch_address("rs1qlock").await.unwrap_err();
    assert!(err.to_string().contains("non watch-only"), "{err}");
}

/// The wallet RPC's answer about an address, asked in one batch with the
/// wallet's selection before it and the selected wallet's id after it.
fn address_info_reply(wallet: &str, ismine: bool) -> String {
    serde_json::json!([
        {"result": null, "error": null, "id": null},
        {"result": {"address": "rs1qlock", "ismine": ismine, "iswatchonly": true}, "error": null, "id": null},
        {"result": {"walletid": wallet}, "error": null, "id": null}
    ])
    .to_string()
}

fn address_info_request(wallet: &str, address: &str) -> mockito::Matcher {
    mockito::Matcher::Json(serde_json::json!([
        {"method": "selectwallet", "params": [wallet]},
        {"method": "getaddressinfo", "params": [address]},
        {"method": "getwalletinfo", "params": []}
    ]))
}

#[tokio::test]
async fn an_imported_address_is_watched_though_the_wallet_has_no_key_for_it() {
    let mut server = mockito::Server::new_async().await;
    // hsd answers 404 on the key route for an address it only follows
    // (`account.js` `derivePath`, `Path.types.ADDRESS`).
    server
        .mock("GET", "/wallet/nh-p1/key/rs1qlock")
        .with_status(404)
        .create_async()
        .await;
    let rpc = server
        .mock("POST", "/")
        .match_body(address_info_request("nh-p1", "rs1qlock"))
        .with_body(address_info_reply("nh-p1", true))
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    assert!(w.watches("rs1qlock").await.unwrap());
    rpc.assert_async().await;
}

#[tokio::test]
async fn an_address_the_wallet_does_not_follow_is_not_watched() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/key/rs1qlock")
        .with_status(404)
        .create_async()
        .await;
    server
        .mock("POST", "/")
        .with_body(address_info_reply("nh-p1", false))
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    assert!(!w.watches("rs1qlock").await.unwrap());
}

#[tokio::test]
async fn an_answer_about_another_wallet_is_no_answer() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/key/rs1qlock")
        .with_status(404)
        .create_async()
        .await;
    // Another client selected its wallet in between: the plugin's RPC keeps
    // one selected wallet for everyone.
    server
        .mock("POST", "/")
        .with_body(address_info_reply("nh-other", true))
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let err = w.watches("rs1qlock").await.unwrap_err();
    assert!(err.to_string().contains("another wallet"), "{err}");
}

#[tokio::test]
async fn a_wallet_the_plugin_could_not_select_is_no_answer() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/key/rs1qlock")
        .with_status(404)
        .create_async()
        .await;
    // hsd keeps the earlier selection when a selection fails, and answers
    // the rest of the batch about that wallet.
    server
        .mock("POST", "/")
        .with_body(
            serde_json::json!([
                {"result": null, "error": {"message": "Wallet not found.", "code": -4}, "id": null},
                {"result": {"address": "rs1qlock", "ismine": true}, "error": null, "id": null},
                {"result": {"walletid": "nh-p1"}, "error": null, "id": null}
            ])
            .to_string(),
        )
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let err = w.watches("rs1qlock").await.unwrap_err();
    assert!(err.to_string().contains("Wallet not found"), "{err}");
}

#[tokio::test]
async fn a_history_longer_than_one_page_is_read_to_its_end() {
    let mut server = mockito::Server::new_async().await;
    let entry = |hash: &str| serde_json::json!({"hash": hash, "height": 5, "tx": "00"});
    // hsd serves at most `max-history-txs` (100) transactions a request, the
    // oldest first; the rest come after the last hash of a page.
    server
        .mock("GET", "/wallet/nh-p1/tx/history")
        .with_body(serde_json::json!([entry("t1"), entry("t2")]).to_string())
        .create_async()
        .await;
    server
        .mock("GET", "/wallet/nh-p1/tx/history?after=t2")
        .with_body(serde_json::json!([entry("t3"), entry("t4")]).to_string())
        .create_async()
        .await;
    // A page can be short before the end: hsd skips a record it cannot
    // read (`txdb.js` `toDetails`). Only an empty page ends the history.
    server
        .mock("GET", "/wallet/nh-p1/tx/history?after=t4")
        .with_body(serde_json::json!([entry("t5")]).to_string())
        .create_async()
        .await;
    server
        .mock("GET", "/wallet/nh-p1/tx/history?after=t5")
        .with_body(serde_json::json!([entry("t6"), entry("t7")]).to_string())
        .create_async()
        .await;
    server
        .mock("GET", "/wallet/nh-p1/tx/history?after=t7")
        .with_body("[]")
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let hashes: Vec<String> = w
        .history()
        .await
        .unwrap()
        .iter()
        .map(|t| t["hash"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(hashes, ["t1", "t2", "t3", "t4", "t5", "t6", "t7"]);
}

#[tokio::test]
async fn a_later_history_page_that_is_not_a_list_is_an_error_not_the_end() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/tx/history")
        .with_body(r#"[{"hash": "t1", "height": 5, "tx": "00"}]"#)
        .create_async()
        .await;
    server
        .mock("GET", "/wallet/nh-p1/tx/history?after=t1")
        .with_body(r#"{"error":{"message":"busy"}}"#)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let err = w.history().await.unwrap_err();
    assert!(err.to_string().contains("not a list"), "{err}");
}

#[tokio::test]
async fn an_answer_about_another_wallet_is_asked_once_more() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/key/rs1qlock")
        .with_status(404)
        .create_async()
        .await;
    let raced = server
        .mock("POST", "/")
        .with_body(address_info_reply("nh-other", true))
        .expect(1)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let ask = w.watches("rs1qlock");
    // The first batch was raced; the second one answers about this wallet.
    let fair = server
        .mock("POST", "/")
        .with_body(address_info_reply("nh-p1", true))
        .create_async()
        .await;
    assert!(ask.await.unwrap());
    raced.assert_async().await;
    fair.assert_async().await;
}

#[tokio::test]
async fn an_import_answered_without_success_is_no_watch() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("POST", "/wallet/nh-p1/import")
        .with_body(r#"{"success":false}"#)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    assert!(w.watch_address("rs1qlock").await.is_err());
}

#[tokio::test]
async fn a_wrong_api_key_is_named_not_parsed() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1")
        .with_status(401)
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "bad", "p1");
    let err = w.exists().await.unwrap_err();
    assert!(err.to_string().contains("API key"), "{err}");
}

#[tokio::test]
async fn an_address_history_reads_like_the_nodes_and_holds_only_that_address() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/wallet/nh-p1/key/hs1qa")
        .with_body(r#"{"address":"hs1qa"}"#)
        .create_async()
        .await;
    server
        .mock("GET", "/wallet/nh-p1/tx/history")
        .with_body(
            serde_json::json!([
                {"hash": "t1", "height": 10, "block": "b10", "confirmations": 5, "tx": "00",
                 "inputs": [{"value": 0, "address": null}],
                 "outputs": [{"value": 7, "address": "hs1qa",
                              "covenant": {"type": 0, "action": "NONE", "items": []}}]},
                {"hash": "t2", "height": 11, "block": "b11", "confirmations": 4, "tx": "01",
                 "inputs": [], "outputs": [{"value": 3, "address": "hs1qb"}]},
                {"hash": "t3", "height": -1, "block": null, "confirmations": 0, "tx": "02",
                 "inputs": [{"value": 7, "address": "hs1qa"}],
                 "outputs": [{"value": 6, "address": "hs1qx"}]}
            ])
            .to_string(),
        )
        .create_async()
        .await;
    // The end of the history: nothing after its last transaction.
    server
        .mock("GET", "/wallet/nh-p1/tx/history?after=t3")
        .with_body("[]")
        .create_async()
        .await;
    let w = SpvWallet::new(&server.url(), "", "p1");
    let txs = w.txs_of_address("hs1qa").await.unwrap();
    let hashes: Vec<_> = txs.iter().map(|t| t["hash"].as_str().unwrap()).collect();
    assert_eq!(hashes, ["t1", "t3"]);
    assert!(
        txs[0]["inputs"][0]["coin"].is_null(),
        "an unpriced input has no coin"
    );
    assert_eq!(txs[0]["outputs"][0]["covenant"]["action"], "NONE");
    assert_eq!(txs[1]["inputs"][0]["coin"]["address"], "hs1qa");
    assert_eq!(txs[1]["inputs"][0]["coin"]["value"], 7);
    assert_eq!(txs[1]["height"], -1);
}

#[test]
fn the_account_key_takes_the_prefix_hsd_expects_on_each_network() {
    use crate::noncustodial::hd::{ExtendedPrivKey, ExtendedPubKey};
    use crate::noncustodial::network::Network;
    use crate::noncustodial::spv_wallet::hsd_account_key;
    let xpub = ExtendedPubKey::from_priv(&ExtendedPrivKey::from_seed(&[7u8; 64]).unwrap())
        .to_base58check(Network::Regtest);
    // The app stores every network's key under mainnet's version bytes;
    // hsd refuses them on regtest ("Network mismatch for xpubkey.").
    assert!(xpub.starts_with("xpub"));
    assert_eq!(hsd_account_key(Network::Main, &xpub).unwrap(), xpub);
    assert!(hsd_account_key(Network::Regtest, &xpub)
        .unwrap()
        .starts_with("rpub"));
    assert!(hsd_account_key(Network::Testnet, &xpub)
        .unwrap()
        .starts_with("tpub"));
    assert!(hsd_account_key(Network::Regtest, "not base58").is_err());
}

//! The Bitcoin sources' answers beyond the recorded happy path
//! (`exchange_btc_source_tests`): unknown objects, replies of another
//! shape, a send, and the Merkle branch built for Bitcoin Core.
//!
//! The Esplora replies reuse the recorded mempool.space files where a real
//! answer is needed; the refusals of `POST /tx` are Esplora's relay of
//! bitcoind's error (`sendrawtransaction RPC error: {…}`). The Bitcoin Core
//! replies follow its RPC documentation (`getblockchaininfo`, `getblock`
//! verbosity 1, `getblockhash`, `getblockheader`, `scantxoutset`,
//! `sendrawtransaction`), as in `exchange_btc_source_tests`.

use bitcoin::hashes::Hash;
use bitcoin::{BlockHash, OutPoint, TxMerkleNode, Txid};
use mockito::{Matcher, Server, ServerGuard};

use crate::exchange_io::btc_source::{branch_for, BitcoinCore, BtcSource, Esplora, Outspend};
use crate::noncustodial::exchange::btc_spv;

const PIZZA: &str = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d";
const BLOCK_57043: &str = "00000000152340ca42227603908689183edc47355204e7aca59383b0aaac1fd8";
const TX_HEX: &str = include_str!("fixtures/esplora/tx_hex.txt");
const HEADER: &str = include_str!("fixtures/esplora/block_header.txt");
const ADDRESS: &str = "17SkEw2md5avVNyYgj6RiXuQKNwkXaxFyQ";

fn txid() -> Txid {
    PIZZA.parse().unwrap()
}

fn block() -> BlockHash {
    BLOCK_57043.parse().unwrap()
}

fn address() -> bitcoin::Address {
    ADDRESS
        .parse::<bitcoin::Address<_>>()
        .unwrap()
        .assume_checked()
}

fn outpoint(vout: u32) -> OutPoint {
    OutPoint { txid: txid(), vout }
}

/// A txid from a label (not a real transaction).
fn label_txid(n: u8) -> Txid {
    Txid::from_byte_array([n; 32])
}

/// The root Bitcoin's own implementation computes for `txids`.
fn root_of(txids: &[Txid]) -> TxMerkleNode {
    let t = bitcoin::merkle_tree::calculate_root(txids.iter().copied()).unwrap();
    TxMerkleNode::from_raw_hash(t.to_raw_hash())
}

// ------------------------------------------------------------------ Esplora

async fn esplora_with(
    server: &mut ServerGuard,
    path: &str,
    status: usize,
    body: &str,
) -> (Esplora, mockito::Mock) {
    let m = server
        .mock("GET", path)
        .with_status(status)
        .with_body(body)
        .create_async()
        .await;
    (Esplora::new(&server.url()).unwrap(), m)
}

#[tokio::test]
async fn esplora_is_labelled_by_its_host_and_gives_no_relay_floor() {
    let src = Esplora::new("https://mempool.space/api/").unwrap();
    assert_eq!(src.label(), "mempool.space");
    let e = src.floor_rate().await.unwrap_err().to_string();
    assert!(e.contains("no minimum fee rate"), "{e}");
}

/// A 404 is "unknown", not an error, wherever the answer may be empty.
#[tokio::test]
async fn esplora_unknown_status_spend_and_address_read_as_nothing() {
    let mut server = Server::new_async().await;
    let _all = server
        .mock("GET", Matcher::Any)
        .with_status(404)
        .with_body("Transaction not found")
        .create_async()
        .await;
    let src = Esplora::new(&server.url()).unwrap();
    assert_eq!(src.tx_block(&txid()).await.unwrap(), None);
    assert_eq!(src.outspend(&outpoint(0)).await.unwrap(), None);
    assert!(src.utxos(&address()).await.unwrap().is_empty());
}

/// Where an answer is needed, a 404 is an error that says what is missing.
#[tokio::test]
async fn esplora_missing_proof_block_estimates_and_header_are_errors() {
    let mut server = Server::new_async().await;
    let _tip = server
        .mock("GET", "/blocks/tip/hash")
        .with_body(BLOCK_57043)
        .create_async()
        .await;
    let _rest = server
        .mock("GET", Matcher::Any)
        .with_status(404)
        .create_async()
        .await;
    let src = Esplora::new(&server.url()).unwrap();
    let e = src.tip().await.unwrap_err().to_string();
    assert!(e.contains("tip block not found"), "{e}");
    let e = src.merkle(&txid(), &block()).await.unwrap_err().to_string();
    assert!(e.contains("no merkle proof"), "{e}");
    let e = src.fee_rate().await.unwrap_err().to_string();
    assert!(e.contains("no fee estimates"), "{e}");
    let e = src.header(&block()).await.unwrap_err().to_string();
    assert!(e.contains("/header: not found"), "{e}");
}

#[tokio::test]
async fn esplora_server_errors_name_the_path_and_the_status() {
    let mut server = Server::new_async().await;
    let (src, _m) = esplora_with(&mut server, "/fee-estimates", 500, "oops").await;
    let e = src.fee_rate().await.unwrap_err().to_string();
    assert!(e.starts_with("Bitcoin source "), "{e}");
    assert!(e.contains("/fee-estimates: HTTP 500"), "{e}");
}

#[tokio::test]
async fn esplora_replies_that_do_not_parse_are_errors() {
    let mut server = Server::new_async().await;
    let _hex = server
        .mock("GET", format!("/tx/{PIZZA}/hex").as_str())
        .with_body("not hex")
        .create_async()
        .await;
    let _status = server
        .mock("GET", format!("/tx/{PIZZA}/status").as_str())
        .with_body("<html>")
        .create_async()
        .await;
    let _height = server
        .mock("GET", "/block-height/1")
        .with_body("Block not found but 200")
        .create_async()
        .await;
    let src = Esplora::new(&server.url()).unwrap();
    let e = src.raw_tx(&txid()).await.unwrap_err().to_string();
    assert!(e.contains("malformed hex"), "{e}");
    let e = src.tx_block(&txid()).await.unwrap_err().to_string();
    assert!(e.contains(&format!("/tx/{PIZZA}/status")), "{e}");
    let e = src.header_at(1).await.unwrap_err().to_string();
    assert!(e.contains("is not a hash"), "{e}");
}

/// A 3-block rate stands in for a missing 2-block one.
#[tokio::test]
async fn esplora_fee_rate_falls_back_to_the_three_block_rate() {
    let mut server = Server::new_async().await;
    let (src, _m) = esplora_with(&mut server, "/fee-estimates", 200, r#"{"3":4.2,"6":2.0}"#).await;
    assert_eq!(src.fee_rate().await.unwrap(), 5);
}

#[tokio::test]
async fn esplora_outspend_without_spent_or_with_an_unnamed_spender() {
    let mut server = Server::new_async().await;
    let _bad = server
        .mock("GET", format!("/tx/{PIZZA}/outspend/0").as_str())
        .with_body("{}")
        .create_async()
        .await;
    let _unspent = server
        .mock("GET", format!("/tx/{PIZZA}/outspend/1").as_str())
        .with_body(r#"{"spent":false}"#)
        .create_async()
        .await;
    let _spent = server
        .mock("GET", format!("/tx/{PIZZA}/outspend/2").as_str())
        .with_body(r#"{"spent":true}"#)
        .create_async()
        .await;
    let src = Esplora::new(&server.url()).unwrap();
    let e = src.outspend(&outpoint(0)).await.unwrap_err().to_string();
    assert!(e.contains("outspend without `spent`"), "{e}");
    assert_eq!(
        src.outspend(&outpoint(1)).await.unwrap(),
        Some(Outspend::Unspent)
    );
    assert_eq!(
        src.outspend(&outpoint(2)).await.unwrap(),
        Some(Outspend::Spent { txid: None })
    );
}

/// An unconfirmed coin has no height; an entry without its fields, or a
/// reply that is no list, is an error.
#[tokio::test]
async fn esplora_coins_unconfirmed_malformed_and_not_a_list() {
    let path = format!("/address/{ADDRESS}/utxo");
    let mut server = Server::new_async().await;
    let (src, _m) = esplora_with(
        &mut server,
        &path,
        200,
        &format!(r#"[{{"txid":"{PIZZA}","vout":1,"status":{{"confirmed":false}},"value":5000}}]"#),
    )
    .await;
    let coins = src.utxos(&address()).await.unwrap();
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].outpoint, outpoint(1));
    assert_eq!((coins[0].value, coins[0].height), (5000, None));

    let mut server = Server::new_async().await;
    let (src, _m) = esplora_with(
        &mut server,
        &path,
        200,
        &format!(r#"[{{"txid":"{PIZZA}","status":{{"confirmed":false}},"value":5000}}]"#),
    )
    .await;
    let e = src.utxos(&address()).await.unwrap_err().to_string();
    assert!(e.contains("malformed utxo"), "{e}");

    let mut server = Server::new_async().await;
    let (src, _m) = esplora_with(
        &mut server,
        &path,
        200,
        &format!(r#"[{{"txid":"{PIZZA}","vout":4294967296,"value":1}}]"#),
    )
    .await;
    let e = src.utxos(&address()).await.unwrap_err().to_string();
    assert!(e.contains("bad vout"), "{e}");

    let mut server = Server::new_async().await;
    let (src, _m) = esplora_with(&mut server, &path, 200, r#"{"error":"x"}"#).await;
    let e = src.utxos(&address()).await.unwrap_err().to_string();
    assert!(e.contains("utxo list is not a list"), "{e}");
}

async fn esplora_post(status: usize, body: &str) -> (ServerGuard, Esplora) {
    let mut server = Server::new_async().await;
    server
        .mock("POST", "/tx")
        .match_body(TX_HEX.trim())
        .with_status(status)
        .with_body(body)
        .create_async()
        .await;
    let src = Esplora::new(&server.url()).unwrap();
    (server, src)
}

/// Esplora answers a send with the txid; a transaction the node already has
/// is done; any other refusal is an error with bitcoind's reason.
#[tokio::test]
async fn esplora_send_reads_the_txid_an_already_known_tx_and_a_refusal() {
    let (_s, src) = esplora_post(200, PIZZA).await;
    assert_eq!(src.broadcast(TX_HEX.trim()).await.unwrap(), txid());

    let (_s, src) = esplora_post(
        400,
        r#"sendrawtransaction RPC error: {"code":-27,"message":"Transaction already in block chain"}"#,
    )
    .await;
    assert_eq!(src.broadcast(TX_HEX.trim()).await.unwrap(), txid());

    let (_s, src) = esplora_post(
        400,
        r#"sendrawtransaction RPC error: {"code":-26,"message":"min relay fee not met"}"#,
    )
    .await;
    let e = src.broadcast(TX_HEX.trim()).await.unwrap_err().to_string();
    assert!(e.contains("refused: sendrawtransaction RPC error"), "{e}");
    assert!(e.contains("min relay fee not met"), "{e}");
}

/// "Already" about bytes that are no transaction cannot name a txid.
#[tokio::test]
async fn esplora_already_known_for_bytes_that_are_no_tx_is_an_error() {
    let mut server = Server::new_async().await;
    let _m = server
        .mock("POST", "/tx")
        .with_status(400)
        .with_body("txn-already-known")
        .create_async()
        .await;
    let src = Esplora::new(&server.url()).unwrap();
    let e = src.broadcast("zz").await.unwrap_err().to_string();
    assert!(e.contains("Bitcoin source local: malformed hex"), "{e}");
}

#[tokio::test]
async fn esplora_send_to_a_closed_port_says_why() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let e = Esplora::new(&url)
        .unwrap()
        .broadcast(TX_HEX.trim())
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("error sending request"), "{e}");
}

// ------------------------------------------------------------ Bitcoin Core

fn rpc(server: &mut ServerGuard, method: &str, result: &str) -> mockito::Mock {
    server
        .mock("POST", "/")
        .match_body(Matcher::Regex(format!("\"method\":\"{method}\"")))
        .with_body(format!(
            r#"{{"result":{result},"error":null,"id":"namehold"}}"#
        ))
        .create()
}

fn rpc_error(server: &mut ServerGuard, method: &str, code: i64, message: &str) -> mockito::Mock {
    server
        .mock("POST", "/")
        .match_body(Matcher::Regex(format!("\"method\":\"{method}\"")))
        .with_status(500)
        .with_body(format!(
            r#"{{"result":null,"error":{{"code":{code},"message":"{message}"}},"id":"namehold"}}"#
        ))
        .create()
}

fn core(server: &ServerGuard) -> BitcoinCore {
    BitcoinCore::new(&format!(
        "bitcoind+{}",
        server.url().replacen("http://", "http://user:pass@", 1)
    ))
    .unwrap()
}

#[test]
fn a_core_spec_must_be_a_bitcoind_url_without_a_second_login() {
    for spec in ["http://127.0.0.1:8332", "bitcoind+not a url"] {
        assert!(BitcoinCore::new(spec).is_err(), "{spec}");
        assert!(BitcoinCore::with_login(spec, "u", "p").is_err(), "{spec}");
    }
    let e = BitcoinCore::with_login("bitcoind+http://a:b@127.0.0.1:8332", "u", "p")
        .err()
        .unwrap()
        .to_string();
    assert!(e.contains("must not carry one in its URL"), "{e}");
    let e = BitcoinCore::new("bitcoind+http://u:p@node.example:8332")
        .err()
        .unwrap()
        .to_string();
    assert!(e.contains("must be https, or http to this machine"), "{e}");
    assert!(!e.contains("u:p"), "{e}");
    let core = BitcoinCore::with_login("bitcoind+https://node.example:8332", "u", "p").unwrap();
    assert_eq!(core.label(), "bitcoind@node.example");
}

#[tokio::test]
async fn core_tip_reads_height_and_median_time_or_refuses_a_partial_reply() {
    let mut server = Server::new_async().await;
    let _m = rpc(
        &mut server,
        "getblockchaininfo",
        r#"{"chain":"regtest","blocks":205,"headers":205,"bestblockhash":"00","mediantime":1800000100}"#,
    );
    assert_eq!(core(&server).tip().await.unwrap(), (205, 1_800_000_100));

    let mut server = Server::new_async().await;
    let _m = rpc(&mut server, "getblockchaininfo", r#"{"chain":"regtest"}"#);
    let e = core(&server).tip().await.unwrap_err().to_string();
    assert!(e.contains("without blocks or mediantime"), "{e}");
}

#[tokio::test]
async fn core_reads_headers_by_height_and_by_hash() {
    let mut server = Server::new_async().await;
    let _hash = rpc(&mut server, "getblockhash", &format!("\"{BLOCK_57043}\""));
    let _hdr = rpc(
        &mut server,
        "getblockheader",
        &format!("\"{}\"", HEADER.trim()),
    );
    let src = core(&server);
    let h = src.header_at(57043).await.unwrap();
    assert_eq!(h.block_hash(), block());
    assert_eq!(src.header(&block()).await.unwrap(), h);
}

#[tokio::test]
async fn core_header_replies_that_are_not_strings_are_errors() {
    let mut server = Server::new_async().await;
    let _hash = rpc(&mut server, "getblockhash", "57043");
    let _hdr = rpc(&mut server, "getblockheader", r#"{"height":57043}"#);
    let src = core(&server);
    let e = src.header_at(57043).await.unwrap_err().to_string();
    assert!(e.contains("getblockhash is not a string"), "{e}");
    let e = src.header(&block()).await.unwrap_err().to_string();
    assert!(e.contains("getblockheader is not a string"), "{e}");
}

/// Core has no Merkle proof call: the branch is built from the block's
/// txids and leads to the root Bitcoin's own code computes.
#[tokio::test]
async fn core_merkle_branch_is_built_from_the_blocks_txids() {
    let ids = [label_txid(1), txid(), label_txid(3)];
    let list: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let mut server = Server::new_async().await;
    let _b = rpc(
        &mut server,
        "getblock",
        &serde_json::json!({"hash": BLOCK_57043, "height": 57043, "tx": list}).to_string(),
    );
    let (branch, pos) = core(&server).merkle(&txid(), &block()).await.unwrap();
    assert_eq!(pos, 1);
    assert_eq!(
        btc_spv::merkle_root(txid(), &branch, pos).unwrap(),
        root_of(&ids)
    );
}

#[tokio::test]
async fn core_merkle_refuses_a_block_without_the_tx_or_with_a_bad_list() {
    for (block_json, why) in [
        (r#"{"hash":"00"}"#.to_owned(), "block without tx list"),
        (r#"{"tx":[1]}"#.to_owned(), "a block's txid is not a string"),
        (
            format!(r#"{{"tx":["{}"]}}"#, label_txid(9)),
            "the transaction is not in that block",
        ),
    ] {
        let mut server = Server::new_async().await;
        let _b = rpc(&mut server, "getblock", &block_json);
        let e = core(&server)
            .merkle(&txid(), &block())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
}

#[tokio::test]
async fn core_unknown_unconfirmed_and_headerless_transactions() {
    // Unknown: no block, no transaction, no spend.
    let mut server = Server::new_async().await;
    let _nf = rpc_error(
        &mut server,
        "getrawtransaction",
        -5,
        "No such mempool or blockchain transaction",
    );
    let src = core(&server);
    assert_eq!(src.tx_block(&txid()).await.unwrap(), None);
    assert_eq!(src.outspend(&outpoint(0)).await.unwrap(), None);

    // In the mempool: known, not in a block; its output unspent.
    let mut server = Server::new_async().await;
    let _raw = rpc(
        &mut server,
        "getrawtransaction",
        &format!(r#"{{"txid":"{PIZZA}","hex":"{}"}}"#, TX_HEX.trim()),
    );
    let _out = rpc(
        &mut server,
        "gettxout",
        r#"{"bestblock":"00","confirmations":0,"value":0.5,"coinbase":false}"#,
    );
    let src = core(&server);
    assert_eq!(src.tx_block(&txid()).await.unwrap(), None);
    assert_eq!(
        src.outspend(&outpoint(0)).await.unwrap(),
        Some(Outspend::Unspent)
    );

    // A header without its height, a transaction without its hex.
    let mut server = Server::new_async().await;
    let _raw = rpc(
        &mut server,
        "getrawtransaction",
        &format!(r#"{{"txid":"{PIZZA}","blockhash":"{BLOCK_57043}"}}"#),
    );
    let _hdr = rpc(&mut server, "getblockheader", r#"{"hash":"00"}"#);
    let src = core(&server);
    let e = src.tx_block(&txid()).await.unwrap_err().to_string();
    assert!(e.contains("header without height"), "{e}");
    let e = src.raw_tx(&txid()).await.unwrap_err().to_string();
    assert!(e.contains("transaction without hex"), "{e}");
}

/// Only -5 means unknown: another refusal stays an error.
#[tokio::test]
async fn core_other_getrawtransaction_refusals_are_errors() {
    let mut server = Server::new_async().await;
    let _e = rpc_error(
        &mut server,
        "getrawtransaction",
        -8,
        "parameter 1 must be hexadecimal string",
    );
    let e = core(&server).raw_tx(&txid()).await.unwrap_err();
    assert!(
        matches!(e, crate::error::AppError::NodeRefused { code: -8, .. }),
        "{e:?}"
    );
}

#[tokio::test]
async fn core_coins_come_from_scantxoutset_in_satoshis() {
    let mut server = Server::new_async().await;
    let _m = rpc(
        &mut server,
        "scantxoutset",
        &format!(
            r#"{{"success":true,"txouts":9,"height":205,"bestblock":"00","unspents":[{{"txid":"{PIZZA}","vout":1,"scriptPubKey":"00","desc":"addr({ADDRESS})#x","amount":0.00123789,"coinbase":false,"height":200}}],"total_amount":0.00123789}}"#
        ),
    );
    let coins = core(&server).utxos(&address()).await.unwrap();
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].outpoint, outpoint(1));
    assert_eq!((coins[0].value, coins[0].height), (123_789, Some(200)));
}

#[tokio::test]
async fn core_coins_replies_of_another_shape_are_errors() {
    for (result, why) in [
        (r#"{"success":true}"#.to_owned(), "without unspents"),
        (
            format!(r#"{{"unspents":[{{"txid":"{PIZZA}","amount":1.0}}]}}"#),
            "malformed unspent",
        ),
        (
            format!(r#"{{"unspents":[{{"txid":"{PIZZA}","vout":4294967296,"amount":1.0}}]}}"#),
            "bad vout",
        ),
        (
            r#"{"unspents":[{"txid":"zz","vout":0,"amount":1.0}]}"#.to_owned(),
            "is not a hash",
        ),
    ] {
        let mut server = Server::new_async().await;
        let _m = rpc(&mut server, "scantxoutset", &result);
        let e = core(&server)
            .utxos(&address())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
}

#[tokio::test]
async fn core_send_reads_the_txid_an_already_known_tx_and_a_refusal() {
    let mut server = Server::new_async().await;
    let _m = rpc(&mut server, "sendrawtransaction", &format!("\"{PIZZA}\""));
    assert_eq!(
        core(&server).broadcast(TX_HEX.trim()).await.unwrap(),
        txid()
    );

    let mut server = Server::new_async().await;
    let _m = rpc_error(
        &mut server,
        "sendrawtransaction",
        -27,
        "Transaction already in block chain",
    );
    assert_eq!(
        core(&server).broadcast(TX_HEX.trim()).await.unwrap(),
        txid()
    );

    let mut server = Server::new_async().await;
    let _m = rpc_error(
        &mut server,
        "sendrawtransaction",
        -26,
        "min relay fee not met",
    );
    let e = core(&server).broadcast(TX_HEX.trim()).await.unwrap_err();
    assert!(
        matches!(e, crate::error::AppError::NodeRefused { code: -26, .. }),
        "{e:?}"
    );

    let mut server = Server::new_async().await;
    let _m = rpc(&mut server, "sendrawtransaction", "null");
    let e = core(&server)
        .broadcast(TX_HEX.trim())
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("sendrawtransaction is not a string"), "{e}");
}

// ---------------------------------------------------------- the branch

#[test]
fn a_branch_leads_to_the_root_for_every_position_and_block_size() {
    for n in 1..=7u8 {
        let ids: Vec<Txid> = (1..=n).map(label_txid).collect();
        for (i, t) in ids.iter().enumerate() {
            let (branch, pos) = branch_for(&ids, t).unwrap();
            assert_eq!(pos as usize, i);
            assert_eq!(
                btc_spv::merkle_root(*t, &branch, pos).unwrap(),
                root_of(&ids),
                "{n} txids, position {i}"
            );
        }
    }
    assert!(branch_for(&[label_txid(1)], &label_txid(2)).is_none());
    assert_eq!(
        branch_for(&[label_txid(1)], &label_txid(1)),
        Some((Vec::new(), 0))
    );
}

// ------------------------------------------------- more malformed replies

#[test]
fn a_source_spec_that_is_no_url_or_remote_http_is_refused() {
    use crate::exchange_io::btc_source::source_from_spec;
    let e = Esplora::new("not a url").err().unwrap().to_string();
    assert!(e.contains("is not a URL"), "{e}");
    let e = Esplora::new("http://esplora.example")
        .err()
        .unwrap()
        .to_string();
    assert!(e.contains("must be https, or http to this machine"), "{e}");
    assert!(source_from_spec("http://esplora.example").is_err());
    assert!(source_from_spec("bitcoind+http://esplora.example").is_err());
    assert_eq!(
        source_from_spec("https://mempool.space/api")
            .unwrap()
            .label(),
        "mempool.space"
    );
}

/// Hex that is no transaction, a Merkle node that is no hash or no string,
/// a coin whose txid is no hash.
#[tokio::test]
async fn esplora_well_formed_text_of_the_wrong_kind_is_an_error() {
    let mut server = Server::new_async().await;
    let _hex = server
        .mock("GET", format!("/tx/{PIZZA}/hex").as_str())
        .with_body("00ff")
        .create_async()
        .await;
    let _proof = server
        .mock("GET", format!("/tx/{PIZZA}/merkle-proof").as_str())
        .with_body(r#"{"block_height":57043,"merkle":["zz"],"pos":1}"#)
        .create_async()
        .await;
    let _utxo = server
        .mock("GET", format!("/address/{ADDRESS}/utxo").as_str())
        .with_body(r#"[{"txid":"zz","vout":0,"status":{"confirmed":false},"value":1}]"#)
        .create_async()
        .await;
    let src = Esplora::new(&server.url()).unwrap();
    let e = src.raw_tx(&txid()).await.unwrap_err().to_string();
    assert!(e.starts_with("Bitcoin source "), "{e}");
    let e = src.merkle(&txid(), &block()).await.unwrap_err().to_string();
    assert!(e.contains("'zz' is not a hash"), "{e}");
    let e = src.utxos(&address()).await.unwrap_err().to_string();
    assert!(e.contains("'zz' is not a hash"), "{e}");

    let mut server = Server::new_async().await;
    let _proof = server
        .mock("GET", format!("/tx/{PIZZA}/merkle-proof").as_str())
        .with_body(r#"{"block_height":57043,"merkle":[7],"pos":1}"#)
        .create_async()
        .await;
    let e = Esplora::new(&server.url())
        .unwrap()
        .merkle(&txid(), &block())
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("bad merkle node"), "{e}");
}

/// A node that is down, and an answer that is not JSON-RPC.
#[tokio::test]
async fn core_unreachable_or_answering_html_is_an_error() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("bitcoind+http://u:p@{}", closed.local_addr().unwrap());
    drop(closed);
    let e = BitcoinCore::new(&url)
        .unwrap()
        .tip()
        .await
        .unwrap_err()
        .to_string();
    assert!(e.starts_with("Bitcoin source "), "{e}");
    assert!(!e.contains("u:p"), "{e}");

    let mut server = Server::new_async().await;
    let _m = server
        .mock("POST", "/")
        .with_body("<html>proxy</html>")
        .create_async()
        .await;
    let e = core(&server).tip().await.unwrap_err().to_string();
    assert!(e.starts_with("Bitcoin source "), "{e}");
}

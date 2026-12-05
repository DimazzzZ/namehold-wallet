//! Wrapped HNS prices: read only for Rosen's pinned tokens, never shown as
//! zero when a source sends nothing usable.

use serde_json::{json, Value};

use crate::noncustodial::rosen::Target;
use crate::providers::dex_prices::{best_pair, dex_token, hns_usd, PriceClient};

const BSC: &str = include_str!("fixtures/dexscreener_bsc_hns.json");
const GECKO: &str = include_str!("fixtures/coingecko_hns.json");
const BSC_TOKEN: &str = "0x034ab5561e64194b583aa2d3b0a0382c7d3ebf8a";

fn bsc() -> Value {
    serde_json::from_str(BSC).unwrap()
}

#[test]
fn best_pair_reads_the_pancakeswap_pool() {
    let m = best_pair(&bsc(), "bsc", BSC_TOKEN).expect("a market");
    assert_eq!(m.dex, "pancakeswap");
    assert_eq!(m.price_usd, 0.001422);
    assert_eq!(m.liquidity_usd, 1053.5);
    assert_eq!(
        m.pair_url,
        "https://dexscreener.com/bsc/0xaadfb1eccf675a32c1a882ed486f87a52691b713"
    );
}

#[test]
fn best_pair_matches_the_token_whatever_its_case() {
    assert!(best_pair(&bsc(), "bsc", &BSC_TOKEN.to_uppercase().replace("0X", "0x")).is_some());
}

#[test]
fn best_pair_ignores_pairs_of_another_token() {
    let mut v = bsc();
    v[0]["baseToken"]["address"] = json!("0x1111111111111111111111111111111111111111");
    assert_eq!(best_pair(&v, "bsc", BSC_TOKEN), None);
}

#[test]
fn best_pair_skips_an_unreadable_price_or_pool() {
    let mut v = bsc();
    v[0]["priceUsd"] = json!("abc");
    assert_eq!(best_pair(&v, "bsc", BSC_TOKEN), None);
    let mut v = bsc();
    v[0]["liquidity"] = json!({});
    assert_eq!(best_pair(&v, "bsc", BSC_TOKEN), None);
}

#[test]
fn best_pair_takes_the_deepest_pool() {
    let mut v = bsc();
    let mut shallow = v[0].clone();
    shallow["priceUsd"] = json!("0.002");
    shallow["liquidity"]["usd"] = json!(5.0);
    shallow["url"] = json!("https://dexscreener.com/bsc/shallow");
    v.as_array_mut().unwrap().insert(0, shallow);
    assert_eq!(best_pair(&v, "bsc", BSC_TOKEN).unwrap().price_usd, 0.001422);
}

#[test]
fn best_pair_builds_its_link_and_never_opens_the_one_sent() {
    let mut v = bsc();
    v[0]["url"] = json!("https://evil.example/phish");
    assert_eq!(
        best_pair(&v, "bsc", BSC_TOKEN).unwrap().pair_url,
        "https://dexscreener.com/bsc/0xaadfb1eccf675a32c1a882ed486f87a52691b713"
    );
    let mut v = bsc();
    v[0]["pairAddress"] = json!("0xaadfb1/../../evil");
    assert_eq!(best_pair(&v, "bsc", BSC_TOKEN), None);
}

#[test]
fn hns_usd_reads_coingecko_and_refuses_nonsense() {
    assert_eq!(
        hns_usd(&serde_json::from_str(GECKO).unwrap()),
        Some(0.00104916)
    );
    assert_eq!(hns_usd(&json!({})), None);
    assert_eq!(hns_usd(&json!({"handshake": {"usd": 0}})), None);
}

#[test]
fn only_bnb_chain_and_ethereum_have_a_dex_token() {
    assert_eq!(dex_token(Target::Binance), Some(("bsc", BSC_TOKEN)));
    assert_eq!(
        dex_token(Target::Ethereum),
        Some(("ethereum", "0x7db56cac06c840835d488c6f41300fb9115da804"))
    );
    assert_eq!(dex_token(Target::Ergo), None);
    assert_eq!(dex_token(Target::Cardano), None);
}

async fn client(dex: &mockito::ServerGuard, gecko: &mockito::ServerGuard) -> PriceClient {
    PriceClient::new(&dex.url(), &gecko.url())
}

#[tokio::test]
async fn market_reads_the_pinned_token_only() {
    let mut dex = mockito::Server::new_async().await;
    let gecko = mockito::Server::new_async().await;
    let m = dex
        .mock("GET", format!("/tokens/v1/bsc/{BSC_TOKEN}").as_str())
        .with_body(BSC)
        .create_async()
        .await;
    let got = client(&dex, &gecko)
        .await
        .market(Target::Binance)
        .await
        .unwrap();
    m.assert_async().await;
    assert_eq!(got.unwrap().price_usd, 0.001422);
}

#[tokio::test]
async fn market_with_no_pair_is_none_and_a_failed_read_is_an_error() {
    let mut dex = mockito::Server::new_async().await;
    let gecko = mockito::Server::new_async().await;
    dex.mock(
        "GET",
        mockito::Matcher::Regex("^/tokens/v1/ethereum/".into()),
    )
    .with_body("[]")
    .create_async()
    .await;
    dex.mock("GET", mockito::Matcher::Regex("^/tokens/v1/bsc/".into()))
        .with_status(500)
        .create_async()
        .await;
    let c = client(&dex, &gecko).await;
    assert_eq!(c.market(Target::Ethereum).await.unwrap(), None);
    let err = c.market(Target::Binance).await.unwrap_err().to_string();
    assert!(err.contains("DEX price"), "{err}");
}

#[tokio::test]
async fn market_of_a_chain_without_a_token_asks_nothing() {
    let mut dex = mockito::Server::new_async().await;
    let gecko = mockito::Server::new_async().await;
    let none = dex
        .mock("GET", mockito::Matcher::Any)
        .expect(0)
        .create_async()
        .await;
    assert_eq!(
        client(&dex, &gecko)
            .await
            .market(Target::Ergo)
            .await
            .unwrap(),
        None
    );
    none.assert_async().await;
}

#[tokio::test]
async fn hns_price_reads_coingecko() {
    let dex = mockito::Server::new_async().await;
    let mut gecko = mockito::Server::new_async().await;
    gecko
        .mock("GET", "/api/v3/simple/price")
        .match_query(mockito::Matcher::AllOf(vec![
            mockito::Matcher::UrlEncoded("ids".into(), "handshake".into()),
            mockito::Matcher::UrlEncoded("vs_currencies".into(), "usd".into()),
        ]))
        .with_body(GECKO)
        .create_async()
        .await;
    assert_eq!(
        client(&dex, &gecko).await.hns_usd().await.unwrap(),
        0.00104916
    );
}

//! Tests for `crate::noncustodial::rosen` — target address codecs, the
//! bridge payload and its chunk outputs.

use crate::noncustodial::address;
use crate::noncustodial::network::Network;
use crate::noncustodial::rosen::{
    chunk_outputs, decode_outputs, encode_address, is_rosen_lock, payload, Target, LOCK_ADDRESS,
    STAGING_LOCK_ADDRESS,
};
use bech32::primitives::decode::CheckedHrpstring;
use bech32::{Bech32, Hrp};

const EVM: &str = "0x802c1604a3f980d785cd92156f354b631bdc0a76";
/// EIP-55's own example of a checksummed address.
const EIP55: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";
const ERGO: &str = "9hagwneHKMBJHN7pnR8WLwD2ne5NQpWWECLEdwxbS9Bm3iigmkZ";
/// The same key as `ERGO` under the testnet prefix (0x11), valid checksum.
const ERGO_TESTNET: &str = "3WyfqXZ35n1NtZaQfzjRF8T11jrWj7A97JARBuVUT6CaGLrjzfGx";
const CARDANO: &str = "addr1qydjalm0r8dfc7r2t0jjnphyl2ygw4853lwgycusw0jtnqnuhf3zfkz57qx7j3pgluqzfc5h44dtwuapnmt04jqvgr0qwd9mqk";
const BYRON: &str = "Ae2tdPwUPEZFRbyhz3cpfC2CumGzNkFBN2L42rcUc2yjQpEkxDbkPodpMAi";

/// `CARDANO`'s bytes re-encoded under `hrp`, with a valid checksum.
fn cardano_as(hrp: &str, header: Option<u8>) -> String {
    let mut data: Vec<u8> = CheckedHrpstring::new::<Bech32>(CARDANO)
        .unwrap()
        .byte_iter()
        .collect();
    if let Some(h) = header {
        data[0] = h;
    }
    bech32::encode::<Bech32>(Hrp::parse(hrp).unwrap(), &data).unwrap()
}

#[test]
fn target_names_and_indexes() {
    for (t, name, idx) in [
        (Target::Ergo, "ergo", 0),
        (Target::Cardano, "cardano", 1),
        (Target::Ethereum, "ethereum", 3),
        (Target::Binance, "binance", 4),
    ] {
        assert_eq!(t.index(), idx);
        assert_eq!(t.api_name(), name);
        assert_eq!(Target::from_api_name(name), Some(t));
        assert_eq!(serde_json::to_string(&t).unwrap(), format!("\"{name}\""));
        assert_eq!(
            serde_json::from_str::<Target>(&format!("\"{name}\"")).unwrap(),
            t
        );
    }
    assert_eq!(Target::from_api_name("bitcoin"), None);
}

#[test]
fn rosen_lock_addresses_are_recognised() {
    assert_eq!(LOCK_ADDRESS, "hs1qmkedeud3es5qhs45k7ft64gpddld599t7c79jf");
    assert_eq!(
        STAGING_LOCK_ADDRESS,
        "hs1qqcxmzq37dzfhgpdaa2hjf5znm3rssxw5hj9myc"
    );
    assert!(is_rosen_lock(LOCK_ADDRESS));
    assert!(is_rosen_lock(STAGING_LOCK_ADDRESS));
    assert!(is_rosen_lock(&LOCK_ADDRESS.to_uppercase()));
    assert!(!is_rosen_lock("hs1qd42hrldu5yqee58se4uj6xctm7nk28r70e84vx"));
}

#[test]
fn evm_address_is_its_twenty_bytes() {
    let raw = hex::decode(&EVM[2..]).unwrap();
    assert_eq!(encode_address(Target::Ethereum, EVM).unwrap(), raw);
    assert_eq!(encode_address(Target::Binance, EVM).unwrap(), raw);
}

#[test]
fn evm_mixed_case_with_a_bad_checksum_is_refused() {
    assert_eq!(
        encode_address(Target::Ethereum, EIP55).unwrap(),
        hex::decode(EIP55[2..].to_lowercase()).unwrap()
    );
    // The second hex digit is a lowercase `a` in the checksummed form.
    let bad = format!("0x5A{}", &EIP55[4..]);
    let err = encode_address(Target::Ethereum, &bad).unwrap_err();
    assert!(err.to_string().contains("checksum"), "{err}");
    assert!(encode_address(Target::Binance, &bad).is_err());
    let lower = EIP55.to_lowercase();
    let upper = format!("0x{}", EIP55[2..].to_uppercase());
    assert!(encode_address(Target::Ethereum, &lower).is_ok());
    assert!(encode_address(Target::Ethereum, &upper).is_ok());
}

#[test]
fn evm_wrong_length_or_prefix_is_refused() {
    assert!(encode_address(Target::Ethereum, &EVM[..EVM.len() - 2]).is_err());
    assert!(encode_address(Target::Ethereum, &EVM[2..]).is_err());
    assert!(encode_address(Target::Ethereum, &format!("{}zz", &EVM[..40])).is_err());
    assert!(encode_address(Target::Ethereum, "").is_err());
}

#[test]
fn ergo_mainnet_address_decodes_and_checks() {
    // P2PK content bytes: the 33-byte public key, no prefix, no checksum.
    // Three production Ergo bridges confirm this form (rosen_parity_tests).
    assert_eq!(
        hex::encode(encode_address(Target::Ergo, ERGO).unwrap()),
        "0393538bf114fd9acaee03fc223034f60ed82bfd18a22cdbf5d0b5088c19825417"
    );
    let changed = ERGO.replacen("hagw", "hahw", 1);
    let err = encode_address(Target::Ergo, &changed).unwrap_err();
    assert!(err.to_string().contains("checksum"), "{err}");
    let err = encode_address(Target::Ergo, ERGO_TESTNET).unwrap_err();
    assert!(err.to_string().contains("testnet"), "{err}");
    assert!(encode_address(Target::Ergo, "0OIl").is_err());
    assert!(encode_address(Target::Ergo, EVM).is_err());
}

#[test]
fn cardano_base_address_decodes() {
    let bytes = encode_address(Target::Cardano, CARDANO).unwrap();
    assert_eq!(bytes.len(), 57);
    assert_eq!(bytes[0], 0x01);
    assert!(encode_address(Target::Cardano, &cardano_as("addr_test", None)).is_err());
    let err = encode_address(Target::Cardano, &cardano_as("stake", None)).unwrap_err();
    assert!(err.to_string().contains("stake address"), "{err}");
    // A reward (stake) header under the payment HRP is not a payment address.
    assert!(encode_address(Target::Cardano, &cardano_as("addr", Some(0xe1))).is_err());
    assert!(encode_address(Target::Cardano, BYRON).is_err());
    let changed = CARDANO.replacen("qydj", "qydk", 1);
    assert!(encode_address(Target::Cardano, &changed).is_err());
}

/// A checksum-valid `addr…` string over `bytes`.
fn cardano_bytes(bytes: &[u8]) -> String {
    bech32::encode::<Bech32>(Hrp::parse("addr").unwrap(), bytes).unwrap()
}

#[test]
fn cardano_address_length_must_match_its_header() {
    let base: Vec<u8> = CheckedHrpstring::new::<Bech32>(CARDANO)
        .unwrap()
        .byte_iter()
        .collect();
    // A base-address header (type 0) over 30 bytes instead of 57.
    let err = encode_address(Target::Cardano, &cardano_bytes(&base[..30])).unwrap_err();
    assert!(err.to_string().contains("57 bytes"), "{err}");
    assert!(err.to_string().contains("30"), "{err}");
    // Enterprise (type 6): 29 bytes, not 57.
    let mut enterprise = base[..29].to_vec();
    enterprise[0] = 0x61;
    assert_eq!(
        encode_address(Target::Cardano, &cardano_bytes(&enterprise)).unwrap(),
        enterprise
    );
    let mut long_enterprise = base.clone();
    long_enterprise[0] = 0x61;
    assert!(encode_address(Target::Cardano, &cardano_bytes(&long_enterprise)).is_err());
    // Pointer (type 4): 29 bytes and a pointer of at least 3 bytes, at most 60.
    let mut pointer = base[..32].to_vec();
    pointer[0] = 0x41;
    assert!(encode_address(Target::Cardano, &cardano_bytes(&pointer)).is_ok());
    assert!(encode_address(Target::Cardano, &cardano_bytes(&pointer[..31])).is_err());
    let mut long_pointer = [base.as_slice(), &[0; 4]].concat();
    long_pointer[0] = 0x41;
    assert!(encode_address(Target::Cardano, &cardano_bytes(&long_pointer)).is_err());
}

#[test]
fn payload_layout_and_padding() {
    let addr = [0xab; 20];
    let p = payload(Target::Binance, 0x0102_0304_0506_0708, 0x1112, &addr).unwrap();
    assert_eq!(p.len(), 40);
    assert_eq!(p[0], 4);
    assert_eq!(&p[1..9], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(&p[9..17], &[0, 0, 0, 0, 0, 0, 0x11, 0x12]);
    assert_eq!(p[17], 20);
    assert_eq!(&p[18..38], &addr);
    assert_eq!(&p[38..], &[0, 0]);
    // An exact multiple of 20 gets no padding.
    assert_eq!(payload(Target::Ergo, 1, 2, &[1; 22]).unwrap().len(), 40);
}

#[test]
fn payload_over_four_chunks_is_refused() {
    assert!(payload(Target::Cardano, 1, 2, &[1; 63]).is_err());
    assert!(payload(Target::Cardano, 1, 2, &[1; 61]).is_err());
    assert_eq!(payload(Target::Cardano, 1, 2, &[1; 60]).unwrap().len(), 80);
}

#[test]
fn chunk_outputs_values_and_order() {
    let p: Vec<u8> = (0u8..40).collect();
    let outs = chunk_outputs(Network::Main, &p).unwrap();
    assert_eq!(outs.len(), 2);
    for (i, o) in outs.iter().enumerate() {
        assert_eq!(o.value, 1000 + i as u64);
        assert_eq!(o.covenant_type, 0);
        assert!(o.covenant_items_hex.is_empty());
        let (version, program) = address::decode(Network::Main, &o.address).unwrap();
        assert_eq!(version, 0);
        assert_eq!(program, &p[i * 20..(i + 1) * 20]);
    }
    assert!(chunk_outputs(Network::Main, &[]).is_err());
    assert!(chunk_outputs(Network::Main, &[0; 30]).is_err());
    assert!(chunk_outputs(Network::Main, &[0; 100]).is_err());
}

#[test]
fn decode_round_trips_chunk_outputs() {
    let addr = encode_address(Target::Cardano, CARDANO).unwrap();
    let p = payload(Target::Cardano, 3_899_836_597, 235_796_601, &addr).unwrap();
    let mut outs: Vec<(u64, String)> = chunk_outputs(Network::Main, &p)
        .unwrap()
        .into_iter()
        .map(|o| (o.value, o.address))
        .collect();
    // Reverse the chunks: the decoder reads them by value, not position.
    outs.reverse();
    outs.push((60_000_000_000, LOCK_ADDRESS.to_string()));
    let d = decode_outputs(Network::Main, &outs).unwrap();
    assert_eq!(d.target, Target::Cardano);
    assert_eq!(d.bridge_fee, 3_899_836_597);
    assert_eq!(d.network_fee, 235_796_601);
    assert_eq!(d.addr_bytes, addr);

    // Chunks after the lock are not read.
    let mut late = vec![(60_000_000_000, LOCK_ADDRESS.to_string())];
    late.extend(outs[..outs.len() - 1].iter().cloned());
    assert!(decode_outputs(Network::Main, &late).is_err());
    // No lock output at all.
    assert!(decode_outputs(Network::Main, &outs[..outs.len() - 1]).is_err());
}

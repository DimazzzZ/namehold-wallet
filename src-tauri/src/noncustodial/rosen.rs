//! Rosen Bridge lock payload: the destination of a bridge out of Handshake.
//!
//! Rosen reads where locked HNS goes from extra outputs placed before the
//! lock output. The payload is: target chain index (1 byte) ‖ bridge fee
//! (u64 BE) ‖ network fee (u64 BE) ‖ address length (1 byte) ‖ address bytes
//! (at most 60) ‖ zero padding to a multiple of 20. Chunk `i` of 20 bytes is
//! an output of exactly `1000 + i` dollarydoos, covenant NONE, to the
//! version-0 address whose hash is the chunk. Mirrors Rosen's
//! `rosen-extractor` (`getRosenData/handshake`) and the encoder in Rosen's
//! UI (`networks/handshake/src/utils.ts`).

use crate::error::AppError;
use crate::noncustodial::actions::PlanOutput;
use crate::noncustodial::address;
use crate::noncustodial::network::Network;
use bech32::primitives::decode::CheckedHrpstring;
use bech32::Bech32;
use blake2::digest::consts::U32;
use blake2::{Blake2b, Digest};
use serde::{Deserialize, Serialize};
use sha3::Keccak256;

/// Rosen's production Handshake lock (contracts release 7.2.0).
pub const LOCK_ADDRESS: &str = "hs1qmkedeud3es5qhs45k7ft64gpddld599t7c79jf";
/// Rosen's staging (Pandora) lock: never a bridge target, only refused by Send.
pub const STAGING_LOCK_ADDRESS: &str = "hs1qqcxmzq37dzfhgpdaa2hjf5znm3rssxw5hj9myc";
/// The draft action of a bridge out through Rosen.
pub(crate) const ROSEN_BRIDGE_ACTION: &str = "rosen_bridge";

/// Value of chunk 0 in dollarydoos; chunk `i` is worth `CHUNK_BASE_VALUE + i`.
const CHUNK_BASE_VALUE: u64 = 1000;
const CHUNK_LEN: usize = 20;
const MAX_CHUNKS: usize = 4;
const MAX_ADDRESS_LEN: usize = 60;
/// Index (1) + bridge fee (8) + network fee (8) + address length (1).
const HEADER_LEN: usize = 18;

/// A chain Namehold bridges HNS to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Ergo,
    Cardano,
    Ethereum,
    Binance,
}

const TARGETS: [Target; 4] = [
    Target::Ergo,
    Target::Cardano,
    Target::Ethereum,
    Target::Binance,
];

impl Target {
    /// The chain index Rosen's payload starts with.
    pub fn index(self) -> u8 {
        match self {
            Target::Ergo => 0,
            Target::Cardano => 1,
            Target::Ethereum => 3,
            Target::Binance => 4,
        }
    }

    /// The chain's name in Rosen's API (and this type's serde form).
    pub fn api_name(self) -> &'static str {
        match self {
            Target::Ergo => "ergo",
            Target::Cardano => "cardano",
            Target::Ethereum => "ethereum",
            Target::Binance => "binance",
        }
    }

    pub fn from_api_name(name: &str) -> Option<Target> {
        TARGETS.into_iter().find(|t| t.api_name() == name)
    }

    fn from_index(index: u8) -> Option<Target> {
        TARGETS.into_iter().find(|t| t.index() == index)
    }

    /// The chain's name as a user reads it.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Target::Ergo => "Ergo",
            Target::Cardano => "Cardano",
            Target::Ethereum => "Ethereum",
            Target::Binance => "BNB Chain",
        }
    }
}

/// Whether `addr` is one of Rosen's Handshake lock addresses. Bech32 may be
/// written in capitals, so the comparison ignores case.
pub fn is_rosen_lock(addr: &str) -> bool {
    addr.eq_ignore_ascii_case(LOCK_ADDRESS) || addr.eq_ignore_ascii_case(STAGING_LOCK_ADDRESS)
}

fn refuse(msg: impl Into<String>) -> AppError {
    AppError::InvalidInput(msg.into())
}

/// The bytes of a `target` chain address that go into the payload, after
/// checking that it is a well-formed mainnet address of that chain.
pub fn encode_address(target: Target, addr: &str) -> Result<Vec<u8>, AppError> {
    match target {
        Target::Ethereum | Target::Binance => encode_evm(target, addr),
        Target::Ergo => encode_ergo(addr),
        Target::Cardano => encode_cardano(addr),
    }
}

/// EVM: the 20 raw bytes; a mixed-case address must match its EIP-55
/// checksum.
fn encode_evm(target: Target, addr: &str) -> Result<Vec<u8>, AppError> {
    let shape = || {
        refuse(format!(
            "This is not a {} address: it should be 0x followed by 40 hexadecimal characters.",
            target.label()
        ))
    };
    let digits = addr.strip_prefix("0x").ok_or_else(shape)?;
    if digits.len() != 40 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(shape());
    }
    let has_upper = digits.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = digits.bytes().any(|b| b.is_ascii_lowercase());
    if has_upper && has_lower {
        let lower = digits.to_ascii_lowercase();
        let hash = Keccak256::digest(lower.as_bytes());
        let checksum_ok = digits.bytes().enumerate().all(|(i, b)| {
            let nibble = (hash[i / 2] >> (4 * (1 - i % 2))) & 0x0f;
            !b.is_ascii_alphabetic() || b.is_ascii_uppercase() == (nibble >= 8)
        });
        if !checksum_ok {
            return Err(refuse(format!(
                "This {} address has a typo: its capital letters do not match its checksum. \
                 Copy it again from the wallet you are sending to.",
                target.label()
            )));
        }
    }
    hex::decode(digits).map_err(|_| shape())
}

/// The bytes of a decoded Ergo address (prefix ‖ content ‖ checksum) that go
/// into the payload: Rosen's `Address.content_bytes()`, without the prefix
/// and the checksum.
fn ergo_payload_bytes(raw: &[u8]) -> Vec<u8> {
    raw[1..raw.len() - 4].to_vec()
}

/// Ergo: base58(prefix ‖ content ‖ checksum), prefix = network (0x00
/// mainnet) + type (1 P2PK, 2 P2SH, 3 P2S), checksum = the first 4 bytes of
/// blake2b-256(prefix ‖ content).
fn encode_ergo(addr: &str) -> Result<Vec<u8>, AppError> {
    let shape = || refuse("This is not an Ergo mainnet address.");
    let raw = bitcoin::base58::decode(addr).map_err(|_| shape())?;
    if raw.len() < 6 {
        return Err(shape());
    }
    let (body, checksum) = raw.split_at(raw.len() - 4);
    if Blake2b::<U32>::digest(body)[..4] != *checksum {
        return Err(refuse(
            "This Ergo address has a typo: its checksum does not match. \
             Copy it again from the wallet you are sending to.",
        ));
    }
    let prefix = body[0];
    if prefix & 0xf0 != 0 {
        return Err(refuse(
            "This is an Ergo testnet address. Rosen bridges only to Ergo mainnet.",
        ));
    }
    let content_len = body.len() - 1;
    let content_ok = match prefix & 0x0f {
        1 => content_len == 33,
        2 => content_len == 24,
        3 => true,
        _ => false,
    };
    if !content_ok {
        return Err(shape());
    }
    Ok(ergo_payload_bytes(&raw))
}

/// Cardano: a Shelley payment address on mainnet, `addr1…`, as its raw
/// bytes. Bech32 decoding without the 90-character limit of BIP-173, since
/// a base address is 103 characters.
fn encode_cardano(addr: &str) -> Result<Vec<u8>, AppError> {
    let shape =
        || refuse("This is not a Cardano mainnet payment address: it should start with addr1.");
    let parsed = CheckedHrpstring::new::<Bech32>(addr).map_err(|_| shape())?;
    let hrp = parsed.hrp().to_lowercase();
    if hrp == "stake" {
        return Err(refuse(
            "This is a Cardano stake address. Use a payment address, which starts with addr1.",
        ));
    }
    if hrp != "addr" {
        return Err(shape());
    }
    let bytes: Vec<u8> = parsed.byte_iter().collect();
    // Header: high nibble 0–7 are payment addresses, low nibble 1 is mainnet.
    let kind = match bytes.first() {
        Some(&h) if h >> 4 <= 7 && h & 0x0f == 1 => h >> 4,
        _ => return Err(shape()),
    };
    // Header + payment credential (28) + stake credential (28), a pointer
    // (at least 3 bytes, capped by the payload), or nothing.
    let (expected, len_ok) = match kind {
        0..=3 => ("57 bytes", bytes.len() == 57),
        4 | 5 => (
            "32 to 60 bytes",
            (32..=MAX_ADDRESS_LEN).contains(&bytes.len()),
        ),
        _ => ("29 bytes", bytes.len() == 29),
    };
    if !len_ok {
        return Err(refuse(format!(
            "This Cardano address is damaged: its kind needs {expected}, but it has {}. \
             Copy it again from the wallet you are sending to.",
            bytes.len()
        )));
    }
    Ok(bytes)
}

/// The payload for a bridge to `target`, padded to whole 20-byte chunks.
pub fn payload(
    target: Target,
    bridge_fee: u64,
    network_fee: u64,
    addr_bytes: &[u8],
) -> Result<Vec<u8>, AppError> {
    if addr_bytes.is_empty() || addr_bytes.len() > MAX_ADDRESS_LEN {
        return Err(refuse(format!(
            "This {} address does not fit in Rosen's bridge data, which holds at most 60 bytes.",
            target.label()
        )));
    }
    let mut out = Vec::with_capacity(MAX_CHUNKS * CHUNK_LEN);
    out.push(target.index());
    out.extend_from_slice(&bridge_fee.to_be_bytes());
    out.extend_from_slice(&network_fee.to_be_bytes());
    out.push(addr_bytes.len() as u8);
    out.extend_from_slice(addr_bytes);
    out.resize(out.len().div_ceil(CHUNK_LEN) * CHUNK_LEN, 0);
    Ok(out)
}

/// The chunk outputs carrying `payload`, in chunk order; they must come
/// before the lock output in the transaction.
pub fn chunk_outputs(network: Network, payload: &[u8]) -> Result<Vec<PlanOutput>, AppError> {
    if payload.is_empty()
        || !payload.len().is_multiple_of(CHUNK_LEN)
        || payload.len() > MAX_CHUNKS * CHUNK_LEN
    {
        return Err(refuse(
            "Rosen's bridge data must be one to four chunks of 20 bytes.",
        ));
    }
    payload
        .as_chunks::<CHUNK_LEN>()
        .0
        .iter()
        .enumerate()
        .map(|(i, hash)| {
            Ok(PlanOutput {
                value: CHUNK_BASE_VALUE + i as u64,
                address: address::encode_p2wpkh(network, hash)?,
                covenant_type: 0,
                covenant_items_hex: Vec::new(),
            })
        })
        .collect()
}

/// A payload read back from a transaction's outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub target: Target,
    pub bridge_fee: u64,
    pub network_fee: u64,
    pub addr_bytes: Vec<u8>,
}

/// Read the payload from a transaction's outputs `(value, address)` as
/// Rosen's extractor does: only outputs before the first one to
/// [`LOCK_ADDRESS`] count, and chunk `i` is the first of them worth exactly
/// `1000 + i` doos paying a version-0, 20-byte program; reading stops at the
/// first missing chunk. Covenants are not given here, so the lock is the
/// first output to the lock address (Rosen also requires it to be NONE).
pub fn decode_outputs(network: Network, outputs: &[(u64, String)]) -> Result<Decoded, AppError> {
    let no_data = || refuse("This transaction carries no Rosen bridge data.");
    let lock = outputs
        .iter()
        .position(|(_, a)| a == LOCK_ADDRESS)
        .ok_or_else(no_data)?;
    let before = &outputs[..lock];
    let mut data = Vec::with_capacity(MAX_CHUNKS * CHUNK_LEN);
    for i in 0..MAX_CHUNKS as u64 {
        let chunk = before.iter().find_map(|(value, addr)| {
            if *value != CHUNK_BASE_VALUE + i {
                return None;
            }
            match address::decode(network, addr) {
                Ok((0, program)) if program.len() == CHUNK_LEN => Some(program),
                _ => None,
            }
        });
        match chunk {
            Some(program) => data.extend(program),
            None => break,
        }
    }
    if data.len() < HEADER_LEN {
        return Err(no_data());
    }
    let target = Target::from_index(data[0]).ok_or_else(no_data)?;
    let fee = |at: usize| {
        let mut be = [0u8; 8];
        be.copy_from_slice(&data[at..at + 8]);
        u64::from_be_bytes(be)
    };
    let len = data[17] as usize;
    let addr_bytes = data
        .get(HEADER_LEN..HEADER_LEN + len)
        .ok_or_else(no_data)?
        .to_vec();
    Ok(Decoded {
        target,
        bridge_fee: fee(1),
        network_fee: fee(9),
        addr_bytes,
    })
}

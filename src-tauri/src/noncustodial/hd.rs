//! BIP32 / BIP39 / BIP44 hierarchical deterministic key derivation for
//! Handshake.
//!
//! Verified against hsd:
//!   - lib/hd/mnemonic.js: standard BIP39 seed =
//!       PBKDF2(HMAC-SHA512, NFKD(phrase), "mnemonic"+NFKD(passphrase), 2048, 64)
//!     The `bip39` crate's `Mnemonic::to_seed` implements exactly this.
//!   - lib/protocol/networks.js: coinType per network (5353 main, etc.).
//!   - BIP32 master/child derivation is identical to Bitcoin; hsd reuses the
//!     standard scheme with secp256k1.
//!
//! Derivation path follows BIP44: m / 44' / coin' / account' / change / index.

// Module doc uses deep prose indentation for hsd spec citations and formula
// continuation lines; clippy misreads these as over-indented markdown list
// items. Reformatting would harm readability, so silence the lint here.
#![allow(clippy::doc_overindented_list_items)]

use crate::error::AppError;
use crate::noncustodial::network::Network;
use bip39::Mnemonic;
use hmac::{Hmac, Mac};
use secp256k1::{PublicKey, Scalar, SecretKey, SECP256K1};
use sha2::Sha512;
use zeroize::{Zeroize, Zeroizing};

type HmacSha512 = Hmac<Sha512>;

/// The 64-byte HMAC-SHA512 output, in a buffer wiped when it is dropped: its
/// left half is a private key or the tweak that makes one.
fn hmac_output(mac: HmacSha512) -> Zeroizing<[u8; 64]> {
    let mut out = Zeroizing::new([0u8; 64]);
    let mut tag = mac.finalize().into_bytes();
    out.copy_from_slice(&tag);
    tag.as_mut_slice().zeroize();
    out
}

pub const HARDENED_OFFSET: u32 = 0x8000_0000;

/// An extended private key (BIP32). Holds the 32-byte key and 32-byte chain
/// code, both overwritten in place on drop ([`ExtendedPrivKey::wipe`]).
pub struct ExtendedPrivKey {
    pub secret: SecretKey,
    pub chain_code: [u8; 32],
}

impl ExtendedPrivKey {
    /// Overwrite the secret key and the chain code where they lie. secp256k1's
    /// `SecretKey` is `Copy` and has no `Drop` of its own (0.31), so nothing
    /// else wipes it: `non_secure_erase` replaces its bytes with a fixed
    /// valid key through a volatile write. A `SecretKey` copied out of this
    /// struct (`derive_address`, a Shakedex lock key) is not covered, nor are
    /// the temporaries the compiler leaves on the stack while a key is used.
    fn wipe(&mut self) {
        self.secret.non_secure_erase();
        self.chain_code.zeroize();
        #[cfg(test)]
        WIPES.with(|w| w.set(w.get() + 1));
    }
}

// Test-only count of keys wiped on this thread, so a test can see that a
// path which drops a key (a session lock) wiped it: once a key is dropped
// its storage can be reused, and reading it back proves nothing.
#[cfg(test)]
thread_local! {
    static WIPES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many `ExtendedPrivKey`s this thread has wiped so far.
#[cfg(test)]
pub(crate) fn wipes_on_this_thread() -> usize {
    WIPES.with(|w| w.get())
}

impl Drop for ExtendedPrivKey {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl ExtendedPrivKey {
    /// Derive the BIP32 master key from a seed (BIP39 output, 64 bytes).
    ///
    /// master = HMAC-SHA512(key="Bitcoin seed", data=seed)
    /// left 32 bytes -> secret key, right 32 bytes -> chain code.
    /// hsd uses the same "Bitcoin seed" constant as standard BIP32.
    pub fn from_seed(seed: &[u8]) -> Result<Self, AppError> {
        let mut mac = HmacSha512::new_from_slice(b"Bitcoin seed")
            .map_err(|e| AppError::Crypto(format!("hmac init: {e}")))?;
        mac.update(seed);
        let i = hmac_output(mac);

        let mut il = Zeroizing::new([0u8; 32]);
        il.copy_from_slice(&i[..32]);
        let secret = SecretKey::from_byte_array(*il)
            .map_err(|e| AppError::Crypto(format!("invalid master key: {e}")))?;
        let mut chain_code = [0u8; 32];
        chain_code.copy_from_slice(&i[32..]);
        Ok(ExtendedPrivKey { secret, chain_code })
    }

    /// Derive a single child key at `index`. Indices >= HARDENED_OFFSET are
    /// hardened.
    pub fn derive_child(&self, index: u32) -> Result<Self, AppError> {
        let mut mac = HmacSha512::new_from_slice(&self.chain_code)
            .map_err(|e| AppError::Crypto(format!("hmac init: {e}")))?;

        if index >= HARDENED_OFFSET {
            // Hardened: 0x00 || ser256(k_par) || ser32(index)
            mac.update(&[0u8]);
            // Borrowed, not `secret_bytes()`: that returns a copy nothing wipes.
            mac.update(self.secret.as_ref());
        } else {
            // Normal: serP(point(k_par)) || ser32(index)
            let pubkey = PublicKey::from_secret_key(SECP256K1, &self.secret);
            mac.update(&pubkey.serialize());
        }
        mac.update(&index.to_be_bytes());
        let i = hmac_output(mac);

        let mut il = Zeroizing::new([0u8; 32]);
        il.copy_from_slice(&i[..32]);
        // child secret = (parse256(il) + k_par) mod n
        let tweak = secp256k1::Scalar::from_be_bytes(*il)
            .map_err(|e| AppError::Crypto(format!("invalid tweak: {e}")))?;
        let child_secret = self
            .secret
            .add_tweak(&tweak)
            .map_err(|e| AppError::Crypto(format!("key derivation overflow: {e}")))?;

        let mut chain_code = [0u8; 32];
        chain_code.copy_from_slice(&i[32..]);
        Ok(ExtendedPrivKey {
            secret: child_secret,
            chain_code,
        })
    }

    /// Derive along a full path of indices.
    pub fn derive_path(&self, path: &[u32]) -> Result<Self, AppError> {
        let mut key = ExtendedPrivKey {
            secret: self.secret,
            chain_code: self.chain_code,
        };
        for &index in path {
            key = key.derive_child(index)?;
        }
        Ok(key)
    }

    /// The 33-byte compressed public key for this private key.
    pub fn compressed_pubkey(&self) -> [u8; 33] {
        PublicKey::from_secret_key(SECP256K1, &self.secret).serialize()
    }
}

/// An extended PUBLIC key (BIP32). Holds the 33-byte compressed public key and
/// 32-byte chain code. Carries no secret material, so it is safe for watch-only
/// wallets and for deriving receive/change addresses without unlocking.
///
/// Only NON-hardened children can be derived from a public key (BIP32). The
/// receive (branch 0) and change (branch 1) paths plus their child indices are
/// all non-hardened, so an account-level xpub is sufficient for address
/// discovery.
#[derive(Clone, Debug)]
pub struct ExtendedPubKey {
    pub public: PublicKey,
    pub chain_code: [u8; 32],
}

impl ExtendedPubKey {
    /// Derive the account-level public key from a private key (e.g. to publish
    /// an `account_xpub` after computing the BIP44 account path privately).
    pub fn from_priv(xprv: &ExtendedPrivKey) -> Self {
        ExtendedPubKey {
            public: PublicKey::from_secret_key(SECP256K1, &xprv.secret),
            chain_code: xprv.chain_code,
        }
    }

    /// Build an extended public key from a raw 33-byte compressed pubkey and a
    /// 32-byte chain code. Used when the key material comes from an external
    /// source that already computed the account node — e.g. a Ledger device's
    /// `GET_PUBLIC_KEY` response (see [`crate::providers::ledger`]).
    pub fn from_parts(pubkey: &[u8; 33], chain_code: &[u8; 32]) -> Result<Self, AppError> {
        let public = PublicKey::from_slice(pubkey)
            .map_err(|e| AppError::InvalidInput(format!("invalid compressed pubkey: {e}")))?;
        Ok(ExtendedPubKey {
            public,
            chain_code: *chain_code,
        })
    }

    /// Derive a single NON-hardened child public key at `index`.
    ///
    /// Returns `InvalidInput` if a hardened index is requested, since BIP32
    /// hardened derivation is impossible from a public key alone.
    pub fn derive_child(&self, index: u32) -> Result<Self, AppError> {
        if index >= HARDENED_OFFSET {
            return Err(AppError::InvalidInput(
                "cannot derive hardened child from an extended public key".to_string(),
            ));
        }
        let mut mac = HmacSha512::new_from_slice(&self.chain_code)
            .map_err(|e| AppError::Crypto(format!("hmac init: {e}")))?;
        // Normal: serP(K_par) || ser32(index)
        mac.update(&self.public.serialize());
        mac.update(&index.to_be_bytes());
        let i = mac.finalize().into_bytes();

        let (il, ir) = i.split_at(32);
        // child pubkey = point(parse256(il)) + K_par
        let tweak = Scalar::from_be_bytes(
            il.try_into()
                .map_err(|_| AppError::Crypto("tweak length".into()))?,
        )
        .map_err(|e| AppError::Crypto(format!("invalid tweak: {e}")))?;
        let child_public = self
            .public
            .add_exp_tweak(SECP256K1, &tweak)
            .map_err(|e| AppError::Crypto(format!("public key derivation overflow: {e}")))?;

        let mut chain_code = [0u8; 32];
        chain_code.copy_from_slice(ir);
        Ok(ExtendedPubKey {
            public: child_public,
            chain_code,
        })
    }

    /// Derive along a path of NON-hardened indices.
    pub fn derive_path(&self, path: &[u32]) -> Result<Self, AppError> {
        let mut key = self.clone();
        for &index in path {
            key = key.derive_child(index)?;
        }
        Ok(key)
    }

    /// The 33-byte compressed public key.
    pub fn compressed_pubkey(&self) -> [u8; 33] {
        self.public.serialize()
    }

    /// Serialize this key to a BIP32 base58check xpub string for `network`.
    ///
    /// depth / parent fingerprint / child number are zeroed: callers only need
    /// the key + chain code to derive non-hardened children, and storing the
    /// account-level node this way round-trips through [`from_xpub`].
    pub fn to_base58check(&self, network: Network) -> String {
        let mut payload = Vec::with_capacity(78);
        payload.extend_from_slice(&network.xpub_version().to_be_bytes());
        payload.push(0); // depth
        payload.extend_from_slice(&[0u8; 4]); // parent fingerprint
        payload.extend_from_slice(&[0u8; 4]); // child number
        payload.extend_from_slice(&self.chain_code);
        payload.extend_from_slice(&self.public.serialize());
        base58check_encode(&payload)
    }

    /// Parse a base58check-encoded BIP32 xpub string into an `ExtendedPubKey`.
    ///
    /// Validates the 4-byte version prefix against the network's `xpub_version`
    /// and the 33-byte compressed public key. The depth / parent fingerprint /
    /// child-number fields are present in the payload but not retained, since
    /// only the key + chain code are needed for further child derivation.
    pub fn from_xpub(network: Network, xpub: &str) -> Result<Self, AppError> {
        let payload = base58check_decode(xpub)?;
        // BIP32 serialized key: 4 + 1 + 4 + 4 + 32 + 33 = 78 bytes.
        if payload.len() != 78 {
            return Err(AppError::InvalidInput(format!(
                "xpub payload must be 78 bytes, got {}",
                payload.len()
            )));
        }
        let version = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
        if version != network.xpub_version() {
            return Err(AppError::InvalidInput(format!(
                "xpub version {:#010x} does not match network {} ({:#010x})",
                version,
                network.as_str(),
                network.xpub_version()
            )));
        }
        let mut chain_code = [0u8; 32];
        chain_code.copy_from_slice(&payload[13..45]);
        let key_bytes = &payload[45..78];
        let public = PublicKey::from_slice(key_bytes)
            .map_err(|e| AppError::InvalidInput(format!("invalid xpub public key: {e}")))?;
        Ok(ExtendedPubKey { public, chain_code })
    }
}

/// Decode a base58check string into its payload (the trailing 4-byte SHA256d
/// checksum is verified and stripped).
///
/// Implemented locally over `sha2` to avoid pulling in an extra base58 crate.
pub(crate) fn base58check_decode(s: &str) -> Result<Vec<u8>, AppError> {
    let full = base58_decode(s)?;
    if full.len() < 4 {
        return Err(AppError::InvalidInput("base58check too short".to_string()));
    }
    let (payload, checksum) = full.split_at(full.len() - 4);
    let digest = sha256d(payload);
    if &digest[..4] != checksum {
        return Err(AppError::InvalidInput(
            "base58check checksum mismatch".to_string(),
        ));
    }
    Ok(payload.to_vec())
}

/// Encode a payload as base58check (appends a 4-byte SHA256d checksum).
pub(crate) fn base58check_encode(payload: &[u8]) -> String {
    let digest = sha256d(payload);
    let mut full = Vec::with_capacity(payload.len() + 4);
    full.extend_from_slice(payload);
    full.extend_from_slice(&digest[..4]);
    base58_encode(&full)
}

/// Encode bytes as base58 (Bitcoin alphabet).
fn base58_encode(data: &[u8]) -> String {
    let mut digits: Vec<u8> = Vec::with_capacity(data.len() * 2);
    for &byte in data {
        let mut carry = byte as u32;
        for digit in digits.iter_mut() {
            carry += (*digit as u32) << 8;
            *digit = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    // Leading zero bytes become leading '1's.
    let mut out = String::new();
    for &byte in data {
        if byte == 0 {
            out.push('1');
        } else {
            break;
        }
    }
    for &d in digits.iter().rev() {
        out.push(BASE58_ALPHABET[d as usize] as char);
    }
    out
}

/// Double SHA-256.
fn sha256d(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let first = Sha256::digest(data);
    let second = Sha256::digest(first);
    let mut out = [0u8; 32];
    out.copy_from_slice(&second);
    out
}

const BASE58_ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// Decode a base58 (Bitcoin alphabet) string into bytes.
fn base58_decode(s: &str) -> Result<Vec<u8>, AppError> {
    if s.is_empty() {
        return Err(AppError::InvalidInput("empty base58 string".to_string()));
    }
    // Big-integer base conversion: 58 -> 256.
    let mut bytes: Vec<u8> = Vec::with_capacity(s.len());
    for ch in s.bytes() {
        let value = BASE58_ALPHABET
            .iter()
            .position(|&c| c == ch)
            .ok_or_else(|| AppError::InvalidInput(format!("invalid base58 char: {}", ch as char)))?
            as u32;
        let mut carry = value;
        for byte in bytes.iter_mut() {
            carry += (*byte as u32) * 58;
            *byte = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            bytes.push((carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    // Leading '1's in base58 encode leading zero bytes.
    for ch in s.bytes() {
        if ch == b'1' {
            bytes.push(0);
        } else {
            break;
        }
    }
    bytes.reverse();
    Ok(bytes)
}

/// Build a BIP44 path: m / 44' / coin' / account' / change / index.
pub fn bip44_path(network: Network, account: u32, change: u32, index: u32) -> [u32; 5] {
    // `account` is expected to already be a small, ordinary account number
    // (< HARDENED_OFFSET). Saturate defensively so a corrupted or
    // out-of-range value (e.g. from a widened i64 DB column) derives a
    // deterministic path instead of silently wrapping past HARDENED_OFFSET
    // into a different, still valid-looking one.
    let account_hardened = account.min(HARDENED_OFFSET - 1) + HARDENED_OFFSET;
    [
        44 + HARDENED_OFFSET,
        network.coin_type() + HARDENED_OFFSET,
        account_hardened,
        change,
        index,
    ]
}

// bip39's `zeroize` feature is what wipes a parsed `Mnemonic`'s word indices.
const _: fn() = || {
    fn wiped_on_drop<T: zeroize::ZeroizeOnDrop>() {}
    wiped_on_drop::<Mnemonic>();
};

/// Derive a seed from a mnemonic phrase + optional passphrase using standard
/// BIP39 (matches hsd `mnemonic.toSeed`).
pub fn seed_from_mnemonic(phrase: &str, passphrase: &str) -> Result<[u8; 64], AppError> {
    let mnemonic = Mnemonic::parse(phrase.trim())
        .map_err(|e| AppError::InvalidInput(format!("invalid mnemonic: {e}")))?;
    let seed = mnemonic.to_seed(passphrase);
    Ok(seed)
}

/// Derive the compressed public key and Handshake address at a BIP44 path.
pub fn derive_address(
    network: Network,
    seed: &[u8],
    account: u32,
    change: u32,
    index: u32,
) -> Result<(SecretKey, [u8; 33], String), AppError> {
    let master = ExtendedPrivKey::from_seed(seed)?;
    let path = bip44_path(network, account, change, index);
    let child = master.derive_path(&path)?;
    let pubkey = child.compressed_pubkey();
    let address = crate::noncustodial::address::address_from_pubkey(network, &pubkey)?;
    Ok((child.secret, pubkey, address))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Standard BIP32 test vector 1 (seed 000102...0f) verifies our derivation
    // matches the canonical spec, which hsd also follows.
    #[test]
    fn bip32_master_from_known_seed() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        // BIP32 vector 1 master private key.
        assert_eq!(
            hex::encode(master.secret.secret_bytes()),
            "e8f32e723decf4051aefac8e2c93c9c5b214313817cdb01a1494b917c8436b35"
        );
        assert_eq!(
            hex::encode(master.chain_code),
            "873dff81c02f525623fd1fe5167eac3a55a049de3d314bb42ee227ffed37d508"
        );
    }

    #[test]
    fn bip32_hardened_child_matches_vector() {
        // m/0' from BIP32 test vector 1.
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let child = master.derive_child(HARDENED_OFFSET).expect("child");
        // Verified by decoding the canonical BIP32 vector-1 m/0' xprv:
        // raw private key tail is ...0715a2d911a0afea (NOT a8 — a common
        // transcription error). hsd uses identical BIP32 derivation.
        assert_eq!(
            hex::encode(child.secret.secret_bytes()),
            "edb2e14f9ee77d26dd93b4ecede8d16ed408ce149b6cd80b0715a2d911a0afea"
        );
    }

    #[test]
    fn mnemonic_seed_matches_bip39_vector() {
        // BIP39 English test vector (Trezor), passphrase "TREZOR".
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let seed = seed_from_mnemonic(phrase, "TREZOR").expect("seed");
        assert_eq!(
            hex::encode(seed),
            "c55257c360c07c72029aebc1b53c05ed0362ada38ead3e3e9efa3708e53495531f09a6987599d18264c1e1c92f2cf141630c7a3c4ab7c81b2f001698e7463b04"
        );
    }

    // BIP32 invariant: deriving a non-hardened child publicly from the parent
    // xpub yields the same public key as deriving it privately and taking the
    // pubkey. This is exactly what watch-only address scanning relies on.
    #[test]
    fn public_derivation_matches_private_derivation() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);

        for &index in &[0u32, 1, 2, 7, 1000, HARDENED_OFFSET - 1] {
            let priv_child = master.derive_child(index).expect("priv child");
            let pub_child = xpub.derive_child(index).expect("pub child");
            assert_eq!(
                priv_child.compressed_pubkey(),
                pub_child.compressed_pubkey(),
                "mismatch at index {index}"
            );
        }
    }

    #[test]
    fn public_derivation_along_branch_path_matches() {
        // Mirror an account-level xpub deriving receive (branch 0) children.
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);

        // branch 0 (receive), child 5
        let priv_child = master.derive_path(&[0, 5]).expect("priv path");
        let pub_child = xpub.derive_path(&[0, 5]).expect("pub path");
        assert_eq!(
            priv_child.compressed_pubkey(),
            pub_child.compressed_pubkey()
        );
    }

    #[test]
    fn public_derivation_refuses_hardened() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);
        let err = xpub.derive_child(HARDENED_OFFSET).unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)));
    }

    /// Serialize an ExtendedPubKey to a BIP32 base58check xpub for the given
    /// network (test helper / future account_xpub publishing). depth, parent
    /// fingerprint, and child number are zeroed since callers only need the
    /// key + chain code for further derivation.
    fn serialize_xpub(network: Network, xpub: &ExtendedPubKey) -> String {
        let mut payload = Vec::with_capacity(78);
        payload.extend_from_slice(&network.xpub_version().to_be_bytes());
        payload.push(0); // depth
        payload.extend_from_slice(&[0u8; 4]); // parent fingerprint
        payload.extend_from_slice(&[0u8; 4]); // child number
        payload.extend_from_slice(&xpub.chain_code);
        payload.extend_from_slice(&xpub.public.serialize());
        base58check_encode(&payload)
    }

    // Round-trip: serialize a master xpub to base58check, parse it back, and
    // confirm the recovered chain code and child derivation match. This
    // exercises base58check encode/decode and BIP32 public-key serialization
    // without relying on an externally transcribed literal.
    #[test]
    fn from_xpub_round_trips_master() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);

        let serialized = serialize_xpub(Network::Main, &xpub);
        assert!(serialized.starts_with("xpub"));

        let parsed = ExtendedPubKey::from_xpub(Network::Main, &serialized).expect("parse xpub");
        assert_eq!(
            hex::encode(parsed.chain_code),
            "873dff81c02f525623fd1fe5167eac3a55a049de3d314bb42ee227ffed37d508"
        );
        assert_eq!(parsed.compressed_pubkey(), xpub.compressed_pubkey());

        // Parsed xpub derives the same non-hardened child as the private master.
        let priv_child = master.derive_child(1).expect("priv child");
        let pub_child = parsed.derive_child(1).expect("pub child");
        assert_eq!(
            priv_child.compressed_pubkey(),
            pub_child.compressed_pubkey()
        );
    }

    #[test]
    fn from_xpub_rejects_corrupted_checksum() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);
        let mut serialized = serialize_xpub(Network::Main, &xpub);
        // Flip the final character to break the checksum.
        serialized.pop();
        serialized.push(if serialized.ends_with('1') { '2' } else { '1' });
        let err = ExtendedPubKey::from_xpub(Network::Main, &serialized).unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)));
    }

    // --- Coverage-driven tests below: exercise the guard branches in
    // from_xpub / base58check_decode / base58_encode / base58_decode that
    // were previously unreachable. Each test targets a specific rejection
    // path or edge-case code path.

    /// `from_xpub` rejects a payload whose decoded length is not 78 bytes
    /// (lines 235-238). We craft a valid base58check string that decodes to
    /// fewer than 78 bytes.
    #[test]
    fn from_xpub_rejects_wrong_payload_length() {
        // Encode a short payload (10 bytes) as valid base58check.
        let short_payload = [0u8; 10];
        let encoded = base58check_encode(&short_payload);
        let err = ExtendedPubKey::from_xpub(Network::Main, &encoded).unwrap_err();
        assert!(
            matches!(err, AppError::InvalidInput(ref m) if m.contains("78 bytes")),
            "got {err:?}"
        );
    }

    /// `from_xpub` rejects a valid 78-byte payload whose 4-byte version prefix
    /// doesn't match the requested network (lines 242-247).
    #[test]
    fn from_xpub_rejects_network_version_mismatch() {
        // All Handshake networks share the same xpub_version (0x0488_b21e), so
        // we manually craft a 78-byte payload with a wrong version prefix and
        // encode it as base58check.
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);

        // Build a 78-byte payload with a bogus version (0xDEADBEEF).
        let mut payload = Vec::with_capacity(78);
        payload.extend_from_slice(&0xDEAD_BEEFu32.to_be_bytes());
        payload.push(0); // depth
        payload.extend_from_slice(&[0u8; 4]); // parent fingerprint
        payload.extend_from_slice(&[0u8; 4]); // child number
        payload.extend_from_slice(&xpub.chain_code);
        payload.extend_from_slice(&xpub.public.serialize());
        let wrong_version_xpub = base58check_encode(&payload);

        let err = ExtendedPubKey::from_xpub(Network::Main, &wrong_version_xpub).unwrap_err();
        assert!(
            matches!(err, AppError::InvalidInput(ref m) if m.contains("does not match")),
            "got {err:?}"
        );
    }

    /// `base58check_decode` rejects a string that decodes to fewer than 4
    /// bytes (line 265) — the minimum for a checksum.
    #[test]
    fn base58check_decode_too_short_rejected() {
        // "1" decodes to a single zero byte — well under the 4-byte minimum.
        let err = base58check_decode("1").unwrap_err();
        assert!(
            matches!(err, AppError::InvalidInput(ref m) if m.contains("too short")),
            "got {err:?}"
        );
    }

    /// `base58_encode` handles leading zero bytes by emitting leading '1'
    /// characters (lines 305-306).
    #[test]
    fn base58_encode_leading_zeros() {
        // Two leading zero bytes should produce two leading '1's.
        let data = [0u8, 0, 0x01];
        let encoded = base58_encode(&data);
        assert!(
            encoded.starts_with("11"),
            "expected leading '11', got {encoded:?}"
        );
        // Round-trip through decode.
        let decoded = base58_decode(&encoded).unwrap();
        assert_eq!(decoded, data);
    }

    /// `base58_decode` rejects an empty string (line 331).
    #[test]
    fn base58_decode_empty_string_rejected() {
        let err = base58_decode("").unwrap_err();
        assert!(
            matches!(err, AppError::InvalidInput(ref m) if m.contains("empty")),
            "got {err:?}"
        );
    }

    /// `base58_decode` maps leading '1' characters to leading zero bytes
    /// (lines 355-356).
    #[test]
    fn base58_decode_leading_ones_become_zero_bytes() {
        // "111" should decode to [0, 0, 0] (three leading zero bytes, no
        // non-zero payload).
        let decoded = base58_decode("111").unwrap();
        assert_eq!(decoded, vec![0u8, 0, 0]);
    }

    /// `base58_decode` rejects characters not in the Bitcoin base58 alphabet.
    #[test]
    fn base58_decode_invalid_char_rejected() {
        // '0' (zero), 'O', 'I', 'l' are not in the Bitcoin base58 alphabet.
        let err = base58_decode("0abc").unwrap_err();
        assert!(
            matches!(err, AppError::InvalidInput(ref m) if m.contains("invalid base58 char")),
            "got {err:?}"
        );
    }

    /// `from_parts` constructs an `ExtendedPubKey` from raw 33-byte pubkey +
    /// 32-byte chain code and derives children correctly.
    #[test]
    fn from_parts_constructs_valid_xpub() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);

        let pubkey_bytes: [u8; 33] = xpub.compressed_pubkey();
        let chain_code = xpub.chain_code;
        let reconstructed = ExtendedPubKey::from_parts(&pubkey_bytes, &chain_code).unwrap();

        // Derived children must match.
        let child_orig = xpub.derive_child(7).unwrap();
        let child_recon = reconstructed.derive_child(7).unwrap();
        assert_eq!(
            child_orig.compressed_pubkey(),
            child_recon.compressed_pubkey()
        );
    }

    /// `from_parts` rejects an invalid compressed public key (e.g. wrong
    /// prefix byte).
    #[test]
    fn from_parts_rejects_invalid_pubkey() {
        let bad_pubkey = [0x05u8; 33]; // 0x05 is not a valid SEC1 prefix
        let chain_code = [0u8; 32];
        let err = ExtendedPubKey::from_parts(&bad_pubkey, &chain_code).unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)), "got {err:?}");
    }

    /// `to_base58check` produces a string that round-trips through
    /// `from_xpub` for each network.
    #[test]
    fn to_base58check_round_trips_all_networks() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);

        for network in [
            Network::Main,
            Network::Testnet,
            Network::Regtest,
            Network::Simnet,
        ] {
            let encoded = xpub.to_base58check(network);
            let parsed = ExtendedPubKey::from_xpub(network, &encoded).unwrap();
            assert_eq!(
                parsed.compressed_pubkey(),
                xpub.compressed_pubkey(),
                "round-trip failed for {network:?}"
            );
            assert_eq!(parsed.chain_code, xpub.chain_code);
        }
    }

    /// `derive_path` with an empty path returns the same key unchanged.
    #[test]
    fn derive_path_empty_is_identity() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let same = master.derive_path(&[]).expect("empty path");
        assert_eq!(master.secret.secret_bytes(), same.secret.secret_bytes());
        assert_eq!(master.chain_code, same.chain_code);
    }

    /// `ExtendedPubKey::derive_path` with an empty path returns the same key.
    #[test]
    fn pub_derive_path_empty_is_identity() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let master = ExtendedPrivKey::from_seed(&seed).expect("master");
        let xpub = ExtendedPubKey::from_priv(&master);
        let same = xpub.derive_path(&[]).expect("empty path");
        assert_eq!(xpub.compressed_pubkey(), same.compressed_pubkey());
        assert_eq!(xpub.chain_code, same.chain_code);
    }

    /// `seed_from_mnemonic` rejects an invalid mnemonic phrase.
    #[test]
    fn seed_from_mnemonic_rejects_invalid_phrase() {
        let err = seed_from_mnemonic("not a valid mnemonic phrase at all", "").unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)), "got {err:?}");
    }

    /// A `SecretKey` is `Copy` and has no `Drop` of its own, so the key's
    /// bytes outlive a dropped `ExtendedPrivKey` unless its own `Drop`
    /// overwrites them. Read back through a raw pointer into storage that the
    /// `ManuallyDrop` keeps alive after the drop.
    #[test]
    fn dropping_an_extended_priv_key_erases_the_secret() {
        let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let mut key =
            std::mem::ManuallyDrop::new(ExtendedPrivKey::from_seed(&seed).expect("master"));
        let secret_before = key.secret.secret_bytes();
        let chain_before = key.chain_code;
        assert_ne!(chain_before, [0u8; 32]);
        let p: *mut ExtendedPrivKey = &mut *key;
        let wipes_before = wipes_on_this_thread();
        // SAFETY: `p` points into the live `ManuallyDrop`, which never drops
        // the value again; both fields are plain byte arrays, so reading them
        // after the drop reads initialized bytes.
        let (secret_after, chain_after) = unsafe {
            std::ptr::drop_in_place(p);
            ((*p).secret.secret_bytes(), (*p).chain_code)
        };
        assert_ne!(
            secret_after, secret_before,
            "the secret key survived the drop"
        );
        assert_eq!(chain_after, [0u8; 32], "the chain code survived the drop");
        assert_eq!(wipes_on_this_thread(), wipes_before + 1);
    }

    /// `bip44_path` saturates an out-of-range account number defensively.
    #[test]
    fn bip44_path_saturates_oversize_account() {
        // An account number at or above HARDENED_OFFSET should be clamped to
        // HARDENED_OFFSET - 1 before adding the offset, so the result is
        // always u32::MAX (the maximum valid hardened index).
        let path = bip44_path(Network::Main, HARDENED_OFFSET, 0, 0);
        assert_eq!(path[2], u32::MAX);
        let path2 = bip44_path(Network::Main, u32::MAX, 0, 0);
        assert_eq!(path2[2], u32::MAX);
    }
}

#[test]
fn bip44_path_has_correct_length() {
    let path = bip44_path(Network::Main, 0, 0, 0);
    assert_eq!(path.len(), 5);
}

#[test]
fn bip44_path_coin_type_matches_network() {
    let main_path = bip44_path(Network::Main, 0, 0, 0);
    let reg_path = bip44_path(Network::Regtest, 0, 0, 0);
    assert_eq!(main_path[1], HARDENED_OFFSET + 5353);
    assert_eq!(reg_path[1], HARDENED_OFFSET + 5355);
}

#[test]
fn bip44_path_account_branch_index_are_positional() {
    let path = bip44_path(Network::Main, 1, 2, 3);
    assert_eq!(path[0], HARDENED_OFFSET + 44); // purpose
    assert_eq!(path[2], HARDENED_OFFSET + 1); // account
    assert_eq!(path[3], 2); // change
    assert_eq!(path[4], 3); // index
}

#[test]
fn seed_from_mnemonic_produces_64_bytes() {
    let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    let seed = seed_from_mnemonic(phrase, "").unwrap();
    assert_eq!(seed.len(), 64);
}

#[test]
fn seed_from_mnemonic_with_passphrase_differs() {
    let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    let seed_no_pass = seed_from_mnemonic(phrase, "").unwrap();
    let seed_with_pass = seed_from_mnemonic(phrase, "secret").unwrap();
    assert_ne!(seed_no_pass, seed_with_pass);
}

#[test]
fn derive_address_returns_sk_pk_and_addr() {
    let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
    let (sk, pk, addr) = derive_address(Network::Regtest, &seed, 0, 0, 0).unwrap();
    assert_eq!(pk.len(), 33);
    assert!(!addr.is_empty());
    assert!(addr.starts_with("rs1"));
    let _ = sk; // secret key, not inspected
}

#[test]
fn derive_address_different_indices_differ() {
    let seed = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
    let (_, _, addr0) = derive_address(Network::Regtest, &seed, 0, 0, 0).unwrap();
    let (_, _, addr1) = derive_address(Network::Regtest, &seed, 0, 0, 1).unwrap();
    assert_ne!(addr0, addr1);
}

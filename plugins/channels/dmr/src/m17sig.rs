//! M17 stream digital signatures (M17 specification 2.1.0, "Digital Signatures"): verify an ECDSA
//! signature over a voice stream. Native only — the browser build still shows a stream as "signed"
//! from its TYPE bit, but cannot run the check (its crypto library is not built for wasm).
//!
//! H = SHA-256("M17-SIG-v2" ‖ for each non-signature frame its 16-bit number and 16-octet payload,
//! the authentication frame 0x7FFB included); the signature frames (0x7FFC–0x7FFE and 0xFFFF) carry
//! r ‖ s and are not hashed. ECDSA over secp256r1 signs H. Since ECDSA already hashes its message
//! with SHA-256, the whole message is passed and the library computes H itself.

use ring::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};

/// The bytes the signature covers: the tag, then every hashed frame's number and payload in order.
pub(crate) fn message(frames: &[(u16, [u8; 16])]) -> Vec<u8> {
    let mut m = b"M17-SIG-v2".to_vec();
    for (n, p) in frames {
        m.extend_from_slice(&n.to_be_bytes());
        m.extend_from_slice(p);
    }
    m
}

/// True if `sig` (r ‖ s, 64 octets) over `frames` checks out under `pubkey`, an secp256r1 public
/// key as 64 raw octets (X ‖ Y) or 65 with the leading 0x04 tag.
pub(crate) fn verify(frames: &[(u16, [u8; 16])], sig: &[u8; 64], pubkey: &[u8]) -> bool {
    let mut pk = Vec::with_capacity(65);
    if pubkey.len() == 64 {
        pk.push(0x04);
    }
    pk.extend_from_slice(pubkey);
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, pk).verify(&message(frames), sig).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};

    #[test]
    fn a_signed_stream_verifies_and_tampering_fails() {
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, doc.as_ref(), &rng).unwrap();
        let pubkey = kp.public_key().as_ref(); // 65 octets, 0x04 ‖ X ‖ Y.
        let frames: Vec<(u16, [u8; 16])> = (0u16..5).map(|n| (n, [n as u8; 16])).collect();
        let sig: [u8; 64] = kp.sign(&rng, &message(&frames)).unwrap().as_ref().try_into().unwrap();

        assert!(verify(&frames, &sig, pubkey));
        assert!(verify(&frames, &sig, &pubkey[1..]), "64-octet raw key accepted");
        // A changed payload no longer verifies.
        let mut bad = frames.clone();
        bad[2].1[0] ^= 1;
        assert!(!verify(&bad, &sig, pubkey));
        // A different key fails.
        let d2 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let k2 = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, d2.as_ref(), &rng).unwrap();
        assert!(!verify(&frames, &sig, k2.public_key().as_ref()));
    }
}

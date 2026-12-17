//! Hard privacy boundary (spec §0), enforced in code.
//!
//! The broadcast decode path (FCCH/SCH/BCCH → System Information) contains **no** subscriber
//! identity, so the decoder never produces one. This module exists so that if the optional CCCH
//! statistics path is ever extended, any Mobile Identity (IMSI/TMSI, TS 24.008 §10.5.1.4) is
//! salted-hashed at the point of parse and never stored, shown, logged, or exported in the clear.
//!
//! The salt is random per run and dropped at exit (this value lives only in memory). A hash exists
//! only to deduplicate within a single short statistics window; it is never correlated across time,
//! cells, or captures (spec §0.4). There is no reverse path and no identity field in any output.

use std::hash::{BuildHasher, Hash, Hasher};

/// A per-run random salt for hashing Mobile Identities. Discarded when dropped (at exit).
pub struct Salt(u64);

impl Default for Salt {
    fn default() -> Self {
        // `RandomState` is seeded from the OS RNG; hash a constant to extract a random u64.
        Self(std::collections::hash_map::RandomState::new().hash_one(0u8))
    }
}

impl Salt {
    /// A short opaque tag for a Mobile Identity's raw bytes: salted, one-way, for dedup only.
    /// NEVER emit the input bytes; only this tag may be kept, and only within one window.
    /// Deterministic given the salt (a fixed-key `DefaultHasher`); the per-run salt is the secret.
    pub fn tag(&self, identity: &[u8]) -> String {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.0.hash(&mut h);
        identity.hash(&mut h);
        format!("{:016x}", h.finish())
    }
}

/// JSON field names that would leak a subscriber identity. Output is checked to contain none of
/// these (self-check in the plugin tests and `scrub`).
pub const FORBIDDEN_IDENTITY_FIELDS: &[&str] = &["imsi", "tmsi", "ptmsi", "mobile_identity", "msisdn", "imei"];

/// True if any key anywhere in `value` is a cleartext-identity field — a tripwire for the self-check.
pub fn leaks_identity(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(m) => m.iter().any(|(k, v)| FORBIDDEN_IDENTITY_FIELDS.contains(&k.as_str()) || leaks_identity(v)),
        serde_json::Value::Array(a) => a.iter().any(leaks_identity),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn salt_is_random_per_run_and_deterministic_within_a_run() {
        let a = Salt::default();
        let b = Salt::default();
        // Same input, same run of one salt → same tag; two salts almost certainly differ.
        assert_eq!(a.tag(b"\x12\x34\x56\x78"), a.tag(b"\x12\x34\x56\x78"));
        assert_ne!(a.0, b.0, "two salts in one process should differ");
        // The tag never contains the raw bytes.
        assert!(!a.tag(b"SECRET12").contains("SECRET"));
    }

    #[test]
    fn leaks_identity_catches_forbidden_fields() {
        assert!(!leaks_identity(&json!({"mcc": "238", "mnc": "20", "lac": 4660, "cid": 48879})));
        assert!(leaks_identity(&json!({"tmsi": "0xdeadbeef"})));
        assert!(leaks_identity(&json!({"paging": [{"imsi": "2382000..."}]})));
    }
}

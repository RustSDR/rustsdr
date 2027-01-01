//! secrets.json: the API keys, pairing codes and tokens the user entered, kept encrypted. The app
//! writes it; `rustsdr mcp --connect` reads the assistants' token from it.

use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The AES-256 key for secrets.json, from a password built into RustSDR.
// shortcut: the password ships with the (open) source, so this stops casual reading and
// accidental sharing of the file, not someone who has both; the OS keychain would stop that.
fn cipher() -> aes_gcm::Aes256Gcm {
    use aes_gcm::KeyInit;
    use sha2::Digest;
    let key = sha2::Sha256::digest(b"RustSDR secrets v1: keys stay on this computer");
    aes_gcm::Aes256Gcm::new(&key)
}

/// Encrypts the keys: {"v":1,"nonce":…,"data":…} (AES-256-GCM, base64).
pub fn seal(keys: &BTreeMap<String, String>) -> Option<String> {
    use aes_gcm::aead::Aead;
    use base64::Engine;
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).ok()?;
    let plain = serde_json::to_vec(keys).ok()?;
    let data = cipher().encrypt((&nonce).into(), plain.as_slice()).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD;
    serde_json::to_string_pretty(&json!({"v": 1, "nonce": b64.encode(nonce), "data": b64.encode(data)})).ok()
}

/// The keys from secrets.json: encrypted, or the older plain map. None if it can't be read.
pub fn open(text: &str) -> Option<(BTreeMap<String, String>, bool)> {
    use aes_gcm::aead::Aead;
    use base64::Engine;
    let v: Value = serde_json::from_str(text).ok()?;
    if v["v"] != 1 {
        return Some((serde_json::from_value(v).ok()?, true));
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let nonce: [u8; 12] = b64.decode(v["nonce"].as_str()?).ok()?.try_into().ok()?;
    let data = b64.decode(v["data"].as_str()?).ok()?;
    let plain = cipher().decrypt((&nonce).into(), data.as_slice()).ok()?;
    Some((serde_json::from_slice(&plain).ok()?, false))
}

/// The assistants' token ([`crate::TOKEN_KEY`]) from secrets.json's text.
pub fn token(text: &str) -> Option<String> {
    open(text)?.0.remove(crate::TOKEN_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_round_trip_encrypted() {
        let keys = BTreeMap::from([("claude".to_string(), "sk-ant-test-123".to_string())]);
        let sealed = seal(&keys).unwrap();
        assert!(!sealed.contains("sk-ant"), "key readable in the file: {sealed}");
        assert_eq!(open(&sealed), Some((keys.clone(), false)));
        // The old plain file still reads (and is then re-saved encrypted).
        assert_eq!(open(r#"{"claude":"sk-ant-test-123"}"#), Some((keys, true)));
        // Tampered data is refused, not read as garbage.
        let mut v: Value = serde_json::from_str(&sealed).unwrap();
        v["data"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert_eq!(open(&v.to_string()), None);
    }

    #[test]
    fn the_token_reads_from_the_sealed_file() {
        let sealed = seal(&BTreeMap::from([(crate::TOKEN_KEY.to_string(), "0123456789abcdef".to_string())])).unwrap();
        assert_eq!(token(&sealed).as_deref(), Some("0123456789abcdef"));
    }
}

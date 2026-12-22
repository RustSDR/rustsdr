//! Z-Wave Security S0 and S2 decryption with network keys the user typed in for their own network
//! (docs/specs/zwave-commands.md §9). Nothing is guessed, derived from the air or transmitted:
//! a frame is decrypted only with a configured key for its HomeID, after its MAC / tag checks.
//! Primitives on AES-128: ECB, OFB, CBC-MAC (S0), CMAC (RFC 4493), CCM (SP 800-38C), CTR_DRBG.

use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};
use sdr_core::{Error, Result};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, VecDeque};

pub type Block = [u8; 16];

pub fn ecb(key: &Block, b: Block) -> Block {
    let mut g = Array::from(b);
    aes::Aes128::new(&(*key).into()).encrypt_block(&mut g);
    g.into()
}

fn xor(a: Block, b: &[u8]) -> Block {
    let mut o = a;
    o.iter_mut().zip(b).for_each(|(x, y)| *x ^= y);
    o
}

/// AES-CMAC (RFC 4493).
pub fn cmac(key: &Block, m: &[u8]) -> Block {
    let dbl = |b: Block| {
        let v = u128::from_be_bytes(b);
        ((v << 1) ^ if v >> 127 == 1 { 0x87 } else { 0 }).to_be_bytes()
    };
    let k1 = dbl(ecb(key, [0; 16]));
    let k2 = dbl(k1);
    let n = m.len().div_ceil(16).max(1);
    let mut x = [0; 16];
    for i in 0..n {
        let chunk = &m[(i * 16).min(m.len())..((i + 1) * 16).min(m.len())];
        let mut blk = [0; 16];
        blk[..chunk.len()].copy_from_slice(chunk);
        if i == n - 1 {
            blk = if chunk.len() == 16 {
                xor(blk, &k1)
            } else {
                blk[chunk.len()] = 0x80;
                xor(blk, &k2)
            };
        }
        x = ecb(key, xor(x, &blk));
    }
    x
}

/// AES-CCM decryption (SP 800-38C) with a 7–13-byte nonce (L = 15 − nonce length) and a tag of
/// 4–16 bytes (its length is the tag's); `None` if the tag is wrong. Z-Wave S2 uses 13 and 8.
pub fn ccm_open(key: &Block, nonce: &[u8], aad: &[u8], ct: &[u8], tag: &[u8]) -> Option<Vec<u8>> {
    let l = 15 - nonce.len();
    // CTR blocks A_i and the first CBC-MAC block B0: flags, nonce, then i or the length in L bytes.
    let block = |flags: u8, v: usize| {
        let mut a = [0u8; 16];
        a[0] = flags;
        a[1..1 + nonce.len()].copy_from_slice(nonce);
        a[16 - l..].copy_from_slice(&(v as u128).to_be_bytes()[16 - l..]);
        a
    };
    let ctr = |i: usize| ecb(key, block(l as u8 - 1, i));
    let pt: Vec<u8> = ct
        .chunks(16)
        .enumerate()
        .flat_map(|(i, c)| {
            c.iter()
                .zip(ctr(i + 1))
                .map(|(a, b)| a ^ b)
                .collect::<Vec<_>>()
        })
        .collect();
    // CBC-MAC over B0, the length-prefixed AAD and the plaintext, each zero-padded to blocks.
    let flags =
        if aad.is_empty() { 0 } else { 0x40 } | (((tag.len() as u8 - 2) / 2) << 3) | (l as u8 - 1);
    let mut x = ecb(key, block(flags, ct.len()));
    let mut a = (aad.len() as u16).to_be_bytes().to_vec();
    a.extend(aad);
    for part in [if aad.is_empty() { &[][..] } else { &a[..] }, &pt[..]] {
        for c in part.chunks(16) {
            x = ecb(key, xor(x, c));
        }
    }
    let t = xor(x, &ctr(0));
    (t[..tag.len()] == *tag).then_some(pt)
}

/// S0 keys: authentication Ka and encryption Ke from the network key.
pub fn s0_keys(nk: &Block) -> (Block, Block) {
    (ecb(nk, [0x55; 16]), ecb(nk, [0xAA; 16]))
}

/// S0 Message Encapsulation (`b` from the 0x98 byte): checks the MAC, then decrypts (AES-OFB).
pub fn s0_open(nk: &Block, src: u8, dst: u8, b: &[u8], rn: &[u8; 8]) -> Option<Vec<u8>> {
    let n = b.len();
    if n < 20 {
        return None;
    }
    let (ka, ke) = s0_keys(nk);
    let mut iv = [0u8; 16];
    iv[..8].copy_from_slice(&b[2..10]);
    iv[8..].copy_from_slice(rn);
    let ct = &b[10..n - 9];
    let mut a = vec![b[1], src, dst, ct.len() as u8];
    a.extend(ct);
    let mut st = ecb(&ka, iv);
    for c in a.chunks(16) {
        st = ecb(&ka, xor(st, c));
    }
    if st[..8] != b[n - 8..] {
        return None;
    }
    let mut ks = iv;
    Some(
        ct.chunks(16)
            .flat_map(|c| {
                ks = ecb(&ke, ks);
                c.iter().zip(ks).map(|(a, b)| a ^ b).collect::<Vec<_>>()
            })
            .collect(),
    )
}

/// CKDF-NetworkKeyExpand: (KeyCCM, personalisation string, KeyMPAN).
pub fn s2_expand(pnk: &Block) -> (Block, [u8; 32], Block) {
    let c = [0x55u8; 15];
    let step = |prev: &[u8], i: u8| cmac(pnk, &[prev, &c, &[i]].concat());
    let t1 = step(&[], 1);
    let t2 = step(&t1, 2);
    let t3 = step(&t2, 3);
    let t4 = step(&t3, 4);
    let mut ps = [0u8; 32];
    ps[..16].copy_from_slice(&t2);
    ps[16..].copy_from_slice(&t3);
    (t1, ps, t4)
}

/// Mixed entropy input from the sender's and receiver's entropy inputs.
pub fn s2_mei(sei: &Block, rei: &Block) -> [u8; 32] {
    let prk = cmac(&[0x26; 16], &[&sei[..], rei].concat());
    let c = [0x88u8; 15];
    let mut t0 = [0u8; 16];
    t0[..15].copy_from_slice(&c);
    let t1 = cmac(&prk, &[&t0[..], &c, &[1]].concat());
    let t2 = cmac(&prk, &[&t1[..], &c, &[2]].concat());
    let mut m = [0u8; 32];
    m[..16].copy_from_slice(&t1);
    m[16..].copy_from_slice(&t2);
    m
}

/// CTR_DRBG with AES-128, no derivation function: the SPAN nonce generator.
#[derive(Clone)]
pub struct Drbg {
    key: Block,
    v: Block,
}

impl Drbg {
    pub fn new(mei: &[u8; 32], pstring: &[u8; 32]) -> Self {
        let mut d = Drbg {
            key: [0; 16],
            v: [0; 16],
        };
        let seed: Vec<u8> = mei.iter().zip(pstring).map(|(a, b)| a ^ b).collect();
        d.update(&seed);
        d
    }
    fn inc(&mut self) {
        self.v = u128::from_be_bytes(self.v).wrapping_add(1).to_be_bytes();
    }
    fn update(&mut self, data: &[u8]) {
        let mut t = Vec::with_capacity(32);
        for _ in 0..2 {
            self.inc();
            t.extend(ecb(&self.key, self.v));
        }
        t.iter_mut().zip(data).for_each(|(a, b)| *a ^= b);
        self.key.copy_from_slice(&t[..16]);
        self.v.copy_from_slice(&t[16..]);
    }
    /// The next 13-byte nonce.
    pub fn nonce(&mut self) -> [u8; 13] {
        self.inc();
        let out = ecb(&self.key, self.v);
        self.update(&[0; 32]);
        out[..13].try_into().unwrap()
    }
}

/// The S2 key classes, in the order they are tried, with their setting names.
pub const S2_CLASSES: [(&str, &str); 3] = [
    ("s2_access", "S2 Access Control"),
    ("s2_auth", "S2 Authenticated"),
    ("s2_unauth", "S2 Unauthenticated"),
];
const KEY_NAMES: [&str; 4] = ["s0", "s2_access", "s2_auth", "s2_unauth"];

/// One network's keys: S0, then S2 in `S2_CLASSES` order.
#[derive(Clone, Default, PartialEq)]
struct Keys([Option<Block>; 4]);

/// How long a heard nonce or entropy input stays usable (the spec's 20 s for S0).
const NONCE_S: f64 = 20.0;
const REI_S: f64 = 60.0;
/// Further SPAN nonces tried when frames were missed (a listener's choice, not a protocol value).
const MISSED: usize = 5;

struct Span {
    class: usize,
    drbg: Drbg,
    lost: bool,
    /// The last frame (source, sequence number, hash) and its nonce: a retransmission reuses it.
    last: Option<(u8, u8, u64, [u8; 13])>,
}

/// Keys and the state needed to follow S0 nonces and S2 SPANs between nodes.
/// Why a secured frame stayed encrypted.
#[derive(Debug, PartialEq)]
pub enum Miss {
    /// No key entered for this HomeID (or class).
    NoKey,
    /// The nonce / SPAN this frame needs was not heard.
    NoNonce,
    /// The nonce was known but the MAC / tag check failed: the key does not fit.
    KeyError,
    /// The first half of a two-part S0 payload, kept until the second arrives.
    FirstPart,
}

#[derive(Default)]
pub struct Security {
    keys: HashMap<u32, Keys>,
    /// S0 Nonce Reports: (home, from, to, nonce, time).
    nonces: VecDeque<(u32, u8, u8, [u8; 8], f64)>,
    /// First halves of sequenced S0 payloads: (home, src, dst, counter, bytes, time).
    parts: VecDeque<(u32, u8, u8, u8, Vec<u8>, f64)>,
    /// S2 receiver entropy inputs from Nonce Reports with SOS: (home, from, to, REI, time).
    reis: VecDeque<(u32, u8, u8, Block, f64)>,
    spans: HashMap<(u32, u8, u8), Span>,
}

fn parse_key(home: &str, name: &str, v: &Value) -> Result<Option<Block>> {
    let bad = |why: &str| {
        Err(Error::InvalidArgument(format!(
            "Z-Wave key {name} for {home}: {why}"
        )))
    };
    let s = match v {
        Value::Null => return Ok(None),
        Value::String(s) if s.is_empty() => return Ok(None),
        Value::String(s) => s,
        _ => return bad("must be a hex string"),
    };
    if s.len() != 32 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return bad("must be 32 hex digits");
    }
    let mut k = [0u8; 16];
    for (i, b) in k.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
    }
    // The all-zero key is the S0 inclusion key: never a network key, never tried.
    if k == [0; 16] {
        return bad("the all-zero key is not a network key");
    }
    Ok(Some(k))
}

impl Security {
    /// Reads `{"keys": {"<HomeID hex>": {"s0": "<32 hex>", "s2_unauth": …, "s2_auth": …,
    /// "s2_access": …}}}`; the new set replaces the old. Other settings (the app's preset) are ignored.
    pub fn set(&mut self, v: &Value) -> Result<()> {
        let bad = |why: &str| Err(Error::InvalidArgument(why.into()));
        if !(v.is_null() || v.is_object()) {
            return bad("settings must be an object");
        }
        let Some(ks) = v.get("keys") else {
            return Ok(());
        };
        let Some(ks) = ks.as_object() else {
            return bad("keys must be an object of HomeIDs");
        };
        let mut keys = HashMap::new();
        for (home, set) in ks {
            if home.len() != 8 || !home.bytes().all(|c| c.is_ascii_hexdigit()) {
                return bad("a HomeID is 8 hex digits");
            }
            let Some(set) = set.as_object() else {
                return bad("each HomeID needs an object of keys");
            };
            let mut k = Keys::default();
            for (name, val) in set {
                let Some(i) = KEY_NAMES.iter().position(|n| n == name) else {
                    return bad("key names are s0, s2_unauth, s2_auth and s2_access");
                };
                k.0[i] = parse_key(home, name, val)?;
            }
            if k.0.iter().any(Option::is_some) {
                keys.insert(u32::from_str_radix(home, 16).unwrap(), k);
            }
        }
        if keys != self.keys {
            self.spans.clear();
        }
        self.keys = keys;
        Ok(())
    }

    /// The settings as shown back: which keys are set, never their value.
    pub fn masked(&self) -> Value {
        let mut out = Map::new();
        for (home, k) in &self.keys {
            let m: Map<String, Value> = KEY_NAMES
                .iter()
                .zip(&k.0)
                .filter(|(_, v)| v.is_some())
                .map(|(n, _)| (n.to_string(), json!("set")))
                .collect();
            out.insert(format!("{home:08X}"), Value::Object(m));
        }
        json!({ "keys": out })
    }

    pub fn has_keys(&self, home: u32) -> bool {
        self.keys.contains_key(&home)
    }

    fn expire(&mut self, now: f64) {
        self.nonces.retain(|n| now - n.4 <= NONCE_S);
        self.parts.retain(|n| now - n.5 <= NONCE_S);
        self.reis.retain(|n| now - n.4 <= REI_S);
    }

    /// An S0 Nonce Report heard in clear, `from` → `to`.
    pub fn s0_nonce(&mut self, home: u32, from: u8, to: u8, nonce: [u8; 8], now: f64) {
        if !self.has_keys(home) {
            return;
        }
        self.expire(now);
        self.nonces.push_back((home, from, to, nonce, now));
        if self.nonces.len() > 64 {
            self.nonces.pop_front();
        }
    }

    /// Decrypts an S0 Message Encapsulation from `src` to `dst`: the receiver's nonce must have
    /// been heard in a Nonce Report `dst` → `src`. Returns the inner command.
    pub fn s0_open(
        &mut self,
        home: u32,
        src: u8,
        dst: u8,
        b: &[u8],
        now: f64,
    ) -> std::result::Result<Vec<u8>, Miss> {
        let nk = self
            .keys
            .get(&home)
            .and_then(|k| k.0[0])
            .ok_or(Miss::NoKey)?;
        self.expire(now);
        let id = *b.get(b.len().wrapping_sub(9)).ok_or(Miss::NoNonce)?;
        let heard: Vec<[u8; 8]> = self
            .nonces
            .iter()
            .rev()
            .filter(|n| n.0 == home && n.1 == dst && n.2 == src && n.3[0] == id)
            .map(|n| n.3)
            .collect();
        if heard.is_empty() {
            return Err(Miss::NoNonce);
        }
        let pt = heard
            .iter()
            .find_map(|rn| s0_open(&nk, src, dst, b, rn))
            .ok_or(Miss::KeyError)?;
        let (&flags, inner) = pt.split_first().ok_or(Miss::KeyError)?;
        let ctr = flags & 0x0F;
        match (flags & 0x10 != 0, flags & 0x20 != 0) {
            (false, _) => Ok(inner.to_vec()),
            (true, false) => {
                self.parts
                    .push_back((home, src, dst, ctr, inner.to_vec(), now));
                Err(Miss::FirstPart)
            }
            (true, true) => {
                let i = self
                    .parts
                    .iter()
                    .position(|p| (p.0, p.1, p.2, p.3) == (home, src, dst, ctr))
                    .ok_or(Miss::NoNonce)?;
                let mut all = self.parts.remove(i).unwrap().4;
                all.extend(inner);
                Ok(all)
            }
        }
    }

    /// An S2 Nonce Report with SOS: the receiver entropy input of `from` for `to`.
    pub fn s2_rei(&mut self, home: u32, from: u8, to: u8, rei: Block, now: f64) {
        if !self.has_keys(home) {
            return;
        }
        self.expire(now);
        self.reis.push_back((home, from, to, rei, now));
        if self.reis.len() > 64 {
            self.reis.pop_front();
        }
    }

    /// Decrypts an S2 Message Encapsulation (`b` from the 0x9F byte; unencrypted extensions end at
    /// `ct_at`; `sei` from its SPAN extension), sent by node `src` to `dst`. Follows the pair's SPAN passively (§9.2).
    /// Returns the plaintext and the key class's name.
    pub fn s2_open(
        &mut self,
        home: u32,
        (src, dst): (u8, u8),
        b: &[u8],
        ct_at: usize,
        sei: Option<Block>,
        now: f64,
    ) -> std::result::Result<(Vec<u8>, &'static str), Miss> {
        let keys = self
            .keys
            .get(&home)
            .filter(|k| k.0[1..].iter().any(Option::is_some))
            .ok_or(Miss::NoKey)?
            .clone();
        let n = b.len();
        if n < ct_at + 8 || ct_at < 4 {
            return Err(Miss::NoNonce);
        }
        let mut aad = vec![src, dst];
        aad.extend(home.to_be_bytes());
        aad.extend((n as u16).to_be_bytes());
        aad.extend(&b[2..ct_at]);
        let (ct, tag) = (&b[ct_at..n - 8], &b[n - 8..]);
        let open = |class: usize, nonce: &[u8; 13]| {
            let pnk = keys.0[1 + class]?;
            ccm_open(&s2_expand(&pnk).0, nonce, &aad, ct, tag)
        };
        let pair = (home, src.min(dst), src.max(dst));
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            b.hash(&mut h);
            h.finish()
        };
        let me = (src, b[2], hash);
        // A retransmission of the last frame does not use a new nonce.
        if let Some(s) = self.spans.get(&pair)
            && let Some((a, q, h, nonce)) = s.last
            && (a, q, h) == me
        {
            return open(s.class, &nonce)
                .map(|p| (p, S2_CLASSES[s.class].1))
                .ok_or(Miss::KeyError);
        }
        if let Some(sei) = sei {
            // A new SPAN: the receiver's REI must have been heard (sent by `dst` to `src`).
            self.expire(now);
            self.spans.remove(&pair);
            let rei = self
                .reis
                .iter()
                .rev()
                .find(|r| (r.0, r.1, r.2) == (home, dst, src))
                .ok_or(Miss::NoNonce)?
                .3;
            let mei = s2_mei(&sei, &rei);
            for (class, pnk) in keys.0[1..].iter().enumerate() {
                let Some(pnk) = pnk else {
                    continue;
                };
                let mut drbg = Drbg::new(&mei, &s2_expand(pnk).1);
                let nonce = drbg.nonce();
                if let Some(p) = open(class, &nonce) {
                    self.spans.insert(
                        pair,
                        Span {
                            class,
                            drbg,
                            lost: false,
                            last: Some((me.0, me.1, me.2, nonce)),
                        },
                    );
                    return Ok((p, S2_CLASSES[class].1));
                }
            }
            return Err(Miss::KeyError);
        }
        let s = self
            .spans
            .get_mut(&pair)
            .filter(|s| !s.lost)
            .ok_or(Miss::NoNonce)?;
        let mut d = s.drbg.clone();
        for _ in 0..=MISSED {
            let nonce = d.nonce();
            if let Some(p) = open(s.class, &nonce) {
                s.drbg = d;
                s.last = Some((me.0, me.1, me.2, nonce));
                return Ok((p, S2_CLASSES[s.class].1));
            }
        }
        // Missed too many frames (or a new SPAN we did not hear): wait for the next Nonce Report.
        s.lost = true;
        Err(Miss::NoNonce)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
    fn blk(s: &str) -> Block {
        h(s).try_into().unwrap()
    }
    const NK: &str = "000102030405060708090A0B0C0D0E0F";

    #[test]
    fn cmac_rfc4493() {
        let k = blk("2b7e1516 28aed2a6 abf71588 09cf4f3c");
        assert_eq!(cmac(&k, &[]), blk("bb1d6929 e9593728 7fa37d12 9b756746"));
        assert_eq!(
            cmac(&k, &h("6bc1bee2 2e409f96 e93d7e11 7393172a")),
            blk("070a16b4 6b4d4144 f79bdd9d d04a287c")
        );
    }

    #[test]
    fn s0_vectors() {
        let (ka, ke) = s0_keys(&blk(NK));
        assert_eq!(ka, blk("A5 54 8F 94 15 01 84 20 2F 82 00 AA A9 D0 2D 56"));
        assert_eq!(ke, blk("FB D4 9B 09 1A 38 F8 7A D5 C3 EE 25 80 BA 41 4C"));
        let f = h("98 81 11 22 33 44 55 66 77 88 2F 67 B8 F9 A1 BD 43 76 83 3F DF 9F 6C");
        let rn = h("A1 B2 C3 D4 E5 F6 07 18").try_into().unwrap();
        assert_eq!(s0_open(&blk(NK), 1, 2, &f, &rn), Some(h("00 25 01 FF")));
        // Wrong direction (the MAC covers source and destination) or a flipped bit: nothing.
        assert_eq!(s0_open(&blk(NK), 2, 1, &f, &rn), None);
        let mut g = f.clone();
        g[11] ^= 1;
        assert_eq!(s0_open(&blk(NK), 1, 2, &g, &rn), None);
    }

    #[test]
    fn s2_vectors() {
        let (ccm, ps, mpan) = s2_expand(&blk(NK));
        assert_eq!(ccm, blk("27 F9 0D D6 D7 46 97 CB A5 4E B1 1A 0E E8 06 17"));
        assert_eq!(
            ps.to_vec(),
            h(
                "AA 3B 03 5D 8F 80 2F 36 8D 64 82 F4 29 9A 2B 12 55 EE D9 34 80 5C 39 7B B7 2C 47 C6 1F F7 AC FA"
            )
        );
        assert_eq!(mpan, blk("4A 46 B6 E0 46 C1 29 BC 72 F7 37 E5 7E 9B 57 86"));
        let sei = blk("101112131415161718191A1B1C1D1E1F");
        let rei = blk("E0E1E2E3E4E5E6E7E8E9EAEBECEDEEEF");
        assert_eq!(
            cmac(&[0x26; 16], &[sei, rei].concat()),
            blk("EC D9 96 00 B5 BC B0 4A 2D AB 63 57 FE E1 BF A3")
        );
        let mei = s2_mei(&sei, &rei);
        assert_eq!(
            mei.to_vec(),
            h(
                "D9 C2 DA 4B 6A 66 E5 BF 5D 39 8F 79 27 05 8D AB 6E 15 70 2A 4C AB E3 42 C3 A6 A0 0A F4 CB 95 10"
            )
        );
        let mut d = Drbg::new(&mei, &ps);
        assert_eq!(
            d.nonce().to_vec(),
            h("22 B3 6F E3 66 F8 D6 86 67 56 22 07 77")
        );
        assert_eq!(
            d.nonce().to_vec(),
            h("54 AE 06 E5 45 D6 91 D5 9E F7 79 0C 28")
        );
    }

    fn keyed(class: &str) -> Security {
        let mut s = Security::default();
        s.set(&json!({ "keys": { "C0FFEE01": { class: NK } } }))
            .unwrap();
        s
    }
    const F1: &str = "9F 03 2A 01 12 41 10 11 12 13 14 15 16 17 18 19 1A 1B 1C 1D 1E 1F 85 84 47 12 69 21 6E 11 EB F5 7A";
    const F2: &str = "9F 03 07 00 84 0B 12 E4 8F 19 8C 10 B8 0A 15";

    #[test]
    fn s2_span_followed_both_ways() {
        let mut s = keyed("s2_auth");
        let rei = blk("E0E1E2E3E4E5E6E7E8E9EAEBECEDEEEF");
        let sei = blk("101112131415161718191A1B1C1D1E1F");
        // No REI heard yet: the SPAN extension cannot be used.
        assert_eq!(
            s.s2_open(0xC0FF_EE01, (1, 2), &h(F1), 22, Some(sei), 0.0),
            Err(Miss::NoNonce)
        );
        s.s2_rei(0xC0FF_EE01, 2, 1, rei, 0.5);
        assert_eq!(
            s.s2_open(0xC0FF_EE01, (1, 2), &h(F1), 22, Some(sei), 1.0),
            Ok((h("25 01 FF"), "S2 Authenticated"))
        );
        // A retransmission of the same frame decrypts again without using a nonce.
        assert!(
            s.s2_open(0xC0FF_EE01, (1, 2), &h(F1), 22, Some(sei), 1.1)
                .is_ok()
        );
        assert_eq!(
            s.s2_open(0xC0FF_EE01, (2, 1), &h(F2), 4, None, 1.2),
            Ok((h("25 03 FF"), "S2 Authenticated"))
        );
        // Another HomeID is never decrypted.
        assert_eq!(
            s.s2_open(0xC0FF_EE02, (2, 1), &h(F2), 4, None, 1.2),
            Err(Miss::NoKey)
        );
        // A wrong key with a heard REI: the key does not fit.
        let mut w = Security::default();
        w.set(
            &json!({ "keys": { "C0FFEE01": { "s2_auth": "0F0E0D0C0B0A09080706050403020100" } } }),
        )
        .unwrap();
        w.s2_rei(0xC0FF_EE01, 2, 1, rei, 0.0);
        assert_eq!(
            w.s2_open(0xC0FF_EE01, (1, 2), &h(F1), 22, Some(sei), 0.1),
            Err(Miss::KeyError)
        );
    }

    #[test]
    fn s2_missed_frame_and_other_class() {
        let mut s = keyed("s2_unauth");
        s.s2_rei(
            0xC0FF_EE01,
            2,
            1,
            blk("E0E1E2E3E4E5E6E7E8E9EAEBECEDEEEF"),
            0.0,
        );
        let sei = blk("101112131415161718191A1B1C1D1E1F");
        assert_eq!(
            s.s2_open(0xC0FF_EE01, (1, 2), &h(F1), 22, Some(sei), 0.1)
                .unwrap()
                .1,
            "S2 Unauthenticated"
        );
        // Pretend frame 1 was missed: rewind the SPAN to its start.
        let mei = s2_mei(&sei, &blk("E0E1E2E3E4E5E6E7E8E9EAEBECEDEEEF"));
        let span = s.spans.values_mut().next().unwrap();
        span.drbg = Drbg::new(&mei, &s2_expand(&blk(NK)).1);
        span.last = None;
        assert_eq!(
            s.s2_open(0xC0FF_EE01, (2, 1), &h(F2), 4, None, 0.2)
                .unwrap()
                .0,
            h("25 03 FF")
        );
    }

    #[test]
    fn settings_are_strict_and_masked() {
        let mut s = Security::default();
        for bad in [
            json!({ "keys": { "C0FFEE01": { "s0": "0001" } } }),
            json!({ "keys": { "C0FFEE01": { "s0": "zz0102030405060708090A0B0C0D0E0F" } } }),
            json!({ "keys": { "C0FFEE01": { "s0": "00000000000000000000000000000000" } } }),
            json!({ "keys": { "C0FFEE01": { "s3": NK } } }),
            json!({ "keys": { "XYZ": { "s0": NK } } }),
            json!({ "keys": [] }),
            json!(3),
        ] {
            let e = s.set(&bad).unwrap_err().to_string();
            assert!(!e.contains("0102030405"), "{e}");
        }
        s.set(&json!({ "preset": "all", "keys": { "c0ffee01": { "s0": NK, "s2_auth": "" } } }))
            .unwrap();
        assert_eq!(
            s.masked(),
            json!({ "keys": { "C0FFEE01": { "s0": "set" } } })
        );
        assert!(!s.masked().to_string().contains("0102"));
        s.set(&json!({ "keys": {} })).unwrap();
        assert!(!s.has_keys(0xC0FF_EE01));
    }

    #[test]
    fn s0_needs_the_heard_nonce() {
        let mut s = keyed("s0");
        let f = h("98 81 11 22 33 44 55 66 77 88 2F 67 B8 F9 A1 BD 43 76 83 3F DF 9F 6C");
        assert_eq!(s.s0_open(0xC0FF_EE01, 1, 2, &f, 0.0), Err(Miss::NoNonce));
        s.s0_nonce(
            0xC0FF_EE01,
            2,
            1,
            h("A1 B2 C3 D4 E5 F6 07 18").try_into().unwrap(),
            1.0,
        );
        assert_eq!(s.s0_open(0xC0FF_EE01, 1, 2, &f, 2.0), Ok(h("25 01 FF")));
        // Expired after 20 s.
        assert_eq!(s.s0_open(0xC0FF_EE01, 1, 2, &f, 30.0), Err(Miss::NoNonce));
        let mut g = f.clone();
        g[11] ^= 1;
        s.s0_nonce(
            0xC0FF_EE01,
            2,
            1,
            h("A1 B2 C3 D4 E5 F6 07 18").try_into().unwrap(),
            31.0,
        );
        assert_eq!(s.s0_open(0xC0FF_EE01, 1, 2, &g, 31.0), Err(Miss::KeyError));
    }
}

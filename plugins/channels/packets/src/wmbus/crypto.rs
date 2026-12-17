//! The AES-128 modes wM-Bus uses (CBC, CTR, CMAC), built on the `aes` block cipher
//! (FIPS 197, NIST SP 800-38A, RFC 4493).

use aes::Aes128;
use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};

fn cipher(k: &[u8; 16]) -> Aes128 {
    Aes128::new(&(*k).into())
}

fn enc(c: &Aes128, b: [u8; 16]) -> [u8; 16] {
    let mut g = Array::from(b);
    c.encrypt_block(&mut g);
    let mut o = [0; 16];
    o.copy_from_slice(&g);
    o
}

fn xor(a: [u8; 16], b: &[u8]) -> [u8; 16] {
    let mut o = a;
    o.iter_mut().zip(b).for_each(|(x, y)| *x ^= y);
    o
}

/// CBC decryption of whole blocks, no padding removed.
pub fn cbc_decrypt(k: &[u8; 16], iv: [u8; 16], data: &[u8]) -> Vec<u8> {
    let c = cipher(k);
    let mut prev = iv;
    let mut out = Vec::with_capacity(data.len());
    for blk in data.as_chunks::<16>().0 {
        let mut g = Array::from(*blk);
        c.decrypt_block(&mut g);
        out.extend(xor(prev, &g));
        prev.copy_from_slice(blk);
    }
    out
}

/// CBC encryption of whole blocks (the test and demo transmitters).
pub fn cbc_encrypt(k: &[u8; 16], iv: [u8; 16], data: &[u8]) -> Vec<u8> {
    let c = cipher(k);
    let mut prev = iv;
    let mut out = Vec::with_capacity(data.len());
    for blk in data.as_chunks::<16>().0 {
        prev = enc(&c, xor(prev, blk));
        out.extend(prev);
    }
    out
}

/// CTR mode: the 128-bit counter block counts up by one per block (big endian).
pub fn ctr(k: &[u8; 16], counter: [u8; 16], data: &[u8]) -> Vec<u8> {
    let c = cipher(k);
    let n = u128::from_be_bytes(counter);
    data.chunks(16)
        .zip(0u128..)
        .flat_map(|(blk, i)| {
            let ks = enc(&c, n.wrapping_add(i).to_be_bytes());
            blk.iter().zip(ks).map(|(a, b)| a ^ b).collect::<Vec<_>>()
        })
        .collect()
}

/// AES-CMAC (RFC 4493).
pub fn cmac(k: &[u8; 16], msg: &[u8]) -> [u8; 16] {
    let c = cipher(k);
    let dbl = |b: [u8; 16]| {
        let v = u128::from_be_bytes(b);
        ((v << 1) ^ if v >> 127 == 1 { 0x87 } else { 0 }).to_be_bytes()
    };
    let k1 = dbl(enc(&c, [0; 16]));
    let k2 = dbl(k1);
    let n = msg.len().div_ceil(16).max(1);
    let mut x = [0; 16];
    for (i, chunk) in (0..n).map(|i| {
        (
            i,
            &msg[(16 * i).min(msg.len())..(16 * i + 16).min(msg.len())],
        )
    }) {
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
        x = enc(&c, xor(x, &blk));
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(char::is_ascii_hexdigit).collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// RFC 4493 examples 1, 2 and 3 (empty, one block, 40 bytes).
    #[test]
    fn cmac_rfc4493() {
        let k: [u8; 16] = h("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
        let m =
            h("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411");
        assert_eq!(
            cmac(&k, &[]).to_vec(),
            h("bb1d6929e95937287fa37d129b756746")
        );
        assert_eq!(
            cmac(&k, &m[..16]).to_vec(),
            h("070a16b46b4d4144f79bdd9dd04a287c")
        );
        assert_eq!(cmac(&k, &m).to_vec(), h("dfa66747de9ae63030ca32611497c827"));
    }

    #[test]
    fn cbc_and_ctr_round_trip() {
        let k = [7; 16];
        let p: Vec<u8> = (0..48).collect();
        assert_eq!(cbc_decrypt(&k, [3; 16], &cbc_encrypt(&k, [3; 16], &p)), p);
        assert_eq!(ctr(&k, [9; 16], &ctr(&k, [9; 16], &p[..37])), &p[..37]);
    }
}

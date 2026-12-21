//! The small hash primitives Digest and NTLM need: MD4, MD5, SHA-256 and
//! HMAC-MD5. They wrap `md-5`/`sha2` where a crate fits and keep MD4 and the
//! MD5 HMAC here so the workspace doesn't carry extra digest versions.

use md5::{Digest as _, Md5};
use sha2::{Digest as _, Sha256};

pub(crate) fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// HMAC-MD5 (RFC 2104).
pub(crate) fn hmac_md5(key: &[u8], data: &[u8]) -> [u8; 16] {
    const BLOCK: usize = 64;
    let mut padded = [0u8; BLOCK];
    if key.len() > BLOCK {
        padded[..16].copy_from_slice(&md5(key));
    } else {
        padded[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(BLOCK + data.len());
    let mut outer = Vec::with_capacity(BLOCK + 16);
    for byte in padded {
        inner.push(byte ^ 0x36);
        outer.push(byte ^ 0x5c);
    }
    inner.extend_from_slice(data);
    outer.extend_from_slice(&md5(&inner));
    md5(&outer)
}

const MD4_ORDER1: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
const MD4_ORDER2: [usize; 16] = [0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15];
const MD4_ORDER3: [usize; 16] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];

type Md4Func = fn(u32, u32, u32) -> u32;

fn md4_f(x: u32, y: u32, z: u32) -> u32 {
    (x & y) | (!x & z)
}

fn md4_g(x: u32, y: u32, z: u32) -> u32 {
    (x & y) | (x & z) | (y & z)
}

fn md4_h(x: u32, y: u32, z: u32) -> u32 {
    x ^ y ^ z
}

fn md4_step(a: u32, b: u32, c: u32, d: u32, value: u32, shift: u32, f: Md4Func) -> u32 {
    a.wrapping_add(f(b, c, d))
        .wrapping_add(value)
        .rotate_left(shift)
}

/// MD4 (RFC 1320), used only for NTLM's NT password hash.
pub(crate) fn md4(input: &[u8]) -> [u8; 16] {
    let mut a = 0x6745_2301u32;
    let mut b = 0xefcd_ab89u32;
    let mut c = 0x98ba_dcfeu32;
    let mut d = 0x1032_5476u32;

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut message = input.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in message.as_chunks::<64>().0 {
        let mut x = [0u32; 16];
        for (i, word) in x.iter_mut().enumerate() {
            *word = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (aa, bb, cc, dd) = (a, b, c, d);

        for round in 0..3 {
            let (order, shifts, fixed, func): (&[usize], [u32; 4], u32, Md4Func) = match round {
                0 => (&MD4_ORDER1, [3, 7, 11, 19], 0, md4_f),
                1 => (&MD4_ORDER2, [3, 5, 9, 13], 0x5a82_7999, md4_g),
                _ => (&MD4_ORDER3, [3, 9, 11, 15], 0x6ed9_eba1, md4_h),
            };
            for (i, &k) in order.iter().enumerate() {
                let shift = shifts[i % 4];
                let value = x[k].wrapping_add(fixed);
                match i % 4 {
                    0 => a = md4_step(a, b, c, d, value, shift, func),
                    1 => d = md4_step(d, a, b, c, value, shift, func),
                    2 => c = md4_step(c, d, a, b, value, shift, func),
                    _ => b = md4_step(b, c, d, a, value, shift, func),
                }
            }
        }

        a = a.wrapping_add(aa);
        b = b.wrapping_add(bb);
        c = c.wrapping_add(cc);
        d = d.wrapping_add(dd);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a.to_le_bytes());
    out[4..8].copy_from_slice(&b.to_le_bytes());
    out[8..12].copy_from_slice(&c.to_le_bytes());
    out[12..16].copy_from_slice(&d.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex16(bytes: [u8; 16]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn md4_matches_rfc_1320_vectors() {
        let cases = [
            ("", "31d6cfe0d16ae931b73c59d7e0c089c0"),
            ("a", "bde52cb31de33e46245e05fbdbd6fb24"),
            ("abc", "a448017aaf21d8525fc10ae87aa6729d"),
            ("message digest", "d9130a8164549fe818874806e1c7014b"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "d79e1c308aa5bbcdeea8ed63df412da9",
            ),
            (
                "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "043f8582f241db351ce627e153e7f0e4",
            ),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "e33b4ddc9c38f2199c3e7b164fcc0536",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(hex16(md4(input.as_bytes())), expected, "{input:?}");
        }
    }

    #[test]
    fn md5_and_sha256_match_known_vectors() {
        assert_eq!(hex16(md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        let sha = sha256(b"abc");
        assert_eq!(
            sha.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hmac_md5_matches_rfc_2202_vectors() {
        assert_eq!(
            hex16(hmac_md5(&[0x0b; 16], b"Hi There")),
            "9294727a3638bb1c13f48ef8158bfc9d"
        );
        assert_eq!(
            hex16(hmac_md5(b"Jefe", b"what do ya want for nothing?")),
            "750c783e6ab0b503eaa86e310a5db738"
        );
        assert_eq!(
            hex16(hmac_md5(
                &[0xaa; 80],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "6b1ab7fe4bd7bf8f0b62e6ce61b9d0cd"
        );
    }
}

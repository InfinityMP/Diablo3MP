//! The lobby's frames and encryption.

use aes::cipher::{block_padding::NoPadding, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use aes::Aes128;
use hmac::{Hmac, Mac};
use sha1::{Digest, Sha1};

pub const MARK: u8 = 0xAB;
pub const MSG_HELLO: u8 = 0x81;
pub const MSG_AUTH: u8 = 0x82;
pub const MSG_AUTH_OK: u8 = 0x83;
pub const MSG_AUTH_FAIL: u8 = 0x84;
pub const MSG_SEALED: u8 = 0x85;

pub const INNER_REPLY: u8 = 0x01;
pub const INNER_PUSH: u8 = 0x02;
pub const INNER_TASK: u8 = 0x86;

/// length, mark, type, sequence, IV
const HEAD: usize = 4 + 1 + 1 + 4 + 16;

fn hmac_sha1(key: &[u8]) -> Hmac<Sha1> {
    <Hmac<Sha1> as Mac>::new_from_slice(key).expect("any key length")
}

fn mac(key: &[u8], data: &[u8]) -> [u8; 20] {
    hmac_sha1(key).chain_update(data).finalize().into_bytes().into()
}

/// Block i is HMAC(key, block i-1 | label | i).
fn expand(key: &[u8], label: &[u8], n: usize) -> Vec<u8> {
    let (mut out, mut block) = (Vec::new(), Vec::new());
    let mut i = 1u8;
    while out.len() < n {
        block.extend_from_slice(label);
        block.push(i);
        block = mac(key, &block).to_vec();
        out.extend_from_slice(&block);
        i += 1;
    }
    out.truncate(n);
    out
}

/// One direction: its MAC and AES keys.
#[derive(Clone)]
pub struct Keys {
    mac: [u8; 20],
    aes: [u8; 16],
}

pub struct Derived {
    /// What the client proves itself with, and what the server answers.
    pub tag: [u8; 8],
    pub check: [u8; 8],
    pub from_client: Keys,
    pub from_server: Keys,
}

pub fn derive(transcript: &[u8], lobby_key: &[u8]) -> Derived {
    let secret = mac(&Sha1::digest(transcript), lobby_key);
    let c = expand(&secret, b"CLIENTCHAL", 16);
    let d = expand(&secret, b"BDDATA", 72);
    let keys = |m: usize, a: usize| Keys { mac: d[m..m + 20].try_into().unwrap(), aes: d[a..a + 16].try_into().unwrap() };
    Derived {
        tag: c[..8].try_into().unwrap(),
        check: c[8..].try_into().unwrap(),
        from_client: keys(0, 40),
        from_server: keys(20, 56),
    }
}

pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// A clear message.
pub fn frame(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut f = (body.len() as u32 + 2).to_le_bytes().to_vec();
    f.extend([MARK, kind]);
    f.extend(body);
    f
}

pub fn seal(k: &Keys, seq: u32, inner: u8, payload: &[u8]) -> Vec<u8> {
    let mut plain = (payload.len() as u32).to_le_bytes().to_vec();
    plain.push(inner);
    plain.extend(payload);
    plain.resize(plain.len().next_multiple_of(16), 0);
    let iv: [u8; 16] = rand::random();
    let sealed = cbc::Encryptor::<Aes128>::new(&k.aes.into(), &iv.into()).encrypt_padded_vec_mut::<NoPadding>(&plain);
    let mut body = seq.to_le_bytes().to_vec();
    body.extend(iv);
    body.extend(sealed);
    body.extend([0; 8]);
    let mut f = frame(MSG_SEALED, &body);
    let end = f.len() - 8;
    let tag = mac(&k.mac, &f[..end]);
    f[end..].copy_from_slice(&tag[..8]);
    f
}

/// Checks and decrypts a whole sealed frame (length included): its inner type and payload.
pub fn open(k: &Keys, f: &[u8]) -> Option<(u8, Vec<u8>)> {
    if f.len() < HEAD + 16 + 8 || (f.len() - HEAD - 8) % 16 != 0 {
        return None;
    }
    let (body, tag) = f.split_at(f.len() - 8);
    if !same(&mac(&k.mac, body)[..8], tag) {
        return None;
    }
    let iv: [u8; 16] = body[HEAD - 16..HEAD].try_into().unwrap();
    let plain =
        cbc::Decryptor::<Aes128>::new(&k.aes.into(), &iv.into()).decrypt_padded_vec_mut::<NoPadding>(&body[HEAD..]).ok()?;
    let n = u32::from_le_bytes(plain[..4].try_into().unwrap()) as usize;
    Some((plain[4], plain[5..].get(..n)?.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_frames() {
        let d = derive(b"transcript", &[7; 24]);
        for n in [0, 1, 11, 12, 300] {
            let p = vec![0x5a; n];
            let mut f = seal(&d.from_client, 1, INNER_TASK, &p);
            assert_eq!(open(&d.from_client, &f), Some((INNER_TASK, p)));
            assert_eq!(open(&d.from_server, &f), None);
            f[12] ^= 1;
            assert_eq!(open(&d.from_client, &f), None);
        }
    }
}

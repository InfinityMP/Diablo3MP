// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Alexandre
//
// From Beholder's crates/client/src/https/linux.rs (https://github.com/InfinityMP/beholder, commit 4345d56, MIT: its
// LICENSE-MIT; the notice is in NOTICE.md), changed in 2026 for Diablo3MP: only the server's own certificate authority is
// trusted, not the system's, and it connects the game's socket instead of ureq's.
//! TLS on Linux without OpenSSL or ring: rustls with graviola's cryptography. The game is GPL-2.0, and both of those are
//! under the Apache-2.0 alone.
//!
//! Not `rustls_graviola::default_provider()`: that one brings ML-KEM, and with it SHA-3 for x86-64, a file from OpenSSL
//! under the Apache-2.0 alone (graviola's src/low/x86_64/sha3_keccak_f1600.rs). Nothing here refers to it, so the linker
//! leaves it out; linux/build.sh looks in the built library. The rest of graviola can be taken under the ISC or the MIT-0.

use std::io::{self, Read, Write};
use std::sync::Arc;

use graviola::hashing::{Hash, Sha256, Sha384, Sha512};
use graviola::signing::{ecdsa, eddsa, rsa};
use rustls::crypto::{CryptoProvider, GetRandomFailed, KeyProvider, SecureRandom, WebPkiSupportedAlgorithms};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{alg_id, AlgorithmIdentifier, CertificateDer, InvalidSignature, PrivateKeyDer, ServerName};
use rustls::pki_types::SignatureVerificationAlgorithm;
use rustls::{version, ClientConfig, ClientConnection, RootCertStore, SignatureScheme, StreamOwned};
use rustls_graviola::{kx, suites};

/// What trusts the certificate authority in `pem`, and no other.
pub fn config(pem: &[u8]) -> Result<Arc<ClientConfig>, String> {
    // graviola panics without them.
    if !graviola::util::is_cpu_supported() {
        return Err("this processor is too old for the encryption of this build: it needs AVX2, ADX, BMI and AES".into());
    }
    let mut roots = RootCertStore::empty();
    for ca in CertificateDer::pem_slice_iter(pem) {
        roots.add(ca.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    if roots.is_empty() {
        return Err("no certificate in it".into());
    }
    let with = ClientConfig::builder_with_provider(Arc::new(provider()))
        .with_protocol_versions(&[&version::TLS13, &version::TLS12])
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(with.with_root_certificates(roots).with_no_client_auth()))
}

/// The handshake on `io`, for a certificate that carries `name`.
pub fn connect<S: Read + Write>(config: Arc<ClientConfig>, name: &str, mut io: S) -> io::Result<StreamOwned<ClientConnection, S>> {
    let name = ServerName::try_from(name.to_owned()).map_err(io::Error::other)?;
    let mut tls = ClientConnection::new(config, name).map_err(io::Error::other)?;
    while tls.is_handshaking() {
        tls.complete_io(&mut io)?;
    }
    Ok(StreamOwned::new(tls, io))
}

/// What rustls has with ring too: the same suites (here AES-128 comes before AES-256), key exchanges and signatures.
fn provider() -> CryptoProvider {
    CryptoProvider {
        cipher_suites: suites::ALL_CIPHER_SUITES.to_vec(),
        kx_groups: vec![&kx::X25519, &kx::P256, &kx::P384],
        signature_verification_algorithms: SIGNATURES,
        secure_random: &Random,
        key_provider: &NoKeys,
    }
}

#[derive(Debug)]
struct Random;

impl SecureRandom for Random {
    fn fill(&self, bytes: &mut [u8]) -> Result<(), GetRandomFailed> {
        graviola::random::fill(bytes).map_err(|_| GetRandomFailed)
    }
}

/// This side never shows a certificate of its own.
#[derive(Debug)]
struct NoKeys;

impl KeyProvider for NoKeys {
    fn load_private_key(&self, _: PrivateKeyDer<'static>) -> Result<Arc<dyn rustls::sign::SigningKey>, rustls::Error> {
        Err(rustls::Error::General("no certificates of our own".into()))
    }
}

/// One way to sign: with this kind of key and this kind of signature, graviola says whether (key, message, signature) is good.
#[derive(Debug)]
struct Signature {
    key: AlgorithmIdentifier,
    kind: AlgorithmIdentifier,
    good: fn(&[u8], &[u8], &[u8]) -> Result<(), graviola::Error>,
}

impl SignatureVerificationAlgorithm for Signature {
    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        self.key
    }
    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        self.kind
    }
    fn verify_signature(&self, key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), InvalidSignature> {
        (self.good)(key, message, signature).map_err(|_| InvalidSignature)
    }
}

fn ec<C: ecdsa::Curve, H: Hash>(key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), graviola::Error> {
    ecdsa::VerifyingKey::<C>::from_x962_uncompressed(key)?.verify_asn1::<H>(&[message], signature)
}

type Way = &'static dyn SignatureVerificationAlgorithm;
const P256: AlgorithmIdentifier = alg_id::ECDSA_P256;
const P384: AlgorithmIdentifier = alg_id::ECDSA_P384;
const RSA: AlgorithmIdentifier = alg_id::RSA_ENCRYPTION;

static P256_SHA256: Way = &Signature { key: P256, kind: alg_id::ECDSA_SHA256, good: ec::<ecdsa::P256, Sha256> };
static P256_SHA384: Way = &Signature { key: P256, kind: alg_id::ECDSA_SHA384, good: ec::<ecdsa::P256, Sha384> };
static P256_SHA512: Way = &Signature { key: P256, kind: alg_id::ECDSA_SHA512, good: ec::<ecdsa::P256, Sha512> };
static P384_SHA256: Way = &Signature { key: P384, kind: alg_id::ECDSA_SHA256, good: ec::<ecdsa::P384, Sha256> };
static P384_SHA384: Way = &Signature { key: P384, kind: alg_id::ECDSA_SHA384, good: ec::<ecdsa::P384, Sha384> };
static P384_SHA512: Way = &Signature { key: P384, kind: alg_id::ECDSA_SHA512, good: ec::<ecdsa::P384, Sha512> };
static ED25519: Way = &Signature {
    key: alg_id::ED25519,
    kind: alg_id::ED25519,
    good: |key, message, signature| eddsa::Ed25519VerifyingKey::from_bytes(key)?.verify(signature, message),
};
static PSS_SHA256: Way = &Signature {
    key: RSA,
    kind: alg_id::RSA_PSS_SHA256,
    good: |key, message, signature| rsa::VerifyingKey::from_pkcs1_der(key)?.verify_pss_sha256(signature, message),
};
static PSS_SHA384: Way = &Signature {
    key: RSA,
    kind: alg_id::RSA_PSS_SHA384,
    good: |key, message, signature| rsa::VerifyingKey::from_pkcs1_der(key)?.verify_pss_sha384(signature, message),
};
static PSS_SHA512: Way = &Signature {
    key: RSA,
    kind: alg_id::RSA_PSS_SHA512,
    good: |key, message, signature| rsa::VerifyingKey::from_pkcs1_der(key)?.verify_pss_sha512(signature, message),
};
static PKCS1_SHA256: Way = &Signature {
    key: RSA,
    kind: alg_id::RSA_PKCS1_SHA256,
    good: |key, message, signature| rsa::VerifyingKey::from_pkcs1_der(key)?.verify_pkcs1_sha256(signature, message),
};
static PKCS1_SHA384: Way = &Signature {
    key: RSA,
    kind: alg_id::RSA_PKCS1_SHA384,
    good: |key, message, signature| rsa::VerifyingKey::from_pkcs1_der(key)?.verify_pkcs1_sha384(signature, message),
};
static PKCS1_SHA512: Way = &Signature {
    key: RSA,
    kind: alg_id::RSA_PKCS1_SHA512,
    good: |key, message, signature| rsa::VerifyingKey::from_pkcs1_der(key)?.verify_pkcs1_sha512(signature, message),
};

static SIGNATURES: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[
        P256_SHA256, P256_SHA384, P256_SHA512, P384_SHA256, P384_SHA384, P384_SHA512, ED25519, PSS_SHA256, PSS_SHA384,
        PSS_SHA512, PKCS1_SHA256, PKCS1_SHA384, PKCS1_SHA512,
    ],
    // By TLS' names for them. In TLS 1.2 the name says nothing about the curve, so both are tried.
    mapping: &[
        (SignatureScheme::ECDSA_NISTP384_SHA384, &[P384_SHA384, P256_SHA384]),
        (SignatureScheme::ECDSA_NISTP256_SHA256, &[P256_SHA256, P384_SHA256]),
        (SignatureScheme::ED25519, &[ED25519]),
        (SignatureScheme::RSA_PSS_SHA512, &[PSS_SHA512]),
        (SignatureScheme::RSA_PSS_SHA384, &[PSS_SHA384]),
        (SignatureScheme::RSA_PSS_SHA256, &[PSS_SHA256]),
        (SignatureScheme::RSA_PKCS1_SHA512, &[PKCS1_SHA512]),
        (SignatureScheme::RSA_PKCS1_SHA384, &[PKCS1_SHA384]),
        (SignatureScheme::RSA_PKCS1_SHA256, &[PKCS1_SHA256]),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_needs_a_certificate() {
        assert!(config(b"").is_err());
        assert!(config(b"-----BEGIN CERTIFICATE-----\nnot one\n-----END CERTIFICATE-----\n").is_err());
    }

    /// Each kind of signature is good for its own message and key, and for nothing else.
    #[test]
    fn a_signature_is_good_for_what_was_signed() {
        let said = b"what the server said";
        let check = |way: Way, key: &[u8], signature: &[u8]| {
            assert!(way.verify_signature(key, said, signature).is_ok(), "{way:?}");
            assert!(way.verify_signature(key, b"what somebody else said", signature).is_err(), "{way:?}");
            let mut other = signature.to_vec();
            other[signature.len() / 2] ^= 1;
            assert!(way.verify_signature(key, said, &other).is_err(), "{way:?}");
            assert!(way.verify_signature(key, said, &[]).is_err() && way.verify_signature(&[], said, signature).is_err(), "{way:?}");
            let others = SIGNATURES.all.iter().filter(|a| {
                (a.public_key_alg_id(), a.signature_alg_id()) != (way.public_key_alg_id(), way.signature_alg_id())
            });
            for another in others {
                assert!(another.verify_signature(key, said, signature).is_err(), "{another:?} took one of {way:?}");
            }
        };
        let mut room = [0; 512];

        let key = eddsa::Ed25519SigningKey::generate().unwrap();
        check(ED25519, &key.public_key().as_bytes(), &key.sign(said));

        let key = ecdsa::SigningKey::<ecdsa::P256>::generate().unwrap();
        let public = key.private_key.public_key_uncompressed();
        check(P256_SHA256, &public, key.sign_asn1::<Sha256>(&[said], &mut room).unwrap());
        check(P256_SHA384, &public, key.sign_asn1::<Sha384>(&[said], &mut room).unwrap());
        check(P256_SHA512, &public, key.sign_asn1::<Sha512>(&[said], &mut room).unwrap());

        let key = ecdsa::SigningKey::<ecdsa::P384>::generate().unwrap();
        let public = key.private_key.public_key_uncompressed();
        check(P384_SHA256, &public, key.sign_asn1::<Sha256>(&[said], &mut room).unwrap());
        check(P384_SHA384, &public, key.sign_asn1::<Sha384>(&[said], &mut room).unwrap());
        check(P384_SHA512, &public, key.sign_asn1::<Sha512>(&[said], &mut room).unwrap());

        let key = rsa::SigningKey::generate(rsa::KeySize::Rsa2048).unwrap();
        let mut of = [0; 512];
        let public = key.public_key().to_pkcs1_der(&mut of).unwrap();
        check(PSS_SHA256, public, key.sign_pss_sha256(&mut room, said).unwrap());
        check(PSS_SHA384, public, key.sign_pss_sha384(&mut room, said).unwrap());
        check(PSS_SHA512, public, key.sign_pss_sha512(&mut room, said).unwrap());
        check(PKCS1_SHA256, public, key.sign_pkcs1_sha256(&mut room, said).unwrap());
        check(PKCS1_SHA384, public, key.sign_pkcs1_sha384(&mut room, said).unwrap());
        check(PKCS1_SHA512, public, key.sign_pkcs1_sha512(&mut room, said).unwrap());
    }
}

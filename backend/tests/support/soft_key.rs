//! A software authenticator, for tests: makes what a browser returns from
//! `navigator.credentials.create` and `.get` with a P-256 key (ES256), for the relying party
//! `localhost`. Self-contained, so that the library's tests and the integration tests share it.
#![allow(dead_code)]

use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use sha2::{Digest, Sha256};

const FLAG_USER_PRESENT: u8 = 0x01;
const FLAG_USER_VERIFIED: u8 = 0x04;
const FLAG_ATTESTED: u8 = 0x40;
const P256_SPKI_HEAD: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03,
    0x01, 0x07, 0x03, 0x42, 0x00,
];

fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

pub struct SoftKey {
    pair: EcdsaKeyPair,
    pub credential_id: Vec<u8>,
    pub count: std::cell::Cell<u32>,
    /// The flags of each touch: present and verified, unless a test says otherwise.
    pub flags: std::cell::Cell<u8>,
}

impl Default for SoftKey {
    fn default() -> Self {
        Self::new()
    }
}

impl SoftKey {
    pub fn new() -> SoftKey {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let credential_id = sha256(pair.public_key().as_ref())[..16].to_vec();
        SoftKey {
            pair,
            credential_id,
            count: std::cell::Cell::new(0),
            flags: std::cell::Cell::new(FLAG_USER_PRESENT | FLAG_USER_VERIFIED),
        }
    }

    pub fn spki(&self) -> Vec<u8> {
        let mut out = P256_SPKI_HEAD.to_vec();
        out.extend_from_slice(self.pair.public_key().as_ref());
        out
    }

    pub fn client_data(kind: &str, challenge: &[u8], origin: &str) -> Vec<u8> {
        let c = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(challenge);
        format!(r#"{{"type":"{kind}","challenge":"{c}","origin":"{origin}","crossOrigin":false}}"#).into_bytes()
    }

    /// authenticatorData and clientDataJSON of a registration.
    pub fn register(&self, challenge: &[u8], origin: &str) -> (Vec<u8>, Vec<u8>) {
        let mut auth = sha256(b"localhost");
        auth.push(FLAG_USER_PRESENT | FLAG_ATTESTED);
        auth.extend_from_slice(&0u32.to_be_bytes());
        auth.extend_from_slice(&[0u8; 16]);
        auth.extend_from_slice(&(self.credential_id.len() as u16).to_be_bytes());
        auth.extend_from_slice(&self.credential_id);
        // A COSE EC2 key: {1: 2, 3: -7, -1: 1, -2: x, -3: y}.
        let point = self.pair.public_key().as_ref();
        auth.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        auth.extend_from_slice(&point[1..33]);
        auth.extend_from_slice(&[0x22, 0x58, 0x20]);
        auth.extend_from_slice(&point[33..65]);
        (auth, Self::client_data("webauthn.create", challenge, origin))
    }

    /// authenticatorData, clientDataJSON and signature of a touch.
    pub fn sign(&self, challenge: &[u8], origin: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        self.count.set(self.count.get() + 1);
        let mut auth = sha256(b"localhost");
        auth.push(self.flags.get());
        auth.extend_from_slice(&self.count.get().to_be_bytes());
        let client = Self::client_data("webauthn.get", challenge, origin);
        let mut message = auth.clone();
        message.extend_from_slice(&sha256(&client));
        let sig = self.pair.sign(&SystemRandom::new(), &message).unwrap().as_ref().to_vec();
        (auth, client, sig)
    }
}

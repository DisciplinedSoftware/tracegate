//! What a passkey or security key signed, checked without any service: the WebAuthn data a
//! browser returns (`navigator.credentials.create` and `.get`), verified with the key the person
//! registered. Used by the desktop for each person's touch (see `person_keys`) and by `verify`,
//! offline, for the touches a run's proof carries.
//!
//! The relying party is `localhost`: the desktop's pages are served there (see `owner`). Keys are
//! given as the browser gives them (`getPublicKey()`, a SubjectPublicKeyInfo), so no CBOR is read.
//! ES256 (P-256), EdDSA (Ed25519) and RS256 are accepted; nothing is attested: a key is trusted
//! for how it was registered (on the desktop's session, or endorsed by an earlier key's touch).
//! Binary values are kept as lowercase hexadecimal.

use sha2::{Digest, Sha256};

/// The relying party the desktop's passkeys are made for.
pub const RP_ID: &str = "localhost";

/// COSE algorithm numbers.
pub const ES256: i64 = -7;
pub const EDDSA: i64 = -8;
pub const RS256: i64 = -257;
pub const ALGORITHMS: [i64; 3] = [ES256, EDDSA, RS256];

/// The first line of every statement a person's touch signs.
pub const STATEMENT_HEAD: &str = "tracegate step-up v1";

const FLAG_USER_PRESENT: u8 = 0x01;
const FLAG_USER_VERIFIED: u8 = 0x04;
const FLAG_ATTESTED: u8 = 0x40;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str, what: &str) -> Result<Vec<u8>, String> {
    let t = text.trim();
    if !t.len().is_multiple_of(2) || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{what} is not hexadecimal"));
    }
    (0..t.len()).step_by(2).map(|i| u8::from_str_radix(&t[i..i + 2], 16).map_err(|e| format!("{what}: {e}"))).collect()
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// The challenge a statement is signed under: its SHA-256.
pub fn challenge_of(statement: &str) -> [u8; 32] {
    sha256(statement.as_bytes())
}

/// The fingerprint a key is known by: the SHA-256 of its SubjectPublicKeyInfo.
pub fn fingerprint(spki: &[u8]) -> String {
    hex(&sha256(spki))
}

/// One DER element: its tag and contents, and what follows it.
fn der(input: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let bad = || "the public key is not a DER SubjectPublicKeyInfo".to_string();
    let (&tag, rest) = input.split_first().ok_or_else(bad)?;
    let (&first, mut rest) = rest.split_first().ok_or_else(bad)?;
    let len = if first < 0x80 {
        first as usize
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return Err(bad());
        }
        let len = rest[..n].iter().fold(0usize, |acc, b| (acc << 8) | *b as usize);
        rest = &rest[n..];
        len
    };
    if rest.len() < len {
        return Err(bad());
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];
const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];

/// The raw key inside a SubjectPublicKeyInfo, checked to be of the algorithm named.
pub fn raw_key(alg: i64, spki: &[u8]) -> Result<Vec<u8>, String> {
    let bad = || "the public key is not a DER SubjectPublicKeyInfo".to_string();
    let (tag, body, rest) = der(spki)?;
    if tag != 0x30 || !rest.is_empty() {
        return Err(bad());
    }
    let (tag, algorithm, body) = der(body)?;
    if tag != 0x30 {
        return Err(bad());
    }
    let (tag, oid, params) = der(algorithm)?;
    if tag != 0x06 {
        return Err(bad());
    }
    let (tag, bits, rest) = der(body)?;
    if tag != 0x03 || !rest.is_empty() || bits.first() != Some(&0) {
        return Err(bad());
    }
    let key = bits[1..].to_vec();
    let curve = der(params).ok().filter(|(t, ..)| *t == 0x06).map(|(_, c, _)| c);
    let fits = match alg {
        ES256 => oid == OID_EC_PUBLIC_KEY && curve == Some(OID_P256) && key.len() == 65 && key[0] == 0x04,
        EDDSA => oid == OID_ED25519 && key.len() == 32,
        RS256 => oid == OID_RSA,
        other => return Err(format!("algorithm {other} is not accepted (ES256, EdDSA or RS256 are)")),
    };
    if !fits {
        return Err(format!("the public key is not a key for algorithm {alg}"));
    }
    Ok(key)
}

/// Checks `signature` over `message` with the key.
pub fn verify_signature(alg: i64, spki: &[u8], message: &[u8], signature: &[u8]) -> Result<(), String> {
    use ring::signature::{ECDSA_P256_SHA256_ASN1, ED25519, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
    let key = raw_key(alg, spki)?;
    let algorithm: &dyn ring::signature::VerificationAlgorithm = match alg {
        ES256 => &ECDSA_P256_SHA256_ASN1,
        EDDSA => &ED25519,
        _ => &RSA_PKCS1_2048_8192_SHA256,
    };
    UnparsedPublicKey::new(algorithm, key).verify(message, signature).map_err(|_| "the signature does not hold".to_string())
}

/// What the browser said it signed (`clientDataJSON`).
#[derive(Debug, Clone)]
pub struct ClientData {
    pub kind: String,
    pub challenge: Vec<u8>,
    pub origin: String,
    pub cross_origin: bool,
}

fn base64url(text: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text.trim_end_matches('='))
        .map_err(|e| format!("the challenge is not base64url: {e}"))
}

pub fn parse_client_data(bytes: &[u8]) -> Result<ClientData, String> {
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| format!("the client data is not JSON: {e}"))?;
    let text = |k: &str| v[k].as_str().map(str::to_string).ok_or_else(|| format!("the client data has no {k}"));
    Ok(ClientData {
        kind: text("type")?,
        challenge: base64url(&text("challenge")?)?,
        origin: text("origin")?,
        cross_origin: v["crossOrigin"].as_bool().unwrap_or(false),
    })
}

/// What the authenticator said (`authenticatorData`).
#[derive(Debug, Clone)]
pub struct AuthData {
    pub rp_id_hash: [u8; 32],
    pub flags: u8,
    pub sign_count: u32,
    /// Made at registration: the new credential's id, and the bytes of its key that follow it.
    pub credential_id: Option<Vec<u8>>,
    pub attested_key: Option<Vec<u8>>,
}

impl AuthData {
    pub fn user_present(&self) -> bool {
        self.flags & FLAG_USER_PRESENT != 0
    }
    pub fn user_verified(&self) -> bool {
        self.flags & FLAG_USER_VERIFIED != 0
    }
}

pub fn parse_auth_data(bytes: &[u8]) -> Result<AuthData, String> {
    if bytes.len() < 37 {
        return Err("the authenticator data is too short".into());
    }
    let mut rp_id_hash = [0u8; 32];
    rp_id_hash.copy_from_slice(&bytes[..32]);
    let flags = bytes[32];
    let sign_count = u32::from_be_bytes([bytes[33], bytes[34], bytes[35], bytes[36]]);
    let (mut credential_id, mut attested_key) = (None, None);
    if flags & FLAG_ATTESTED != 0 {
        // aaguid (16), id length (2), id, then the key (COSE).
        let rest = &bytes[37..];
        if rest.len() < 18 {
            return Err("the authenticator data's attested credential is cut short".into());
        }
        let n = u16::from_be_bytes([rest[16], rest[17]]) as usize;
        if rest.len() < 18 + n {
            return Err("the authenticator data's credential id is cut short".into());
        }
        credential_id = Some(rest[18..18 + n].to_vec());
        attested_key = Some(rest[18 + n..].to_vec());
    }
    Ok(AuthData { rp_id_hash, flags, sign_count, credential_id, attested_key })
}

/// Whether an origin is one of this machine's `localhost` pages, at any port: what a proof can
/// check offline. The desktop checks the exact origin it serves when it takes a touch.
pub fn is_localhost_origin(origin: &str) -> bool {
    match origin.strip_prefix("http://localhost") {
        Some("") => true,
        Some(port) => port.strip_prefix(':').is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())),
        None => false,
    }
}

fn check_common(
    kind: &str,
    expected_challenge: &[u8],
    origin_ok: &dyn Fn(&str) -> bool,
    authenticator_data: &[u8],
    client_data_json: &[u8],
) -> Result<(AuthData, ClientData), String> {
    let client = parse_client_data(client_data_json)?;
    if client.kind != kind {
        return Err(format!("the browser signed a '{}', not a '{kind}'", client.kind));
    }
    if client.challenge != expected_challenge {
        return Err("it was signed for another challenge".into());
    }
    if client.cross_origin || !origin_ok(&client.origin) {
        return Err(format!("it was signed on another page ({})", client.origin));
    }
    let auth = parse_auth_data(authenticator_data)?;
    if auth.rp_id_hash != sha256(RP_ID.as_bytes()) {
        return Err(format!("it was signed for another site than {RP_ID}"));
    }
    if !auth.user_present() {
        return Err("the key was not touched (no user presence)".into());
    }
    Ok((auth, client))
}

/// A touch on a registered key: checked for the challenge, the page and the key's signature over
/// `authenticatorData ‖ SHA-256(clientDataJSON)`.
pub fn check_assertion(
    alg: i64,
    spki: &[u8],
    expected_challenge: &[u8],
    origin_ok: &dyn Fn(&str) -> bool,
    authenticator_data: &[u8],
    client_data_json: &[u8],
    signature: &[u8],
) -> Result<(AuthData, ClientData), String> {
    let (auth, client) = check_common("webauthn.get", expected_challenge, origin_ok, authenticator_data, client_data_json)?;
    let mut message = authenticator_data.to_vec();
    message.extend_from_slice(&sha256(client_data_json));
    verify_signature(alg, spki, &message, signature)?;
    Ok((auth, client))
}

/// A new key, as made by the browser: for the challenge and page, with the credential id and the
/// key the authenticator says it made (the key given must be the one in its data).
pub fn check_registration(
    alg: i64,
    spki: &[u8],
    credential_id: &[u8],
    expected_challenge: &[u8],
    origin_ok: &dyn Fn(&str) -> bool,
    authenticator_data: &[u8],
    client_data_json: &[u8],
) -> Result<(AuthData, ClientData), String> {
    let (auth, client) = check_common("webauthn.create", expected_challenge, origin_ok, authenticator_data, client_data_json)?;
    if auth.credential_id.as_deref() != Some(credential_id) {
        return Err("the credential id is not the one the authenticator made".into());
    }
    let raw = raw_key(alg, spki)?;
    let attested = auth.attested_key.as_deref().unwrap_or_default();
    // The key's coordinates (or its modulus) are in the authenticator's own description of it.
    let parts: Vec<&[u8]> = match alg {
        ES256 => vec![&raw[1..33], &raw[33..65]],
        EDDSA => vec![&raw[..]],
        _ => vec![rsa_modulus(&raw)?],
    };
    if !parts.iter().all(|p| attested.windows(p.len()).any(|w| w == *p)) {
        return Err("the public key given is not the one the authenticator made".into());
    }
    Ok((auth, client))
}

/// The modulus of a DER RSAPublicKey, without a leading zero.
fn rsa_modulus(raw: &[u8]) -> Result<&[u8], String> {
    let (tag, body, _) = der(raw)?;
    let (int_tag, n, _) = der(body)?;
    if tag != 0x30 || int_tag != 0x02 {
        return Err("the RSA key is not a DER RSAPublicKey".into());
    }
    Ok(n.strip_prefix(&[0]).unwrap_or(n))
}

#[cfg(test)]
#[path = "../tests/support/soft_key.rs"]
pub(crate) mod soft;

#[cfg(test)]
mod tests {
    use super::*;

    /// A ceremony recorded from Chrome (its virtual authenticator) on http://localhost:42557.
    const CHROME: &str = include_str!("../tests/fixtures/webauthn_chrome.json");

    fn fixture() -> serde_json::Value {
        serde_json::from_str(CHROME).unwrap()
    }

    fn b(v: &serde_json::Value) -> Vec<u8> {
        unhex(v.as_str().unwrap(), "fixture").unwrap()
    }

    #[test]
    fn a_ceremony_recorded_from_chrome_holds() {
        let f = fixture();
        let (reg, a) = (&f["reg"], &f["assertion"]);
        let origin = f["origin"].as_str().unwrap().to_string();
        let same = |o: &str| o == origin;
        let alg = reg["alg"].as_i64().unwrap();
        let spki = b(&reg["public_key"]);
        check_registration(
            alg,
            &spki,
            &b(&reg["credential_id"]),
            &b(&reg["challenge"]),
            &same,
            &b(&reg["authenticator_data"]),
            &b(&reg["client_data"]),
        )
        .unwrap();
        let (auth, _) = check_assertion(
            alg,
            &spki,
            &b(&a["challenge"]),
            &same,
            &b(&a["authenticator_data"]),
            &b(&a["client_data"]),
            &b(&a["signature"]),
        )
        .unwrap();
        assert!(auth.user_present() && auth.user_verified());
        assert!(is_localhost_origin(&origin));

        // Anything else fails.
        let check = |challenge: &[u8], auth: &[u8], client: &[u8], sig: &[u8], ok: &dyn Fn(&str) -> bool| {
            check_assertion(alg, &spki, challenge, ok, auth, client, sig)
        };
        let (ch, ad, cd, sig) = (b(&a["challenge"]), b(&a["authenticator_data"]), b(&a["client_data"]), b(&a["signature"]));
        assert!(check(&b(&reg["challenge"]), &ad, &cd, &sig, &same).unwrap_err().contains("another challenge"));
        assert!(check(&ch, &ad, &cd, &sig, &|o| o == "http://localhost:1").unwrap_err().contains("another page"));
        let mut flipped = ad.clone();
        flipped[36] ^= 1;
        assert!(check(&ch, &flipped, &cd, &sig, &same).unwrap_err().contains("does not hold"));
        let mut absent = ad.clone();
        absent[32] &= !FLAG_USER_PRESENT;
        assert!(check(&ch, &absent, &cd, &sig, &same).unwrap_err().contains("not touched"));
        let mut other_site = ad.clone();
        other_site[0] ^= 1;
        assert!(check(&ch, &other_site, &cd, &sig, &same).unwrap_err().contains("another site"));
        // A registration's data is not a touch.
        assert!(check(&b(&reg["challenge"]), &b(&reg["authenticator_data"]), &b(&reg["client_data"]), &sig, &same).is_err());
        // Another key in place of the one the authenticator made.
        let other = soft::SoftKey::new();
        assert!(
            check_registration(
                alg,
                &other.spki(),
                &b(&reg["credential_id"]),
                &b(&reg["challenge"]),
                &same,
                &b(&reg["authenticator_data"]),
                &b(&reg["client_data"]),
            )
            .unwrap_err()
            .contains("not the one the authenticator made")
        );
    }

    /// RS256 (Windows Hello's usual algorithm): a key, a message and its signature made with
    /// openssl (the private key was not kept).
    #[test]
    fn an_rs256_signature_holds_and_a_changed_one_does_not() {
        let f: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/webauthn_rs256.json")).unwrap();
        let field = |k: &str| unhex(f[k].as_str().unwrap(), k).unwrap();
        let (spki, message, mut signature) = (field("spki"), field("message"), field("signature"));
        assert_eq!(raw_key(ES256, &spki).unwrap_err(), "the public key is not a key for algorithm -7");
        verify_signature(RS256, &spki, &message, &signature).unwrap();
        assert!(verify_signature(RS256, &spki, b"another message", &signature).is_err());
        signature[10] ^= 1;
        assert!(verify_signature(RS256, &spki, &message, &signature).is_err());
    }

    /// EdDSA (Ed25519), as security keys offer it: the key as SPKI, as `getPublicKey()` gives it.
    #[test]
    fn an_eddsa_signature_holds_and_a_changed_one_does_not() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let mut spki = unhex("302a300506032b6570032100", "prefix").unwrap();
        spki.extend_from_slice(pair.public_key().as_ref());
        let message = b"authenticator data || sha256(client data)";
        let mut signature = pair.sign(message).as_ref().to_vec();
        verify_signature(EDDSA, &spki, message, &signature).unwrap();
        assert!(verify_signature(RS256, &spki, message, &signature).is_err(), "not an RSA key");
        signature[0] ^= 1;
        assert!(verify_signature(EDDSA, &spki, message, &signature).is_err());
    }

    #[test]
    fn the_software_key_signs_as_a_browser_would() {
        let key = soft::SoftKey::new();
        let origin = "http://localhost:8787";
        let ok = |o: &str| o == origin;
        let challenge = challenge_of("tracegate step-up v1\nop: x\n");
        let (ad, cd) = key.register(&challenge, origin);
        check_registration(ES256, &key.spki(), &key.credential_id, &challenge, &ok, &ad, &cd).unwrap();
        let (ad, cd, sig) = key.sign(&challenge, origin);
        let (auth, _) = check_assertion(ES256, &key.spki(), &challenge, &ok, &ad, &cd, &sig).unwrap();
        assert_eq!(auth.sign_count, 1);
        assert!(raw_key(EDDSA, &key.spki()).is_err(), "a P-256 key is not an Ed25519 key");
        assert!(!is_localhost_origin("http://localhost.example.org"));
        assert!(!is_localhost_origin("https://localhost:1"));
    }
}

//! Web Push: a message encrypted for one browser (RFC 8291, `aes128gcm`) and
//! sent to its push service with a VAPID signature (RFC 8292). The push
//! service (Apple's, Google's, Mozilla's) passes on bytes it cannot read.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use ring::{aead, agreement, hkdf};
use serde::{Deserialize, Serialize};

/// Who runs the push sender, for push services that want to reach them.
const CONTACT: &str = "https://github.com/aprius/Haze";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub endpoint: String,
    /// The browser's P-256 public key, base64url.
    pub p256dh: String,
    /// Its 16-byte auth secret, base64url.
    pub auth: String,
}

/// A new VAPID key: (PKCS#8 private key, uncompressed public key), base64url.
pub fn new_vapid_key() -> Result<(String, String)> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map_err(|_| anyhow!("cannot make a key"))?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
        .map_err(|_| anyhow!("cannot read the new key"))?;
    Ok((B64.encode(pkcs8.as_ref()), B64.encode(pair.public_key().as_ref())))
}

struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let mut out = vec![0u8; len];
    prk.expand(&[info], Len(len))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| anyhow!("key derivation failed"))?;
    Ok(out)
}

/// The content-encryption key and nonce for one message.
fn content_keys(ecdh: &[u8], auth: &[u8], ua_public: &[u8], as_public: &[u8], salt: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(as_public);
    let ikm = hkdf(auth, ecdh, &key_info, 32)?;
    let cek = hkdf(salt, &ikm, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce = hkdf(salt, &ikm, b"Content-Encoding: nonce\0", 12)?;
    Ok((cek, nonce))
}

/// The body of a push message carrying `payload` (one record).
pub fn encrypt(sub: &Subscription, payload: &[u8]) -> Result<Vec<u8>> {
    let ua_public = B64.decode(sub.p256dh.trim_end_matches('=')).context("bad p256dh")?;
    let auth = B64.decode(sub.auth.trim_end_matches('=')).context("bad auth secret")?;
    if ua_public.len() != 65 || auth.len() != 16 {
        bail!("bad subscription keys");
    }
    let rng = SystemRandom::new();
    let mine = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
        .map_err(|_| anyhow!("cannot make a key"))?;
    let as_public = mine.compute_public_key().map_err(|_| anyhow!("cannot make a key"))?.as_ref().to_vec();
    let ecdh = agreement::agree_ephemeral(
        mine,
        &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &ua_public),
        |secret| secret.to_vec(),
    )
    .map_err(|_| anyhow!("bad browser key"))?;
    let mut salt = [0u8; 16];
    rng.fill(&mut salt).map_err(|_| anyhow!("no randomness"))?;
    let (cek, nonce) = content_keys(&ecdh, &auth, &ua_public, &as_public, &salt)?;
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &cek).map_err(|_| anyhow!("bad key"))?);
    let mut data = payload.to_vec();
    // The last (only) record's padding delimiter.
    data.push(2);
    key.seal_in_place_append_tag(
        aead::Nonce::try_assume_unique_for_key(&nonce).map_err(|_| anyhow!("bad nonce"))?,
        aead::Aad::empty(),
        &mut data,
    )
    .map_err(|_| anyhow!("encryption failed"))?;
    let mut body = Vec::with_capacity(86 + data.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&4096u32.to_be_bytes());
    body.push(as_public.len() as u8);
    body.extend_from_slice(&as_public);
    body.extend_from_slice(&data);
    Ok(body)
}

/// `scheme://host` of the push endpoint: the token's audience.
fn origin(endpoint: &str) -> Result<String> {
    let (scheme, rest) = endpoint.split_once("://").context("bad endpoint")?;
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        bail!("bad endpoint");
    }
    Ok(format!("{scheme}://{host}"))
}

/// The `Authorization` header for a push to `endpoint`.
pub fn vapid_header(private_pkcs8: &str, public: &str, endpoint: &str, now_secs: u64) -> Result<String> {
    let rng = SystemRandom::new();
    let pkcs8 = B64.decode(private_pkcs8).context("bad VAPID key")?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &rng)
        .map_err(|_| anyhow!("bad VAPID key"))?;
    let header = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = B64.encode(
        serde_json::json!({
            "aud": origin(endpoint)?,
            "exp": now_secs + 12 * 3600,
            "sub": CONTACT,
        })
        .to_string(),
    );
    let signed = format!("{header}.{claims}");
    let sig = pair
        .sign(&rng, signed.as_bytes())
        .map_err(|_| anyhow!("signing failed"))?;
    Ok(format!("vapid t={signed}.{}, k={public}", B64.encode(sig.as_ref())))
}

pub enum Sent {
    Ok,
    /// The browser unsubscribed (or the subscription expired): forget it.
    Gone,
}

pub fn send(agent: &ureq::Agent, vapid: (&str, &str), sub: &Subscription, payload: &[u8], urgent: bool) -> Result<Sent> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let auth = vapid_header(vapid.0, vapid.1, &sub.endpoint, now)?;
    let body = encrypt(sub, payload)?;
    let resp = agent
        .post(&sub.endpoint)
        .header("Authorization", &auth)
        .header("TTL", "3600")
        .header("Urgency", if urgent { "high" } else { "normal" })
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .send(&body[..])
        .map_err(|e| anyhow!("cannot reach the push service ({e})"))?;
    match resp.status().as_u16() {
        200..=299 => Ok(Sent::Ok),
        404 | 410 => Ok(Sent::Gone),
        s => bail!("the push service answered HTTP {s}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser's side of RFC 8291, to check what `encrypt` makes.
    fn decrypt(ua_private: agreement::EphemeralPrivateKey, ua_public: &[u8], auth: &[u8], body: &[u8]) -> Vec<u8> {
        let salt = &body[..16];
        assert_eq!(u32::from_be_bytes(body[16..20].try_into().unwrap()), 4096);
        let idlen = body[20] as usize;
        let as_public = &body[21..21 + idlen];
        let ecdh = agreement::agree_ephemeral(
            ua_private,
            &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, as_public),
            |s| s.to_vec(),
        )
        .unwrap();
        let (cek, nonce) = content_keys(&ecdh, auth, ua_public, as_public, salt).unwrap();
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &cek).unwrap());
        let mut data = body[21 + idlen..].to_vec();
        let plain = key
            .open_in_place(aead::Nonce::try_assume_unique_for_key(&nonce).unwrap(), aead::Aad::empty(), &mut data)
            .unwrap();
        assert_eq!(plain.last(), Some(&2), "last record delimiter");
        plain[..plain.len() - 1].to_vec()
    }

    #[test]
    fn a_browser_can_read_what_is_sent() {
        let rng = SystemRandom::new();
        let ua = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
        let ua_public = ua.compute_public_key().unwrap().as_ref().to_vec();
        let mut auth = [0u8; 16];
        rng.fill(&mut auth).unwrap();
        let sub = Subscription {
            endpoint: "https://push.example/abc".into(),
            p256dh: B64.encode(&ua_public),
            auth: B64.encode(auth),
        };
        let body = encrypt(&sub, br#"{"title":"Claude Code"}"#).unwrap();
        assert_eq!(decrypt(ua, &ua_public, &auth, &body), br#"{"title":"Claude Code"}"#);
    }

    #[test]
    fn vapid_tokens_verify_with_the_public_key() {
        let (private, public) = new_vapid_key().unwrap();
        let header = vapid_header(&private, &public, "https://web.push.apple.com/QGk/x", 1000).unwrap();
        let (t, k) = header.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        assert_eq!(k, public);
        let parts: Vec<&str> = t.split('.').collect();
        let claims: serde_json::Value = serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://web.push.apple.com");
        assert_eq!(claims["exp"], 1000 + 12 * 3600);
        let key = ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_FIXED,
            B64.decode(&public).unwrap(),
        );
        key.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &B64.decode(parts[2]).unwrap())
            .expect("valid signature");
    }
}

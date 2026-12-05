//! Credentials at rest and caller fingerprints.
//!
//! Provider credentials are AES-256-GCM encrypted (`nonce || ciphertext`). Access keys are never
//! stored; only [`SecretBox::fingerprint`] of them, which groups activity per caller. Rotating
//! `HELIOS_SECRET_KEY` makes stored credentials unreadable and starts new fingerprints.

use aes_gcm::aead::{Aead, OsRng};
use aes_gcm::{AeadCore, Aes256Gcm, KeyInit};
use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::error::{Error, Result};

const NONCE_LEN: usize = 12;

#[derive(Clone)]
pub struct SecretBox {
    cipher: Aes256Gcm,
    mac_key: [u8; 32],
}

impl SecretBox {
    /// `key` is base64 of exactly 32 bytes (see `helios gen-key`).
    pub fn from_base64(key: &str) -> Result<Self> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(key.trim())
            .map_err(|_| Error::Config("HELIOS_SECRET_KEY is not valid base64".into()))?;
        let key: [u8; 32] = bytes.try_into().map_err(|v: Vec<u8>| {
            Error::Config(format!("HELIOS_SECRET_KEY must decode to 32 bytes, got {}", v.len()))
        })?;
        Ok(Self { cipher: Aes256Gcm::new((&key).into()), mac_key: key })
    }

    pub fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let ciphertext = self
            .cipher
            .encrypt(&nonce, plaintext)
            .map_err(|_| Error::Internal("encrypting credentials failed".into()))?;
        Ok([&nonce[..], &ciphertext].concat())
    }

    pub fn decrypt(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        let wrong =
            || Error::Config("stored credentials cannot be decrypted: wrong HELIOS_SECRET_KEY or damaged data".into());
        if sealed.len() <= NONCE_LEN {
            return Err(wrong());
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| wrong())?;
        self.cipher.decrypt((&nonce).into(), ciphertext).map_err(|_| wrong())
    }

    /// `user_fp`: first 16 bytes of `HMAC-SHA256(key, access_key)`, hex.
    pub fn fingerprint(&self, access_key: &str) -> String {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.mac_key).expect("HMAC takes any key length");
        mac.update(access_key.as_bytes());
        hex::encode(&mac.finalize().into_bytes()[..16])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(byte: u8) -> SecretBox {
        SecretBox::from_base64(&base64::engine::general_purpose::STANDARD.encode([byte; 32])).unwrap()
    }

    #[test]
    fn round_trip_uses_a_fresh_nonce() {
        let b = boxed(1);
        let a = b.encrypt(b"hf_token").unwrap();
        let c = b.encrypt(b"hf_token").unwrap();
        assert_ne!(a, c);
        assert_eq!(b.decrypt(&a).unwrap(), b"hf_token");
        assert!(!a.windows(8).any(|w| w == b"hf_token"));
    }

    #[test]
    fn tampering_and_wrong_keys_fail() {
        let b = boxed(1);
        let mut sealed = b.encrypt(b"secret").unwrap();
        assert!(boxed(2).decrypt(&sealed).is_err());
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert!(b.decrypt(&sealed).is_err());
        assert!(b.decrypt(&[0; 4]).is_err());
    }

    #[test]
    fn fingerprint_is_stable_and_key_dependent() {
        let fp = boxed(1).fingerprint("access-key");
        assert_eq!(fp.len(), 32);
        assert_eq!(fp, boxed(1).fingerprint("access-key"));
        assert_ne!(fp, boxed(2).fingerprint("access-key"));
        assert_ne!(fp, boxed(1).fingerprint("other-key"));
    }

    #[test]
    fn short_or_invalid_keys_are_rejected() {
        assert!(SecretBox::from_base64("not base64 !!").is_err());
        assert!(SecretBox::from_base64("c2hvcnQ=").is_err());
    }
}

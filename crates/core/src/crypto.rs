//! Secrets at rest (AES-256-GCM) and opaque bearer tokens (stored only as SHA-256).
use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use sha2::{Digest, Sha256};

const NONCE_LEN: usize = 12;

#[derive(Clone)]
pub struct Cipher(Aes256Gcm);

impl Cipher {
    /// `key` is 32 bytes, base64 encoded.
    pub fn new(key: &str) -> Result<Self> {
        let raw = BASE64_STANDARD.decode(key.trim()).context("MASTER_KEY is not base64")?;
        ensure!(raw.len() == 32, "MASTER_KEY must decode to 32 bytes");
        Ok(Self(Aes256Gcm::new_from_slice(&raw).map_err(|_| anyhow!("bad MASTER_KEY"))?))
    }

    /// `context` binds the ciphertext to where it is stored, so rows cannot be swapped.
    pub fn seal(&self, context: &str, plain: &str) -> Result<String> {
        let nonce: [u8; NONCE_LEN] = rand::random();
        let sealed = self
            .0
            .encrypt(&Nonce::from(nonce), Payload { msg: plain.as_bytes(), aad: context.as_bytes() })
            .map_err(|_| anyhow!("encryption failed"))?;
        Ok(BASE64_URL_SAFE_NO_PAD.encode([&nonce[..], &sealed].concat()))
    }

    pub fn open(&self, context: &str, sealed: &str) -> Result<String> {
        let raw = BASE64_URL_SAFE_NO_PAD.decode(sealed).context("bad ciphertext")?;
        ensure!(raw.len() > NONCE_LEN, "bad ciphertext");
        let (nonce, body) = raw.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into()?;
        let plain = self
            .0
            .decrypt(&Nonce::from(nonce), Payload { msg: body, aad: context.as_bytes() })
            .map_err(|_| anyhow!("decryption failed"))?;
        Ok(String::from_utf8(plain)?)
    }
}

pub fn random_token(prefix: &str) -> String {
    format!("{prefix}{}", BASE64_URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>()))
}

pub fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

pub fn pkce_challenge(verifier: &str) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Proves that whoever sets up a new installation can read its log. The same on every replica, and stored nowhere.
pub fn setup_code(master_key: &str) -> String {
    sha256_hex(&format!("setup code\n{}", master_key.trim()))[..20].into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_and_binds_to_context() {
        let c = Cipher::new(&BASE64_STANDARD.encode([7u8; 32])).unwrap();
        let s = c.seal("cluster:1", "hunter2").unwrap();
        assert!(!s.contains("hunter2"));
        assert_eq!(c.open("cluster:1", &s).unwrap(), "hunter2");
        assert!(c.open("cluster:2", &s).is_err());
        assert!(Cipher::new("c2hvcnQ=").is_err());
    }
}

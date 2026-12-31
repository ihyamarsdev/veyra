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

/// Seals with one key. Opens with that one, and with the one it replaces while there is one.
#[derive(Clone)]
pub struct Cipher {
    key: Option<Aes256Gcm>,
    previous: Option<Aes256Gcm>,
}

impl Cipher {
    /// `key` is 32 bytes, base64 encoded.
    pub fn new(key: &str) -> Result<Self> {
        Ok(Self { key: Some(load(key)?), previous: None })
    }

    /// The scheduler only queues work. It must not possess an encryption key.
    pub fn without_key() -> Self {
        Self { key: None, previous: None }
    }

    fn current(&self) -> Result<&Aes256Gcm> {
        self.key.as_ref().context("this process has no access to secrets")
    }

    /// Also opens what was sealed with an earlier key.
    pub fn reading(self, previous: Option<&str>) -> Result<Self> {
        Ok(Self { previous: previous.map(load).transpose().context("MASTER_KEY_PREVIOUS")?, ..self })
    }

    /// `context` binds the ciphertext to where it is stored, so rows cannot be swapped.
    pub fn seal(&self, context: &str, plain: &str) -> Result<String> {
        let nonce: [u8; NONCE_LEN] = rand::random();
        let sealed = self
            .current()?
            .encrypt(&Nonce::from(nonce), Payload { msg: plain.as_bytes(), aad: context.as_bytes() })
            .map_err(|_| anyhow!("encryption failed"))?;
        Ok(BASE64_URL_SAFE_NO_PAD.encode([&nonce[..], &sealed].concat()))
    }

    pub fn open(&self, context: &str, sealed: &str) -> Result<String> {
        open(self.current()?, context, sealed).or_else(|e| match &self.previous {
            Some(previous) => open(previous, context, sealed),
            None => Err(e),
        })
    }

    /// The value sealed anew if it still depends on the previous key, `None` if it does not.
    pub fn renew(&self, context: &str, sealed: &str) -> Result<Option<String>> {
        match open(self.current()?, context, sealed) {
            Ok(_) => Ok(None),
            Err(_) => Ok(Some(self.seal(context, &self.open(context, sealed)?)?)),
        }
    }
}

fn load(key: &str) -> Result<Aes256Gcm> {
    let raw = BASE64_STANDARD.decode(key.trim()).context("the key is not base64")?;
    ensure!(raw.len() == 32, "the key must decode to 32 bytes");
    Aes256Gcm::new_from_slice(&raw).map_err(|_| anyhow!("bad key"))
}

fn open(key: &Aes256Gcm, context: &str, sealed: &str) -> Result<String> {
    let raw = BASE64_URL_SAFE_NO_PAD.decode(sealed).context("bad ciphertext")?;
    ensure!(raw.len() > NONCE_LEN, "bad ciphertext");
    let (nonce, body) = raw.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into()?;
    let plain = key.decrypt(&Nonce::from(nonce), Payload { msg: body, aad: context.as_bytes() }).map_err(|_| anyhow!("decryption failed"))?;
    Ok(String::from_utf8(plain)?)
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
        let scheduler = Cipher::without_key();
        assert!(scheduler.seal("cluster:1", "secret").is_err());
        assert!(scheduler.open("cluster:1", &s).is_err());
        assert!(scheduler.renew("cluster:1", &s).is_err());
        assert_eq!(c.open("cluster:1", &s).unwrap(), "hunter2");
        assert!(c.open("cluster:2", &s).is_err());
        assert!(Cipher::new("c2hvcnQ=").is_err());

        // A new key reads the old one's values until they are sealed again, and only in their place.
        let (old, new) = (BASE64_STANDARD.encode([7u8; 32]), BASE64_STANDARD.encode([8u8; 32]));
        let both = Cipher::new(&new).unwrap().reading(Some(&old)).unwrap();
        let again = both.renew("cluster:1", &s).unwrap().unwrap();
        assert_eq!((both.open("cluster:1", &s).unwrap(), both.renew("cluster:1", &again).unwrap()), ("hunter2".into(), None));
        assert!(both.renew("cluster:2", &s).is_err());
        assert_eq!(Cipher::new(&new).unwrap().open("cluster:1", &again).unwrap(), "hunter2");
        assert!(c.open("cluster:1", &again).is_err());
    }
}

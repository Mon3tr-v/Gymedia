use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{Aead, OsRng};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use sha2::{Digest, Sha256};

const PREFIX: &str = "enc:v1:";

pub fn derive_key(secret: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hasher.finalize().into()
}

/// Encrypts a secret string. Empty strings stay empty. Already-encrypted values are returned as-is.
pub fn encrypt_secret(key: &[u8; 32], plain: &str) -> String {
    if plain.is_empty() || plain.starts_with(PREFIX) {
        return plain.to_string();
    }
    let cipher = Aes256Gcm::new_from_slice(key).expect("valid key length");
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    match cipher.encrypt(nonce, plain.as_bytes()) {
        Ok(ct) => {
            let mut buf = Vec::with_capacity(12 + ct.len());
            buf.extend_from_slice(&nonce_bytes);
            buf.extend_from_slice(&ct);
            format!("{PREFIX}{}", B64.encode(buf))
        }
        Err(_) => String::new(),
    }
}

/// Decrypts a value produced by `encrypt_secret`. Plain strings are passed through.
pub fn decrypt_secret(key: &[u8; 32], stored: &str) -> String {
    if stored.is_empty() || !stored.starts_with(PREFIX) {
        return stored.to_string();
    }
    let raw = match B64.decode(&stored[PREFIX.len()..]) {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    if raw.len() < 13 {
        return String::new();
    }
    let (nonce_bytes, ct) = raw.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(key).expect("valid key length");
    let nonce = Nonce::from_slice(nonce_bytes);
    match cipher.decrypt(nonce, ct) {
        Ok(pt) => String::from_utf8(pt).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

pub fn mask_secret(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 8 {
        return "********".into();
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}****{tail}")
}

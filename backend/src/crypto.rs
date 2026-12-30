use std::fmt;

use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{Aead, OsRng};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use hkdf::Hkdf;
use sha2::{Digest, Sha256};

pub const PREFIX_V1: &str = "enc:v1:";
pub const PREFIX_V2: &str = "enc:v2:";

const V2_SALT: &[u8] = b"gymedia-settings-v2";
const V2_INFO: &[u8] = b"gymedia-settings-enc-v2";
const PLAY_SALT: &[u8] = b"gymedia-play-signing-v2";
const PLAY_INFO: &[u8] = b"gymedia-strm-play-v2";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    #[error("unsupported ciphertext prefix (expected enc:v1: or enc:v2:)")]
    UnsupportedFormat,
    #[error("invalid base64 ciphertext")]
    InvalidBase64,
    #[error("ciphertext is too short")]
    CiphertextTooShort,
    #[error("AES-GCM encryption failed")]
    EncryptionFailed,
    #[error("AES-GCM decryption failed (wrong key or tampered ciphertext)")]
    DecryptionFailed,
    #[error("decrypted secret is not valid UTF-8")]
    InvalidUtf8,
}

/// Purpose-separated keys derived from `APP_SECRET` (and optionally a dedicated
/// `PLAYGY_SECRET` for `/playgy` playback URL signing).
#[derive(Clone)]
pub struct CryptoKeys {
    /// HKDF-SHA256 key used for `enc:v2:` settings secrets.
    pub settings: [u8; 32],
    /// Legacy `SHA-256(APP_SECRET)` key: decrypts existing `enc:v1:` values.
    pub legacy: [u8; 32],
    /// Independent HKDF-SHA256 key used for `/playgy` playback URL signatures.
    /// Derived from `PLAYGY_SECRET` when configured, otherwise from `APP_SECRET`
    /// with its own domain separation; rotating it does not affect stored secrets.
    pub play: [u8; 32],
}

impl CryptoKeys {
    #[cfg(test)]
    pub fn derive(app_secret: &str) -> Self {
        Self::derive_with_play_secret(app_secret, None)
    }

    pub fn derive_with_play_secret(app_secret: &str, play_secret: Option<&str>) -> Self {
        let play_ikm = play_secret
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(app_secret);
        Self {
            settings: derive_settings_key(app_secret),
            legacy: derive_legacy_key(app_secret),
            play: derive_play_key(play_ikm),
        }
    }
}

impl fmt::Debug for CryptoKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CryptoKeys(<redacted>)")
    }
}

/// Legacy key derivation: `SHA-256(APP_SECRET)`. Kept stable for `enc:v1:` data.
pub fn derive_legacy_key(secret: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hasher.finalize().into()
}

/// v2 settings key derivation: HKDF-SHA256 with a fixed salt and info string.
pub fn derive_settings_key(secret: &str) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(Some(V2_SALT), secret.as_bytes());
    let mut okm = [0u8; 32];
    hk.expand(V2_INFO, &mut okm)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    okm
}

/// Dedicated `/playgy` signing key derivation (domain-separated from settings/legacy keys).
pub fn derive_play_key(secret: &str) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(Some(PLAY_SALT), secret.as_bytes());
    let mut okm = [0u8; 32];
    hk.expand(PLAY_INFO, &mut okm)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    okm
}

fn encrypt_with_key(key: &[u8; 32], prefix: &str, plain: &str) -> Result<String, CryptoError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::EncryptionFailed)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(nonce, plain.as_bytes())
        .map_err(|_| CryptoError::EncryptionFailed)?;
    let mut buf = Vec::with_capacity(NONCE_LEN + ct.len());
    buf.extend_from_slice(&nonce_bytes);
    buf.extend_from_slice(&ct);
    Ok(format!("{prefix}{}", B64.encode(buf)))
}

/// Encrypts a secret with the v2 settings key (`enc:v2:`). Empty strings and
/// already-encrypted values (`enc:v1:` / `enc:v2:`) are returned as-is.
pub fn encrypt_secret(settings_key: &[u8; 32], plain: &str) -> Result<String, CryptoError> {
    if plain.is_empty() || plain.starts_with(PREFIX_V1) || plain.starts_with(PREFIX_V2) {
        return Ok(plain.to_string());
    }
    encrypt_with_key(settings_key, PREFIX_V2, plain)
}

/// Test-only helper that produces legacy `enc:v1:` ciphertexts for compatibility
/// and migration tests. Production code must always encrypt with `encrypt_secret`.
#[cfg(test)]
pub(crate) fn encrypt_secret_v1(legacy_key: &[u8; 32], plain: &str) -> Result<String, CryptoError> {
    if plain.is_empty() || plain.starts_with(PREFIX_V1) || plain.starts_with(PREFIX_V2) {
        return Ok(plain.to_string());
    }
    encrypt_with_key(legacy_key, PREFIX_V1, plain)
}

fn decrypt_with_key(key: &[u8; 32], prefix: &str, stored: &str) -> Result<String, CryptoError> {
    let payload = stored
        .strip_prefix(prefix)
        .ok_or(CryptoError::UnsupportedFormat)?;
    let raw = B64.decode(payload).map_err(|_| CryptoError::InvalidBase64)?;
    if raw.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::CiphertextTooShort);
    }
    let (nonce_bytes, ct) = raw.split_at(NONCE_LEN);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::DecryptionFailed)?;
    let nonce = Nonce::from_slice(nonce_bytes);
    let pt = cipher
        .decrypt(nonce, ct)
        .map_err(|_| CryptoError::DecryptionFailed)?;
    String::from_utf8(pt).map_err(|_| CryptoError::InvalidUtf8)
}

/// Decrypts a stored value. `enc:v2:` uses the v2 settings key, `enc:v1:` uses
/// the legacy key, and plain strings without an `enc:` prefix are returned as-is.
pub fn decrypt_secret(keys: &CryptoKeys, stored: &str) -> Result<String, CryptoError> {
    if stored.is_empty() {
        return Ok(String::new());
    }
    if stored.starts_with(PREFIX_V2) {
        decrypt_with_key(&keys.settings, PREFIX_V2, stored)
    } else if stored.starts_with(PREFIX_V1) {
        decrypt_with_key(&keys.legacy, PREFIX_V1, stored)
    } else if stored.starts_with("enc:") {
        Err(CryptoError::UnsupportedFormat)
    } else {
        Ok(stored.to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn keys() -> CryptoKeys {
        CryptoKeys::derive(SECRET)
    }

    #[test]
    fn v2_encrypt_decrypt_roundtrip() {
        let k = keys();
        let enc = encrypt_secret(&k.settings, "tmdb-api-key-123").unwrap();
        assert!(enc.starts_with(PREFIX_V2));
        assert_eq!(decrypt_secret(&k, &enc).unwrap(), "tmdb-api-key-123");
    }

    #[test]
    fn v1_legacy_ciphertext_still_decrypts() {
        let k = keys();
        let legacy = derive_legacy_key(SECRET);
        assert_eq!(k.legacy, legacy);

        let v1 = encrypt_secret_v1(&k.legacy, "legacy-refresh-token").unwrap();
        assert!(v1.starts_with(PREFIX_V1));
        assert_eq!(decrypt_secret(&k, &v1).unwrap(), "legacy-refresh-token");
    }

    #[test]
    fn wrong_key_returns_error_not_empty_string() {
        let k = keys();
        let enc_v2 = encrypt_secret(&k.settings, "secret").unwrap();
        let other = CryptoKeys::derive(
            "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
        );
        assert_eq!(
            decrypt_secret(&other, &enc_v2).unwrap_err(),
            CryptoError::DecryptionFailed
        );

        let v1 = encrypt_secret_v1(&k.legacy, "legacy-secret").unwrap();
        let legacy_mismatch = CryptoKeys {
            settings: k.settings,
            legacy: other.legacy,
            play: k.play,
        };
        assert_eq!(
            decrypt_secret(&legacy_mismatch, &v1).unwrap_err(),
            CryptoError::DecryptionFailed
        );
    }

    #[test]
    fn tampered_ciphertext_returns_error() {
        let k = keys();
        let enc = encrypt_secret(&k.settings, "tamper-me").unwrap();
        let payload = enc.strip_prefix(PREFIX_V2).unwrap();
        let mut raw = B64.decode(payload).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        let tampered = format!("{PREFIX_V2}{}", B64.encode(raw));
        assert_eq!(
            decrypt_secret(&k, &tampered).unwrap_err(),
            CryptoError::DecryptionFailed
        );
    }

    #[test]
    fn corrupted_base64_and_short_ciphertext_return_errors() {
        let k = keys();
        assert_eq!(
            decrypt_secret(&k, "enc:v2:!!!not-valid-base64!!!").unwrap_err(),
            CryptoError::InvalidBase64
        );
        let short = format!("{PREFIX_V2}{}", B64.encode([0u8; 5]));
        assert_eq!(
            decrypt_secret(&k, &short).unwrap_err(),
            CryptoError::CiphertextTooShort
        );
        assert_eq!(
            decrypt_secret(&k, "enc:v3:abc").unwrap_err(),
            CryptoError::UnsupportedFormat
        );
    }

    #[test]
    fn invalid_utf8_payload_returns_error() {
        let k = keys();
        let cipher = Aes256Gcm::new_from_slice(&k.settings).unwrap();
        let nonce_bytes = [9u8; NONCE_LEN];
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ct = cipher.encrypt(nonce, [0xffu8, 0xfe].as_slice()).unwrap();
        let mut raw = Vec::new();
        raw.extend_from_slice(&nonce_bytes);
        raw.extend_from_slice(&ct);
        let stored = format!("{PREFIX_V2}{}", B64.encode(raw));
        assert_eq!(
            decrypt_secret(&k, &stored).unwrap_err(),
            CryptoError::InvalidUtf8
        );
    }

    #[test]
    fn empty_and_plain_values_are_preserved() {
        let k = keys();
        assert_eq!(encrypt_secret(&k.settings, "").unwrap(), "");
        assert_eq!(decrypt_secret(&k, "").unwrap(), "");
        assert_eq!(decrypt_secret(&k, "plain-value").unwrap(), "plain-value");
    }

    #[test]
    fn encrypt_does_not_double_encrypt_v1_or_v2() {
        let k = keys();
        let v1 = encrypt_secret_v1(&k.legacy, "legacy").unwrap();
        let v2 = encrypt_secret(&k.settings, "current").unwrap();
        assert_eq!(encrypt_secret(&k.settings, &v1).unwrap(), v1);
        assert_eq!(encrypt_secret(&k.settings, &v2).unwrap(), v2);
    }

    #[test]
    fn settings_key_is_separate_from_legacy_key() {
        let k = keys();
        assert_ne!(k.settings, k.legacy);
        assert_ne!(k.settings, k.play);
        assert_ne!(k.legacy, k.play);
    }

    #[test]
    fn play_secret_rotation_changes_only_play_key() {
        let base = keys();
        let rotated = CryptoKeys::derive_with_play_secret(
            SECRET,
            Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"),
        );
        assert_ne!(base.play, rotated.play);
        assert_eq!(base.settings, rotated.settings);
        assert_eq!(base.legacy, rotated.legacy);

        // Empty/whitespace PLAYGY_SECRET falls back to the APP_SECRET-derived play key.
        let fallback = CryptoKeys::derive_with_play_secret(SECRET, Some("   "));
        assert_eq!(base.play, fallback.play);
    }
}

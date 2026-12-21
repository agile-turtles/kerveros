// SPDX-License-Identifier: GPL-3.0-or-later
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    aead::{Aead, KeyInit},
    XChaCha20Poly1305, XNonce,
};
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use thiserror::Error;
use zeroize::Zeroize;

#[derive(Error, Debug)]
pub enum CryptoError {
    #[error("Key derivation failed: {0}")]
    KeyDerivation(String),
    #[error("Encryption failed: {0}")]
    Encryption(String),
    #[error("Decryption failed: {0}")]
    Decryption(String),
}

pub type Result<T> = std::result::Result<T, CryptoError>;

/// Fill `buf` straight from the OS CSPRNG (getrandom). Panics if the OS RNG
/// fails, as the `OsRng::fill_bytes` it replaces did (rand 0.10 split the
/// fallible `SysRng` from the infallible `Rng` trait).
fn fill_random(buf: &mut [u8]) {
    UnwrapErr(SysRng).fill_bytes(buf);
}

/// 24-byte XChaCha20 nonce from a slice whose length the caller has checked.
fn nonce_from(bytes: &[u8]) -> XNonce {
    XNonce::try_from(bytes).expect("caller checked the 24-byte nonce length")
}

/// Derive a 256-bit master key from a passphrase and salt using Argon2id.
///
/// Parameters: 65536 KiB memory, 3 iterations, 1 lane, 32-byte output.
pub fn derive_master_key(passphrase: &str, salt: &[u8; 16]) -> Result<[u8; 32]> {
    let params = Params::new(65536, 3, 1, Some(32))
        .map_err(|e| CryptoError::KeyDerivation(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);

    let mut key = [0u8; 32];
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| CryptoError::KeyDerivation(e.to_string()))?;

    Ok(key)
}

/// Generate a cryptographically secure random 16-byte salt.
pub fn generate_salt() -> [u8; 16] {
    let mut salt = [0u8; 16];
    fill_random(&mut salt);
    salt
}

/// Wrap (encrypt) a 256-bit key using XChaCha20-Poly1305.
///
/// Output: `[nonce (24)][encrypted_key (32)][tag (16)]` = 72 bytes.
fn wrap_key(key_to_wrap: &[u8; 32], master_key: &[u8; 32]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(master_key.into());

    let mut nonce_bytes = [0u8; 24];
    fill_random(&mut nonce_bytes);
    let nonce = &XNonce::from(nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, key_to_wrap.as_ref())
        .map_err(|e| CryptoError::Encryption(e.to_string()))?;

    // nonce (24) + encrypted_key+tag (32+16 = 48) = 72 bytes
    let mut output = Vec::with_capacity(72);
    output.extend_from_slice(&nonce_bytes);
    output.extend_from_slice(&ciphertext);
    Ok(output)
}

/// Unwrap (decrypt) a wrapped key back to its 32-byte form.
fn unwrap_key(wrapped: &[u8], master_key: &[u8; 32]) -> Result<[u8; 32]> {
    if wrapped.len() != 72 {
        return Err(CryptoError::Decryption(format!(
            "Invalid wrapped key length: expected 72, got {}",
            wrapped.len()
        )));
    }

    let nonce = &nonce_from(&wrapped[..24]);
    let ciphertext = &wrapped[24..];

    let cipher = XChaCha20Poly1305::new(master_key.into());
    let mut key_bytes = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| CryptoError::Decryption(e.to_string()))?;

    let mut key = [0u8; 32];
    key.copy_from_slice(&key_bytes);
    // Wipe the intermediate heap copy of the file key.
    key_bytes.zeroize();
    Ok(key)
}

/// Envelope encryption: encrypt file contents with a random file key,
/// then wrap that file key with the master key.
///
/// Output: `[wrapped_file_key (72 bytes)][nonce (24 bytes)][ciphertext][tag (16 bytes)]`
pub fn encrypt_file(plaintext: &[u8], master_key: &[u8; 32]) -> Result<Vec<u8>> {
    // Generate a random 256-bit file key
    let mut file_key = [0u8; 32];
    fill_random(&mut file_key);

    // Wrap the file key with the master key
    let wrapped_key = wrap_key(&file_key, master_key)?;

    // Encrypt file contents with the file key
    let cipher = XChaCha20Poly1305::new((&file_key).into());

    let mut nonce_bytes = [0u8; 24];
    fill_random(&mut nonce_bytes);
    let nonce = &XNonce::from(nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| CryptoError::Encryption(e.to_string()));
    // The cipher holds its own key schedule; wipe our stack copy regardless
    // of whether encryption succeeded.
    file_key.zeroize();
    let ciphertext = ciphertext?;

    // Assemble output: wrapped_key (72) + nonce (24) + ciphertext+tag
    let mut output = Vec::with_capacity(72 + 24 + ciphertext.len());
    output.extend_from_slice(&wrapped_key);
    output.extend_from_slice(&nonce_bytes);
    output.extend_from_slice(&ciphertext);
    Ok(output)
}

/// Decrypt a file that was encrypted with `encrypt_file`.
pub fn decrypt_file(encrypted: &[u8], master_key: &[u8; 32]) -> Result<Vec<u8>> {
    // Minimum size: wrapped_key (72) + nonce (24) + tag (16) = 112
    if encrypted.len() < 112 {
        return Err(CryptoError::Decryption(format!(
            "Encrypted data too short: expected at least 112 bytes, got {}",
            encrypted.len()
        )));
    }

    // Extract wrapped file key and unwrap it
    let wrapped_key = &encrypted[..72];
    let mut file_key = unwrap_key(wrapped_key, master_key)?;

    // Extract nonce and ciphertext
    let nonce = &nonce_from(&encrypted[72..96]);
    let ciphertext = &encrypted[96..];

    // Decrypt file contents with the file key
    let cipher = XChaCha20Poly1305::new((&file_key).into());
    let plaintext = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| CryptoError::Decryption(e.to_string()));
    file_key.zeroize();
    let plaintext = plaintext?;

    Ok(plaintext)
}

/// Direct encryption with master key (for manifest).
///
/// Output: `[nonce (24)][ciphertext][tag (16)]`
pub fn encrypt_data(plaintext: &[u8], master_key: &[u8; 32]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(master_key.into());

    let mut nonce_bytes = [0u8; 24];
    fill_random(&mut nonce_bytes);
    let nonce = &XNonce::from(nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| CryptoError::Encryption(e.to_string()))?;

    let mut output = Vec::with_capacity(24 + ciphertext.len());
    output.extend_from_slice(&nonce_bytes);
    output.extend_from_slice(&ciphertext);
    Ok(output)
}

/// Decrypt data that was encrypted with `encrypt_data`.
pub fn decrypt_data(encrypted: &[u8], master_key: &[u8; 32]) -> Result<Vec<u8>> {
    // Minimum size: nonce (24) + tag (16) = 40
    if encrypted.len() < 40 {
        return Err(CryptoError::Decryption(format!(
            "Encrypted data too short: expected at least 40 bytes, got {}",
            encrypted.len()
        )));
    }

    let nonce = &nonce_from(&encrypted[..24]);
    let ciphertext = &encrypted[24..];

    let cipher = XChaCha20Poly1305::new(master_key.into());
    let plaintext = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| CryptoError::Decryption(e.to_string()))?;

    Ok(plaintext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_derive_master_key_deterministic() {
        let salt = [0u8; 16];
        let key1 = derive_master_key("test-passphrase", &salt).unwrap();
        let key2 = derive_master_key("test-passphrase", &salt).unwrap();
        assert_eq!(
            key1, key2,
            "Same passphrase + salt must produce the same key"
        );
    }

    #[test]
    fn test_derive_master_key_different_passphrase() {
        let salt = [0u8; 16];
        let key1 = derive_master_key("passphrase-a", &salt).unwrap();
        let key2 = derive_master_key("passphrase-b", &salt).unwrap();
        assert_ne!(
            key1, key2,
            "Different passphrases must produce different keys"
        );
    }

    #[test]
    fn test_derive_master_key_different_salt() {
        let salt_a = [0u8; 16];
        let salt_b = [1u8; 16];
        let key1 = derive_master_key("same-passphrase", &salt_a).unwrap();
        let key2 = derive_master_key("same-passphrase", &salt_b).unwrap();
        assert_ne!(key1, key2, "Different salts must produce different keys");
    }

    #[test]
    fn test_encrypt_decrypt_roundtrip() {
        let master_key = [42u8; 32];
        let plaintext = b"Hello, envelope encryption!";
        let encrypted = encrypt_file(plaintext, &master_key).unwrap();
        let decrypted = decrypt_file(&encrypted, &master_key).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_encrypt_produces_different_output_each_time() {
        let master_key = [42u8; 32];
        let plaintext = b"Same input, different output";
        let encrypted1 = encrypt_file(plaintext, &master_key).unwrap();
        let encrypted2 = encrypt_file(plaintext, &master_key).unwrap();
        assert_ne!(
            encrypted1, encrypted2,
            "Each encryption must produce different ciphertext"
        );
    }

    #[test]
    fn test_decrypt_with_wrong_key_fails() {
        let master_key = [42u8; 32];
        let wrong_key = [99u8; 32];
        let plaintext = b"Secret data";
        let encrypted = encrypt_file(plaintext, &master_key).unwrap();
        let result = decrypt_file(&encrypted, &wrong_key);
        assert!(result.is_err(), "Decryption with wrong key must fail");
    }

    #[test]
    fn test_encrypt_file_format_size() {
        let master_key = [42u8; 32];
        let plaintext = b"Check the format";
        let encrypted = encrypt_file(plaintext, &master_key).unwrap();
        // Expected: wrapped_key (72) + nonce (24) + plaintext_len + tag (16)
        let expected_len = 72 + 24 + plaintext.len() + 16;
        assert_eq!(
            encrypted.len(),
            expected_len,
            "Output size must be 72 + 24 + plaintext_len + 16"
        );
    }

    #[test]
    fn test_encrypt_empty_file() {
        let master_key = [42u8; 32];
        let plaintext = b"";
        let encrypted = encrypt_file(plaintext, &master_key).unwrap();
        let decrypted = decrypt_file(&encrypted, &master_key).unwrap();
        assert_eq!(decrypted, plaintext);
        // Size check: 72 + 24 + 0 + 16 = 112
        assert_eq!(encrypted.len(), 112);
    }

    #[test]
    fn test_encrypt_large_file() {
        let master_key = [42u8; 32];
        let plaintext = vec![0xABu8; 10 * 1024 * 1024]; // 10 MB
        let encrypted = encrypt_file(&plaintext, &master_key).unwrap();
        let decrypted = decrypt_file(&encrypted, &master_key).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_encrypt_decrypt_data_roundtrip() {
        let master_key = [42u8; 32];
        let plaintext = b"Manifest data here";
        let encrypted = encrypt_data(plaintext, &master_key).unwrap();
        let decrypted = decrypt_data(&encrypted, &master_key).unwrap();
        assert_eq!(decrypted, plaintext);
        // Size check: nonce (24) + plaintext_len + tag (16)
        assert_eq!(encrypted.len(), 24 + plaintext.len() + 16);
    }

    #[test]
    fn test_decrypt_data_wrong_key_fails() {
        let master_key = [42u8; 32];
        let wrong_key = [99u8; 32];
        let plaintext = b"Manifest secret";
        let encrypted = encrypt_data(plaintext, &master_key).unwrap();
        let result = decrypt_data(&encrypted, &wrong_key);
        assert!(result.is_err(), "Decryption with wrong key must fail");
    }
    // Known-answer vectors recorded with the original crypto stack
    // (argon2 0.5, chacha20poly1305 0.10, rand 0.8). Every workspace in the
    // wild was written with these exact formats, so a dependency upgrade that
    // changes a single byte here would lock users out of their files.
    const KAT_MASTER_KEY: &str = "11ab86a02312a5d1566b0b43f94f17e36c0afc362d12ba555c1abf5f2ffeda1a";
    const KAT_ENCRYPT_DATA: &str = "96cfab012ad32112246c886c074fd18a4779528a78a71ecad89dfba9959ff2bf0500e30b43f2dd6909602f6e5af908d5fed750d0206caf8d4b598d52";
    const KAT_ENCRYPT_FILE: &str = "b1c36001f873a8b5429eccb5af10560cd16440638972ec6082349c18f2e63152108138214fd2e67d1719e0a4df40c69dc93c6d678e46804431be1ea5503e57f126b2fefb6e889c23cbad63e3339e2f1f5fab57d859d1249fa49548c87ee4ddbaeef1e5a16ae1046c8520ae36571e2163ecddc68191ec1dfda511a84f0602c9d10cb6b243a26930bf7f64c9c9e671af3ec9de9e20b28e42d727";

    #[test]
    fn known_answer_master_key_derivation() {
        let key = derive_master_key("correct horse battery staple", &[42u8; 16]).unwrap();
        assert_eq!(hex::encode(key), KAT_MASTER_KEY);
    }

    #[test]
    fn known_answer_ciphertexts_still_decrypt() {
        let key: [u8; 32] = hex::decode(KAT_MASTER_KEY).unwrap().try_into().unwrap();
        let data = decrypt_data(&hex::decode(KAT_ENCRYPT_DATA).unwrap(), &key).unwrap();
        assert_eq!(data, b"kerveros manifest v1");
        let file = decrypt_file(&hex::decode(KAT_ENCRYPT_FILE).unwrap(), &key).unwrap();
        assert_eq!(file, "Σεπτέμβριος payroll.xlsx bytes".as_bytes());
    }
}

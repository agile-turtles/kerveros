// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening a workspace: the key salt and the passphrase check.

use zeroize::Zeroizing;

use crate::crypto;
use crate::manifest::Manifest;
use crate::s3::{S3Client, S3Error};

const SALT_MISSING_MSG: &str =
    "This bucket holds Kerveros data, but its key salt (.kerveros/salt) is missing. \
     A new salt would make every file unreadable, so Kerveros stops here. Restore the salt object \
     from a bucket backup or version history.";

/// Derive the master key for the workspace in this bucket and check the
/// passphrase. A new, empty bucket gets a salt and a passphrase check. A
/// bucket that already holds data never gets a new salt, and a missing
/// passphrase check is written again only after the manifest proves the
/// passphrase right.
pub async fn open_workspace(
    s3: &S3Client,
    passphrase: &str,
) -> Result<Zeroizing<[u8; 32]>, String> {
    let manifest_key = ".kerveros/manifest.enc";

    // Load the salt, or create it on a new workspace. The salt must be the
    // same for every client to derive the same master key.
    let salt_key = ".kerveros/salt";
    let read_salt = |data: Vec<u8>| -> Result<[u8; 16], String> {
        <[u8; 16]>::try_from(data.as_slice())
            .map_err(|_| "Corrupted salt file on bucket".to_string())
    };
    let salt: [u8; 16] = match s3.get_object(salt_key).await {
        Ok(data) => read_salt(data)?,
        Err(S3Error::NotFound(_)) => {
            let has_data = s3
                .object_exists(manifest_key)
                .await
                .map_err(|e| e.to_string())?
                || s3
                    .any_object_with_prefix(".kerveros/files/")
                    .await
                    .map_err(|e| e.to_string())?;
            if has_data {
                return Err(SALT_MISSING_MSG.to_string());
            }
            let s = crypto::generate_salt();
            match s3.put_object(salt_key, s.to_vec(), true).await {
                Ok(()) => s,
                Err(S3Error::Conflict) => {
                    read_salt(s3.get_object(salt_key).await.map_err(|e| e.to_string())?)?
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Err(e) => return Err(e.to_string()),
    };

    let master_key =
        Zeroizing::new(crypto::derive_master_key(passphrase, &salt).map_err(|e| e.to_string())?);

    // Validate the passphrase against the stored token. If the token is
    // missing on a workspace that holds data, the manifest decides; a
    // mistyped passphrase must never become the new token.
    let token_key = ".kerveros/passphrase-check";
    let known_plaintext = b"kerveros-passphrase-ok";
    let wrong = || "Wrong passphrase — unable to decrypt workspace data.".to_string();
    match s3.get_object(token_key).await {
        Ok(encrypted_token) => {
            if crypto::decrypt_data(&encrypted_token, &master_key).is_err() {
                return Err(wrong());
            }
        }
        Err(S3Error::NotFound(_)) => {
            match s3.get_object(manifest_key).await {
                Ok(encrypted) => {
                    if Manifest::decrypt(&encrypted, &master_key).is_err() {
                        return Err(wrong());
                    }
                }
                Err(S3Error::NotFound(_)) => {
                    if s3
                        .any_object_with_prefix(".kerveros/files/")
                        .await
                        .map_err(|e| e.to_string())?
                    {
                        return Err(
                            "This bucket holds encrypted files but neither a passphrase check nor a \
                             file list. Kerveros cannot verify the passphrase, so it stops here."
                                .to_string(),
                        );
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
            let encrypted_token =
                crypto::encrypt_data(known_plaintext, &master_key).map_err(|e| e.to_string())?;
            match s3.put_object(token_key, encrypted_token, true).await {
                Ok(()) => {}
                Err(S3Error::Conflict) => {
                    let existing = s3.get_object(token_key).await.map_err(|e| e.to_string())?;
                    if crypto::decrypt_data(&existing, &master_key).is_err() {
                        return Err(wrong());
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Err(e) => return Err(e.to_string()),
    }

    Ok(master_key)
}

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use rand::RngCore;

use crate::{EngineError, EngineResult};

pub fn hash_password(password: &str) -> EngineResult<String> {
    if password.len() < 12 {
        return Err(EngineError::new(
            "22023",
            "password must contain at least 12 bytes",
        ));
    }
    let mut salt_bytes = [0_u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|error| EngineError::new("XX000", format!("salt encoding failed: {error}")))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| EngineError::new("XX000", format!("password hashing failed: {error}")))
}

pub fn verify_password(encoded_hash: &str, password: &str) -> EngineResult<bool> {
    let hash = PasswordHash::new(encoded_hash)
        .map_err(|_| EngineError::new("XX001", "stored password hash is invalid"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok())
}

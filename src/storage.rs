//! The private key is generated once by the host. A storage token sealed to
//! its public key can be provisioned without displaying the underlying token.
use axum::http::StatusCode;
use crypto_box::SecretKey;
use sha2::{Digest, Sha256};

fn private_key() -> Option<SecretKey> {
    let seed = std::env::var("RADAR_STORAGE_SEED").ok()?;
    if seed.len() < 32 {
        return None;
    }
    let bytes: [u8; 32] = Sha256::digest(seed.as_bytes()).into();
    Some(SecretKey::from(bytes))
}

pub async fn public_key() -> Result<String, StatusCode> {
    private_key()
        .map(|k| hex::encode(k.public_key().as_bytes()))
        .ok_or(StatusCode::NOT_FOUND)
}

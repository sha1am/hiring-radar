//! Encrypt the storage credential for a particular Render service. Only
//! ciphertext goes to stdout. Pass the token via stdin, never as an argument.
use crypto_box::PublicKey;

fn main() -> anyhow::Result<()> {
    let key = std::env::args()
        .nth(1)
        .expect("expected service public key");
    let bytes: [u8; 32] = hex::decode(key)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid key"))?;
    let mut token = String::new();
    std::io::stdin().read_line(&mut token)?;
    anyhow::ensure!(!token.trim().is_empty(), "missing token");
    let sealed = PublicKey::from(bytes)
        .seal(&mut rand::rngs::OsRng, token.trim().as_bytes())
        .map_err(|_| anyhow::anyhow!("cannot seal token"))?;
    println!("{}", hex::encode(sealed));
    Ok(())
}

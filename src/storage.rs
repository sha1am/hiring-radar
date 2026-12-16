//! The private key is generated once by the host. A storage token sealed to
//! its public key can be provisioned without displaying the underlying token.
use axum::http::StatusCode;
use crypto_box::SecretKey;
use sha2::{Digest, Sha256};

use anyhow::{ensure, Context};
use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use reqwest::{
    header::{HeaderMap, HeaderValue},
    Client, Url,
};
use sqlx::SqlitePool;
use std::{
    io::{Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{fs, sync::Mutex};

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

const MAX_SNAPSHOT: usize = 32 * 1024 * 1024;
const MAX_DATABASE: u64 = 192 * 1024 * 1024;

struct Version {
    etag: String,
    checksum: Option<blake3::Hash>,
}

/// Only used on ephemeral instances. Never replace a persistent local database.
/// The ETag makes a stale container's last write fail during a rolling deploy.
pub struct Backup {
    http: Client,
    endpoint: Url,
    version: Mutex<Version>,
    file: String,
    synced: AtomicBool,
}

fn version(response: &reqwest::Response) -> anyhow::Result<String> {
    let value = response
        .headers()
        .get("x-radar-version")
        .context("missing snapshot version")?
        .to_str()?;
    ensure!(
        value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid snapshot version"
    );
    Ok(value.into())
}

fn unpack(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    ensure!(bytes.len() <= MAX_SNAPSHOT, "snapshot too large");
    let mut database = Vec::new();
    GzDecoder::new(bytes)
        .take(MAX_DATABASE + 1)
        .read_to_end(&mut database)?;
    ensure!(
        database.len() as u64 <= MAX_DATABASE && database.starts_with(b"SQLite format 3\0"),
        "invalid database snapshot"
    );
    Ok(database)
}

fn pack(database: &[u8]) -> anyhow::Result<Vec<u8>> {
    ensure!(
        database.len() as u64 <= MAX_DATABASE,
        "database exceeds snapshot limit"
    );
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(database)?;
    let compressed = encoder.finish()?;
    ensure!(
        compressed.len() <= MAX_SNAPSHOT,
        "backup exceeds storage limit"
    );
    Ok(compressed)
}

impl Backup {
    pub async fn restore(path: &mut String) -> anyhow::Result<Option<Arc<Self>>> {
        let Ok(ciphertext) = std::env::var("RADAR_STORAGE_SEALED") else {
            return Ok(None);
        };
        let endpoint: Url = std::env::var("RADAR_STORAGE_URL")?.parse()?;
        ensure!(
            endpoint.scheme() == "https"
                && endpoint
                    .host_str()
                    .is_some_and(|host| host.ends_with(".chatgpt.site"))
                && endpoint.path() == "/snapshot",
            "expected a private Sites snapshot URL"
        );
        let token = private_key()
            .context("missing storage seed")?
            .unseal(&hex::decode(ciphertext.trim())?)
            .map_err(|_| anyhow::anyhow!("cannot decrypt storage credential"))?;
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {}", std::str::from_utf8(&token)?))?;
        authorization.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("oai-sites-authorization", authorization);
        headers.insert("x-radar-protocol", HeaderValue::from_static("1"));
        let http = Client::builder()
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(45))
            .build()?;

        let response = http.get(endpoint.clone()).send().await?;
        // Never interpret an authentication failure, redirect or server error as
        // permission to initialize an empty database.
        let mut state = Version {
            etag: "empty".into(),
            checksum: None,
        };
        let ephemeral = format!("{}.{:016x}.db", path, rand::random::<u64>());
        match response.status().as_u16() {
            204 if response
                .headers()
                .get("x-radar-empty")
                .is_some_and(|h| h == "1") =>
            {
                tracing::info!("initializing private snapshot storage");
            }
            200 => {
                state.etag = version(&response)?;
                let bytes = response.bytes().await?;
                state.checksum = Some(blake3::hash(&bytes));
                let database = tokio::task::spawn_blocking(move || unpack(&bytes)).await??;
                fs::write(&ephemeral, database).await?;
                tracing::info!("restored private database snapshot");
            }
            status => anyhow::bail!("unexpected snapshot response: HTTP {status}"),
        }
        *path = ephemeral;
        Ok(Some(Arc::new(Self {
            http,
            endpoint,
            version: Mutex::new(state),
            file: format!("{path}.snapshot"),
            synced: AtomicBool::new(false),
        })))
    }

    pub fn synced(&self) -> bool {
        self.synced.load(Ordering::Relaxed)
    }

    pub async fn save(&self, pool: &SqlitePool) -> anyhow::Result<()> {
        let result = self.checkpoint(pool).await;
        self.synced.store(result.is_ok(), Ordering::Relaxed);
        result
    }

    async fn checkpoint(&self, pool: &SqlitePool) -> anyhow::Result<()> {
        let mut current = self.version.lock().await;
        if Path::new(&self.file).exists() {
            fs::remove_file(&self.file).await?;
        }
        sqlx::query("VACUUM INTO ?")
            .bind(&self.file)
            .execute(pool)
            .await?;
        let raw = fs::read(&self.file).await?;
        fs::remove_file(&self.file).await?;
        let compressed = tokio::task::spawn_blocking(move || pack(&raw)).await??;
        let checksum = blake3::hash(&compressed);
        if current.checksum == Some(checksum) {
            return Ok(());
        }
        let size = compressed.len();
        let response = self
            .http
            .put(self.endpoint.clone())
            .header("x-radar-version", &current.etag)
            .header("content-type", "application/octet-stream")
            .body(compressed)
            .send()
            .await?;
        ensure!(
            response.status().as_u16() == 200,
            "snapshot upload failed: {}",
            response.status()
        );
        current.etag = version(&response)?;
        current.checksum = Some(checksum);
        tracing::info!(size, "database snapshot saved");
        Ok(())
    }

    pub fn start(self: Arc<Self>, pool: SqlitePool) {
        tokio::spawn(async move {
            // A first checkpoint for fast boards, then another inside Render's
            // idle window for the slower Workday crawl. Skip identical writes.
            tokio::time::sleep(Duration::from_secs(60)).await;
            loop {
                if let Err(err) = self.save(&pool).await {
                    tracing::error!(%err,"database backup failed");
                }
                tokio::time::sleep(Duration::from_secs(540)).await;
            }
        });
    }
}

pub async fn persist_changes(
    State((backup, pool)): State<(Arc<Backup>, SqlitePool)>,
    request: Request,
    next: Next,
) -> Response {
    let write = !matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    );
    let response = next.run(request).await;
    if write && response.status().is_success() {
        if let Err(err) = backup.save(&pool).await {
            tracing::error!(%err, "change saved locally but backup failed");
            use axum::response::IntoResponse;
            return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(serde_json::json!({"error":"Saved on this instance, but cloud backup failed. Check Status before retrying."}))).into_response();
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_snapshot_format_before_restoring() {
        let sample = b"SQLite format 3\0content";
        assert_eq!(unpack(&pack(sample).unwrap()).unwrap(), sample);
        assert!(unpack(b"<html>Sign in</html>").is_err());
        assert!(unpack(&pack(b"invalid").unwrap()).is_err());
    }
}

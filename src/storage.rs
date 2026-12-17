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
        atomic::{AtomicBool, AtomicUsize, Ordering},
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
    snapshot_bytes: AtomicUsize,
    monitor_ok: AtomicBool,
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
        let mut snapshot_bytes = 0;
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
                snapshot_bytes = bytes.len();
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
            snapshot_bytes: AtomicUsize::new(snapshot_bytes),
            monitor_ok: AtomicBool::new(false),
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
        self.snapshot_bytes.store(size, Ordering::Relaxed);
        tracing::info!(size, "database snapshot saved");
        Ok(())
    }

    pub fn start(self: Arc<Self>, pool: SqlitePool, external_monitor: bool) {
        if external_monitor {
            let store = self.clone();
            tokio::spawn(async move {
                // Allow the first fetch and checkpoint to finish before the first check.
                tokio::time::sleep(Duration::from_secs(80)).await;
                let instance = format!("{:016x}", rand::random::<u64>());
                let mut checks = tokio::time::interval(Duration::from_secs(360));
                checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    checks.tick().await;
                    let ok = match probe(&store.http, &store.endpoint, &instance).await {
                        Ok(()) => true,
                        Err(err) => {
                            tracing::warn!(%err, "external crawler readiness check failed");
                            false
                        }
                    };
                    store.monitor_ok.store(ok, Ordering::Relaxed);
                }
            });
        }
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            loop {
                let delay = match self.save(&pool).await {
                    Err(err) => {
                        tracing::error!(%err, "database backup failed");
                        Duration::from_secs(120)
                    }
                    Ok(()) => checkpoint_interval(
                        self.snapshot_bytes.load(Ordering::Relaxed),
                        self.monitor_ok.load(Ordering::Relaxed),
                    ),
                };
                tokio::time::sleep(delay).await;
            }
        });
    }
}

// Send the private service header only to the paired Site. The Site has a fixed
// public readiness URL and never forwards the inbound headers or snapshot.
async fn probe(http: &Client, endpoint: &Url, instance: &str) -> anyhow::Result<()> {
    let response = http
        .post(endpoint.join("/probe")?)
        .header("x-radar-instance", instance)
        .timeout(Duration::from_secs(30))
        .send()
        .await?;
    ensure!(
        response.status().as_u16() == 200,
        "Site monitor HTTP {}",
        response.status()
    );
    let result: serde_json::Value = response.json().await?;
    ensure!(
        result["ready"] == true && result["code"] == 204 && result["instance"] == instance,
        "invalid external readiness response"
    );
    Ok(())
}

// Running all month at the old nine-minute cadence would upload >5 GB even
// for 1.1 MB snapshots. Pace periodic transfers at ~2 GB per 31 days. Startup,
// user edits, and successful alert claims still get independent checkpoints.
fn checkpoint_interval(size: usize, monitored: bool) -> Duration {
    let seconds = if monitored {
        ((size as u64 * 31 * 86400).div_ceil(2_000_000_000)).clamp(540, 7200)
    } else {
        540
    };
    Duration::from_secs(seconds)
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
    fn continuous_snapshots_scale_with_database_size() {
        assert_eq!(checkpoint_interval(1_100_000, false).as_secs(), 540);
        assert_eq!(checkpoint_interval(20_000, true).as_secs(), 540);
        for bytes in [1_100_000, 2_300_000, 4_800_000] {
            let wait = checkpoint_interval(bytes, true).as_secs();
            let transfers = 31 * 86400 / wait;
            assert!(transfers * bytes as u64 <= 2_000_000_000);
        }
        assert_eq!(checkpoint_interval(MAX_SNAPSHOT, true).as_secs(), 7200);
    }

    #[tokio::test]
    async fn monitor_needs_a_fresh_response_for_its_own_instance() {
        use axum::{routing::post, Json, Router};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/probe",
            post(|headers: axum::http::HeaderMap| async move {
                assert!(headers.contains_key("x-radar-instance"));
                Json(serde_json::json!({"ready":true,"code":204,"instance":"a"}))
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let endpoint = Url::parse(&format!("http://{addr}/snapshot")).unwrap();
        let http = Client::new();
        assert!(probe(&http, &endpoint, "a").await.is_ok());
        assert!(probe(&http, &endpoint, "b").await.is_err());
        server.abort();
    }

    #[test]
    fn checks_snapshot_format_before_restoring() {
        let sample = b"SQLite format 3\0content";
        assert_eq!(unpack(&pack(sample).unwrap()).unwrap(), sample);
        assert!(unpack(b"<html>Sign in</html>").is_err());
        assert!(unpack(&pack(b"invalid").unwrap()).is_err());
    }
}

//! Shared limits for public job boards that publish descriptions separately.
use crate::model::{now, RawPost};
use crate::sources::{
    common::{brief, http::retry_after},
    Fetched,
};
use serde::de::DeserializeOwned;
use sqlx::SqlitePool;
use std::time::Duration;

pub enum Error {
    Pause(i64),
    Failed(String),
}

pub struct Client {
    http: reqwest::Client,
    pool: SqlitePool,
    source: &'static str,
    base: String,
}

impl Client {
    pub fn new(
        http: reqwest::Client,
        pool: SqlitePool,
        source: &'static str,
        base: String,
    ) -> Self {
        Self {
            http,
            pool,
            source,
            base,
        }
    }

    pub async fn paused(&self, out: &mut Fetched) -> anyhow::Result<bool> {
        out.retry_at = sqlx::query_scalar(
            "SELECT retry_at FROM source_cooldowns WHERE source=? AND retry_at>?",
        )
        .bind(self.source)
        .bind(now())
        .fetch_optional(&self.pool)
        .await?;
        if out.retry_at.is_some() {
            out.info("Waiting for retry after HTTP 429");
        }
        Ok(out.retry_at.is_some())
    }

    // A listing is discovered when its ID first appears, even when its
    // description is deferred, fails to load or arrives after a restart.
    pub async fn remember(&self, urns: &[String], at: i64) -> anyhow::Result<()> {
        if !urns.is_empty() {
            sqlx::query(
                "INSERT OR IGNORE INTO listing_discoveries(urn,discovered_at)
                        SELECT value, ? FROM json_each(?)",
            )
            .bind(at)
            .bind(serde_json::to_string(urns)?)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    pub async fn discovery(&self, post: &RawPost) -> anyhow::Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT discovered_at FROM listing_discoveries WHERE urn=?")
                .bind(post.urn())
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn report(&self, board: &str, error: Error, out: &mut Fetched) -> anyhow::Result<()> {
        match error {
            Error::Failed(reason) => out.fail(format!("{board} · {reason}")),
            Error::Pause(until) => {
                out.retry_at = Some(until);
                out.fail(format!("{board} · HTTP 429, source paused"));
                sqlx::query(
                    "INSERT OR REPLACE INTO source_cooldowns (source, retry_at) VALUES (?,?)",
                )
                .bind(self.source)
                .bind(until)
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn get<T: DeserializeOwned>(&self, path: String) -> Result<T, Error> {
        tokio::time::sleep(Duration::from_millis(450)).await;
        let mut r = self
            .http
            .get(format!("{}/{}", self.base.trim_end_matches('/'), path))
            .timeout(Duration::from_secs(12))
            .send()
            .await
            .map_err(|e| Error::Failed(brief(&e)))?;
        match r.status().as_u16() {
            200 => {}
            429 => {
                let now = crate::model::now();
                let resume = r
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|s| s.to_str().ok())
                    .and_then(|v| retry_after(v, now))
                    .unwrap_or(now + 1800)
                    .max(now + 900);
                return Err(Error::Pause(resume));
            }
            status => return Err(Error::Failed(format!("HTTP {status}"))),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = r.chunk().await.map_err(|e| Error::Failed(brief(&e)))? {
            if bytes.len() + chunk.len() > 6 * 1024 * 1024 {
                return Err(Error::Failed("Response exceeded 6 MiB".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| Error::Failed(format!("Invalid posting data ({e})")))
    }
}

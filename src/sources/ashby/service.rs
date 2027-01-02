use super::client::{Board, Client, Response};
use super::parse::{company_for, SOURCE};
use crate::model::{now, RawPost};
use crate::settings::Settings;
use crate::sources::common::{board::Row, companies};
use crate::sources::{Batches, Fetched, JobSource};
use reqwest::header::HeaderValue;
use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet};
use tokio::sync::Mutex;

pub struct Ashby {
    client: Client,
    pool: SqlitePool,
    etags: Mutex<HashMap<String, HeaderValue>>,
    lookback: i64,
}

impl Ashby {
    pub fn new(http: reqwest::Client, pool: SqlitePool, days: i64) -> Self {
        Self {
            client: Client::new(http),
            pool,
            etags: Mutex::default(),
            lookback: days * 86400,
        }
    }
}

/// A board is safe to cache only after every recent job has made it into
/// the persistent seen index. A failed insert must still be retried.
fn collect(
    slug: &str,
    board: Board,
    seen: &HashSet<String>,
    cutoff: i64,
    at: i64,
) -> (Fetched, bool) {
    let mut out = Fetched::default();
    let mut skipped = 0;
    let mut future = false;
    let company = company_for(slug);
    let mut ids = HashSet::new();
    for row in board.jobs {
        let Row::Valid(job) = row else {
            skipped += 1;
            continue;
        };
        if !job.is_listed {
            continue;
        }
        let (Some(id), Some(published)) = (job.id(slug), job.published()) else {
            skipped += 1;
            continue;
        };
        out.scanned += 1;
        if published > at {
            future = true;
            continue;
        }
        if published < cutoff || !ids.insert(id.clone()) {
            continue;
        }
        if seen.contains(&RawPost::key(SOURCE, &id)) {
            out.traces.push(crate::coverage::Trace::listed(
                SOURCE,
                &id,
                &company,
                &job.title,
                &job.job_url,
                at,
                Some(published),
            ));
            continue;
        }
        out.posts.push(job.into_post(&company, id, published));
    }
    if skipped > 0 {
        out.fail(format!("{company} · skipped {skipped} unreadable listings"));
    }
    if skipped == 0 || out.scanned > 0 {
        out.ok(format!(
            "{company} · {} listed, {} unseen in range",
            out.scanned,
            out.posts.len()
        ));
    }
    let cacheable = skipped == 0 && !future && out.posts.is_empty();
    (out, cacheable)
}

#[async_trait::async_trait]
impl JobSource for Ashby {
    fn name(&self) -> &str {
        SOURCE
    }

    fn is_enabled(&self, s: &Settings) -> bool {
        s.ashby_enabled
    }

    async fn fetch(&self, s: &Settings, batches: Batches) -> anyhow::Result<Fetched> {
        let mut out = Fetched::default();
        if !self.is_enabled(s) {
            return Ok(out);
        }
        let list = companies::load("ashby");
        let targets = companies::resolve(&list, &s.ashby_boards);
        out.info(list.note());
        if targets.is_empty() {
            return Ok(out);
        }
        let seen = crate::db::seen_keys(&self.pool, SOURCE).await?;
        let at = now();
        // All employers use one host. Keep one request in flight and stop
        // the entire source when it asks us to back off.
        for slug in targets {
            let tag = self.etags.lock().await.get(&slug).cloned();
            match self.client.board(&slug, tag).await {
                Ok(Response::Updated(board, etag)) => {
                    let (batch, cacheable) = collect(&slug, board, &seen, at - self.lookback, at);
                    {
                        let mut tags = self.etags.lock().await;
                        tags.remove(&slug);
                        if let Some(tag) = etag.filter(|_| cacheable) {
                            tags.insert(slug.clone(), tag);
                        }
                    }
                    batches.send(batch).await?;
                }
                Ok(Response::Unchanged) => out.ok(format!("{} · unchanged", company_for(&slug))),
                Ok(Response::Limited(until)) => {
                    out.retry_at = Some(until);
                    out.fail(format!("{slug} · HTTP 429, remaining boards paused"));
                    break;
                }
                Err(why) => out.fail(format!("{slug} · {why}")),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(rows: serde_json::Value) -> Board {
        serde_json::from_value(json!({"jobs":rows})).unwrap()
    }

    fn job() -> serde_json::Value {
        json!({
            "title":"Golang Backend Engineer", "isListed":true,
            "jobUrl":"https://jobs.ashbyhq.com/Example/job42?ref=board",
            "applyUrl":"javascript:invalid",
            "publishedAt":"2026-12-17T07:05:17.125+00:00",
            "address":{"postalAddress":{"addressLocality":"Berlin","addressCountry":"Germany"}},
            "secondaryLocations":[{"location":"Bangalore","address":{"addressCountry":"India"}}],
            "descriptionHtml":"<p>Build services in Go.</p><p>3+ years of experience</p>",
            "workplaceType":"Hybrid"
        })
    }

    #[test]
    fn retries_fresh_uncommitted_jobs_but_caches_settled_boards() {
        let t = 1797491117;
        let seen = HashSet::new();
        let (out, cacheable) = collect(
            "example",
            fixture(json!([job(), job()])),
            &seen,
            t - 10,
            t + 1,
        );
        assert!(!cacheable && out.checked);
        assert_eq!(out.posts.len(), 1);
        let post = &out.posts[0];
        assert_eq!(post.external_id, "example:job42");
        assert_eq!(post.posted_at, Some(t));
        assert_eq!(
            post.location.as_deref(),
            Some("Berlin, Germany / Bangalore, India")
        );
        assert!(post.body.contains("3+ years") && !post.body.contains("<p>"));
        assert!(
            matches!(&post.apply, crate::model::ApplyChannel::ExternalUrl(url) if *url == post.url)
        );
        let mut tracked = job();
        tracked["jobUrl"] = json!("https://jobs.ashbyhq.com/example/job42?ref=other");
        let (done, cacheable) = collect(
            "example",
            fixture(json!([tracked])),
            &HashSet::from([post.urn()]),
            t - 10,
            t + 1,
        );
        assert!(done.posts.is_empty() && cacheable);
    }

    #[test]
    fn ignores_private_stale_future_undated_and_malformed_listings() {
        let t = 1797491117;
        let scan =
            |jobs, cutoff, at| collect("example", fixture(jobs), &HashSet::new(), cutoff, at);
        let mut private = job();
        private["isListed"] = json!(false);
        let (empty, cacheable) = scan(json!([private]), t - 300, t);
        assert!(empty.checked && empty.posts.is_empty() && cacheable);
        let (old, cacheable) = scan(json!([job()]), t + 1, t + 100);
        assert!(old.posts.is_empty() && cacheable);
        let (future, cacheable) = scan(json!([job()]), t - 100, t - 1);
        assert!(future.posts.is_empty() && !cacheable);
        let mut invalid = job();
        invalid["publishedAt"] = json!("2026-12-17");
        let (broken, cacheable) = scan(json!([null, {}, invalid]), t - 100, t);
        assert!(!broken.checked && !cacheable && broken.posts.is_empty());
        assert!(broken.notes.iter().any(|n| !n.ok));
    }
}

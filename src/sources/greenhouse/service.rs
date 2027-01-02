//! Check board metadata first. Only fetch descriptions for unseen openings.
use super::client::{Client, Job};
use super::parse;
use crate::model::{now, RawPost};
use crate::settings::Settings;
use crate::sources::common::companies;
use crate::sources::{Fetched, JobSource};
use futures::{stream, StreamExt};
use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet};

pub struct Greenhouse {
    client: Client,
    pool: SqlitePool,
    lookback: i64,
}

fn wanted(j: &Job, board: &str, seen: &HashSet<String>, cutoff: i64) -> bool {
    !seen.contains(&RawPost::key(parse::SOURCE, &format!("{board}:{}", j.id)))
        && j.first_published.as_deref().is_none_or(|raw| {
            // An old but valid timestamp must never turn into an undated job
            // when it falls outside the generic plausibility check.
            chrono::DateTime::parse_from_rfc3339(raw)
                .ok()
                .map(|t| t.timestamp())
                .or_else(|| crate::timeparse::parse(raw))
                .is_some_and(|t| (cutoff..=now()).contains(&t))
        })
}

/// Detail and bulk responses can omit metadata present on the listing.
fn with_metadata(mut detail: Job, listing: Job) -> Job {
    detail.first_published = listing.first_published.or(detail.first_published);
    detail.company_name = listing.company_name.or(detail.company_name);
    detail.location = detail
        .location
        .filter(|l| !l.name.trim().is_empty())
        .or(listing.location);
    if detail.title.trim().is_empty() {
        detail.title = listing.title;
    }
    if !crate::sources::common::board::https_link(&detail.absolute_url) {
        detail.absolute_url = listing.absolute_url;
    }
    detail
}

impl Greenhouse {
    pub fn new(http: reqwest::Client, pool: SqlitePool, days: i64) -> Self {
        Self {
            client: Client::new(http),
            pool,
            lookback: days.max(1).saturating_mul(86400),
        }
    }

    async fn board(
        &self,
        board: &str,
        seen: &HashSet<String>,
        cutoff: i64,
    ) -> Result<Fetched, String> {
        let listings = self.client.jobs(board, false).await?;
        let scanned = listings.jobs.len();
        let mut result = Fetched {
            discovered_at: Some(now()),
            scanned,
            ..Default::default()
        };
        if listings.skipped > 0 {
            result.fail(format!(
                "{board} · skipped {} unreadable listings",
                listings.skipped
            ));
            if scanned == 0 {
                return Ok(result);
            }
        }
        let company = parse::company_for(board);
        let at = result.discovered_at.unwrap_or_else(now);
        for job in &listings.jobs {
            let posted = crate::timeparse::parse_opt(job.first_published.as_deref());
            if job.first_published.is_some() && !posted.is_some_and(|t| (cutoff..=at).contains(&t))
            {
                continue;
            }
            result.traces.push(crate::coverage::Trace::listed(
                parse::SOURCE,
                &format!("{board}:{}", job.id),
                job.company_name.as_deref().unwrap_or(&company),
                &job.title,
                &job.absolute_url,
                at,
                posted,
            ));
        }
        let mut pending: HashMap<_, _> = listings
            .jobs
            .into_iter()
            .filter(|j| wanted(j, board, seen, cutoff))
            .map(|j| (j.id, j))
            .collect();
        if pending.len() > 4 {
            // One bulk request instead of a burst of individual GETs.
            let bulk = match self.client.jobs(board, true).await {
                Ok(bulk) => bulk,
                Err(why) => {
                    result.fail(format!("{board}: descriptions unavailable · {why}"));
                    return Ok(result);
                }
            };
            for detail in bulk.jobs {
                if let Some(listing) = pending.remove(&detail.id) {
                    result.posts.push(parse::to_post(
                        board,
                        &company,
                        with_metadata(detail, listing),
                    ));
                }
            }
            if !pending.is_empty() {
                result.fail(format!(
                    "{board} · {} missing job details, will retry",
                    pending.len()
                ));
            }
        } else {
            let mut sorted: Vec<_> = pending.into_values().collect();
            sorted.sort_by_key(|j| {
                std::cmp::Reverse(crate::timeparse::parse_opt(j.first_published.as_deref()))
            });
            for job in sorted {
                match self.client.detail(board, job.id).await {
                    Ok(detail) if detail.id == job.id => {
                        result.posts.push(parse::to_post(
                            board,
                            &company,
                            with_metadata(detail, job),
                        ));
                    }
                    _ => result.fail(format!(
                        "{board}: could not read job {}, will retry",
                        job.id
                    )),
                }
            }
        }
        result.ok(format!(
            "{board}: {scanned} jobs, {} unseen",
            result.posts.len()
        ));
        Ok(result)
    }
}

#[async_trait::async_trait]
impl JobSource for Greenhouse {
    fn name(&self) -> &str {
        parse::SOURCE
    }
    fn is_enabled(&self, s: &Settings) -> bool {
        s.greenhouse_enabled
    }
    async fn fetch(
        &self,
        s: &Settings,
        batches: crate::sources::Batches,
    ) -> anyhow::Result<Fetched> {
        let mut out = Fetched::default();
        if !self.is_enabled(s) {
            return Ok(out);
        }
        let list = companies::load("greenhouse");
        out.info(list.note());
        let boards = companies::resolve(&list, &s.greenhouse_boards);
        let seen = crate::db::seen_keys(&self.pool, parse::SOURCE).await?;
        let cutoff = now() - self.lookback;
        // Bound concurrent downloads so large boards cannot exhaust a small host.
        let mut responses = stream::iter(boards)
            .map(|board| {
                let seen = &seen;
                async move {
                    let res = self.board(&board, seen, cutoff).await;
                    (board, res)
                }
            })
            .buffer_unordered(3);
        while let Some((board, result)) = responses.next().await {
            match result {
                Ok(r) => batches.send(r).await?,
                Err(why) => out.fail(format!("{board}: {why}")),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_unseen_recent_or_undated_jobs_need_detail() {
        let mut j: Job = serde_json::from_value(serde_json::json!({
            "id":9,"title":"Engineer","absolute_url":"https://example.org/9",
            "first_published":(now()-7200).to_string()
        }))
        .unwrap();
        let mut seen = HashSet::new();
        assert!(!wanted(&j, "a", &seen, now() - 3600));
        assert!(wanted(&j, "a", &seen, now() - 86400));
        seen.insert(RawPost::key("greenhouse", "a:9"));
        assert!(!wanted(&j, "a", &seen, now() - 86400));
        j.first_published = Some("2019-10-23T15:06:31-04:00".into());
        assert!(!wanted(&j, "b", &seen, now() - 86400));
        j.first_published = None;
        assert!(wanted(&j, "b", &seen, now() - 3600));
    }
}

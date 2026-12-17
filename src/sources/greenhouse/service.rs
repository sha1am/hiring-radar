//! Check board metadata first. Only fetch descriptions for unseen openings.
use super::client::{Client, Job};
use super::parse;
use crate::model::{now, RawPost};
use crate::settings::Settings;
use crate::sources::common::companies;
use crate::sources::{Fetched, JobSource};
use futures::{stream, StreamExt};
use sqlx::SqlitePool;
use std::collections::HashSet;

pub struct Greenhouse {
    client: Client,
    pool: SqlitePool,
    lookback: i64,
}

fn wanted(j: &Job, board: &str, seen: &HashSet<String>, cutoff: i64) -> bool {
    !seen.contains(&RawPost::key(parse::SOURCE, &format!("{board}:{}", j.id)))
        && crate::timeparse::parse_opt(j.first_published.as_deref()).is_none_or(|t| t >= cutoff)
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
        let jobs = self.client.jobs(board, false).await?;
        let scanned = jobs.len();
        let pending: Vec<_> = jobs
            .into_iter()
            .filter(|j| wanted(j, board, seen, cutoff))
            .collect();
        let mut result = Fetched {
            scanned,
            ..Default::default()
        };
        let company = parse::company_for(board);
        if pending.len() > 4 {
            // First crawl / busy board: one bulk call instead of a burst of GETs.
            let ids: HashSet<_> = pending.iter().map(|j| j.id).collect();
            result.posts.extend(
                self.client
                    .jobs(board, true)
                    .await?
                    .into_iter()
                    .filter(|j| ids.contains(&j.id))
                    .map(|j| parse::to_post(board, &company, j)),
            );
        } else {
            for job in pending {
                match self.client.detail(board, job.id).await {
                    Ok(mut detail) if detail.id == job.id => {
                        // The single-job endpoint may omit a board-level timestamp.
                        detail.first_published = job.first_published.or(detail.first_published);
                        detail.company_name = job.company_name.or(detail.company_name);
                        result.posts.push(parse::to_post(board, &company, detail));
                    }
                    // The next poll retries these IDs, since no seen record is written.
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
    async fn fetch(&self, s: &Settings) -> anyhow::Result<Fetched> {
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
                Ok(r) => {
                    out.scanned += r.scanned;
                    out.posts.extend(r.posts);
                    out.notes.extend(r.notes)
                }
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
        j.first_published = None;
        assert!(wanted(&j, "b", &seen, now() - 3600));
    }
}

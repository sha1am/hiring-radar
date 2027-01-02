//! Public employer listings in India. Only the detail response includes
//! qualifications, so a generic "Software Engineer" title needs a second read.
mod client;
pub(super) mod parse;

use crate::model::{now, RawPost};
use crate::settings::Settings;
use crate::sources::common::public::Client;
use crate::sources::{
    common::{board::Row, companies},
    Batches, Fetched, JobSource,
};
use client::PAGE_SIZE;
use parse::SOURCE;
use sqlx::SqlitePool;
use std::cmp::Reverse;

pub struct SmartRecruiters {
    client: Client,
    pool: SqlitePool,
    lookback: i64,
}

impl SmartRecruiters {
    pub fn new(http: reqwest::Client, pool: SqlitePool, days: i64) -> Self {
        Self {
            client: Client::new(
                http,
                pool.clone(),
                SOURCE,
                std::env::var("RADAR_SMARTRECRUITERS_BASE")
                    .unwrap_or_else(|_| "https://api.smartrecruiters.com/v1/companies".into()),
            ),
            pool,
            lookback: days * 86400,
        }
    }
}

#[async_trait::async_trait]
impl JobSource for SmartRecruiters {
    fn name(&self) -> &str {
        SOURCE
    }
    fn is_enabled(&self, s: &Settings) -> bool {
        s.smartrecruiters_active()
    }

    async fn fetch(&self, s: &Settings, batches: Batches) -> anyhow::Result<Fetched> {
        let mut out = Fetched::default();
        if !self.is_enabled(s) {
            return Ok(out);
        }
        let list = companies::load(SOURCE);
        let targets = companies::resolve(&list, &s.smartrecruiters_boards);
        out.info(list.note());
        if targets.is_empty() {
            return Ok(out);
        }

        if self.client.paused(&mut out).await? {
            return Ok(out);
        }
        let mut known = crate::db::seen_keys(&self.pool, SOURCE).await?;
        let mut queue = Vec::new();
        // Collect metadata first, then prioritize fresh openings across employers.
        // Cap pages and descriptions even if a feed repeats a page indefinitely.
        for board in targets {
            let mut jobs = Vec::new();
            let mut scanned = 0;
            let mut skipped = 0;
            for page in 0..3 {
                let offset = page * PAGE_SIZE;
                let data = match self.client.smart_page(&board, offset).await {
                    Ok(data) => data,
                    Err(e) => {
                        self.client.report(&board, e, &mut out).await?;
                        if out.retry_at.is_some() {
                            return Ok(out);
                        }
                        break;
                    }
                };
                let at = now();
                let total = data.content.len();
                let mut recent = false;
                let mut valid = 0;
                let mut first_seen = Vec::new();
                for row in data.content {
                    let Row::Valid(job) = row else {
                        skipped += 1;
                        continue;
                    };
                    let Some(date) = job.published(&board) else {
                        skipped += 1;
                        continue;
                    };
                    valid += 1;
                    if !(at - self.lookback..=at).contains(&date) {
                        continue;
                    }
                    recent = true;
                    let urn = RawPost::key(SOURCE, &job.key());
                    out.traces.push(crate::coverage::Trace::listed(
                        SOURCE,
                        &job.key(),
                        &board,
                        &job.name,
                        "",
                        at,
                        Some(date),
                    ));
                    if !known.insert(urn.clone()) {
                        continue;
                    }
                    let title = job.name.replace('_', " ");
                    let tags = crate::tags::extract(&title.to_lowercase());
                    let priority = s.search.matches_language(&tags)
                        || crate::enrich::engineering_title(&title);
                    first_seen.push(urn);
                    jobs.push((
                        crate::enrich::sde2_title(&title),
                        priority,
                        date,
                        board.clone(),
                        job.id,
                    ));
                }
                self.client.remember(&first_seen, at).await?;
                scanned += total;
                out.scanned += total;
                if valid == 0 && total > 0 {
                    break;
                }
                out.checked = true;
                if total < PAGE_SIZE || offset + total >= data.total_found || !recent {
                    break;
                }
                if page == 2 {
                    out.info(format!("{board} · India page limit reached"));
                }
            }
            if skipped > 0 {
                out.fail(format!("{board} · skipped {skipped} invalid listings"));
            }
            // Deferred and failed descriptions stay unseen for the next poll.
            jobs.sort_by_key(|job| Reverse((job.0, job.1, job.2)));
            out.info(format!(
                "{board} · {scanned} India listings, {} new in range, {} queued",
                jobs.len(),
                jobs.len().min(12)
            ));
            queue.extend(jobs.into_iter().take(12));
        }
        queue.sort_by_key(|job| Reverse((job.0, job.1, job.2)));
        for (_, _, _, board, id) in queue {
            match self.client.smart_detail(&board, &id).await {
                Ok(detail) => {
                    let at = now();
                    if let Some(post) = detail.into_post(&board, &id, at - self.lookback, at) {
                        let discovered_at = self.client.discovery(&post).await?;
                        out.scanned -= 1; // The sent post counts toward the same scan.
                        batches
                            .send(Fetched {
                                posts: vec![post],
                                discovered_at: Some(discovered_at),
                                ..Default::default()
                            })
                            .await?;
                    } else {
                        out.info(format!(
                            "{board} · skipped inactive or invalid posting {id}"
                        ));
                    }
                }
                Err(e) => {
                    self.client.report(&board, e, &mut out).await?;
                    if out.retry_at.is_some() {
                        break;
                    }
                }
            }
        }
        Ok(out)
    }
}

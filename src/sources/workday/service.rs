//! The Workday crawl strategy.

use super::client::{Client, Posting, PAGE_SIZE};
use super::parse;
use super::target::{self, Target};
use crate::model::RawPost;
use crate::settings::Settings;
use crate::sources::common::companies;
use crate::sources::{Fetched, JobSource};
use futures::{stream, StreamExt};
use sqlx::SqlitePool;
use std::collections::HashSet;

/// Pages per tenant per crawl. 10 pages is 200 openings, which covers all but
/// the largest employers; the cap exists so one company with four thousand
/// listings cannot eat an entire cycle.
const MAX_PAGES: usize = 10;

/// Pause between pages of the same tenant. Workday is public and won't ban you,
/// but it is somebody's careers site, not a load target.
const PAGE_DELAY_MS: u64 = 250;

/// Limit the request cost of filling in descriptions for new jobs.
const DETAIL_BUDGET: usize = 8;

pub struct Workday {
    client: Client,
    pool: SqlitePool,
}

impl Workday {
    pub fn new(http: reqwest::Client, pool: SqlitePool) -> Self {
        Self {
            client: Client::new(http),
            pool,
        }
    }
}

#[async_trait::async_trait]
impl JobSource for Workday {
    fn name(&self) -> &str {
        parse::SOURCE
    }

    fn is_enabled(&self, s: &Settings) -> bool {
        s.workday_enabled
    }

    async fn fetch(
        &self,
        s: &Settings,
        batches: crate::sources::Batches,
    ) -> anyhow::Result<Fetched> {
        let mut out = Fetched::default();
        if !s.workday_enabled {
            return Ok(out);
        }

        let list = companies::load("workday");
        out.info(list.note());
        let entries = companies::resolve(&list, &s.workday_sites);
        if entries.is_empty() {
            out.info(format!(
                "nothing to crawl — add careers URLs to {}",
                list.path.display()
            ));
            return Ok(out);
        }

        let now = crate::model::now();

        let seen = crate::db::seen_keys(&self.pool, parse::SOURCE).await?;
        // Parallelize across companies. Keep requests within a site sequential.
        let mut responses = stream::iter(entries)
            .map(|entry| {
                let seen = &seen;
                async move {
                    let mut batch = Fetched::default();
                    match target::parse(&entry) {
                        Ok(t) => self.crawl_target(&t, s, now, seen, &mut batch).await,
                        Err(why) => batch.fail(format!("{entry}: {why}")),
                    }
                    batch
                }
            })
            .buffer_unordered(4);
        while let Some(batch) = responses.next().await {
            batches.send(batch).await?;
        }

        Ok(out)
    }
}

impl Workday {
    async fn crawl_target(
        &self,
        t: &Target,
        settings: &Settings,
        now: i64,
        seen: &HashSet<String>,
        out: &mut Fetched,
    ) {
        let days = settings.workday_lookback_days.max(1);
        let cutoff = now - days * 86_400;
        let company = parse::company_for(t);
        let mut pending = Vec::new();
        let mut ids = HashSet::new();
        let mut pages = 0;
        let mut truncated = false;

        for page in 0..MAX_PAGES {
            if page > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(PAGE_DELAY_MS)).await;
            }
            let batch = match self.client.page(t, page * PAGE_SIZE).await {
                Ok(p) => p,
                Err(why) => {
                    tracing::warn!(target = %t.label(), why, page = page + 1, scanned = out.scanned, "Workday scan incomplete");
                    out.fail(format!(
                        "{} · page {} · {why}. Scanned {} listings before the interruption.",
                        t.label(),
                        page + 1,
                        out.scanned
                    ));
                    break;
                }
            };
            pages += 1;
            out.scanned += batch.job_postings.len();
            let short = batch.job_postings.len() < PAGE_SIZE;
            for p in batch.job_postings {
                let Some(path) = p
                    .external_path
                    .as_ref()
                    .filter(|path| !path.trim().is_empty())
                else {
                    continue;
                };
                if p.title
                    .as_deref()
                    .is_none_or(|title| title.trim().is_empty())
                {
                    continue;
                }
                let when = p
                    .posted_on
                    .as_deref()
                    .and_then(|d| parse::posted_at(d, now));
                if when.is_some_and(|time| time < cutoff) {
                    continue;
                }
                let req = p
                    .bullet_fields
                    .first()
                    .filter(|id| !id.is_empty())
                    .unwrap_or(path);
                let key = RawPost::key(parse::SOURCE, &format!("{}:{req}", t.tenant));
                if !seen.contains(&key) && ids.insert(key) {
                    pending.push((p, when));
                }
            }
            // The reported total can collapse to zero on page two.
            if short {
                break;
            }
            truncated = pages == MAX_PAGES;
        }

        // Spend the limited detail requests on relevant jobs across all pages.
        // Keep the other cards too. After a page failure don't hit the same
        // host again for descriptions in this cycle.
        pending.sort_by_cached_key(|(p, when)| {
            std::cmp::Reverse((detail_priority(p, settings), *when))
        });
        let mut budget = if out.notes.is_empty() {
            DETAIL_BUDGET
        } else {
            0
        };
        for (p, _) in pending {
            let mut detail = None;
            if budget > 0 {
                budget -= 1;
                let path = p.external_path.as_deref().expect("validated above");
                match self.client.detail(t, path).await {
                    Ok(d) => detail = Some(d),
                    Err(error) => {
                        if error.status() == Some(reqwest::StatusCode::TOO_MANY_REQUESTS) {
                            budget = 0;
                            out.fail(format!(
                                "{} · HTTP 429 on descriptions. Showing available listings.",
                                t.label()
                            ));
                        }
                        tracing::debug!(target = %t.label(), %error, "workday detail failed");
                    }
                }
            }
            if let Some(post) = parse::to_post(t, &company, p, detail, now) {
                if post.posted_at.is_none_or(|time| time >= cutoff) {
                    out.posts.push(post);
                }
            }
        }
        if out.notes.is_empty() {
            out.ok(format!(
                "{}: {} unseen in last {days}d of {} listed ({pages} page{}{})",
                t.label(),
                out.posts.len(),
                out.scanned,
                if pages == 1 { "" } else { "s" },
                if truncated { ", page limit hit" } else { "" },
            ));
        }
    }
}

fn detail_priority(p: &Posting, settings: &Settings) -> (bool, bool, bool, bool, bool) {
    let title = p.title.as_deref().unwrap_or_default().to_lowercase();
    let target = settings
        .titles
        .iter()
        .any(|wanted| crate::text::contains_word(&title, &wanted.to_lowercase()));
    let location = p
        .locations_text
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let place = crate::geo::lookup(&location);
    let nearby = settings.location_policy != "off"
        && ((settings.remote_ok && crate::geo::is_remote(&location))
            || settings.locations.iter().any(|wanted| {
                place
                    .zip(crate::geo::canonical(wanted))
                    .is_some_and(|(a, b)| crate::geo::satisfies(a, b))
                    || crate::text::contains_word(&location, &wanted.to_lowercase())
            }));
    let country = settings
        .search
        .in_country(p.locations_text.as_deref().unwrap_or_default());
    let languages = crate::tags::extract(&title);
    let language = settings
        .search
        .languages
        .iter()
        .any(|l| languages.contains(l));
    (
        country,
        language,
        target,
        nearby,
        crate::enrich::engineering_title(&title),
    )
}

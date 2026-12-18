//! The Workday crawl strategy.

use super::client::{Client, Posting, PAGE_SIZE};
use super::parse;
use super::target::{self, Target};
use crate::db::DetailHistory;
use crate::model::RawPost;
use crate::settings::Settings;
use crate::sources::common::companies;
use crate::sources::{Fetched, JobSource};
use futures::{stream, StreamExt};
use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet};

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

        let seen = crate::db::workday_history(&self.pool).await?;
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
        seen: &HashMap<String, DetailHistory>,
        out: &mut Fetched,
    ) {
        let days = settings.workday_lookback_days.max(1);
        let cutoff = now.saturating_sub(days.saturating_mul(86_400));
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
                let Some(id) = parse::external_id(t, &p) else {
                    continue;
                };
                let key = RawPost::key(parse::SOURCE, &id);
                let history = seen.get(&key).copied();
                if history.is_some_and(|h| h.complete)
                    || seen.contains_key(&t.public_url(path))
                    || !ids.insert(key.clone())
                {
                    continue;
                }
                let (country, language, target, nearby, engineering) =
                    detail_priority(&p, settings);
                let relevant =
                    target || language || engineering || history.is_some_and(|h| h.stored);
                if history.is_some() && !relevant {
                    continue;
                }
                let multiple = p
                    .locations_text
                    .as_deref()
                    .is_some_and(|l| l.to_ascii_lowercase().ends_with(" locations"));
                let rank = (
                    country,
                    relevant,
                    multiple,
                    history.is_none(),
                    language,
                    target,
                    nearby,
                    std::cmp::Reverse(history.map_or(0, |h| h.failures)),
                    when,
                );
                pending.push((rank, key, p, history));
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
        pending.sort_by_key(|(rank, ..)| std::cmp::Reverse(*rank));
        let mut budget = if out.notes.is_empty() {
            DETAIL_BUDGET
        } else {
            0
        };
        for (rank, key, p, history) in pending {
            let mut attempted = budget > 0 && rank.1;
            if !attempted && history.is_some() {
                continue;
            }
            let mut detail = None;
            if attempted {
                budget -= 1;
                let path = p.external_path.as_deref().expect("validated above");
                match self.client.detail(t, path).await {
                    Ok(d) => {
                        // Deduplicate older snapshots keyed by the detail ID.
                        if history.is_none()
                            && d.job_req_id.as_deref().is_some_and(|id| {
                                let legacy =
                                    RawPost::key(parse::SOURCE, &format!("{}:{id}", t.tenant));
                                legacy != key && seen.contains_key(&legacy)
                            })
                        {
                            continue;
                        }
                        detail = Some(d);
                    }
                    Err(error) => {
                        if let Some(status) =
                            error.status().filter(|s| matches!(s.as_u16(), 403 | 429))
                        {
                            budget = 0;
                            attempted = false;
                            out.fail(format!(
                                "{} · HTTP {} on descriptions. Showing available listings.",
                                t.label(),
                                status
                            ));
                        }
                        tracing::debug!(target = %t.label(), %error, "workday detail failed");
                    }
                }
            }
            let Some(mut post) = parse::to_post(t, &company, p, detail, now) else {
                continue;
            };
            if post.posted_at.is_some_and(|time| time < cutoff) {
                if history.is_some() {
                    out.detail_failures.push(key);
                }
                continue;
            }
            if post.body.trim().is_empty() {
                if attempted {
                    out.detail_failures.push(key);
                }
                if history.is_some() {
                    continue;
                }
            } else if let Some(h) = history {
                // Relative "today" rolls forward on every retry.
                post.posted_at = post.posted_at.map(|date| date.min(h.first_seen));
                out.repairs.insert(key, h);
            }
            out.posts.push(post);
        }
        if out.notes.is_empty() {
            out.ok(format!(
                "{}: {} new, {} descriptions recovered in last {days}d of {} listed ({pages} page{}{})",
                t.label(),
                out.posts.len()-out.repairs.len(),
                out.repairs.len(),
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

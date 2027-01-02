//! The Workday crawl strategy.

use super::client::{Client, FetchError, Posting, PAGE_SIZE};
use super::parse;
use super::scope::Scope;
use super::target::{self, Target};
use crate::db::DetailHistory;
use crate::model::RawPost;
use crate::settings::Settings;
use crate::sources::common::board::Row;
use crate::sources::common::companies;
use crate::sources::{Fetched, JobSource};
use futures::{stream, StreamExt};
use sqlx::SqlitePool;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};

/// One discovery page and up to nine additional pages per employer.
const MAX_PAGES: usize = 10;

/// Limit the request cost of filling in descriptions for new jobs.
const DETAIL_BUDGET: usize = 8;

pub struct Workday {
    client: Client,
    pool: SqlitePool,
    full_interval: i64,
    next_full: AtomicI64,
}

impl Workday {
    pub fn new(http: reqwest::Client, pool: SqlitePool, interval: u64) -> Self {
        Self {
            client: Client::new(http),
            full_interval: interval.min(i64::MAX as u64) as i64,
            next_full: AtomicI64::new(0),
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
        let full = now >= self.next_full.load(Ordering::Relaxed);
        let page_limit = if full { MAX_PAGES } else { 3 };
        if !full {
            out.info("Checking recent Workday listings between full scans");
        }

        let years = if s.search.experience == crate::search::Experience::All {
            None
        } else {
            crate::ats::Profile::from_resume(&s.resume, s.years_experience).years
        };
        let seen = crate::db::workday_history(&self.pool).await?;
        let cooldowns = sqlx::query_as::<_, (String, i64)>(
            "SELECT tenant, retry_at FROM workday_cooldowns WHERE retry_at>?",
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect::<HashMap<_, _>>();
        // Parallelize across companies. Keep requests within a site sequential.
        let mut responses = stream::iter(entries)
            .map(|entry| {
                let seen = &seen;
                let cooldowns = &cooldowns;
                async move {
                    let mut batch = Fetched::default();
                    match target::parse(&entry) {
                        Ok(t) if cooldowns.contains_key(&t.tenant) => {
                            batch.fail(format!(
                                "{} · HTTP 429 cooldown, retry after {}",
                                t.label(),
                                retry_time(cooldowns[&t.tenant])
                            ));
                        }
                        Ok(t) => {
                            self.crawl_target(&t, s, page_limit, years, seen, &mut batch)
                                .await
                        }
                        Err(why) => batch.fail(format!("{entry}: {why}")),
                    }
                    batch
                }
            })
            .buffer_unordered(4);
        while let Some(batch) = responses.next().await {
            batches.send(batch).await?;
        }
        if full {
            self.next_full.store(
                crate::model::now().saturating_add(self.full_interval),
                Ordering::Relaxed,
            );
        }

        Ok(out)
    }
}

fn retry_time(until: i64) -> String {
    chrono::DateTime::from_timestamp(until, 0)
        .map(|v| v.format("%b %d %H:%M UTC").to_string())
        .unwrap_or_else(|| "server cooldown".into())
}

impl Workday {
    async fn pause(&self, t: &Target, until: i64, out: &mut Fetched) {
        out.fail(format!(
            "{} · HTTP 429, retry after {}",
            t.label(),
            retry_time(until)
        ));
        if let Err(e) = sqlx::query(
            "INSERT INTO workday_cooldowns (tenant,retry_at) VALUES (?,?)
            ON CONFLICT(tenant) DO UPDATE SET retry_at=max(retry_at,excluded.retry_at)",
        )
        .bind(&t.tenant)
        .bind(until)
        .execute(&self.pool)
        .await
        {
            tracing::warn!(%e, "could not save Workday cooldown");
        }
    }

    async fn crawl_target(
        &self,
        t: &Target,
        settings: &Settings,
        page_limit: usize,
        years: Option<f64>,
        seen: &HashMap<String, DetailHistory>,
        out: &mut Fetched,
    ) {
        let now = crate::model::now();
        let days = settings.workday_lookback_days.max(1);
        let cutoff = now.saturating_sub(days.saturating_mul(86_400));
        let company = parse::company_for(t);
        let mut pending = Vec::new();
        let mut ids = HashSet::new();
        let mut pages = 0;
        let mut truncated = false;

        let mut scope = None;
        let mut offset = 0;
        let mut interrupted = false;
        let mut rejected = false;
        let mut skipped = 0;
        for page in 0..page_limit {
            let response = self.client.page(t, offset, scope.as_ref()).await;
            // An empty or unsupported initial filter must not discard the
            // remaining global pages. Never try a fallback after a block.
            if scope.is_some()
                && offset == 0
                && (matches!(&response, Err(FetchError::RejectedFacet))
                    || matches!(&response, Ok(p) if p.job_postings.is_empty()))
            {
                rejected = true;
                scope = None;
                offset = PAGE_SIZE;
                continue;
            }
            let batch = match response {
                Ok(p) => p,
                Err(why) => {
                    interrupted = true;
                    if let FetchError::Limited(until) = why {
                        self.pause(t, until, out).await;
                    } else {
                        tracing::warn!(target = %t.label(), %why, page = page + 1, scanned = out.scanned, "Workday scan incomplete");
                        out.fail(format!(
                            "{} · page {} · {why}. Scanned {} listings before the interruption.",
                            t.label(),
                            page + 1,
                            out.scanned
                        ));
                    }
                    break;
                }
            };
            pages += 1;
            let listed_at = crate::model::now();
            out.scanned += batch.job_postings.len();
            let short = batch.job_postings.len() < PAGE_SIZE;
            let focused = scope.is_some();
            if page == 0
                && !short
                && (batch.total <= 0 || batch.total > (page_limit * PAGE_SIZE) as i64)
            {
                scope = Scope::discover(&batch.facets, &settings.search.countries);
            }
            for row in batch.job_postings {
                let Row::Valid(p) = row else {
                    skipped += 1;
                    continue;
                };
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
                out.traces.push(crate::coverage::Trace::listed(
                    parse::SOURCE,
                    &id,
                    &company,
                    p.title.as_deref().unwrap_or_default(),
                    &t.public_url(path),
                    listed_at,
                    when.map(|t| t.div_euclid(86400) * 86400),
                ));
                let history = seen.get(&key).copied();
                if history.is_some_and(|h| h.complete) || seen.contains_key(&t.public_url(path)) {
                    continue;
                }
                let rank = detail_priority(&p, settings, focused, history, when, years);
                if history.is_some() && !rank.eligible {
                    continue;
                }
                if history.is_none() {
                    out.listed_at.entry(key.clone()).or_insert(listed_at);
                }
                pending.push((rank, key, p, history));
            }
            // The reported total can collapse to zero on page two.
            if short {
                break;
            }
            // The filtered query has its own page zero. The discovery
            // page may overlap and is deduplicated before detail requests.
            offset = if page == 0 && scope.is_some() {
                0
            } else {
                offset + PAGE_SIZE
            };
            truncated = page + 1 == page_limit;
        }

        // Spend the limited detail requests on relevant jobs across all pages.
        // Keep the other cards too. After a page failure don't hit the same
        // host again for descriptions in this cycle.
        pending.sort_by_key(|(rank, ..)| Reverse(*rank));
        let mut budget = if interrupted { 0 } else { DETAIL_BUDGET };
        let mut requested = 0;
        for (rank, key, p, history) in pending {
            if !ids.insert(key.clone()) {
                continue;
            }
            let mut attempted = budget > 0 && rank.eligible;
            if !attempted && history.is_some() {
                continue;
            }
            let mut detail = None;
            if attempted {
                budget -= 1;
                requested += 1;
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
                        if matches!(error, FetchError::Limited(_) | FetchError::Forbidden) {
                            budget = 0;
                            attempted = false;
                            if let FetchError::Limited(until) = error {
                                self.pause(t, until, out).await;
                            } else {
                                out.fail(format!(
                                    "{} · HTTP 403 on descriptions. Showing available listings.",
                                    t.label()
                                ));
                            }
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
        if skipped > 0 {
            out.fail(format!(
                "{} · skipped {skipped} unreadable listings",
                t.label()
            ));
        }
        if pages > 0 && skipped < out.scanned.max(1) {
            let mode = if scope.is_some() {
                format!("{} targeted", settings.search.countries.join("/"))
            } else if rejected {
                "global fallback".into()
            } else {
                "global".into()
            };
            out.ok(format!(
                "{} · {mode} · {} new, {} descriptions recovered, {requested} requested · {} listings over {pages} pages{}",
                t.label(), out.posts.len()-out.repairs.len(), out.repairs.len(), out.scanned,
                if truncated { ", page limit hit" } else { "" },
            ));
        }
    }
}

// The order here determines which descriptions get the eight available
// requests. An explicit mismatch still gets a card, but does not displace
// a plausible job whose programming languages only appear in the body.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct DetailPriority {
    eligible: bool,
    in_country: bool,
    plausible_years: bool,
    explicit_language: bool,
    sde2: bool,
    meets_years: bool,
    unseen: bool,
    target_role: bool,
    software: bool,
    multiple: bool,
    nearby: bool,
    failures: Reverse<i64>,
    posted: Option<i64>,
}

fn detail_priority(
    p: &Posting,
    settings: &Settings,
    focused: bool,
    history: Option<DetailHistory>,
    posted: Option<i64>,
    years: Option<f64>,
) -> DetailPriority {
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
    let countries = crate::geo::country_codes(p.locations_text.as_deref().unwrap_or_default());
    let multiple = location.ends_with(" locations");
    // A filtered multi-office card deserves a description, but the actual
    // locations must still pass the usual country filter before display.
    let in_country = (focused && multiple)
        || settings
            .search
            .countries
            .iter()
            .any(|c| countries.contains(&c.as_str()));
    let eligible_location =
        settings.search.countries.is_empty() || in_country || multiple || countries.is_empty();
    let languages = crate::tags::extract(&title);
    let explicit_language = settings.search.matches_language(&languages);
    let software = [
        "software",
        "firmware",
        "embedded",
        "backend",
        "developer",
        "sde",
        "member of technical staff",
        "systems programmer",
        "platform",
        "devops",
        "sre",
    ]
    .iter()
    .any(|term| crate::text::contains_word(&title, term));
    let eligible = eligible_location
        && (target
            || explicit_language
            || software
            || crate::enrich::engineering_title(&title)
            || history.is_some_and(|h| h.stored));
    let (lo, hi) = crate::enrich::years(&title);
    let plausible_years =
        years.is_none_or(|y| crate::search::ExperienceBand::around(y).overlaps(lo, hi));
    let meets_years = (target || software || explicit_language)
        && years
            .is_some_and(|y| lo.is_some_and(|v| v as f64 <= y) && hi.is_none_or(|v| v as f64 >= y));
    DetailPriority {
        eligible,
        in_country,
        plausible_years,
        explicit_language,
        sde2: crate::enrich::sde2_title(&title),
        meets_years,
        unseen: history.is_none(),
        target_role: target,
        software,
        multiple,
        nearby,
        failures: Reverse(history.map_or(0, |h| h.failures)),
        posted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_budget_prioritizes_recoverable_profile_matches() {
        let mut s: Settings = serde_json::from_str("{}").unwrap();
        s.search = crate::search::Search::india();
        let rank = |title: &str, location: &str, focused| {
            let p: Posting = serde_json::from_value(serde_json::json!({
                "title":title,"locationsText":location
            }))
            .unwrap();
            detail_priority(&p, &s, focused, None, None, Some(3.5))
        };
        let target = rank("Software Engineer", "Pune", false);
        assert!(rank("SDE-2", "Pune", false) > target);
        assert!(rank("Software Engineer 2-4 years", "Pune", false) > target);
        assert!(rank("C++ Software Engineer, 4-6 years", "Pune", false) > target);
        assert!(rank("Golang Engineer, 5+ years", "Pune", false).plausible_years);
        assert!(!rank("Golang Engineer, 6+ years", "Pune", false).plausible_years);
        assert!(target > rank("C++ Software Engineer, 7-9 years", "Pune", false));
        assert!(target > rank("Manufacturing Engineer", "Pune", false));
        assert!(rank("Rust Engineer, 2-4 years", "3 Locations", true) > target);
        assert!(!rank("Golang Engineer", "London, UK", false).eligible);
        assert!(rank("Member of Technical Staff", "Bangalore", true).eligible);
    }
}

//! Oracle Careers, public India search and external requisitions only.
pub(super) mod parse;

use crate::model::{now, RawPost};
use crate::settings::Settings;
use crate::sources::{
    common::{board::Row, public::Client},
    Batches, Fetched, JobSource,
};
use parse::{Detail, Search, SOURCE};
use sqlx::SqlitePool;
use std::cmp::Reverse;

pub struct Oracle {
    client: Client,
    pool: SqlitePool,
    lookback: i64,
}

impl Oracle {
    pub fn new(http: reqwest::Client, pool: SqlitePool, days: i64) -> Self {
        let base = std::env::var("RADAR_ORACLE_BASE").unwrap_or_else(|_| {
            "https://eeho.fa.us2.oraclecloud.com/hcmRestApi/resources/latest".into()
        });
        Self {
            client: Client::new(http, pool.clone(), SOURCE, base),
            pool,
            lookback: days * 86400,
        }
    }
}

#[async_trait::async_trait]
impl JobSource for Oracle {
    fn name(&self) -> &str {
        SOURCE
    }
    fn is_enabled(&self, s: &Settings) -> bool {
        s.oracle_active()
    }

    async fn fetch(&self, s: &Settings, batches: Batches) -> anyhow::Result<Fetched> {
        let mut out = Fetched::default();
        if !self.is_enabled(s) || self.client.paused(&mut out).await? {
            return Ok(out);
        }
        let mut known = crate::db::seen_keys(&self.pool, SOURCE).await?;
        let mut queue = Vec::new();
        let mut skipped = 0;
        for offset in [0, 100, 200] {
            // Site and India geography identifiers from the public careers site.
            let path = format!(
                "recruitingCEJobRequisitions?onlyData=true&expand=requisitionList.otherWorkLocations\
                 &finder=findReqs;siteNumber=CX_45001,locationId=300000000106947,\
                 limit=100,offset={offset},sortBy=POSTING_DATES_DESC"
            );
            let page = match self.client.get::<Search>(path).await {
                Ok(data) => match data.items.into_iter().next() {
                    Some(page) => page,
                    None => {
                        out.fail("Oracle India · missing search result");
                        break;
                    }
                },
                Err(e) => {
                    self.client.report("Oracle India", e, &mut out).await?;
                    if out.retry_at.is_some() {
                        return Ok(out);
                    }
                    break;
                }
            };
            let at = now();
            let size = page.listings.len();
            let mut older = false;
            let mut valid = 0;
            let mut pending = Vec::new();
            for row in page.listings {
                let Row::Valid(job) = row else {
                    skipped += 1;
                    continue;
                };
                let Some(day) = job.day() else {
                    skipped += 1;
                    continue;
                };
                valid += 1;
                // Include the boundary day. Filter precisely after fetching the timestamp.
                if day + 86400 < at - self.lookback {
                    older = true;
                    continue;
                }
                let urn = RawPost::key(SOURCE, &job.id);
                out.traces.push(crate::coverage::Trace::listed(
                    SOURCE,
                    &job.id,
                    "Oracle",
                    &job.title,
                    &format!(
                        "https://careers.oracle.com/en/sites/jobsearch/job/{}",
                        job.id
                    ),
                    at,
                    Some(day),
                ));
                if day > at + 86400 || !known.insert(urn.clone()) {
                    continue;
                }
                let priority = crate::enrich::engineering_title(&job.title);
                pending.push(urn);
                queue.push((day, crate::enrich::sde2_title(&job.title), priority, job.id));
            }
            self.client.remember(&pending, at).await?;
            out.scanned += size;
            if valid == 0 && size > 0 {
                break;
            }
            out.checked = true;
            if older || size < 100 || offset + size >= page.total {
                break;
            }
            if offset == 200 {
                out.info("Oracle India · page limit reached");
            }
        }
        if skipped > 0 {
            out.fail(format!(
                "Oracle India · skipped {skipped} invalid or out-of-region listings"
            ));
        }
        queue.sort_by_key(|job| Reverse((job.0, job.1, job.2)));
        out.info(format!(
            "Oracle India · {} new in range, {} queued",
            queue.len(),
            queue.len().min(32)
        ));
        for (_, _, _, id) in queue.into_iter().take(32) {
            let path = format!("recruitingCEJobRequisitionDetails/{id}?onlyData=true");
            match self.client.get::<Detail>(path).await {
                Ok(detail) => {
                    let at = now();
                    if let Some(post) = detail.into_post(&id, at, at - self.lookback) {
                        let discovered_at = self.client.discovery(&post).await?;
                        out.scanned -= 1;
                        batches
                            .send(Fetched {
                                posts: vec![post],
                                discovered_at: Some(discovered_at),
                                ..Default::default()
                            })
                            .await?;
                    } else {
                        out.info(format!(
                            "Oracle India · skipped closed, stale or invalid listing {id}"
                        ));
                    }
                }
                Err(e) => {
                    self.client.report("Oracle India", e, &mut out).await?;
                    if out.retry_at.is_some() {
                        break;
                    }
                }
            }
        }
        Ok(out)
    }
}

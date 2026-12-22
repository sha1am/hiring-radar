//! The Workday CXS API, and the two undocumented traps in it.

use super::scope::Scope;
use super::target::Target;
use crate::sources::common::board::Row;
use crate::sources::common::{brief, status_hint};
use serde::Deserialize;
use tokio::time::{Duration, Instant};

/// Postings per request.
///
/// **Do not raise this.** The API documents no limit and silently caps it at 20:
/// ask for 50 and you get either an HTTP 400 or, worse, a 200 with zero rows,
/// which reads exactly like a company with no openings. Paging is the only way
/// to go deeper.
pub const PAGE_SIZE: usize = 20;

/// Several Workday tenants 403 a request without a browser-shaped User-Agent.
const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) \
     AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobsPage {
    #[serde(default)]
    pub job_postings: Vec<Row<Posting>>,
    #[serde(default)]
    pub facets: serde_json::Value,
    // Only the discovery response reliably supplies this hint. Never stop
    // pagination based on the total returned by a later page.
    #[serde(default)]
    pub total: i64,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Posting {
    /// Optional, despite being the one field you would bet on.
    ///
    /// Cisco and Guidewire both return postings with no `title` at all, and as
    /// a required field that failed the whole page — "missing field `title` at
    /// line 1 column 943" killed every one of the other nineteen jobs on it.
    /// One malformed row should cost one row.
    #[serde(default)]
    pub title: Option<String>,
    /// Also optional, and for the same reason: a posting with no path is one we
    /// could never link to, so it is dropped rather than fatal.
    #[serde(default)]
    pub external_path: Option<String>,
    #[serde(default)]
    pub locations_text: Option<String>,
    /// A localised display string — "Posted Today", "Posted 30+ Days Ago". Not
    /// a date, and not parseable as one.
    #[serde(default)]
    pub posted_on: Option<String>,
    /// Usually the requisition id. Present on most sites, absent on some.
    #[serde(default)]
    pub bullet_fields: Vec<String>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    #[serde(default)]
    pub job_description: Option<String>,
    /// An actual date, unlike `posted_on` — but it costs one request per job.
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub job_req_id: Option<String>,
    #[serde(default)]
    pub country: Option<Country>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub additional_locations: Option<Vec<serde_json::Value>>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Country {
    #[serde(default)]
    pub descriptor: Option<String>,
}

#[derive(Deserialize, Debug, Default)]
struct DetailEnvelope {
    #[serde(rename = "jobPostingInfo", default)]
    job_posting_info: Option<Detail>,
}

#[derive(Debug)]
pub enum FetchError {
    Limited(i64),
    RejectedFacet,
    Forbidden,
    Transient(String),
    Stop(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limited(_) => f.write_str("HTTP 429 — rate limited"),
            Self::Forbidden => f.write_str("HTTP 403 — access refused"),
            Self::RejectedFacet => f.write_str("location filter rejected"),
            Self::Stop(why) | Self::Transient(why) => f.write_str(why),
        }
    }
}

impl FetchError {
    fn check(response: &reqwest::Response) -> Result<(), Self> {
        match response.status().as_u16() {
            429 => {
                let now = crate::model::now();
                let until = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| crate::sources::common::http::retry_after(s, now))
                    .unwrap_or(now + 1800);
                Err(Self::Limited(until.max(now + 900)))
            }
            403 => Err(Self::Forbidden),
            _ => Ok(()),
        }
    }

    fn transport(error: reqwest::Error) -> Self {
        // A connection dropped before the response headers arrives as a
        // request error. Keep HTTP refusals and JSON decoding errors terminal.
        if error.is_timeout() || error.is_request() || error.is_connect() || error.is_body() {
            Self::Transient(brief(&error))
        } else {
            Self::Stop(format!("unreadable response — {}", brief(&error)))
        }
    }
}

pub struct Client {
    http: reqwest::Client,
    /// Overridable so pagination and parsing can be exercised against a fixture
    /// server. Workday is per-tenant, so this replaces the whole host.
    base_override: Option<String>,
    next_start: tokio::sync::Mutex<Instant>,
}

impl Client {
    pub fn new(http: reqwest::Client) -> Self {
        let base_override = std::env::var("RADAR_WORKDAY_BASE").ok();
        if let Some(b) = &base_override {
            tracing::warn!(base = %b, "workday base URL overridden (fixture mode?)");
        }
        Self {
            http,
            base_override,
            next_start: tokio::sync::Mutex::new(Instant::now()),
        }
    }

    // Limit the combined request rate across all employers, including
    // retries and detail requests. Slow responses can still overlap.
    async fn pace(&self) {
        if self
            .base_override
            .as_deref()
            .is_some_and(|s| s.starts_with("http://127.0.0.1:"))
        {
            return;
        }
        let mut next = self.next_start.lock().await;
        tokio::time::sleep_until(*next).await;
        *next = Instant::now() + Duration::from_millis(1000);
    }

    fn api_root(&self, t: &Target) -> String {
        match &self.base_override {
            // The fixture keeps the tenant/site shape so URL construction is
            // still what gets exercised, not bypassed.
            Some(b) => format!(
                "{}/wday/cxs/{}/{}",
                b.trim_end_matches('/'),
                t.tenant,
                t.site
            ),
            None => t.api(),
        }
    }

    /// This POST only reads a page. Retry the same offset once for a
    /// transient failure, never for malformed data, a 4xx, or Retry-After.
    pub async fn page(
        &self,
        t: &Target,
        offset: usize,
        scope: Option<&Scope>,
    ) -> Result<JobsPage, FetchError> {
        let result = match self.page_once(t, offset, scope).await {
            Err(FetchError::Transient(why)) => {
                tracing::debug!(target = %t.label(), offset, why, "retrying Workday page");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                self.page_once(t, offset, scope).await
            }
            other => other,
        };
        result.map_err(|e| match e {
            FetchError::Transient(why) => FetchError::Stop(format!("{why} after one retry")),
            other => other,
        })
    }

    async fn page_once(
        &self,
        t: &Target,
        offset: usize,
        scope: Option<&Scope>,
    ) -> Result<JobsPage, FetchError> {
        self.pace().await;
        let url = format!("{}/jobs", self.api_root(t));
        let mut filters = serde_json::Map::new();
        if let Some(filter) = scope {
            filters.insert(filter.key.clone(), serde_json::json!(filter.ids));
        }
        let body = serde_json::json!({
            "appliedFacets": filters,
            "limit": PAGE_SIZE,
            "offset": offset,
            "searchText": ""
        });

        let resp = self
            .http
            .post(&url)
            .timeout(std::time::Duration::from_secs(15))
            .header("content-type", "application/json")
            .header("accept", "application/json")
            // Without this some tenants return a localised body, or a 415.
            .header("accept-language", "en-US")
            // Workday fronts some tenants with a bot filter that 403s anything
            // without a browser-shaped User-Agent. This is not evasion of a
            // login or a paywall — the same JSON is served to the tenant's own
            // public careers page — it is just what the endpoint expects.
            .header("user-agent", BROWSER_UA)
            .json(&body)
            .send()
            .await
            .map_err(FetchError::transport)?;

        FetchError::check(&resp)?;
        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            if offset == 0 && scope.is_some() && matches!(code, 400 | 422) {
                return Err(FetchError::RejectedFacet);
            }
            // 422 is how several tenants say "that offset is past the end" —
            // Dell, Expedia and Walmart all return it once you page far enough.
            // Reporting it as a failure marked healthy tenants broken *after*
            // they had already handed over every job they had.
            if code == 422 && offset > 0 {
                return Ok(JobsPage::default());
            }
            let why = match code {
                404 => "HTTP 404 — no such tenant or site; check the careers URL".to_string(),
                422 => {
                    "HTTP 422 — the tenant rejected the query shape on the first page".to_string()
                }
                _ => format!("HTTP {code}{}", status_hint(code)),
            };
            return Err(
                if matches!(code, 500 | 502 | 503 | 504)
                    && !resp.headers().contains_key(reqwest::header::RETRY_AFTER)
                {
                    FetchError::Transient(why)
                } else {
                    FetchError::Stop(why)
                },
            );
        }

        resp.json::<JobsPage>().await.map_err(FetchError::transport)
    }

    /// One posting's description. Costs a request, so callers ration it.
    pub async fn detail(&self, t: &Target, external_path: &str) -> Result<Detail, FetchError> {
        self.pace().await;
        let url = format!(
            "{}{}",
            self.api_root(t),
            if external_path.starts_with('/') {
                external_path.to_string()
            } else {
                format!("/{external_path}")
            }
        );
        let resp = self
            .http
            .get(&url)
            .timeout(std::time::Duration::from_secs(10))
            .header("accept", "application/json")
            .header("accept-language", "en-US")
            .header("user-agent", BROWSER_UA)
            .send()
            .await
            .map_err(FetchError::transport)?;
        FetchError::check(&resp)?;
        let env: DetailEnvelope = resp
            .error_for_status()
            .map_err(FetchError::transport)?
            .json()
            .await
            .map_err(FetchError::transport)?;
        Ok(env.job_posting_info.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_size_stays_at_the_silent_cap() {
        // Raising this is the bug that returns zero jobs and looks like a
        // company with no openings. The test exists to make that a red build
        // rather than a quiet evening.
        assert_eq!(PAGE_SIZE, 20);
    }

    #[test]
    fn a_page_two_payload_with_total_zero_still_carries_jobs() {
        // This is the real shape of page two: total collapses, postings remain.
        let p: JobsPage = serde_json::from_value(serde_json::json!({
            "total": 0,
            "jobPostings": [{
                "title": "Backend Engineer",
                "externalPath": "/job/Bengaluru/Backend_R1",
                "locationsText": "Bengaluru, India",
                "postedOn": "Posted Today",
                "bulletFields": ["R1"]
            }]
        }))
        .unwrap();
        assert_eq!(p.total, 0);
        assert_eq!(p.job_postings.len(), 1);
    }

    #[test]
    fn a_posting_with_no_title_does_not_kill_the_page() {
        // Cisco and Guidewire really do return these, and as a required field
        // one of them failed the whole page — nineteen good jobs lost to one
        // malformed row.
        let p: JobsPage = serde_json::from_value(serde_json::json!({
            "jobPostings": [
                {"externalPath": "/job/X"},
                {"title": "SRE", "externalPath": "/job/Y"}
            ]
        }))
        .unwrap();
        assert_eq!(p.job_postings.len(), 2);
        assert!(matches!(&p.job_postings[0], Row::Valid(p) if p.title.is_none()));
        assert!(matches!(&p.job_postings[1], Row::Valid(p) if p.title.as_deref() == Some("SRE")));
    }

    #[test]
    fn a_posting_missing_the_optional_fields_still_parses() {
        // Several tenants omit bulletFields and postedOn entirely.
        let p: JobsPage = serde_json::from_value(serde_json::json!({
            "jobPostings": [{"title": "SRE", "externalPath": "/job/X"}]
        }))
        .unwrap();
        assert!(matches!(&p.job_postings[0], Row::Valid(p) if p.title.as_deref() == Some("SRE")));
        assert!(matches!(&p.job_postings[0], Row::Valid(p) if p.posted_on.is_none()));
    }

    #[test]
    fn the_detail_envelope_is_unwrapped() {
        let d: DetailEnvelope = serde_json::from_value(serde_json::json!({
            "jobPostingInfo": {
                "jobDescription": "<p>Go</p>",
                "startDate": "2026-09-01",
                "jobReqId": "R1",
                "country": {"descriptor": "India"}
            }
        }))
        .unwrap();
        let d = d.job_posting_info.unwrap();
        assert_eq!(d.job_req_id.as_deref(), Some("R1"));
        assert_eq!(d.country.unwrap().descriptor.as_deref(), Some("India"));
    }
}

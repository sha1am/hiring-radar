//! The guest endpoint: HTML job cards, no auth.

use crate::sources::common::{brief, status_hint};

/// The public "see more job postings" endpoint. `f_TPR=r3600` asks for postings
/// from the last hour, which is exactly the freshness window this tool cares
/// about.
const URL: &str = "https://www.linkedin.com/jobs-guest/jobs/api/seeMoreJobPostings/search";

#[derive(Debug)]
pub enum SearchError {
    Limited(Option<i64>),
    Failed(String),
}

// HTTP Retry-After can be a delay in seconds or an absolute HTTP date.
fn retry_after(value: &str, now: i64) -> Option<i64> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u32>() {
        return Some(now + i64::from(seconds));
    }
    chrono::DateTime::parse_from_rfc2822(value)
        .ok()
        .map(|date| date.timestamp())
}

pub struct Client {
    http: reqwest::Client,
    base: String,
}

impl Client {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            base: std::env::var("RADAR_LI_GUEST_BASE").unwrap_or_else(|_| URL.into()),
        }
    }

    /// The raw HTML fragment for one search, or why it didn't arrive.
    pub async fn search(&self, keywords: &str, location: &str) -> Result<String, SearchError> {
        let resp = self
            .http
            .get(&self.base)
            .query(&[
                ("keywords", keywords),
                ("location", location),
                ("f_TPR", "r3600"),
                ("sortBy", "DD"),
                ("start", "0"),
            ])
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| SearchError::Failed(format!("unreachable — {}", brief(&e))))?;

        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            if code == 429 {
                let until = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|h| h.to_str().ok())
                    .and_then(|v| retry_after(v, crate::model::now()));
                return Err(SearchError::Limited(until));
            }
            return Err(SearchError::Failed(format!(
                "HTTP {code}{}",
                status_hint(code)
            )));
        }
        resp.text()
            .await
            .map_err(|e| SearchError::Failed(format!("unreadable response — {}", brief(&e))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_accepts_delays_and_http_dates() {
        assert_eq!(retry_after(" 120 ", 100), Some(220));
        assert_eq!(
            retry_after("Wed, 21 Oct 2015 07:28:00 GMT", 100),
            Some(1445412480)
        );
        assert_eq!(retry_after("later", 100), None);
        assert_eq!(retry_after("-3", 100), None);
    }
}

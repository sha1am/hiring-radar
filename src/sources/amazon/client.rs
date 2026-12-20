use super::parse::Job;
use crate::sources::common::{board::Row, brief, http::retry_after};
use serde::Deserialize;
use std::time::Duration;

pub const PAGE_SIZE: usize = 50;

#[derive(Deserialize)]
struct Response {
    jobs: Vec<Row<Job>>,
    error: Option<serde_json::Value>,
}

pub enum Error {
    Limited(i64),
    Failed(String),
}

pub struct Client {
    http: reqwest::Client,
    url: String,
}

impl Client {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            url: std::env::var("RADAR_AMAZON_URL")
                .unwrap_or_else(|_| "https://www.amazon.jobs/en/search.json".into()),
        }
    }

    pub async fn page(&self, page: usize) -> Result<Vec<Row<Job>>, Error> {
        let mut response = self
            .http
            .get(&self.url)
            .query(&[
                ("normalized_country_code[]", "IND"),
                ("category[]", "software-development"),
                ("sort", "recent"),
                ("result_limit", &PAGE_SIZE.to_string()),
                ("offset", &(page * PAGE_SIZE).to_string()),
            ])
            .timeout(Duration::from_secs(22))
            .send()
            .await
            .map_err(|e| Error::Failed(brief(&e)))?;
        match response.status().as_u16() {
            200 => {}
            429 => {
                let now = crate::model::now();
                let until = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| retry_after(v, now))
                    .unwrap_or(now + 1800);
                return Err(Error::Limited(until.max(now + 900)));
            }
            status => return Err(Error::Failed(format!("HTTP {status}"))),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| Error::Failed(brief(&e)))?
        {
            if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
                return Err(Error::Failed("Search exceeded 8 MiB".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let data: Response = serde_json::from_slice(&bytes)
            .map_err(|e| Error::Failed(format!("Cannot read search results ({e})")))?;
        if data.error.is_some_and(|v| v != false) {
            return Err(Error::Failed("The job search reported an error".into()));
        }
        Ok(data.jobs)
    }
}

//! Amazon's public India software-development search. The results already
//! include qualifications, so each page needs just one request.
mod client;
pub(super) mod parse;

use crate::model::now;
use crate::settings::Settings;
use crate::sources::{Batches, Fetched, JobSource};
use std::collections::HashSet;

pub struct Amazon {
    client: client::Client,
    lookback: i64,
}

impl Amazon {
    pub fn new(http: reqwest::Client, days: i64) -> Self {
        Self {
            client: client::Client::new(http),
            lookback: days * 86_400,
        }
    }
}

#[async_trait::async_trait]
impl JobSource for Amazon {
    fn name(&self) -> &str {
        parse::SOURCE
    }

    fn is_enabled(&self, s: &Settings) -> bool {
        s.amazon_active()
    }

    async fn fetch(&self, s: &Settings, batches: Batches) -> anyhow::Result<Fetched> {
        let mut out = Fetched::default();
        if !self.is_enabled(s) {
            return Ok(out);
        }
        let at = now();
        let mut seen = HashSet::new();
        // Results are only approximately ordered. Don't stop at the first
        // older row, and bound the work even if a site repeats a full page.
        for page in 0..3 {
            if page != 0 {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            let listings = match self.client.page(page).await {
                Ok(listings) => listings,
                Err(client::Error::Limited(until)) => {
                    out.retry_at = Some(until);
                    out.fail("Amazon India · HTTP 429, search paused");
                    break;
                }
                Err(client::Error::Failed(why)) => {
                    out.fail(format!("Amazon India · page {} · {why}", page + 1));
                    break;
                }
            };
            let batch = parse::collect(listings, at - self.lookback, at, &mut seen);
            let done = batch.scanned < client::PAGE_SIZE || batch.posts.is_empty();
            batches.send(batch).await?;
            if done {
                break;
            }
        }
        Ok(out)
    }
}

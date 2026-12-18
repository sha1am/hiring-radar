//! The guest-search crawl strategy.

use super::client::{Client, SearchError};
use super::parse;
use crate::model::now;
use crate::settings::Settings;
use crate::sources::{Fetched, JobSource};
use sqlx::SqlitePool;

pub struct LinkedInGuest {
    client: Client,
    pool: SqlitePool,
}

impl LinkedInGuest {
    pub fn new(http: reqwest::Client, pool: SqlitePool) -> Self {
        Self {
            client: Client::new(http),
            pool,
        }
    }
}

#[async_trait::async_trait]
impl JobSource for LinkedInGuest {
    fn name(&self) -> &str {
        parse::SOURCE
    }

    fn is_enabled(&self, s: &Settings) -> bool {
        s.linkedin_guest_enabled
    }

    async fn fetch(
        &self,
        s: &Settings,
        _batches: crate::sources::Batches,
    ) -> anyhow::Result<Fetched> {
        let mut out = Fetched::default();
        if !s.linkedin_guest_enabled {
            return Ok(out);
        }
        let queries = s.search.queries(&s.linkedin_queries);
        if queries.is_empty() {
            out.info("no queries configured");
            return Ok(out);
        }

        // One search per tick. Advance even on 429 so the same query cannot
        // consume every available request after a cooldown or a restart.
        let (cursor, strikes, retry_at): (i64, i64, i64) = sqlx::query_as(
            "SELECT next_query, strikes, retry_at FROM linkedin_guest_schedule WHERE id=1",
        )
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or_default();
        if retry_at > now() {
            out.retry_at = Some(retry_at);
            return Ok(out);
        }

        let count = queries.len();
        let index = cursor as usize % count;
        let q = &queries[index];
        let strikes = match self.client.search(&q.keywords, &q.location).await {
            Err(SearchError::Limited(until)) => {
                let retry_at = cooldown(now(), strikes, until);
                tracing::info!(retry_at, "LinkedIn paused after HTTP 429");
                out.retry_at = Some(retry_at);
                (strikes + 1).min(2)
            }
            Err(SearchError::Failed(why)) => {
                tracing::warn!(kw = q.keywords, why, "linkedin guest search failed");
                out.fail(format!("{}: {why}", q.keywords));
                strikes
            }
            Ok(html) => {
                let cards = parse::cards(&html);
                out.ok(format!(
                    "{} ({}/{}): {} cards",
                    q.keywords,
                    index + 1,
                    count,
                    cards.len()
                ));
                out.posts = cards;
                0
            }
        };
        // A persistence failure must not discard good results or cancel the
        // in-process wait prescribed by the server.
        if let Err(error) = sqlx::query(
            "INSERT OR REPLACE INTO linkedin_guest_schedule (id,next_query,strikes,retry_at)
             VALUES (1,?,?,?)",
        )
        .bind(((index + 1) % count) as i64)
        .bind(strikes)
        .bind(out.retry_at.unwrap_or_default())
        .execute(&self.pool)
        .await
        {
            tracing::warn!(%error, "could not save LinkedIn schedule");
            out.fail("Could not save the LinkedIn schedule for the next restart");
        }
        Ok(out)
    }
}

fn cooldown(now: i64, prior_strikes: i64, server_until: Option<i64>) -> i64 {
    let minutes = match prior_strikes {
        0 => 15,
        1 => 30,
        _ => 60,
    };
    (now + minutes * 60).max(server_until.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_bounded_but_never_shortens_a_server_wait() {
        assert_eq!(cooldown(100, 0, None), 1000);
        assert_eq!(cooldown(100, 1, Some(200)), 1900);
        assert_eq!(cooldown(100, 2, None), 3700);
        assert_eq!(cooldown(100, 10, None), 3700);
        assert_eq!(cooldown(100, 2, Some(8000)), 8000);
    }
}

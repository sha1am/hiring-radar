use super::parse::Posting;
use crate::sources::common::{board::Row, brief, status_hint};
use reqwest::header::{
    HeaderValue, ACCEPT_ENCODING, CONTENT_ENCODING, ETAG, IF_NONE_MATCH, RETRY_AFTER,
};
use serde::Deserialize;
use std::{io::Read, time::Duration};

#[derive(Deserialize)]
pub struct Board {
    pub jobs: Vec<Row<Posting>>,
}

pub enum Response {
    Updated(Board, Option<HeaderValue>),
    Unchanged,
    Limited(i64),
}

pub struct Client {
    http: reqwest::Client,
    base: String,
}

impl Client {
    pub fn new(http: reqwest::Client) -> Self {
        let base = std::env::var("RADAR_ASHBY_BASE")
            .unwrap_or_else(|_| "https://api.ashbyhq.com/posting-api/job-board".into());
        Self { http, base }
    }

    pub async fn board(&self, slug: &str, etag: Option<HeaderValue>) -> Result<Response, String> {
        if slug.is_empty()
            || !slug
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("Invalid Ashby board name".into());
        }
        let url = format!("{}/{slug}", self.base.trim_end_matches('/'));
        let mut request = self
            .http
            .get(url)
            .timeout(Duration::from_secs(18))
            .header(ACCEPT_ENCODING, "gzip");
        if let Some(tag) = etag {
            request = request.header(IF_NONE_MATCH, tag);
        }
        let mut response = request.send().await.map_err(|e| brief(&e))?;
        match response.status().as_u16() {
            200 => {}
            304 => return Ok(Response::Unchanged),
            429 => {
                let now = crate::model::now();
                let until = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| crate::sources::common::http::retry_after(s, now))
                    .unwrap_or(now + 1800)
                    .max(now + 600);
                return Ok(Response::Limited(until));
            }
            code => return Err(format!("HTTP {code}{}", status_hint(code))),
        }
        let tag = response.headers().get(ETAG).cloned();
        let gzip = response
            .headers()
            .get(CONTENT_ENCODING)
            .is_some_and(|s| s == "gzip");
        // Bound both the network buffer and the decoded JSON on the free instance.
        const LIMIT: usize = 12 * 1024 * 1024;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| brief(&e))? {
            if bytes.len() + chunk.len() > LIMIT {
                return Err("Board response exceeds 12 MiB".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        if gzip {
            let mut decoded = Vec::new();
            flate2::read::GzDecoder::new(&bytes[..])
                .take((LIMIT + 1) as u64)
                .read_to_end(&mut decoded)
                .map_err(|e| brief(&e))?;
            if decoded.len() > LIMIT {
                return Err("Decoded board exceeds 12 MiB".into());
            }
            bytes = decoded;
        }
        let board =
            serde_json::from_slice(&bytes).map_err(|e| format!("Unreadable job board: {e}"))?;
        Ok(Response::Updated(board, tag))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::get,
        Router,
    };

    #[tokio::test]
    async fn requests_use_board_validators_and_obey_retry_after() {
        let app = Router::new()
            .route(
                "/example",
                get(|headers: HeaderMap| async move {
                    if headers
                        .get("if-none-match")
                        .is_some_and(|v| v == "\"test\"")
                    {
                        (StatusCode::NOT_MODIFIED, [("etag", "\"test\"")], "")
                    } else {
                        (StatusCode::OK, [("etag", "\"test\"")], r#"{"jobs":[]}"#)
                    }
                }),
            )
            .route(
                "/busy",
                get(|| async { (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "7200")]) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client {
            http: reqwest::Client::new(),
            base,
        };
        let Response::Updated(_, Some(etag)) = client.board("example", None).await.unwrap() else {
            panic!("missing validator")
        };
        assert!(matches!(
            client.board("example", Some(etag)).await.unwrap(),
            Response::Unchanged
        ));
        let now = crate::model::now();
        assert!(
            matches!(client.board("busy",None).await.unwrap(), Response::Limited(until) if until>=now+7200)
        );
        assert!(client.board("../other", None).await.is_err());
        server.abort();
    }
}

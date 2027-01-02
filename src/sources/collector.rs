//! Write-only handoff from the independent collector. Only accept original
//! board payloads. IDs, links, scores, search filters and actions remain local.
use super::{
    amazon, ashby,
    common::{
        board::{https_link, Row},
        companies,
    },
    greenhouse, lever, oracle, smartrecruiters, workday, Fetched,
};
use crate::{
    db,
    model::{now, RawPost},
    settings::Settings,
    state::AppState,
    CrawlProgress,
};
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{header, StatusCode},
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

#[derive(Deserialize)]
struct Listing {
    source: String,
    board: String,
    id: String,
    seen: i64,
    baseline: bool,
    #[serde(default)]
    sample: bool,
    job: Value,
    detail: Option<Value>,
}

pub(crate) fn authorized(expected: Option<&str>, value: Option<&str>) -> bool {
    let Some(key) = value
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| (32..=128).contains(&v.len()))
    else {
        return false;
    };
    let Some(hash) = expected
        .and_then(|v| hex::decode(v).ok())
        .filter(|h| h.len() == 32)
    else {
        return false;
    };
    bool::from(Sha256::digest(key.as_bytes()).as_slice().ct_eq(&hash))
}

impl Listing {
    fn allowed(&self, s: &Settings) -> bool {
        let list = match self.source.as_str() {
            "greenhouse" if s.greenhouse_enabled => &s.greenhouse_boards,
            "lever" if s.lever_enabled => &s.lever_boards,
            "workday" if s.workday_enabled => &s.workday_sites,
            "ashby" if s.ashby_enabled => &s.ashby_boards,
            "smartrecruiters" if s.smartrecruiters_active() => &s.smartrecruiters_boards,
            "amazon" => return self.board == "india" && s.amazon_active(),
            "oracle" => return self.board == "india" && s.oracle_active(),
            _ => return false,
        };
        companies::resolve(&companies::load(&self.source), list).contains(&self.board)
    }

    fn parse(self, cutoff: i64, at: i64) -> Option<RawPost> {
        let board = self.board.as_str();
        let post = match self.source.as_str() {
            "greenhouse" => {
                let job: greenhouse::client::Job = serde_json::from_value(self.job).ok()?;
                if job.id <= 0 || job.id.to_string() != self.id || job.content.trim().is_empty() {
                    return None;
                }
                if job.first_published.is_some()
                    && crate::timeparse::parse_opt(job.first_published.as_deref()).is_none()
                {
                    return None;
                }
                greenhouse::parse::to_post(board, &greenhouse::parse::company_for(board), job)
            }
            "lever" => {
                let job: lever::client::Posting = serde_json::from_value(self.job).ok()?;
                if job.id.is_empty()
                    || job.id != self.id
                    || job.created_at.is_some_and(|t| t / 1000 < cutoff)
                {
                    return None;
                }
                lever::parse::to_post(board, &lever::parse::company_for(board), job)
            }
            "ashby" => {
                let job: ashby::parse::Posting = serde_json::from_value(self.job).ok()?;
                if !job.is_listed {
                    return None;
                }
                let external = job.id(board)?;
                let published = job.published()?;
                job.into_post(&ashby::parse::company_for(board), external, published)
            }
            "workday" => {
                let target = workday::target::parse(board).ok()?;
                let job: workday::client::Posting = serde_json::from_value(self.job).ok()?;
                if !self.id.starts_with("/job/")
                    || self.id.contains("..")
                    || job.external_path.as_deref() != Some(&self.id)
                {
                    return None;
                }
                let detail: workday::client::Detail = serde_json::from_value(self.detail?).ok()?;
                workday::parse::to_post(
                    &target,
                    &workday::parse::company_for(&target),
                    job,
                    Some(detail),
                    self.seen,
                )?
            }
            "smartrecruiters" => {
                let job: smartrecruiters::parse::Detail = serde_json::from_value(self.job).ok()?;
                job.into_post(board, &self.id, cutoff, at)?
            }
            "oracle" => {
                if self.id.is_empty() || !self.id.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let job: oracle::parse::Detail = serde_json::from_value(self.job).ok()?;
                job.into_post(&self.id, at, cutoff)?
            }
            "amazon" => {
                let job: amazon::parse::Job = serde_json::from_value(self.job).ok()?;
                amazon::parse::collect(vec![Row::Valid(job)], cutoff, at, &mut Default::default())
                    .posts
                    .pop()?
            }
            _ => return None,
        };
        (!post.title.trim().is_empty()
            && https_link(&post.url)
            && post.posted_at.is_none_or(|t| (cutoff..=at).contains(&t)))
        .then_some(post)
    }
}

// Verify before buffering any untrusted descriptions. Never expose the inbox
// through dashboard sessions or return job IDs, counts or profile information.
pub async fn receive(State(state): State<AppState>, req: Request) -> StatusCode {
    let expected = state.cfg.server.collector_sha256.as_deref();
    let header = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());
    if !authorized(expected, header) {
        return StatusCode::UNAUTHORIZED;
    }
    let Ok(body) = to_bytes(req.into_body(), 1_500_000).await else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    let Ok(listings) = serde_json::from_slice::<Vec<Listing>>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    if listings.len() > 12 {
        return StatusCode::BAD_REQUEST;
    }
    match ingest(&state, listings).await {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(e) => {
            tracing::warn!(%e,"collector delivery will retry");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

async fn ingest(state: &AppState, listings: Vec<Listing>) -> anyhow::Result<()> {
    let live = state.settings().await;
    let at = now();
    let cutoff = at - state.cfg.server.prune_after_days * 86400;
    let mut progress = CrawlProgress::default();
    for item in listings {
        if !(cutoff..=at + 60).contains(&item.seen) || !item.allowed(&live) {
            continue;
        }
        let discovered = item.seen.min(at);
        let quiet = item.baseline;
        let sample = item.sample;
        let Some(post) = item.parse(cutoff, at) else {
            continue;
        };
        let urn = post.urn();
        let source = post.source.clone();
        let backfill = quiet || !db::has_baseline(&state.pool, &source).await?;
        progress
            .ingest(
                state,
                &source,
                backfill,
                Fetched {
                    collector: true,
                    sample,
                    discovered_at: Some(discovered),
                    posts: vec![post],
                    ..Default::default()
                },
            )
            .await;
        // On a cold start the local board may finish before the queued delivery.
        // Only move discovery earlier. Preserve status, publication date and actions.
        db::earliest_discovery(&state.pool, &urn, discovered).await?;
    }
    anyhow::ensure!(!progress.failed, "ingest incomplete");
    Ok(())
}

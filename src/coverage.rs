//! One short-lived explanation per source and requisition. Never store job
//! bodies, résumé data or application content in the diagnostics table.
use crate::{
    db,
    model::{now, RawPost},
    state::AppState,
    status::Outcome,
};
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{header, StatusCode},
};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::{BTreeMap, HashMap};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS job_trace(
 urn TEXT PRIMARY KEY, source TEXT NOT NULL, external TEXT NOT NULL,
 company TEXT NOT NULL, title TEXT NOT NULL, url TEXT NOT NULL, location TEXT,
 first_at INTEGER NOT NULL, posted INTEGER, render_at INTEGER, cloud_at INTEGER,
 received INTEGER, sample_at INTEGER, phase TEXT, reason TEXT, score REAL, floor REAL,
 duplicate INTEGER NOT NULL DEFAULT 0, report_at INTEGER, tags TEXT, years_min INTEGER, years_max INTEGER)";

#[derive(Debug, Serialize)]
pub struct Trace {
    urn: String,
    source: String,
    external: String,
    company: String,
    title: String,
    url: String,
    location: Option<String>,
    first_at: i64,
    posted: Option<i64>,
    render_at: Option<i64>,
    cloud_at: Option<i64>,
    received: Option<i64>,
    sample_at: Option<i64>,
    phase: Option<String>,
    pub reason: Option<&'static str>,
    score: Option<f64>,
    floor: Option<f64>,
    pub duplicate: bool,
    report_at: Option<i64>,
    tags: Option<String>,
    years_min: Option<i64>,
    years_max: Option<i64>,
}

impl Trace {
    pub fn listed(
        source: &str,
        external: &str,
        company: &str,
        title: &str,
        url: &str,
        at: i64,
        posted: Option<i64>,
    ) -> Self {
        Self {
            urn: RawPost::key(source, external),
            source: source.to_string(),
            external: external.chars().take(800).collect(),
            company: company.chars().take(140).collect(),
            title: title.chars().take(220).collect(),
            url: if url.len() <= 1400 && crate::sources::common::board::https_link(url) {
                url.to_string()
            } else {
                String::new()
            },
            location: None,
            first_at: at,
            posted,
            render_at: Some(at),
            cloud_at: None,
            received: None,
            sample_at: None,
            phase: None,
            reason: None,
            score: None,
            floor: None,
            duplicate: false,
            report_at: None,
            tags: None,
            years_min: None,
            years_max: None,
        }
    }
    pub fn from_post(post: &RawPost, at: i64, collector: bool, sample: bool) -> Self {
        let mut t = Self::listed(
            &post.source,
            &post.external_id,
            &post.company,
            &post.title,
            &post.url,
            at,
            post.posted_at,
        );
        t.location = post
            .location
            .as_deref()
            .map(|s| s.chars().take(180).collect());
        t.received = Some(now());
        if collector {
            t.cloud_at = (!sample).then_some(at);
            t.sample_at = sample.then_some(at);
            t.render_at = None;
        }
        t
    }
    pub fn decide(&mut self, outcome: &Outcome, incomplete: bool) {
        self.reason = Some(match outcome {
            Outcome::Stored { score } => {
                self.score = Some(*score);
                "stored"
            }
            _ if incomplete => "detail",
            Outcome::NotHiring => "hiring",
            Outcome::BelowFloor {
                score,
                floor,
                tags,
                years_min,
                years_max,
            } => {
                self.score = Some(*score);
                self.floor = Some(*floor);
                self.tags.clone_from(tags);
                self.years_min = *years_min;
                self.years_max = *years_max;
                "score"
            }
            Outcome::WrongLocation => "country",
            Outcome::WrongStack => "language",
            Outcome::OffDiscipline => "discipline",
        });
    }
}

// Group page observations into a single write. Older observations can move
// discovery earlier, but a replay or a listing-only scan cannot undo scoring.
async fn write(conn: &mut sqlx::SqliteConnection, rows: &[Trace]) -> anyhow::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    sqlx::query("INSERT INTO job_trace
      SELECT value->>'urn',value->>'source',value->>'external',value->>'company',value->>'title',
             value->>'url',value->>'location',value->>'first_at',value->>'posted',value->>'render_at',
             value->>'cloud_at',value->>'received',value->>'sample_at',value->>'phase',value->>'reason',
             value->>'score',value->>'floor',value->>'duplicate',value->>'report_at',
             value->>'tags',value->>'years_min',value->>'years_max'
      FROM json_each(?) WHERE 1
      ON CONFLICT(urn) DO UPDATE SET
        first_at=min(first_at,excluded.first_at),
        render_at=coalesce(render_at,excluded.render_at),
        cloud_at=coalesce(cloud_at,excluded.cloud_at),
        sample_at=coalesce(sample_at,excluded.sample_at),
        received=coalesce(received,excluded.received),
        posted=coalesce(excluded.posted,posted),
        location=coalesce(excluded.location,location),
        title=CASE WHEN excluded.received IS NOT NULL THEN excluded.title ELSE title END,
        company=CASE WHEN excluded.received IS NOT NULL THEN excluded.company ELSE company END,
        url=CASE WHEN url='' OR (excluded.received IS NOT NULL AND excluded.url!='') THEN excluded.url ELSE url END,
        duplicate=max(duplicate,excluded.duplicate),
        phase=coalesce(excluded.phase,phase),report_at=coalesce(excluded.report_at,report_at),
        reason=coalesce(excluded.reason,reason),
        tags=coalesce(excluded.tags,tags), years_min=coalesce(excluded.years_min,years_min),
        years_max=coalesce(excluded.years_max,years_max),
        score=coalesce(excluded.score,score),floor=coalesce(excluded.floor,floor)
      WHERE excluded.reason IS NOT NULL OR (render_at IS NULL AND excluded.render_at IS NOT NULL)
         OR (cloud_at IS NULL AND excluded.cloud_at IS NOT NULL)
         OR (sample_at IS NULL AND excluded.sample_at IS NOT NULL)
         OR (excluded.phase IS NOT NULL AND phase IS NOT excluded.phase)
         OR (excluded.received IS NOT NULL AND received IS NULL) OR excluded.duplicate>duplicate
         OR excluded.first_at<first_at")
        .bind(serde_json::to_string(rows)?).execute(conn).await?;
    Ok(())
}
pub async fn record(pool: &SqlitePool, rows: &[Trace]) -> anyhow::Result<()> {
    if !rows.is_empty() {
        write(&mut *pool.acquire().await?, rows).await?;
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
struct Board {
    source: String,
    board: String,
    every: i64,
    attempts: i64,
    success: Option<i64>,
    failed: Option<i64>,
    issue: i64,
    retry: i64,
    pending: i64,
}
#[derive(Deserialize, Serialize)]
struct Health {
    at: i64,
    boards: Vec<Board>,
    oldest: Option<i64>,
    last_delivery: Option<i64>,
    waiting: i64,
    delivery_status: i64,
    samples: i64,
}
#[derive(Deserialize)]
struct Evidence {
    source: String,
    external: String,
    company: String,
    title: String,
    url: String,
    seen: i64,
    posted: Option<i64>,
    phase: String,
    sample: Option<i64>,
    front: Option<i64>,
}
#[derive(Deserialize)]
struct Report {
    health: Health,
    jobs: Vec<Evidence>,
}

pub async fn receive(State(state): State<AppState>, req: Request) -> StatusCode {
    if !crate::sources::collector::authorized(
        state.cfg.server.collector_sha256.as_deref(),
        req.headers()
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok()),
    ) {
        return StatusCode::UNAUTHORIZED;
    }
    let Ok(body) = to_bytes(req.into_body(), 1_500_000).await else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    let Ok(report) = serde_json::from_slice::<Report>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let at = report.health.at;
    let time = now();
    if !(time - 900..=time + 60).contains(&at)
        || report.jobs.len() > 2500
        || report.health.boards.len() > 500
    {
        return StatusCode::BAD_REQUEST;
    }
    let mut rows = Vec::new();
    let cutoff = time - state.cfg.server.prune_after_days * 86400;
    for item in report.jobs {
        if !matches!(
            item.source.as_str(),
            "lever" | "ashby" | "greenhouse" | "smartrecruiters" | "amazon" | "workday" | "oracle"
        ) || !matches!(
            item.phase.as_str(),
            "detail" | "ready" | "delivered" | "skipped" | "title"
        ) || item.external.is_empty()
            || item.external.len() > 800
            || !(cutoff..=at).contains(&item.seen)
            || item.posted.is_some_and(|t| t < cutoff || t > at + 86400)
        {
            continue;
        }
        let mut t = Trace::listed(
            &item.source,
            &item.external,
            &item.company,
            &item.title,
            &item.url,
            item.seen,
            item.posted,
        );
        t.render_at = None;
        t.cloud_at = item.front;
        t.sample_at = item.sample;
        t.phase = Some(item.phase);
        t.report_at = Some(at);
        rows.push(t);
    }
    match save_report(&state.pool, &report.health, &rows).await {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(e) => {
            tracing::warn!(%e,"could not save collector coverage");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

async fn save_report(pool: &SqlitePool, health: &Health, rows: &[Trace]) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "INSERT INTO collector_health(id,at,summary) VALUES(1,?,?)
        ON CONFLICT(id) DO UPDATE SET at=excluded.at,summary=excluded.summary WHERE excluded.at>at",
    )
    .bind(health.at)
    .bind(serde_json::to_string(health)?)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() > 0 {
        write(&mut tx, rows).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[derive(sqlx::FromRow, Serialize)]
struct Item {
    #[serde(skip)]
    id: Option<i64>,
    source: String,
    external: String,
    title: String,
    company: String,
    url: String,
    location: Option<String>,
    first_at: i64,
    posted: Option<i64>,
    render_at: Option<i64>,
    cloud_at: Option<i64>,
    sample_at: Option<i64>,
    received: Option<i64>,
    phase: Option<String>,
    reason: String,
    score: Option<f64>,
    floor: Option<f64>,
    duplicate: bool,
    alerted: bool,
    years_min: Option<i64>,
    years_max: Option<i64>,
    tags: Option<String>,
    #[serde(skip)]
    eligible: bool,
}

// Stored candidates precede the audit feature. Keep them visible without
// attributing their discovery to one crawler in the absence of evidence.
async fn items(tx: &mut sqlx::SqliteConnection, cutoff: i64) -> anyhow::Result<Vec<Item>> {
    let sql=format!("SELECT * FROM (SELECT c.id,c.source,coalesce(t.external,'') external,c.title,c.company,c.url,c.location,
         min(c.detected_at,coalesce(t.first_at,c.detected_at)) first_at,c.posted_at posted,
         t.render_at,t.cloud_at,t.sample_at,coalesce(t.received,c.detected_at) received,t.phase,
         CASE WHEN NOT c.in_country THEN 'country' WHEN NOT c.in_language THEN 'language' ELSE 'filters' END reason,
         c.score,NULL AS floor,coalesce(t.duplicate,0) AS duplicate,
         EXISTS(SELECT 1 FROM notifications n WHERE n.candidate_id=c.id AND n.channel!='pending') AS alerted,
         c.years_min,c.years_max,c.tags,coalesce(c.in_country AND c.in_language AND c.experience_gap<=?,0) eligible
        FROM ({}) c LEFT JOIN job_trace t ON c.urn=t.urn
        WHERE coalesce(c.posted_at,c.detected_at)>? AND (c.posted_at IS NULL OR c.posted_at<=unixepoch())
        UNION ALL
        SELECT NULL,t.source,t.external,t.title,t.company,t.url,t.location,t.first_at,t.posted,
         t.render_at,t.cloud_at,t.sample_at,t.received,t.phase,
         CASE WHEN t.reason='stored' THEN 'removed'
              WHEN t.reason IS NOT NULL THEN t.reason
              WHEN s.urn IS NOT NULL THEN 'unknown'
              WHEN t.phase='title' THEN 'title'
              WHEN t.phase='skipped' THEN 'skipped'
              WHEN t.phase='ready' THEN 'queued'
              WHEN t.phase='delivered' THEN 'unconfirmed'
              ELSE 'detail' END,
         t.score,t.floor,t.duplicate,0,t.years_min,t.years_max,t.tags,0
        FROM job_trace t LEFT JOIN seen s ON s.urn=t.urn
        WHERE coalesce(t.posted,t.first_at)>? AND NOT EXISTS(SELECT 1 FROM candidates c WHERE c.urn=t.urn)
        ) ORDER BY first_at DESC,source,external, url",db::SEARCH_INDEX);
    Ok(sqlx::query_as(&sql)
        .bind(crate::search::EXPERIENCE_MARGIN)
        .bind(cutoff)
        .bind(cutoff)
        .fetch_all(tx)
        .await?)
}

fn normalized(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    let host = match u.host_str()? {
        "boards.greenhouse.io" => "job-boards.greenhouse.io",
        name => name,
    };
    let path = u.path().trim_end_matches('/');
    let path = if host.ends_with(".myworkdayjobs.com") {
        path.strip_prefix("/en-US/")
            .or_else(|| path.strip_prefix("/en-IN/"))
            .map_or_else(|| path.to_string(), |s| format!("/{s}"))
    } else {
        path.to_string()
    };
    let mut key = format!("{host}{path}");
    // Embedded Greenhouse boards put the requisition in the query string.
    for (k, v) in u.query_pairs() {
        if matches!(
            k.as_ref(),
            "gh_jid" | "jobId" | "job_id" | "currentJobId" | "id"
        ) {
            key.push_str(&format!("?{k}={v}"));
        }
    }
    Some(key)
}

fn contains_id(hay: &str, needle: &str) -> bool {
    hay.match_indices(needle).any(|(i, s)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + s.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric()) && !after.is_some_and(|c| c.is_alphanumeric())
    })
}
impl Item {
    fn matches(&self, query: &str) -> bool {
        if let Some(url) = normalized(query) {
            return normalized(&self.url).is_some_and(|other| other == url);
        }
        let id = query.trim().to_lowercase();
        if id.is_empty() {
            return false;
        }
        let ext = self.external.to_lowercase();
        let bare = ext.split_once(':').map_or(ext.as_str(), |(_, id)| id);
        if id == ext || id == bare {
            return true;
        }
        if let Ok(url) = reqwest::Url::parse(&self.url) {
            if url.query_pairs().any(|(k, v)| {
                matches!(
                    k.as_ref(),
                    "gh_jid" | "jobId" | "id" | "currentJobId" | "job_id"
                ) && v.eq_ignore_ascii_case(&id)
            }) {
                return true;
            }
            let path = url.path().to_lowercase();
            if path.trim_end_matches('/').rsplit('/').next() == Some(id.as_str())
                || (self.source == "amazon" && path.starts_with(&format!("/en/jobs/{id}/")))
                || ((self.source == "workday" || self.source == "smartrecruiters")
                    && contains_id(path.rsplit('/').next().unwrap_or_default(), &id))
            {
                return true;
            }
        }
        false
    }
    fn origin(&self) -> &'static str {
        match (self.render_at, self.cloud_at, self.sample_at) {
            (Some(_), Some(_), _) => "both",
            (Some(_), None, _) => "render",
            (None, Some(_), _) => "cloud",
            (None, None, Some(_)) => "sample",
            _ => "unknown",
        }
    }
}
#[derive(Default, Serialize)]
struct Counts {
    listed: usize,
    received: usize,
    duplicates: usize,
    stored: usize,
    eligible: usize,
    matched: usize,
    shown: usize,
    alerted: usize,
    sampled: usize,
    sample_only: usize,
}
impl Counts {
    fn add(&mut self, row: &Item) {
        self.listed += 1;
        self.received += usize::from(row.received.is_some());
        self.duplicates += usize::from(row.duplicate);
        self.stored += usize::from(row.id.is_some());
        self.eligible += usize::from(row.eligible);
        self.matched += usize::from(matches!(row.reason.as_str(), "shown" | "page"));
        self.shown += usize::from(row.reason == "shown");
        self.alerted += usize::from(row.alerted);
        self.sampled += usize::from(row.sample_at.is_some());
        self.sample_only += usize::from(row.origin() == "sample");
    }
}
#[derive(Serialize)]
pub struct View {
    health: Option<Health>,
    counts: Counts,
    companies: BTreeMap<String, usize>,
    reasons: BTreeMap<String, usize>,
    origins: BTreeMap<String, usize>,
    examples: Vec<Item>,
    total: usize,
    at: i64,
    window: i64,
    found: bool,
}
pub async fn view(
    pool: &SqlitePool,
    window: db::RadarWindow,
    filter: &db::RadarFilter,
    limit: usize,
    params: &HashMap<String, String>,
    lookup: Option<&str>,
) -> anyhow::Result<View> {
    let at = now();
    let mut tx = pool.begin().await?;
    let mut reasons_by_id = HashMap::new();
    db::radar_snapshot(&mut tx, window, filter, limit, Some(&mut reasons_by_id), "").await?;
    let get = |k: &str| params.get(k).map(String::as_str).unwrap_or("");
    let review = get("reason");
    let isolate = get("only") == "1"
        && matches!(
            review,
            "country" | "language" | "experience" | "minimum" | "window" | "precision"
        );
    let mut relaxed = HashMap::new();
    if isolate {
        let mut f = filter.clone();
        let mut range = window;
        match review {
            "experience" => f.outside_experience = !filter.outside_experience,
            "minimum" => f.min_score = 0.,
            "window" => range = db::RadarWindow::new(168, window.found),
            "precision" => range = db::RadarWindow::new(window.hours, true),
            _ => (),
        }
        db::radar_snapshot(&mut tx, range, &f, limit, Some(&mut relaxed), review).await?;
    }
    let rows = items(&mut tx, at - 86400 * crate::config::MAX_JOB_DAYS).await?;
    let health: Option<String> =
        sqlx::query_scalar("SELECT summary FROM collector_health WHERE id=1")
            .fetch_optional(&mut *tx)
            .await?;
    tx.commit().await?;
    let mut view = View {
        health: health.and_then(|raw| serde_json::from_str(&raw).ok()),
        at,
        counts: Counts::default(),
        companies: BTreeMap::new(),
        reasons: BTreeMap::new(),
        origins: BTreeMap::new(),
        examples: Vec::new(),
        total: 0,
        window: window.hours,
        found: window.found,
    };
    let offset = get("offset").parse::<usize>().unwrap_or_default();
    for mut row in rows {
        if let Some(reason) = row.id.and_then(|id| reasons_by_id.get(&id)) {
            row.reason = reason.to_string();
            if row.reason == "filters" && row.score.is_some_and(|s| s < filter.min_score) {
                row.reason = "minimum".into();
                row.floor = Some(filter.min_score);
            }
            if row.reason == "window"
                && !window.found
                && (row.posted.is_none()
                    || (window.hours < 24
                        && matches!(row.source.as_str(), "workday" | "amazon" | "linkedin_guest")))
            {
                row.reason = "precision".into();
            }
        }
        if lookup.is_some_and(|s| !row.matches(s)) {
            continue;
        }
        *view.companies.entry(row.company.clone()).or_default() += 1;
        if !get("employer").is_empty() && get("employer") != row.company {
            continue;
        }
        let origin = row.origin();
        *view.origins.entry(origin.to_owned()).or_default() += 1;
        if !get("origin").is_empty() && get("origin") != origin {
            continue;
        }
        view.counts.add(&row);
        *view.reasons.entry(row.reason.clone()).or_default() += 1;
        if !get("reason").is_empty() && get("reason") != row.reason {
            continue;
        }
        if isolate
            && !matches!(
                row.id.and_then(|id| relaxed.get(&id).copied()),
                Some("shown" | "page")
            )
        {
            continue;
        }
        if view.total >= offset && view.examples.len() < 10 {
            view.examples.push(row);
        }
        view.total += 1;
    }
    Ok(view)
}

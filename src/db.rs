use crate::model::{now, Candidate};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;
use std::collections::{BTreeSet, HashMap};
use std::str::FromStr;

// The saved search is shared by Radar, delivery and the count breakdown.
// A positive gap is the distance to the nearest end of the advertised
// range. NULL denotes an unstated requirement disallowed by the search.
pub(crate) const SEARCH_INDEX: &str = "SELECT c.*,
          (NOT EXISTS (SELECT 1 FROM search_filters WHERE kind='country')
           OR EXISTS (SELECT 1 FROM search_filters WHERE kind='country'
                      AND instr(c.countries, ','||value||',') > 0)) AS in_country,
          (NOT EXISTS (SELECT 1 FROM search_filters WHERE kind='language')
           OR EXISTS (SELECT 1 FROM search_filters WHERE kind='language'
                      AND instr(c.tags, ','||value||',') > 0)) AS in_language,
          CASE
            WHEN profile.years IS NULL THEN 0.0
            WHEN c.years_min IS NULL AND c.years_max IS NULL AND (
                profile.mode='stated' OR (c.level IN ('principal','staff','manager') AND profile.years<5)
                OR (c.level='intern' AND profile.years>=2)
            ) THEN NULL
            ELSE round(max(0.0, coalesce(c.years_min - profile.years,0), coalesce(profile.years - c.years_max,0)), 2)
          END AS experience_gap
        FROM candidates c
        LEFT JOIN (SELECT kind AS mode, CAST(value AS REAL) AS years
                   FROM search_filters WHERE kind IN ('profile','stated') LIMIT 1) profile ON true";

const SCHEMA: &[&str] = &[
    crate::coverage::SCHEMA,
    "CREATE TABLE IF NOT EXISTS collector_health (id INTEGER PRIMARY KEY CHECK(id=1), at INTEGER, summary TEXT)",
    "CREATE TABLE IF NOT EXISTS candidates (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        urn TEXT NOT NULL UNIQUE,
        source TEXT NOT NULL,
        url TEXT NOT NULL,
        title TEXT NOT NULL,
        company TEXT NOT NULL,
        location TEXT,
        body TEXT NOT NULL,
        score REAL NOT NULL,
        priority REAL NOT NULL,
        tier TEXT NOT NULL,
        status TEXT NOT NULL,
        detected_at INTEGER NOT NULL,
        posted_at INTEGER,
        expires_at INTEGER NOT NULL,
        settle_until INTEGER NOT NULL,
        apply_kind TEXT NOT NULL,
        apply_target TEXT,
        draft_subject TEXT,
        draft_body TEXT,
        notified_at INTEGER,
        match_terms TEXT,
        tags TEXT
    )",
    // Persisted IDF corpus, so a restart doesn't start from a flat idf of 1.
    "CREATE TABLE IF NOT EXISTS corpus_terms (
        term TEXT PRIMARY KEY,
        df INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS corpus_meta (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        docs INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_candidates_status ON candidates(status, priority DESC)",
    // The radar view filters on effective post time across every status.
    "CREATE INDEX IF NOT EXISTS idx_candidates_seen_at
       ON candidates(COALESCE(posted_at, detected_at) DESC)",
    "CREATE INDEX IF NOT EXISTS idx_candidates_detected ON candidates(detected_at DESC, id DESC)",
    // Notification log — the source of truth for the rolling budget + exactly-once.
    "CREATE TABLE IF NOT EXISTS notifications (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        candidate_id INTEGER NOT NULL UNIQUE,
        company TEXT NOT NULL,
        fired_at INTEGER NOT NULL,
        channel TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_notifications_fired ON notifications(fired_at)",
    // Every URN we've ever laid eyes on, so restarts never re-notify and the
    // first crawl of a source can be marked backfilled instead of blasted.
    "CREATE TABLE IF NOT EXISTS seen (
        urn TEXT PRIMARY KEY,
        source TEXT NOT NULL,
        first_seen INTEGER NOT NULL,
        backfilled INTEGER NOT NULL DEFAULT 0
    )",
    "CREATE TABLE IF NOT EXISTS source_baselines (source TEXT PRIMARY KEY)",
    "CREATE TABLE IF NOT EXISTS listing_discoveries (urn TEXT PRIMARY KEY, discovered_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS source_cooldowns (source TEXT PRIMARY KEY, retry_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS workday_cooldowns (
        tenant TEXT PRIMARY KEY, retry_at INTEGER NOT NULL
    )",
    // Persist guest search rotation and rate limits alongside the seen set.
    "CREATE TABLE IF NOT EXISTS linkedin_guest_schedule (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        next_query INTEGER NOT NULL,
        strikes INTEGER NOT NULL,
        retry_at INTEGER NOT NULL
    )",
    // The settings row and this compact index are changed in one transaction.
    "CREATE TABLE IF NOT EXISTS search_filters (
       kind TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(kind,value)
    )",
    // Runtime settings: one row, JSON. config.toml is read-only in the
    // container, so this is where live edits land.
    "CREATE TABLE IF NOT EXISTS settings (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        json TEXT NOT NULL,
        updated_at INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS feedback (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        candidate_id INTEGER NOT NULL,
        action TEXT NOT NULL,
        at INTEGER NOT NULL
    )",
];

/// Additive migrations. Only an existing column can be skipped.
const MIGRATIONS: &[&str] = &[
    "ALTER TABLE candidates ADD COLUMN saved_at INTEGER",
    "CREATE INDEX IF NOT EXISTS idx_saved ON candidates(saved_at DESC) WHERE saved_at IS NOT NULL",
    "ALTER TABLE seen ADD COLUMN detail_read INTEGER NOT NULL DEFAULT 0",
    "ALTER TABLE seen ADD COLUMN detail_failures INTEGER NOT NULL DEFAULT 0",
    "ALTER TABLE candidates ADD COLUMN countries TEXT",
    "ALTER TABLE candidates ADD COLUMN match_terms TEXT",
    "ALTER TABLE candidates ADD COLUMN tags TEXT",
    // Structured facts, from the heuristics at ingest and refined by the LLM
    // pass. Separate columns rather than a JSON blob because every one of them
    // is something you filter and facet by, and SQLite cannot index into JSON
    // without extracting it on every row.
    "ALTER TABLE candidates ADD COLUMN role TEXT",
    "ALTER TABLE candidates ADD COLUMN level TEXT",
    "ALTER TABLE candidates ADD COLUMN years_min INTEGER",
    "ALTER TABLE candidates ADD COLUMN years_max INTEGER",
    "ALTER TABLE candidates ADD COLUMN work_mode TEXT",
    "ALTER TABLE candidates ADD COLUMN employment TEXT",
    // NULL means the LLM pass has not looked at this row yet. That is the whole
    // work queue — no separate table, and it survives a restart for free.
    "ALTER TABLE candidates ADD COLUMN enriched_at INTEGER",
    // Coarse geography — india / gulf / sea / europe / … See geo::REGIONS.
    // NULL means the location could not be resolved, which is its own case and
    // never means "somewhere else".
    "ALTER TABLE candidates ADD COLUMN region TEXT",
    // The ATS assessment (see ats.rs). Stored rather than recomputed so the
    // number the release engine acted on is the number the dashboard shows.
    "ALTER TABLE candidates ADD COLUMN verdict TEXT",
    "ALTER TABLE candidates ADD COLUMN reason TEXT",
    // Comma-delimited with leading and trailing commas, like tags, so a SQL
    // containment test cannot prefix-match.
    "ALTER TABLE candidates ADD COLUMN missing TEXT",
    "ALTER TABLE candidates ADD COLUMN dimensions TEXT",
    "CREATE INDEX IF NOT EXISTS idx_candidates_unenriched ON candidates(enriched_at) WHERE enriched_at IS NULL",
    // How many times dispatch has claimed this candidate and delivered nothing.
    // The budget is given back each time (see `unfire`), so this is the only
    // thing standing between a wrong SMTP password and the same post being
    // retried on every tick until it expires.
    "ALTER TABLE candidates ADD COLUMN send_failures INTEGER NOT NULL DEFAULT 0",
    // Named in `instant_stack` — see settings. Kept on the row rather than
    // recomputed because it is the reason this posting bypassed the floor and
    // the settling window, and a row should carry the reason it was treated the
    // way it was.
    "ALTER TABLE candidates ADD COLUMN instant INTEGER NOT NULL DEFAULT 0",
    // Everything one model call produces. A call costs money and seconds, and
    // the previous version spent both and then kept seven fields out of the
    // reply — so every field the model answers now has somewhere to live,
    // including the reply itself. `llm_raw` is the only copy of what was
    // actually said: a schema is a guess about what will matter later, and
    // re-reading a stored reply is free where re-asking is not.
    "ALTER TABLE candidates ADD COLUMN must_have TEXT",
    "ALTER TABLE candidates ADD COLUMN nice_to_have TEXT",
    "ALTER TABLE candidates ADD COLUMN responsibilities TEXT",
    "ALTER TABLE candidates ADD COLUMN domain TEXT",
    "ALTER TABLE candidates ADD COLUMN salary_min INTEGER",
    "ALTER TABLE candidates ADD COLUMN salary_max INTEGER",
    "ALTER TABLE candidates ADD COLUMN salary_currency TEXT",
    "ALTER TABLE candidates ADD COLUMN salary_period TEXT",
    "ALTER TABLE candidates ADD COLUMN visa_sponsorship INTEGER",
    "ALTER TABLE candidates ADD COLUMN red_flags TEXT",
    "ALTER TABLE candidates ADD COLUMN summary TEXT",
    "ALTER TABLE candidates ADD COLUMN llm_fit INTEGER",
    "ALTER TABLE candidates ADD COLUMN llm_fit_reason TEXT",
    "ALTER TABLE candidates ADD COLUMN llm_confidence REAL",
    "ALTER TABLE candidates ADD COLUMN llm_model TEXT",
    "ALTER TABLE candidates ADD COLUMN llm_prompt_tokens INTEGER",
    "ALTER TABLE candidates ADD COLUMN llm_completion_tokens INTEGER",
    "ALTER TABLE candidates ADD COLUMN llm_raw TEXT",
];

pub async fn connect(url: &str) -> anyhow::Result<SqlitePool> {
    // WAL matters here: N crawl loops, the release ticker and every web handler
    // write through one pool. In rollback-journal mode a writer also blocks
    // readers, which shows up as a dashboard that stalls mid-crawl.
    let opts = SqliteConnectOptions::from_str(url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(opts)
        .await?;
    for stmt in SCHEMA {
        sqlx::query(stmt).execute(&pool).await?;
    }
    // Additive migrations for databases created before a column existed.
    // SQLite has no ADD COLUMN IF NOT EXISTS, so a duplicate-column error here
    // is the expected "already migrated" case, not a failure.
    for stmt in MIGRATIONS {
        if let Err(e) = sqlx::query(stmt).execute(&pool).await {
            if !e
                .as_database_error()
                .is_some_and(|err| err.message().starts_with("duplicate column name:"))
            {
                return Err(e.into());
            }
        }
    }
    // Restrict the radar before sorting/limiting. Keep the original rows so a
    // change of scope takes effect immediately, including on a warm database.
    let mut tx = pool.begin().await?;
    sqlx::query("DROP VIEW IF EXISTS matching_candidates")
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!(
        "CREATE VIEW matching_candidates AS SELECT * FROM ({SEARCH_INDEX})
         WHERE in_country AND in_language AND experience_gap <= {}",
        crate::search::EXPERIENCE_MARGIN
    ))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    backfill_search(&pool).await?;
    Ok(pool)
}

/// Rebuild the index and heuristic facts once on older snapshots. SQLite
/// commits the version alongside the rows, so interrupted upgrades resume.
async fn backfill_search(pool: &SqlitePool) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *tx)
        .await?;
    let rows =
        sqlx::query_as::<_, Candidate>("SELECT * FROM candidates WHERE countries IS NULL OR ? < 1")
            .bind(version)
            .fetch_all(&mut *tx)
            .await?;
    for c in rows {
        let mut post = c.as_post();
        if c.source == "greenhouse" {
            post.body = crate::sources::common::strip_html(&post.body);
        }
        let mut facts = crate::enrich::heuristic(&post);
        if c.enriched_at.is_some() || matches!(c.status.as_str(), "sent" | "applied" | "dismissed")
        {
            let old = c.facts();
            facts.stack.extend(old.stack);
            facts.stack.sort();
            facts.stack.dedup();
        } else {
            sqlx::query("UPDATE candidates SET role=?, level=?, years_min=?, years_max=?, work_mode=?, employment=? WHERE id=?")
                .bind(&facts.role).bind(&facts.level).bind(facts.years_min).bind(facts.years_max)
                .bind(&facts.work_mode).bind(&facts.employment).bind(c.id).execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE candidates SET countries=?, tags=?, body=? WHERE id=?")
            .bind(country_index(c.location.as_deref()))
            .bind(crate::tags::encode(&facts.stack))
            .bind(post.body)
            .bind(c.id)
            .execute(&mut *tx)
            .await?;
    }
    // Version zero rows were fully re-read above. Recover missing language
    // tags on upgrades (Go in v2, C in v3) without touching actions or dates.
    if (1..3).contains(&version) {
        let mut last_id = 0_i64;
        loop {
            let rows: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
                "SELECT id,title,body,tags FROM candidates WHERE id>? AND
                 status NOT IN ('sent','applied','dismissed')
                 ORDER BY id LIMIT 64",
            )
            .bind(last_id)
            .fetch_all(&mut *tx)
            .await?;
            if rows.is_empty() {
                break;
            }
            for (id, title, body, stored) in rows {
                last_id = id;
                let mut tags = crate::tags::decode(stored.as_deref().unwrap_or_default());
                let old_count = tags.len();
                for language in
                    crate::tags::languages(&crate::tags::extract(&format!("{title}\n{body}")))
                {
                    if !tags.contains(&language) {
                        tags.push(language);
                    }
                }
                if tags.len() != old_count {
                    tags.sort();
                    sqlx::query("UPDATE candidates SET tags=? WHERE id=?")
                        .bind(crate::tags::encode(&tags))
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                }
            }
        }
    }
    if version < 3 {
        // Fill missing levels on retained openings without changing a previous assessment.
        let titles: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id,title FROM candidates WHERE level IS NULL
             AND status NOT IN ('applied','dismissed','sent')",
        )
        .fetch_all(&mut *tx)
        .await?;
        for (id, title) in titles {
            if crate::enrich::sde2_title(&title) {
                sqlx::query("UPDATE candidates SET level='mid' WHERE id=?")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        sqlx::query("PRAGMA user_version=3")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

fn country_index(location: Option<&str>) -> String {
    format!(
        ",{},",
        crate::geo::country_codes(location.unwrap_or_default()).join(",")
    )
}

/// Load the persisted IDF corpus.
pub async fn load_corpus(pool: &SqlitePool) -> anyhow::Result<crate::resume::Corpus> {
    let mut c = crate::resume::Corpus::default();
    let docs: Option<(i64,)> = sqlx::query_as("SELECT docs FROM corpus_meta WHERE id = 1")
        .fetch_optional(pool)
        .await?;
    c.docs = docs.map(|(d,)| d.max(0) as u64).unwrap_or(0);
    let rows: Vec<(String, i64)> = sqlx::query_as("SELECT term, df FROM corpus_terms")
        .fetch_all(pool)
        .await?;
    for (t, df) in rows {
        c.df.insert(t, df.max(0) as u64);
    }
    Ok(c)
}

/// Persist the corpus. Only terms seen at least `min_df` times are written:
/// singletons are most of the map and carry no discriminative weight yet, so
/// storing them would multiply the write for no ranking benefit.
pub async fn save_corpus(
    pool: &SqlitePool,
    c: &crate::resume::Corpus,
    min_df: u64,
) -> anyhow::Result<usize> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO corpus_meta (id, docs) VALUES (1, ?)
         ON CONFLICT(id) DO UPDATE SET docs = excluded.docs",
    )
    .bind(c.docs as i64)
    .execute(&mut *tx)
    .await?;

    let mut written = 0usize;
    for (term, df) in c.df.iter().filter(|(_, d)| **d >= min_df) {
        sqlx::query(
            "INSERT INTO corpus_terms (term, df) VALUES (?, ?)
             ON CONFLICT(term) DO UPDATE SET df = excluded.df",
        )
        .bind(term)
        .bind(*df as i64)
        .execute(&mut *tx)
        .await?;
        written += 1;
    }
    tx.commit().await?;
    Ok(written)
}

/// The stored settings row, or None on a fresh database.
pub async fn load_settings(pool: &SqlitePool) -> anyhow::Result<Option<crate::settings::Settings>> {
    let row: Option<(String,)> = sqlx::query_as("SELECT json FROM settings WHERE id = 1")
        .fetch_optional(pool)
        .await?;
    let Some((json,)) = row else { return Ok(None) };
    match serde_json::from_str(&json) {
        Ok(s) => Ok(Some(s)),
        Err(e) => {
            // A settings row we can't parse must not take the process down —
            // fall back to the config.toml seed and say so loudly.
            tracing::error!(%e, "stored settings unreadable; falling back to config.toml");
            Ok(None)
        }
    }
}

pub async fn save_settings(pool: &SqlitePool, s: &crate::settings::Settings) -> anyhow::Result<()> {
    use crate::search::Experience;
    let json = serde_json::to_string(s)?;
    let profile = crate::ats::Profile::from_resume(&s.resume, s.years_experience);
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO settings (id, json, updated_at) VALUES (1, ?, ?)
         ON CONFLICT(id) DO UPDATE SET json = excluded.json, updated_at = excluded.updated_at",
    )
    .bind(json)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM search_filters")
        .execute(&mut *tx)
        .await?;
    if let Some(years) = profile
        .years
        .filter(|_| s.search.experience != Experience::All)
    {
        let mode = if s.search.experience == Experience::Stated {
            "stated"
        } else {
            "profile"
        };
        sqlx::query("INSERT INTO search_filters(kind,value) VALUES(?,?)")
            .bind(mode)
            .bind(years.to_string())
            .execute(&mut *tx)
            .await?;
    }
    // Store each member of the grouped control separately so every saved
    // search consumer (including alert delivery) uses the same OR semantics.
    let languages = s
        .search
        .languages
        .iter()
        .flat_map(|l| l.split('/'))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for (kind, values) in [("country", &s.search.countries), ("language", &languages)] {
        for value in values {
            sqlx::query("INSERT INTO search_filters(kind,value) VALUES(?,?)")
                .bind(kind)
                .bind(value)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// A successful empty first crawl is still a baseline. Retain compatibility
/// with stored databases that only recorded individual jobs.
pub async fn has_baseline(pool: &SqlitePool, source: &str) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM source_baselines WHERE source=?)
                            OR EXISTS(SELECT 1 FROM seen WHERE source=?)",
    )
    .bind(source)
    .bind(source)
    .fetch_one(pool)
    .await?)
}

pub async fn record_baseline(pool: &SqlitePool, source: &str) -> anyhow::Result<()> {
    sqlx::query("INSERT OR IGNORE INTO source_baselines(source) VALUES (?)")
        .bind(source)
        .execute(pool)
        .await?;
    Ok(())
}

/// A read-only snapshot allows quick metadata checks before fetching large descriptions.
/// The insert during ingestion remains the final authority on duplicates.
pub async fn seen_keys(
    pool: &SqlitePool,
    source: &str,
) -> anyhow::Result<std::collections::HashSet<String>> {
    let rows: Vec<String> = sqlx::query_scalar("SELECT urn FROM seen WHERE source = ?")
        .bind(source)
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().collect())
}

/// The Workday list and its detail endpoint are independent. A seen ID
/// prevents duplicate alerts, but cannot prove we read the description.
#[derive(Debug, Clone, Copy)]
pub struct DetailHistory {
    pub first_seen: i64,
    pub stored: bool,
    pub complete: bool,
    pub failures: i64,
}

pub async fn workday_history(
    pool: &SqlitePool,
) -> anyhow::Result<std::collections::HashMap<String, DetailHistory>> {
    let rows: Vec<(String, i64, bool, bool, i64, Option<String>)> = sqlx::query_as(
        "SELECT s.urn, s.first_seen, c.id IS NOT NULL,
            s.detail_read OR s.detail_failures >= 3 OR
            (c.id IS NOT NULL AND (length(trim(c.body))>0 OR c.status IN ('applied','dismissed','sent'))),
            s.detail_failures, c.url
         FROM seen s LEFT JOIN candidates c ON c.urn=s.urn WHERE s.source='workday'"
    ).fetch_all(pool).await?;
    let mut history = std::collections::HashMap::with_capacity(rows.len());
    for (urn, first_seen, stored, complete, failures, url) in rows {
        let detail = DetailHistory {
            first_seen,
            stored,
            complete,
            failures,
        };
        history.insert(urn, detail);
        // Older versions sometimes used a different ID from the detail page.
        if let Some(url) = url.filter(|_| complete) {
            history.insert(url, detail);
        }
    }
    Ok(history)
}

/// Another crawler may have saved just the title while a description was in flight.
/// A description already in hand costs no further requests, even after three failures.
pub async fn pending_workday_detail(
    pool: &SqlitePool,
    urn: &str,
    cutoff: i64,
) -> anyhow::Result<Option<DetailHistory>> {
    let history: Option<(i64, bool, i64)> = sqlx::query_as(
        "SELECT s.first_seen, c.id IS NOT NULL, s.detail_failures
         FROM seen s LEFT JOIN candidates c ON c.urn=s.urn
         WHERE s.urn=? AND s.source='workday' AND s.first_seen>=? AND s.detail_read=0
           AND (c.id IS NULL OR (trim(c.body)='' AND c.status NOT IN ('sent','applied','dismissed')))",
    )
    .bind(urn)
    .bind(cutoff)
    .fetch_optional(pool)
    .await?;
    Ok(history.map(|(first_seen, stored, failures)| DetailHistory {
        first_seen,
        stored,
        complete: false,
        failures,
    }))
}

pub async fn record_detail(pool: &SqlitePool, urn: &str, complete: bool) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE seen SET detail_read=?, detail_failures=detail_failures+?
                  WHERE urn=? AND source='workday' AND detail_read=0",
    )
    .bind(complete)
    .bind(i64::from(!complete))
    .bind(urn)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn earliest_discovery(pool: &SqlitePool, urn: &str, at: i64) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE seen SET first_seen=? WHERE urn=? AND first_seen>?")
        .bind(at)
        .bind(urn)
        .bind(at)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE candidates SET detected_at=? WHERE urn=? AND detected_at>?")
        .bind(at)
        .bind(urn)
        .bind(at)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Records the URN. Returns true if it was newly inserted (i.e. genuinely new to us).
pub async fn record_seen(
    pool: &SqlitePool,
    urn: &str,
    source: &str,
    backfilled: bool,
    first_seen: i64,
) -> anyhow::Result<bool> {
    let res = sqlx::query(
        "INSERT INTO seen (urn, source, first_seen, backfilled)
         VALUES (?, ?, ?, ?) ON CONFLICT(urn) DO NOTHING",
    )
    .bind(urn)
    .bind(source)
    .bind(first_seen)
    .bind(backfilled as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

#[allow(clippy::too_many_arguments)]
#[derive(Default)]
pub struct NewCandidate {
    pub urn: String,
    pub source: String,
    pub url: String,
    pub title: String,
    pub company: String,
    pub location: Option<String>,
    pub body: String,
    pub score: f64,
    pub priority: f64,
    pub tier: String,
    pub detected_at: i64,
    pub posted_at: Option<i64>,
    pub expires_at: i64,
    pub settle_until: i64,
    pub apply_kind: String,
    pub apply_target: Option<String>,
    pub draft_subject: Option<String>,
    pub draft_body: Option<String>,
    /// Names a technology from `instant_stack`.
    pub instant: bool,
    pub match_terms: Option<String>,
    pub tags: Option<String>,
    /// The heuristic reading, done at ingest so the filters work immediately.
    /// The LLM pass refines these later; see `enrich`.
    pub role: Option<String>,
    pub level: Option<String>,
    pub years_min: Option<i64>,
    pub years_max: Option<i64>,
    pub work_mode: Option<String>,
    pub employment: Option<String>,
    pub region: Option<String>,
    /// The ATS assessment at ingest. The LLM pass may sharpen it later.
    pub verdict: Option<String>,
    pub reason: Option<String>,
    pub missing: Option<String>,
    pub dimensions: Option<String>,
}

/// `status` is 'scored' for live detections and 'backfilled' for the first
/// crawl of a source. Backfilled rows are visible on the dashboard but are
/// excluded from `eligible()`, so history populates the radar without ever
/// firing a notification.
pub async fn insert_candidate(
    pool: &SqlitePool,
    c: &NewCandidate,
    status: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO candidates
         (urn, source, url, title, company, location, body, score, priority, tier, status,
          detected_at, posted_at, expires_at, settle_until, apply_kind, apply_target,
          draft_subject, draft_body, match_terms, tags,
          role, level, years_min, years_max, work_mode, employment, region,
          verdict, reason, missing, dimensions, instant, countries)
         VALUES (?,?,?,?,?,?,?,?,?,?, ?, ?,?,?,?,?,?,?,?,?,?, ?,?,?,?,?,?,?, ?,?,?,?, ?,?)
         ON CONFLICT(urn) DO UPDATE SET
            body=excluded.body, location=excluded.location, countries=excluded.countries,
            region=excluded.region, posted_at=COALESCE(excluded.posted_at,candidates.posted_at),
            score=excluded.score, tier=excluded.tier, priority=excluded.priority,
            match_terms=excluded.match_terms, tags=excluded.tags, role=excluded.role, level=excluded.level,
            years_min=excluded.years_min, years_max=excluded.years_max,
            work_mode=excluded.work_mode, employment=excluded.employment,
            verdict=excluded.verdict, reason=excluded.reason, missing=excluded.missing,
            dimensions=excluded.dimensions, instant=excluded.instant
         WHERE candidates.source='workday' AND excluded.source='workday'
           AND trim(candidates.body)='' AND excluded.body!=''
           AND candidates.status NOT IN ('sent','applied','dismissed')",
    )
    .bind(&c.urn)
    .bind(&c.source)
    .bind(&c.url)
    .bind(&c.title)
    .bind(&c.company)
    .bind(&c.location)
    .bind(&c.body)
    .bind(c.score)
    .bind(c.priority)
    .bind(&c.tier)
    .bind(status)
    .bind(c.detected_at)
    .bind(c.posted_at)
    .bind(c.expires_at)
    .bind(c.settle_until)
    .bind(&c.apply_kind)
    .bind(&c.apply_target)
    .bind(&c.draft_subject)
    .bind(&c.draft_body)
    .bind(&c.match_terms)
    .bind(&c.tags)
    .bind(&c.role)
    .bind(&c.level)
    .bind(c.years_min)
    .bind(c.years_max)
    .bind(&c.work_mode)
    .bind(&c.employment)
    .bind(&c.region)
    .bind(&c.verdict)
    .bind(&c.reason)
    .bind(&c.missing)
    .bind(&c.dimensions)
    .bind(c.instant)
    .bind(country_index(c.location.as_deref()))
    .execute(pool)
    .await?;
    Ok(())
}

/// Expire anything past its TTL that never made it out.
pub async fn expire_stale(pool: &SqlitePool) -> anyhow::Result<u64> {
    let res = sqlx::query(
        "UPDATE candidates SET status = 'expired'
         WHERE status = 'scored' AND expires_at <= ?",
    )
    .bind(now())
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Notifications fired in the trailing hour = spent budget.
pub async fn budget_used(pool: &SqlitePool) -> anyhow::Result<i64> {
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM notifications WHERE fired_at > ?")
        .bind(now() - 3600)
        .fetch_one(pool)
        .await?;
    Ok(n)
}

pub async fn poster_used(pool: &SqlitePool, company: &str) -> anyhow::Result<i64> {
    let (n,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM notifications WHERE company = ? AND fired_at > ?")
            .bind(company)
            .bind(now() - 3600)
            .fetch_one(pool)
            .await?;
    Ok(n)
}

/// Eligible pool for the release engine, best first. Marginal tier is excluded
/// from the instant path; it only leaves via the hourly digest.
pub async fn eligible(pool: &SqlitePool) -> anyhow::Result<Vec<Candidate>> {
    let rows = sqlx::query_as::<_, Candidate>(
        // `instant = 1` is the second way in: a posting naming something on the
        // watch list is released whatever it scored, because you asked for it
        // by name rather than by fit.
        "SELECT * FROM matching_candidates
         WHERE status = 'scored' AND (tier != 'marginal' OR instant = 1)
           AND settle_until <= ? AND expires_at > ?
         ORDER BY priority DESC",
    )
    .bind(now())
    .bind(now())
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// What the dashboard is asking the radar to show.
///
/// Filtering happens in SQL rather than over the already-rendered list: the
/// query is capped at a few hundred rows, so filtering after the cap would
/// search only the newest slice and quietly miss matches further back in the
/// window.
#[derive(Debug, Default, Clone)]
pub struct RadarFilter {
    /// Inspect jobs omitted solely by saved experience, without changing delivery or preferences.
    pub outside_experience: bool,
    pub sde2: bool,
    /// Temporary language focus. Independent of persistent Search and stack OR chips.
    pub language: String,
    /// Free text over title, company, location and the matched resume terms.
    pub q: String,
    pub source: String,
    pub status: String,
    pub tier: String,
    pub min_score: f64,
    /// Selected tech chips. These OR together: chips are a net for scanning,
    /// not a sieve — picking Go and Rust should widen the board to both.
    pub tags: Vec<String>,

    // ---- structured facts (see enrich.rs) ----
    // These AND with everything else but OR within themselves, for the same
    // reason as the tags: picking "backend" and "sre" means "either of those",
    // and the intersection would always be empty.
    pub roles: Vec<String>,
    pub levels: Vec<String>,
    pub work_modes: Vec<String>,
    pub regions: Vec<String>,
    pub verdicts: Vec<String>,
    /// "how much experience are they asking for" as a band you can sit inside.
    /// A listing with no stated years passes both, because filtering it out
    /// would be filtering on how the description was written.
    pub years_max_wanted: Option<i64>,
    pub years_min_wanted: Option<i64>,

    pub sort: Sort,
}

/// How the radar list is ordered.
///
/// Two questions, and they want opposite orderings. "What just landed" is a
/// feed — you read it newest first and stop when you reach what you saw last
/// time. "What is worth my afternoon" is a ranking, and the best match from six
/// hours ago beats a fresh mediocre one. Defaulting to either and offering no
/// choice makes the other question unanswerable.
///
/// Every variant orders entirely in SQL, so what you see is the true top N of
/// the whole window rather than the window's first N re-sorted. Sorting a
/// LIMITed page in the client looks identical and is quietly wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// Most recently posted first.
    #[default]
    Newest,
    /// Oldest first — for working back through a backlog without losing
    /// your place as new things arrive at the other end.
    Oldest,
    /// Highest match score first.
    Score,
}

impl Sort {
    pub fn parse(s: &str) -> Sort {
        match s.trim().to_lowercase().as_str() {
            "oldest" => Sort::Oldest,
            "score" => Sort::Score,
            _ => Sort::Newest,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Sort::Newest => "newest",
            Sort::Oldest => "oldest",
            Sort::Score => "score",
        }
    }

    /// The ORDER BY clause. Not user input — this is a fixed string chosen by a
    /// closed enum, which is why interpolating it is safe.
    ///
    /// Every ordering ends in `id` so it is total. Without that, rows with the
    /// same score (or the same timestamp, which is common — a board publishes a
    /// dozen listings in the same second) come back in whatever order SQLite
    /// felt like, and shuffle between refreshes under someone's cursor.
    fn clause(&self, found: bool) -> &'static str {
        match self {
            Sort::Newest if found => "detected_at DESC, posted_at DESC, id DESC",
            Sort::Oldest if found => "detected_at ASC, posted_at ASC, id ASC",
            Sort::Score if found => "score DESC, detected_at DESC, id DESC",
            Sort::Newest => {
                "posted_at / 86400 DESC,
                source IN ('workday','linkedin_guest','amazon') ASC, posted_at DESC,
                detected_at DESC, id DESC"
            }
            Sort::Oldest => "posted_at ASC, id ASC",
            Sort::Score => "score DESC, posted_at DESC, id DESC",
        }
    }
}

/// One cutoff for the list, counts, facets and bulk actions. Discovery
/// time and publication time answer different questions on date-only boards.
#[derive(Clone, Copy)]
pub struct RadarWindow {
    pub hours: i64,
    pub found: bool,
    cutoff: i64,
}

impl RadarWindow {
    pub fn new(hours: i64, found: bool) -> Self {
        Self {
            hours,
            found,
            cutoff: now() - hours * 3600,
        }
    }

    fn predicate(self) -> &'static str {
        if self.found {
            "detected_at > ? AND detected_at <= unixepoch() AND (posted_at IS NULL OR posted_at <= unixepoch())"
        } else if self.hours < 24 {
            "posted_at > ? AND posted_at <= unixepoch() AND source IN ('greenhouse','lever','ashby','smartrecruiters','oracle','linkedin_voyager')"
        } else {
            "posted_at > ? AND posted_at <= unixepoch()"
        }
    }
}

/// Opt-in phone delivery can skip settling but never includes first-run history.
pub async fn fresh_matches(pool: &SqlitePool, floor: f64) -> anyhow::Result<Vec<Candidate>> {
    Ok(sqlx::query_as::<_, Candidate>(&format!(
        "SELECT * FROM matching_candidates WHERE {} AND status='scored' AND expires_at>unixepoch()
         AND (instant=1 OR score>=?) ORDER BY posted_at DESC, score DESC, id DESC",
        RadarWindow::new(1, false).predicate()
    ))
    .bind(now() - 3600)
    .bind(floor)
    .fetch_all(pool)
    .await?)
}

#[cfg(test)]
pub async fn recent_filtered(
    pool: &SqlitePool,
    range: RadarWindow,
    f: &RadarFilter,
    limit: usize,
) -> anyhow::Result<Vec<Candidate>> {
    Ok(radar_matches(pool, range, f, limit).await?.items)
}

/// Counts before pagination. Each stage is a subset of the preceding stage.
/// The weekly base uses the same dismissed/active scope as the result list.
#[derive(Default, serde::Serialize, Debug)]
pub struct RadarBreakdown {
    pub retained: usize,
    pub in_country: usize,
    pub in_language: usize,
    pub in_window: usize,
    pub before_experience: usize,
    pub sde2: usize,
    pub nearby: usize,
    /// Same filters, time span and snapshot, with only the timeline changed.
    pub posted: usize,
    pub discovered: usize,
}

#[derive(Default)]
pub struct RadarMatches {
    pub breakdown: RadarBreakdown,
    pub items: Vec<Candidate>,
    pub language_counts: HashMap<String, usize>,
    pub all_languages: usize,
    pub weekly_matching: usize,
    pub excluded_experience: usize,
    pub matching: usize,
    pub total_in_window: i64,
    pub sources: BTreeSet<String>,
    pub statuses: BTreeSet<String>,
    pub tags: HashMap<String, i64>,
    pub roles: HashMap<String, i64>,
    pub levels: HashMap<String, i64>,
    pub work_modes: HashMap<String, i64>,
    pub regions: HashMap<String, i64>,
    pub verdicts: HashMap<String, i64>,
    pub gaps: HashMap<String, i64>,
}

#[derive(sqlx::FromRow)]
struct RadarIndexRow {
    id: i64,
    title: String,
    source: String,
    status: String,
    tags: Option<String>,
    role: Option<String>,
    level: Option<String>,
    work_mode: Option<String>,
    region: Option<String>,
    verdict: Option<String>,
    missing: Option<String>,
    matches_filters: bool,
    in_window: bool,
    posted: bool,
    discovered: bool,
    in_week: bool,
    experience_gap: Option<f64>,
}

impl RadarMatches {
    /// Collect filter choices and decide whether this row belongs in the feed.
    /// Language counts include all matches for the other controls. The advanced
    /// choices stay available when narrowing to a specific role or technology.
    fn include(&mut self, mut row: RadarIndexRow, f: &RadarFilter, sde2_only: bool) -> bool {
        let fits_experience = row
            .experience_gap
            .is_some_and(|gap| gap <= crate::search::EXPERIENCE_MARGIN);
        let selected = fits_experience != f.outside_experience;
        if row.in_window && selected {
            self.statuses.insert(row.status.clone());
            self.sources.insert(row.source);
        }
        if (row.status == "dismissed") != (f.status == "dismissed") {
            return false;
        }
        self.breakdown.in_language += 1;
        self.breakdown.in_window += usize::from(row.in_window);
        let tags = row
            .tags
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .filter(|t| !t.is_empty())
            .collect::<BTreeSet<_>>();
        let focused = f.language.is_empty()
            || tags
                .iter()
                .any(|t| crate::tags::language_matches(&f.language, t));
        if row.matches_filters {
            let sde2 = crate::enrich::sde2_title(&row.title);
            if focused && selected && row.in_window && sde2 {
                self.breakdown.sde2 += 1;
            }
            row.matches_filters = !sde2_only || sde2;
        }
        if focused && row.matches_filters {
            self.breakdown.before_experience += usize::from(row.in_window);
            if selected {
                self.weekly_matching += usize::from(row.in_week);
                self.breakdown.posted += usize::from(row.posted);
                self.breakdown.discovered += usize::from(row.discovered);
                if fits_experience
                    && row.in_window
                    && row.experience_gap.is_some_and(|gap| gap > 0.0)
                {
                    self.breakdown.nearby += 1;
                }
            } else if row.in_window && !fits_experience {
                self.excluded_experience += 1;
            }
        }
        if !row.in_window || !selected {
            return false;
        }
        self.total_in_window += 1;
        if row.matches_filters {
            self.all_languages += 1;
            if tags.contains("C") || tags.contains("C++") {
                *self
                    .language_counts
                    .entry(crate::tags::C_GROUP.to_owned())
                    .or_default() += 1;
            }
            for &tag in &tags {
                if crate::tags::is_language(tag) {
                    *self.language_counts.entry(tag.to_owned()).or_default() += 1;
                }
            }
        }
        if !focused {
            return false;
        }

        for tag in tags {
            *self.tags.entry(tag.to_owned()).or_default() += 1;
        }
        for (counts, value) in [
            (&mut self.roles, row.role),
            (&mut self.levels, row.level),
            (&mut self.work_modes, row.work_mode),
            (&mut self.regions, row.region),
            (&mut self.verdicts, row.verdict),
        ] {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                *counts.entry(value).or_default() += 1;
            }
        }
        if !row.matches_filters {
            return false;
        }
        self.matching += 1;
        if !matches!(row.status.as_str(), "dismissed" | "applied" | "sent") {
            for item in crate::tags::decode(row.missing.as_deref().unwrap_or_default()) {
                if !item.contains("year") && !item.contains("level") && !item.contains("background")
                {
                    *self.gaps.entry(item).or_default() += 1;
                }
            }
        }
        true
    }
}

/// Scan the retained week for all facets and totals. Filter in SQL
/// before limiting, then load descriptions only for the displayed page.
pub async fn radar_matches(
    pool: &SqlitePool,
    range: RadarWindow,
    f: &RadarFilter,
    limit: usize,
) -> anyhow::Result<RadarMatches> {
    let mut tx = pool.begin().await?;
    let result = radar_snapshot(&mut tx, range, f, limit, None, "").await?;
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn radar_snapshot(
    tx: &mut sqlx::SqliteConnection,
    range: RadarWindow,
    f: &RadarFilter,
    limit: usize,
    mut explain: Option<&mut HashMap<i64, &'static str>>,
    review: &str,
) -> anyhow::Result<RadarMatches> {
    let search_gate = match review {
        "country" => "in_language",
        "language" => "in_country",
        _ => "in_country AND in_language",
    };
    let cutoff = range.cutoff;
    let posted = RadarWindow {
        found: false,
        ..range
    }
    .predicate();
    let discovered = RadarWindow {
        found: true,
        ..range
    }
    .predicate();
    let window = if range.found { "discovered" } else { "posted" };
    let week = RadarWindow::new(24 * crate::config::MAX_JOB_DAYS, range.found);
    // Missing dates participate in retention and discovery only. Keep the
    // pool identical for both counts, including while the user switches tabs.
    let retained =
        "COALESCE(posted_at, detected_at) > ? AND (posted_at IS NULL OR posted_at <= unixepoch())";
    let like = format!("%{}%", f.q.to_lowercase());
    // An exact language query should find Golang in a description without
    // counting Google or Django as evidence of Go.
    let language = crate::tags::language_label(&f.q);
    let language_query = language.map(crate::tags::needle);
    // An exact level query matches the same title variants as the SDE-2 filter.
    let sde2_query = crate::enrich::sde2_query(&f.q);

    // The tag clause is the one part that cannot be a fixed string: it is an OR
    // over however many chips are selected. Built with placeholders and bound
    // below — never interpolated, since these values arrive from a query string.
    let tag_clause = if f.tags.is_empty() {
        String::new()
    } else {
        let ors = f
            .tags
            .iter()
            .map(|_| "instr(COALESCE(tags, ''), ?) > 0")
            .collect::<Vec<_>>()
            .join(" OR ");
        format!(" AND ({ors})")
    };

    // One IN (?,?,?) clause per selected fact, built from placeholders and
    // bound — never interpolated. The column names come from this file, the
    // values come from a URL.
    let in_clause = |col: &str, vals: &[String]| -> String {
        if vals.is_empty() {
            String::new()
        } else {
            let marks = vec!["?"; vals.len()].join(",");
            format!(" AND {col} IN ({marks})")
        }
    };
    let role_clause = in_clause("role", &f.roles);
    let level_clause = in_clause("level", &f.levels);
    let mode_clause = in_clause("work_mode", &f.work_modes);
    let region_clause = in_clause("region", &f.regions);
    let verdict_clause = in_clause("verdict", &f.verdicts);

    // A listing that states no years passes either bound. Dropping those would
    // be filtering on how the description was written, not on the job.
    let years_clause = {
        let mut c = String::new();
        if f.years_max_wanted.is_some() {
            c.push_str(" AND (years_min IS NULL OR years_min <= ?)");
        }
        if f.years_min_wanted.is_some() {
            c.push_str(" AND (years_max IS NULL OR years_max >= ?)");
        }
        c
    };

    let sql = format!(
        "SELECT id, title, source, status, tags, role, level, work_mode, region, verdict, missing,
         experience_gap, {window} AS in_window, posted, discovered,
         COALESCE(({week_window}), 0) AS in_week,
         COALESCE((? = '' OR source = ?)
           AND (? = '' OR status = ?)
           AND (? = '' OR tier = ?)
           AND score >= ?
           AND CASE WHEN ? THEN instr(tags, ',C,') > 0 OR instr(tags, ',C++,') > 0
               WHEN ? IS NOT NULL THEN instr(COALESCE(tags,''), ?) > 0
               ELSE (? = '' OR (
                 lower(title) LIKE ?
              OR lower(company) LIKE ?
              OR lower(COALESCE(location, '')) LIKE ?
              OR lower(COALESCE(match_terms, '')) LIKE ?
           )) END
         {tag_clause}{role_clause}{level_clause}{mode_clause}{region_clause}{verdict_clause}{years_clause},
         0) AS matches_filters
         FROM (SELECT *, COALESCE(({posted}), 0) AS posted,
                         COALESCE(({discovered}), 0) AS discovered
               FROM ({SEARCH_INDEX}) WHERE {search_gate} AND {retained})
         ORDER BY {order}",
        week_window = week.predicate(),
        order = f.sort.clause(range.found)
    );

    let mut query = sqlx::query_as::<_, RadarIndexRow>(&sql)
        .bind(week.cutoff)
        .bind(&f.source)
        .bind(&f.source)
        .bind(&f.status)
        .bind(&f.status)
        .bind(&f.tier)
        .bind(&f.tier)
        .bind(f.min_score)
        .bind(language == Some(crate::tags::C_GROUP))
        .bind(&language_query)
        .bind(&language_query)
        .bind(if sde2_query { "" } else { f.q.as_str() })
        .bind(&like)
        .bind(&like)
        .bind(&like)
        .bind(&like);

    for t in &f.tags {
        query = query.bind(crate::tags::needle(t));
    }
    // Bound in the same order the clauses were appended above.
    for v in f
        .roles
        .iter()
        .chain(&f.levels)
        .chain(&f.work_modes)
        .chain(&f.regions)
        .chain(&f.verdicts)
    {
        query = query.bind(v.clone());
    }
    if let Some(n) = f.years_max_wanted {
        query = query.bind(n);
    }
    if let Some(n) = f.years_min_wanted {
        query = query.bind(n);
    }

    // Count before the saved country and language restrictions without
    // transferring every unrelated job. Keep both reads in one snapshot.
    let (retained, in_country): (i64, i64) = sqlx::query_as(&format!(
        "SELECT count(*), count(*) FILTER (WHERE in_country)
         FROM ({SEARCH_INDEX}) WHERE {retained} AND (status='dismissed')=?"
    ))
    .bind(week.cutoff)
    .bind(f.status == "dismissed")
    .fetch_one(&mut *tx)
    .await?;
    let index = query
        .bind(cutoff)
        .bind(cutoff)
        .bind(week.cutoff)
        .fetch_all(&mut *tx)
        .await?;
    let mut results = RadarMatches::default();
    results.breakdown.retained = retained as usize;
    results.breakdown.in_country = in_country as usize;
    let mut ids = Vec::new();
    for row in index {
        let id = row.id;
        if let Some(reasons) = explain.as_deref_mut() {
            let fits = row
                .experience_gap
                .is_some_and(|gap| gap <= crate::search::EXPERIENCE_MARGIN);
            let reason = if (row.status == "dismissed") != (f.status == "dismissed") {
                "status"
            } else if fits == f.outside_experience {
                "experience"
            } else if !row.in_window {
                "window"
            } else {
                "filters"
            };
            reasons.insert(id, reason);
        }
        if results.include(row, f, f.sde2 || sde2_query) {
            if let Some(reasons) = explain.as_deref_mut() {
                reasons.insert(id, if ids.len() < limit { "shown" } else { "page" });
            }
            if ids.len() >= limit {
                continue;
            }
            ids.push(id);
        }
    }
    if explain.is_some() {
        return Ok(results);
    }
    // The JSON array carries the SQL sort order through the primary-key lookup.
    results.items = sqlx::query_as::<_, Candidate>(
        "SELECT c.* FROM json_each(?) page JOIN candidates c ON c.id=page.value ORDER BY page.key",
    )
    .bind(serde_json::to_string(&ids)?)
    .fetch_all(&mut *tx)
    .await?;
    Ok(results)
}

/// How many rows the radar is holding, for the dashboard counter.
pub async fn recent_count(pool: &SqlitePool, range: RadarWindow) -> anyhow::Result<i64> {
    let (n,): (i64,) = sqlx::query_as(&format!(
        "SELECT COUNT(*) FROM matching_candidates WHERE {} AND status != 'dismissed'",
        range.predicate()
    ))
    .bind(range.cutoff)
    .fetch_one(pool)
    .await?;
    Ok(n)
}

/// Drop rows far outside any window anyone looks at. `seen` is deliberately
/// NOT pruned — it is what stops a re-crawl from re-notifying, so it has to
/// outlive the candidate row.
pub async fn prune_candidates(pool: &SqlitePool, older_than_secs: i64) -> anyhow::Result<u64> {
    let cutoff = now() - older_than_secs;
    let mut tx = pool.begin().await?;
    let res = sqlx::query("DELETE FROM candidates WHERE COALESCE(posted_at, detected_at) < ?")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM job_trace WHERE COALESCE(posted,first_at) < ?")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM listing_discoveries WHERE discovered_at < ?")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
    // Keep recent alert claims for the rolling budget even when the listing ages out.
    sqlx::query("DELETE FROM notifications WHERE fired_at < ?")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM feedback WHERE at < ?")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(res.rows_affected())
}

/// Delete rows the location gate would reject today.
///
/// The gate at ingest only ever looks at arrivals, so switching "only India"
/// on leaves every posting that was stored while it was off — the board stays
/// full of the jobs you just said you did not want, and nothing you can click
/// explains why. This is that switch applied backwards.
///
/// Deleting rather than hiding, because the request is "remove them". Rows you
/// have already acted on are left alone: what you sent or applied to is a
/// record of something you did, not a suggestion to be withdrawn.
pub async fn purge_outside_locations(
    pool: &SqlitePool,
    s: &crate::settings::Settings,
) -> anyhow::Result<u64> {
    if !s.search.countries.is_empty() || s.location_policy != "require" || s.locations.is_empty() {
        return Ok(0);
    }
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT * FROM candidates WHERE saved_at IS NULL AND status NOT IN ('sent', 'applied')",
    )
    .fetch_all(pool)
    .await?;

    // The same function the pipeline uses, on a post rebuilt from the row, so
    // the board can never disagree with the gate about what is in India.
    let doomed: Vec<i64> = rows
        .iter()
        .filter(|c| {
            crate::score::location_verdict(&c.as_post(), s)
                == crate::score::LocationVerdict::Rejected
        })
        .map(|c| c.id)
        .collect();

    let mut removed = 0u64;
    for chunk in doomed.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let sql = format!("DELETE FROM candidates WHERE id IN ({marks}) AND saved_at IS NULL AND status NOT IN ('sent','applied')");
        let mut q = sqlx::query(&sql);
        for id in chunk {
            q = q.bind(id);
        }
        removed += q.execute(pool).await?.rows_affected();
    }
    Ok(removed)
}

/// The shortlist is independent of changing search preferences, but follows
/// the same retention policy. A save must never restart the alert lifecycle.
pub async fn saved(pool: &SqlitePool) -> anyhow::Result<Vec<Candidate>> {
    Ok(sqlx::query_as::<_, Candidate>(
        "SELECT * FROM candidates WHERE saved_at IS NOT NULL
         AND status NOT IN ('applied','sent','dismissed')
         AND COALESCE(posted_at,detected_at) > ?
         ORDER BY saved_at DESC, id DESC",
    )
    .bind(now() - crate::config::MAX_JOB_DAYS * 86400)
    .fetch_all(pool)
    .await?)
}

pub async fn set_saved(pool: &SqlitePool, id: i64, saved: bool) -> anyhow::Result<bool> {
    let result = sqlx::query(
        "UPDATE candidates SET saved_at = CASE WHEN ? THEN COALESCE(saved_at,unixepoch()) END
         WHERE id=? AND status NOT IN ('applied','sent','dismissed')
         AND COALESCE(posted_at,detected_at) > ?",
    )
    .bind(saved)
    .bind(id)
    .bind(now() - crate::config::MAX_JOB_DAYS * 86400)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// The UI freezes these IDs when the user starts confirmation. A listing
/// arriving between the two clicks must never be swept up by this update.
pub async fn dismiss_ids(pool: &SqlitePool, ids: &[i64]) -> anyhow::Result<u64> {
    let mut tx = pool.begin().await?;
    let mut count = 0;
    for chunk in ids.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "UPDATE candidates SET status = 'dismissed'
            WHERE id IN ({marks}) AND saved_at IS NULL AND status NOT IN ('applied','sent','dismissed')"
        );
        let mut q = sqlx::query(&sql);
        for id in chunk {
            q = q.bind(id);
        }
        count += q.execute(&mut *tx).await?.rows_affected();
    }
    tx.commit().await?;
    Ok(count)
}

pub async fn get(pool: &SqlitePool, id: i64) -> anyhow::Result<Option<Candidate>> {
    let row = sqlx::query_as::<_, Candidate>("SELECT * FROM candidates WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row)
}

/// Atomically fire: mark notified + log the notification. UNIQUE(candidate_id)
/// guarantees exactly-once even if two ticks race.
pub async fn mark_fired(pool: &SqlitePool, c: &Candidate) -> anyhow::Result<bool> {
    let mut tx = pool.begin().await?;
    let ins = sqlx::query(
        // 'pending' rather than 'ntfy+email': at this point the slot is claimed
        // and nothing has been sent. `record_channel` writes what was actually
        // delivered, and `unfire` removes the row when nothing was.
        "INSERT INTO notifications (candidate_id, company, fired_at, channel)
         VALUES (?, ?, ?, 'pending') ON CONFLICT(candidate_id) DO NOTHING",
    )
    .bind(c.id)
    .bind(&c.company)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    if ins.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(false);
    }
    let updated = sqlx::query("UPDATE candidates SET status = 'notified', notified_at = ? WHERE id = ? AND status='scored'")
        .bind(now())
        .bind(c.id)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

/// Give back a slot whose dispatch delivered nothing.
///
/// The claim has to happen before the send — it is the `INSERT` that makes
/// firing exactly-once when two ticks race — which means a claim that turns out
/// to be undeliverable has to be handed back, or the notification row stands as
/// a record of something nobody was ever told. That row *is* the hourly budget,
/// and UNIQUE(candidate_id) means it can never fire again: an unset
/// SMTP_PASSWORD was enough to spend every slot, every hour, on silence.
///
/// Returns how many times delivery has now failed for this candidate.
pub async fn unfire(pool: &SqlitePool, id: i64) -> anyhow::Result<i64> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM notifications WHERE candidate_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    // Back to 'scored' is back into `eligible` — the next tick will try again,
    // which is the point: the post is still worth sending.
    sqlx::query(
        "UPDATE candidates
            SET status = 'scored', notified_at = NULL, send_failures = send_failures + 1
          WHERE id = ? AND status='notified'",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let (failures,): (i64,) = sqlx::query_as("SELECT send_failures FROM candidates WHERE id = ?")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(failures)
}

/// Record which channels actually delivered.
///
/// The claim is written as 'pending' because at that moment nothing has been
/// sent yet. This is the correction, and it makes the notifications table an
/// honest log of what went out rather than of what was attempted.
pub async fn record_channel(pool: &SqlitePool, id: i64, channel: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE notifications SET channel = ? WHERE candidate_id = ?")
        .bind(channel)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_draft(
    pool: &SqlitePool,
    id: i64,
    subject: &str,
    body: &str,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE candidates SET draft_subject = ?, draft_body = ? WHERE id = ?")
        .bind(subject)
        .bind(body)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_status(pool: &SqlitePool, id: i64, status: &str) -> anyhow::Result<bool> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE candidates SET status = ?,
         saved_at = CASE WHEN ? IN ('applied','sent','dismissed') THEN NULL ELSE saved_at END
         WHERE id = ?
        AND status <> ? AND status NOT IN ('sent','applied')
        AND (? <> 'undeliverable' OR status = 'scored')",
    )
    .bind(status)
    .bind(status)
    .bind(id)
    .bind(status)
    .bind(status)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        let current: Option<String> =
            sqlx::query_scalar("SELECT status FROM candidates WHERE id=?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        tx.rollback().await?;
        return Ok(current.as_deref() == Some(status));
    }
    sqlx::query("INSERT INTO feedback (candidate_id, action, at) VALUES (?, ?, ?)")
        .bind(id)
        .bind(status)
        .bind(now())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// The outbox: everything worth acting on that you have not acted on yet.
///
/// Independent of the notification budget on purpose. `active()` returns only
/// what actually fired an alert, which is capped at a few per hour — fine as a
/// definition of "what interrupted me", useless as a definition of "what should
/// I apply to". A post that scored 88 on a busy morning is no less worth your
/// time for having missed a slot.
pub async fn outbox(
    pool: &SqlitePool,
    min_score: f64,
    limit: i64,
) -> anyhow::Result<Vec<Candidate>> {
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT * FROM matching_candidates
         WHERE score >= ?
           AND status NOT IN ('sent','applied','dismissed','expired')
         ORDER BY score DESC, COALESCE(posted_at, detected_at) DESC
         LIMIT ?",
    )
    .bind(min_score)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn outbox_count(pool: &SqlitePool, min_score: f64) -> anyhow::Result<i64> {
    let (n,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM matching_candidates
         WHERE score >= ? AND status NOT IN ('sent','applied','dismissed','expired')",
    )
    .bind(min_score)
    .fetch_one(pool)
    .await?;
    Ok(n)
}

/// Cards currently awaiting your action on the dashboard.
pub async fn active(pool: &SqlitePool) -> anyhow::Result<Vec<Candidate>> {
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT * FROM matching_candidates WHERE status = 'notified' ORDER BY notified_at DESC",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn digest_batch(pool: &SqlitePool, limit: i64) -> anyhow::Result<Vec<Candidate>> {
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT * FROM matching_candidates
         WHERE status = 'scored' AND tier = 'marginal' AND instant = 0
           AND expires_at > ?
         ORDER BY priority DESC LIMIT ?",
    )
    .bind(now())
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn mark_digested(pool: &SqlitePool, ids: &[i64]) -> anyhow::Result<()> {
    for id in ids {
        sqlx::query("UPDATE candidates SET status = 'digested' WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
    }
    Ok(())
}

// ===================== enrichment =====================

/// Rows the LLM pass has not looked at yet, newest first.
///
/// The work queue is a NULL column rather than a separate table: it survives a
/// restart for free, it cannot drift out of sync with the rows it describes, and
/// deleting a candidate deletes its queue entry. Newest first because a backlog
/// is worth clearing in the order you would actually read it — the posting from
/// an hour ago matters more than the one from Tuesday.
pub async fn unenriched(pool: &SqlitePool, limit: i64) -> anyhow::Result<Vec<Candidate>> {
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT * FROM matching_candidates
         WHERE enriched_at IS NULL
         ORDER BY COALESCE(posted_at, detected_at) DESC
         LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Write back what the model read, and mark the row done.
///
/// `enriched_at` is set even when nothing changed, so a posting the model has no
/// opinion about is not re-read forever.
/// Write back everything one model call produced.
///
/// One statement rather than a fact-shaped one and a model-shaped one, because
/// they describe the same reading of the same posting and a half-applied
/// enrichment is a row nobody can reason about. `enriched_at` is set even when
/// the model had no opinion, so a posting it cannot improve is not retried
/// forever.
pub async fn set_extraction(
    pool: &SqlitePool,
    id: i64,
    f: &crate::enrich::Facts,
    tags: Option<String>,
    e: Option<&crate::enrich::Extraction>,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE candidates
         SET role = ?, level = ?, years_min = ?, years_max = ?,
             work_mode = ?, employment = ?, tags = ?, domain = ?,
             must_have = ?, nice_to_have = ?, responsibilities = ?,
             salary_min = ?, salary_max = ?, salary_currency = ?, salary_period = ?,
             visa_sponsorship = ?, red_flags = ?, summary = ?,
             llm_fit = ?, llm_fit_reason = ?, llm_confidence = ?,
             llm_model = ?, llm_prompt_tokens = ?, llm_completion_tokens = ?,
             llm_raw = ?, enriched_at = ?
         WHERE id = ?",
    )
    .bind(&f.role)
    .bind(&f.level)
    .bind(f.years_min)
    .bind(f.years_max)
    .bind(&f.work_mode)
    .bind(&f.employment)
    .bind(tags)
    .bind(&f.domain)
    .bind(crate::tags::encode(&f.must_have))
    .bind(crate::tags::encode(&f.nice_to_have))
    .bind(crate::tags::encode(&f.responsibilities))
    .bind(e.and_then(|e| e.salary_min))
    .bind(e.and_then(|e| e.salary_max))
    .bind(e.and_then(|e| e.salary_currency.clone()))
    .bind(e.and_then(|e| e.salary_period.clone()))
    .bind(e.and_then(|e| e.visa_sponsorship))
    .bind(e.and_then(|e| crate::tags::encode(&e.red_flags)))
    .bind(e.and_then(|e| e.summary.clone()))
    .bind(e.and_then(|e| e.fit))
    .bind(e.and_then(|e| e.fit_reason.clone()))
    .bind(e.and_then(|e| e.confidence))
    .bind(e.map(|e| e.model.clone()))
    .bind(e.map(|e| e.prompt_tokens))
    .bind(e.map(|e| e.completion_tokens))
    .bind(e.map(|e| e.raw.clone()))
    .bind(now())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// What the model pass has cost so far, for the status panel.
///
/// This is the one part of the system that is billed per posting. A counter you
/// can see is the difference between an experiment and a surprise.
pub async fn llm_usage(pool: &SqlitePool) -> anyhow::Result<(i64, i64, i64)> {
    let row: (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(llm_prompt_tokens), 0),
                COALESCE(SUM(llm_completion_tokens), 0)
         FROM candidates WHERE llm_model IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// How many rows are still waiting, for the status panel.
pub async fn unenriched_count(pool: &SqlitePool) -> anyhow::Result<i64> {
    let (n,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM matching_candidates WHERE enriched_at IS NULL")
            .fetch_one(pool)
            .await?;
    Ok(n)
}

/// Fill in `region` for rows that predate the column, or whose location was
/// only worked out later.
///
/// Runs once at boot rather than as a SQL migration, because the mapping lives
/// in the gazetteer and SQLite cannot reach it. Bounded and idempotent: it only
/// touches rows where region is NULL and a location exists, so a second run
/// does nothing.
pub async fn backfill_regions(pool: &SqlitePool) -> anyhow::Result<u64> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, COALESCE(location, '') FROM candidates
         WHERE region IS NULL AND COALESCE(location, '') != ''",
    )
    .fetch_all(pool)
    .await?;

    let mut filled = 0u64;
    for (id, location) in rows {
        let Some(region) = crate::geo::region_of(&location) else {
            continue;
        };
        sqlx::query("UPDATE candidates SET region = ? WHERE id = ?")
            .bind(region)
            .bind(id)
            .execute(pool)
            .await?;
        filled += 1;
    }
    Ok(filled)
}

/// Rewrite one row's assessment — used when the LLM pass sharpens the facts a
/// posting was originally scored from.
pub async fn set_assessment(
    pool: &SqlitePool,
    id: i64,
    a: &crate::ats::Assessment,
    tier: &str,
    instant: bool,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE candidates
         SET score = ?, tier = ?, verdict = ?, reason = ?, missing = ?, dimensions = ?,
             instant = ?, match_terms = ?
         WHERE id = ? AND status NOT IN ('sent','applied','dismissed')",
    )
    .bind(a.score)
    .bind(tier)
    .bind(&a.verdict)
    .bind((!a.reason.is_empty()).then_some(&a.reason))
    .bind(crate::tags::encode(&a.missing))
    .bind(
        (!a.dimensions.is_empty())
            .then(|| serde_json::to_string(&a.dimensions))
            .transpose()?,
    )
    .bind(instant)
    .bind(a.met.join(", "))
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Every stored candidate, for a re-score.
///
/// Bounded by the prune window rather than by a limit: a partial re-score is
/// worse than none, because the board would then hold two populations scored
/// against different profiles and no way to tell them apart.
pub async fn all_scorable(pool: &SqlitePool) -> anyhow::Result<Vec<Candidate>> {
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT * FROM candidates
         WHERE status NOT IN ('sent', 'applied', 'dismissed')
         ORDER BY COALESCE(posted_at, detected_at) DESC",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One pool, shared by every test here, created once.
    ///
    /// Not an optimisation: opening a second sqlite pool in the same process
    /// panics inside sqlx 0.7.4 while it builds a row against stale column
    /// metadata. The application opens exactly one pool at startup and keeps it
    /// for the life of the process, so one pool is also the shape being tested.
    ///
    /// Isolation comes from emptying the tables at the start of each test
    /// instead, under a lock that keeps them from interleaving.
    static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static POOL: tokio::sync::OnceCell<SqlitePool> = tokio::sync::OnceCell::const_new();

    /// Take the lock, get the pool, and start from an empty board.
    async fn fixture() -> (tokio::sync::MutexGuard<'static, ()>, &'static SqlitePool) {
        let guard = DB_LOCK.lock().await;
        let pool = POOL
            .get_or_init(|| async {
                let dir =
                    std::env::temp_dir().join(format!("hiring-radar-test-{}", std::process::id()));
                // WAL leaves -wal and -shm beside the file, and a journal left
                // by an earlier run is replayed into the new database as the
                // schema it was written under.
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).expect("test dir");
                connect(&format!("sqlite://{}", dir.join("radar.db").display()))
                    .await
                    .expect("test database")
            })
            .await;
        for t in ["notifications", "candidates", "search_filters", "settings"] {
            sqlx::query(&format!("DELETE FROM {t}"))
                .execute(pool)
                .await
                .unwrap();
        }
        (guard, pool)
    }

    async fn candidate(pool: &SqlitePool, urn: &str) -> Candidate {
        insert(pool, urn, "strong", false).await;
        eligible(pool)
            .await
            .unwrap()
            .pop()
            .expect("one eligible row")
    }

    async fn insert_at(pool: &SqlitePool, urn: &str, location: &str, status: &str) {
        let n = NewCandidate {
            urn: urn.into(),
            source: "greenhouse".into(),
            url: "https://example.com/job".into(),
            title: "Backend Engineer".into(),
            company: "Acme".into(),
            location: Some(location.into()),
            score: 88.0,
            priority: 88.0,
            tier: "strong".into(),
            detected_at: now(),
            posted_at: Some(now()),
            expires_at: now() + 3600,
            settle_until: now() - 1,
            apply_kind: "url".into(),
            ..Default::default()
        };
        insert_candidate(pool, &n, status).await.unwrap();
    }

    #[tokio::test]
    async fn week_old_jobs_expire_across_statuses_but_remain_seen() {
        let (_serial, pool) = fixture().await;
        for status in [
            "backfilled",
            "sent",
            "notified",
            "applied",
            "dismissed",
            "scored",
        ] {
            insert_at(pool, status, "Pune", status).await;
            record_seen(pool, status, "greenhouse", false, now())
                .await
                .unwrap();
        }
        let week = crate::config::MAX_JOB_DAYS * 86400;
        sqlx::query("UPDATE candidates SET posted_at=?")
            .bind(now() - week - 1)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE candidates SET detected_at=posted_at, posted_at=NULL WHERE status='applied'",
        )
        .execute(pool)
        .await
        .unwrap();
        insert_at(pool, "fresh", "Mumbai", "applied").await;
        assert_eq!(prune_candidates(pool, week).await.unwrap(), 6);
        assert!(!record_seen(pool, "applied", "greenhouse", false, now())
            .await
            .unwrap());
        assert_eq!(
            recent_count(pool, RadarWindow::new(168, false))
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn upgrades_language_index_without_reopening_or_redating_jobs() {
        let (_serial, pool) = fixture().await;
        for status in ["backfilled", "dismissed", "applied", "sent"] {
            insert_at(pool, status, "Bengaluru", status).await;
        }
        sqlx::query("UPDATE candidates SET tags=',C++,Kafka,', body='C++, Java, Go or other programming languages', years_min=3, detected_at=123, posted_at=100, saved_at=CASE WHEN status='backfilled' THEN 150 END")
            .execute(pool).await.unwrap();
        sqlx::query("PRAGMA user_version=1")
            .execute(pool)
            .await
            .unwrap();
        backfill_search(pool).await.unwrap();
        let rows = sqlx::query_as::<_, Candidate>("SELECT * FROM candidates ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap();
        assert_eq!(rows[0].tags.as_deref(), Some(",C++,Go,Java,Kafka,"));
        assert_eq!(rows[0].detected_at, 123);
        assert_eq!(rows[0].posted_at, Some(100));
        assert_eq!(rows[0].saved_at, Some(150));
        assert_eq!(rows[0].years_min, Some(3));
        for row in &rows[1..] {
            assert_eq!(row.tags.as_deref(), Some(",C++,Kafka,"));
            assert_eq!(row.status, row.urn);
        }
    }

    #[tokio::test]
    async fn upgrades_saved_greenhouse_html_once_and_preserves_prior_decisions() {
        let (_serial, pool) = fixture().await;
        insert_at(pool, "open", "Pune", "backfilled").await;
        insert_at(pool, "history", "Mumbai", "applied").await;
        sqlx::query(
            "UPDATE candidates SET body='<p>Rust</p><p>3-5 years experience</p>', years_min=15",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("PRAGMA user_version=0")
            .execute(pool)
            .await
            .unwrap();
        backfill_search(pool).await.unwrap();
        let rows: Vec<Candidate> = sqlx::query_as("SELECT * FROM candidates ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap();
        assert_eq!(rows[0].body, "Rust\n3-5 years experience");
        assert_eq!(rows[0].years_min, Some(3));
        assert_eq!(rows[0].tags.as_deref(), Some(",Rust,"));
        assert_eq!(rows[1].status, "applied");
        assert_eq!(rows[1].years_min, Some(15));
        sqlx::query("UPDATE candidates SET years_min=7")
            .execute(pool)
            .await
            .unwrap();
        backfill_search(pool).await.unwrap();
        assert_eq!(
            get(pool, rows[0].id).await.unwrap().unwrap().years_min,
            Some(7)
        );
    }

    #[tokio::test]
    async fn fresh_window_requires_a_real_publication_time_and_alerts_exclude_history() {
        let (_serial, pool) = fixture().await;
        for (urn, source, age, status) in [
            ("no-date", "greenhouse", None, "scored"),
            ("date-only", "workday", Some(10), "scored"),
            ("yesterday", "greenhouse", Some(9000), "scored"),
            ("future", "lever", Some(-600), "scored"),
            ("new", "greenhouse", Some(900), "scored"),
            ("history", "lever", Some(300), "backfilled"),
        ] {
            insert_at(pool, urn, "India", status).await;
            sqlx::query("UPDATE candidates SET source=?,posted_at=?,settle_until=? WHERE urn=?")
                .bind(source)
                .bind(age.map(|a| now() - a))
                .bind(now() + 600)
                .bind(urn)
                .execute(pool)
                .await
                .unwrap();
        }
        let posted = RadarWindow::new(1, false);
        let page = radar_matches(pool, posted, &RadarFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|row| row.urn.as_str())
                .collect::<Vec<_>>(),
            ["history", "new"]
        );
        assert_eq!(page.weekly_matching, 4);
        assert_eq!((page.breakdown.posted, page.breakdown.discovered), (2, 5));
        assert_eq!(recent_count(pool, posted).await.unwrap(), 2);
        assert_eq!(
            page.sources.into_iter().collect::<Vec<_>>(),
            ["greenhouse", "lever"]
        );
        assert!(page.tags.is_empty());
        assert!(page.gaps.is_empty());
        assert!(page.roles.is_empty());
        let found = RadarWindow::new(1, true);
        let page = radar_matches(pool, found, &RadarFilter::default(), 10)
            .await
            .unwrap();
        let discoveries = page.items;
        assert_eq!(discoveries.len(), 5);
        assert_eq!(recent_count(pool, found).await.unwrap(), 5);
        assert!(page.sources.contains("workday"));
        assert!(discoveries.iter().all(|row| row.urn != "future"));
        let fresh = fresh_matches(pool, 55.).await.unwrap();
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].urn, "new");
        assert!(fresh_matches(pool, 95.).await.unwrap().is_empty());
        assert!(eligible(pool).await.unwrap().is_empty());
        let wider = recent_filtered(
            pool,
            RadarWindow::new(24, false),
            &RadarFilter::default(),
            10,
        )
        .await
        .unwrap();
        assert_eq!(wider.len(), 4);
        assert!(wider.iter().all(|r| r.posted_at.is_some()));
        assert_eq!(
            discoveries
                .iter()
                .find(|r| r.urn == "no-date")
                .unwrap()
                .age_str(),
            "Posting date unknown"
        );
        let six = radar_matches(pool, RadarWindow::new(6, false), &RadarFilter::default(), 1)
            .await
            .unwrap();
        assert_eq!(
            (six.matching, six.breakdown.posted, six.breakdown.discovered),
            (3, 3, 5)
        );
        let full = radar_matches(
            pool,
            RadarWindow::new(168, true),
            &RadarFilter::default(),
            1,
        )
        .await
        .unwrap();
        assert_eq!(
            (
                full.weekly_matching,
                full.breakdown.posted,
                full.breakdown.discovered
            ),
            (5, 4, 5)
        );
    }

    #[tokio::test]
    async fn discovery_time_drives_sorting_cutoff_and_bulk_actions_together() {
        let (_serial, pool) = fixture().await;
        for (urn, detected, posted) in [
            ("old", 7200, 8000),
            ("first", 600, 9000),
            ("second", 30, 12000),
        ] {
            insert_at(pool, urn, "India", "scored").await;
            sqlx::query("UPDATE candidates SET detected_at=?,posted_at=? WHERE urn=?")
                .bind(now() - detected)
                .bind(now() - posted)
                .bind(urn)
                .execute(pool)
                .await
                .unwrap();
        }
        let found = RadarWindow::new(1, true);
        let filter = RadarFilter::default();
        let rows = recent_filtered(pool, found, &filter, 10).await.unwrap();
        assert_eq!(
            rows.iter().map(|row| row.urn.as_str()).collect::<Vec<_>>(),
            ["second", "first"]
        );
        assert_eq!(dismiss_ids(pool, &[rows[0].id]).await.unwrap(), 1);
        let visible = recent_filtered(pool, RadarWindow::new(24, false), &filter, 10)
            .await
            .unwrap();
        assert_eq!(
            visible
                .iter()
                .map(|row| row.urn.as_str())
                .collect::<Vec<_>>(),
            ["old", "first"]
        );
    }

    #[tokio::test]
    async fn c_group_backfill_and_fractional_years_match_before_pagination() {
        let (_serial, pool) = fixture().await;
        let mut s = india_only();
        s.years_experience = Some(3.5);
        s.search = crate::search::Search::india();
        save_settings(pool, &s).await.unwrap();
        for (key, title, lo, hi) in [
            ("c", "Embedded C Developer", 2, 4),
            ("cpp", "Software Engineer II - C++", 4, 8),
            ("both", "SDE2 - C/C++", 3, 4),
            ("wrong", "C# Engineer", 3, 6),
            ("low", "C programmer", 0, 1),
            ("high", "C++ Engineer", 6, 10),
        ] {
            insert_at(pool, key, "Pune", "scored").await;
            sqlx::query("UPDATE candidates SET title=?, body='', tags=NULL, years_min=?, years_max=?,level=NULL WHERE urn=?")
                .bind(title).bind(lo).bind(hi).bind(key).execute(pool).await.unwrap();
        }
        sqlx::query("PRAGMA user_version=2")
            .execute(pool)
            .await
            .unwrap();
        backfill_search(pool).await.unwrap();
        let mut filter = RadarFilter {
            language: "C/C++".to_owned(),
            ..Default::default()
        };
        let query = |f| async move {
            radar_matches(pool, RadarWindow::new(24, true), &f, 1)
                .await
                .unwrap()
        };
        let result = query(filter.clone()).await;
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.matching, 3);
        assert_eq!(result.language_counts["C/C++"], 3);
        assert_eq!(result.language_counts["C"], 2);
        assert_eq!(result.language_counts["C++"], 2);
        assert_eq!(result.breakdown.nearby, 1);
        assert_eq!(result.breakdown.sde2, 2);
        assert_eq!(result.excluded_experience, 2);
        filter.q = "C/C++".into();
        filter.sde2 = true;
        let result = query(filter).await;
        assert_eq!(result.matching, 2);
        assert_eq!(result.items[0].level.as_deref(), Some("mid"));
    }

    #[tokio::test]
    async fn experience_limits_apply_to_all_three_languages_before_ranking() {
        let (_serial, pool) = fixture().await;
        let mut s = india_only();
        s.search = crate::search::Search::india();
        s.resume =
            "Experience\nBackend Engineer in Go, 3 years of experience\nSkills: Go, C++, Rust"
                .into();
        for (key, tag, min, max, level) in [
            ("rust", "Rust", Some(2), Some(4), "mid"),
            ("go", "Go", Some(3), None, "mid"),
            ("cpp", "C++", None, None, "mid"),
            ("above", "Go", Some(5), None, "senior"),
            ("below", "C++", Some(0), Some(1), "junior"),
            ("four", "Rust", Some(4), Some(6), "senior"),
            ("six", "Go", Some(6), None, "senior"),
            ("zero", "C++", None, Some(0), "junior"),
            ("staff", "Rust", None, None, "staff"),
            ("other", "Java", Some(3), None, "mid"),
        ] {
            insert_at(pool, key, "Pune", "scored").await;
            sqlx::query("UPDATE candidates SET tags=?,years_min=?,years_max=?,level=? WHERE urn=?")
                .bind(format!(",{tag},"))
                .bind(min)
                .bind(max)
                .bind(level)
                .bind(key)
                .execute(pool)
                .await
                .unwrap();
        }
        save_settings(pool, &s).await.unwrap();
        let window = RadarWindow::new(24, true);
        let rows = recent_filtered(pool, window, &RadarFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            rows.iter().map(|r| r.urn.as_str()).collect::<Vec<_>>(),
            ["four", "below", "above", "cpp", "go", "rust"]
        );
        assert_eq!(eligible(pool).await.unwrap().len(), 6);
        let page = radar_matches(pool, window, &RadarFilter::default(), 1)
            .await
            .unwrap();
        assert_eq!((page.weekly_matching, page.excluded_experience), (6, 3));
        assert_eq!(page.breakdown.nearby, 3);
        assert_eq!(page.items.len(), 1);
        let focused = RadarFilter {
            language: "Go".into(),
            ..RadarFilter::default()
        };
        let page = radar_matches(pool, window, &focused, 1).await.unwrap();
        assert_eq!((page.weekly_matching, page.excluded_experience), (2, 1));
        assert_eq!(page.breakdown.nearby, 1);
        let outside = RadarFilter {
            outside_experience: true,
            ..focused
        };
        let review = radar_matches(pool, window, &outside, 10).await.unwrap();
        assert_eq!(
            (
                review.matching,
                review.breakdown.before_experience,
                review.breakdown.nearby
            ),
            (1, 3, 0)
        );
        assert_eq!(review.items[0].urn, "six");
        assert_eq!(recent_count(pool, window).await.unwrap(), 6);
        assert_eq!(eligible(pool).await.unwrap().len(), 6);
        s.search.experience = crate::search::Experience::Stated;
        save_settings(pool, &s).await.unwrap();
        assert_eq!(recent_count(pool, window).await.unwrap(), 5);
        s.years_experience = Some(7.0);
        save_settings(pool, &s).await.unwrap();
        assert_eq!(recent_count(pool, window).await.unwrap(), 4);
        s.search.experience = crate::search::Experience::All;
        save_settings(pool, &s).await.unwrap();
        assert_eq!(recent_count(pool, window).await.unwrap(), 9);
        let all = radar_matches(pool, window, &RadarFilter::default(), 1)
            .await
            .unwrap();
        assert_eq!((all.breakdown.nearby, all.excluded_experience), (0, 0));
    }

    #[tokio::test]
    async fn counts_follow_filters_and_exclude_old_or_dismissed_jobs_before_pagination() {
        let (_serial, pool) = fixture().await;
        let mut s = india_only();
        s.search = crate::search::Search::india();
        s.years_experience = Some(3.0);
        save_settings(pool, &s).await.unwrap();
        for (key, location, tags, age_hours, years) in [
            ("abroad", "London, UK", ",Go,", 1, 3),
            ("language", "Pune", ",Java,", 1, 3),
            ("outside", "Pune", ",Rust,", 48, 4),
            ("unfocused", "Pune", ",C++,", 1, 4),
            ("hidden", "Pune", ",Go,", 1, 6),
            ("visible", "Pune", ",Go,Rust,", 1, 4),
            ("dismissed", "Pune", ",Go,", 1, 4),
            ("expired", "Pune", ",Go,", 192, 3),
        ] {
            let status = if key == "dismissed" { key } else { "scored" };
            insert_at(pool, key, location, status).await;
            sqlx::query("UPDATE candidates SET tags=?, years_min=?, posted_at=unixepoch()-?*3600 WHERE urn=?")
                .bind(tags).bind(years).bind(age_hours).bind(key).execute(pool).await.unwrap();
        }
        let window = RadarWindow::new(24, false);
        let mut filter = RadarFilter {
            language: "Go".into(),
            ..Default::default()
        };
        let page = radar_matches(pool, window, &filter, 1).await.unwrap();
        let counts = page.breakdown;
        assert_eq!(
            (
                counts.retained,
                counts.in_country,
                counts.in_language,
                counts.in_window
            ),
            (6, 5, 4, 3)
        );
        assert_eq!(
            (page.matching, page.excluded_experience, counts.nearby),
            (1, 1, 1)
        );
        assert_eq!(page.items[0].urn, "visible");
        filter.status = "dismissed".into();
        let dismissed = radar_matches(pool, window, &filter, 1).await.unwrap();
        assert_eq!((dismissed.breakdown.retained, dismissed.matching), (1, 1));
        filter.status.clear();
        filter.language.clear();
        let all = radar_matches(pool, window, &filter, 1).await.unwrap();
        assert_eq!(
            (all.matching, all.weekly_matching, all.breakdown.nearby),
            (2, 3, 2)
        );
    }

    #[tokio::test]
    async fn language_counts_respect_filters_and_include_matches_beyond_the_first_page() {
        let (_serial, pool) = fixture().await;
        for (urn, location, tags, status) in [
            ("mixed", "Pune", ",Go,Rust,Rust,", "scored"),
            ("cpp", "Pune", ",C++,", "scored"),
            ("go", "Pune", ",Go,", "scored"),
            ("other", "Chennai", ",Go,", "scored"),
            ("dismissed", "Pune", ",Go,Rust,", "dismissed"),
        ] {
            insert_at(pool, urn, location, status).await;
            sqlx::query("UPDATE candidates SET tags=? WHERE urn=?")
                .bind(tags)
                .bind(urn)
                .execute(pool)
                .await
                .unwrap();
        }
        let window = RadarWindow::new(24, true);
        let mut filter = RadarFilter {
            language: "Rust".into(),
            q: "Pune".into(),
            ..Default::default()
        };
        let results = radar_matches(pool, window, &filter, 1).await.unwrap();
        assert_eq!(recent_count(pool, window).await.unwrap(), 4);
        assert_eq!(results.all_languages, 3);
        assert_eq!(results.matching, 1);
        assert_eq!(results.items[0].urn, "mixed");
        assert_eq!(results.language_counts["Go"], 2);
        assert_eq!(results.language_counts["Rust"], 1);
        assert_eq!(results.language_counts["C++"], 1);
        assert_eq!(results.tags["Rust"], 1);
        assert!(!results.tags.contains_key("C++"));
        assert!(results.statuses.contains("dismissed"));
        filter.language = "Go".into();
        let results = radar_matches(pool, window, &filter, 1).await.unwrap();
        assert_eq!(results.matching, 2);
        assert_eq!(results.items.len(), 1);
        assert_eq!(results.items[0].urn, "go");
        filter.tags = vec!["Rust".into()];
        assert_eq!(
            radar_matches(pool, window, &filter, 1)
                .await
                .unwrap()
                .matching,
            1
        );
    }

    #[tokio::test]
    async fn exact_language_search_uses_tags_instead_of_company_or_title_substrings() {
        let (_serial, pool) = fixture().await;
        insert_at(pool, "go", "Pune", "scored").await;
        insert_at(pool, "django", "Pune", "scored").await;
        sqlx::query("UPDATE candidates SET tags=',Go,' WHERE urn='go'")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("UPDATE candidates SET company='Google', title='Django Engineer', tags=',Python,' WHERE urn='django'").execute(pool).await.unwrap();
        for (term, expected) in [
            ("Go", "go"),
            ("golang", "go"),
            ("Google", "django"),
            ("Python", "django"),
        ] {
            let filter = RadarFilter {
                q: term.into(),
                ..Default::default()
            };
            let matches = radar_matches(pool, RadarWindow::new(24, true), &filter, 5)
                .await
                .unwrap();
            assert_eq!(matches.matching, 1);
            assert_eq!(matches.items[0].urn, expected);
        }
    }

    #[tokio::test]
    async fn saving_survives_bulk_actions_and_search_changes_until_handled_or_pruned() {
        let (_serial, pool) = fixture().await;
        let c = candidate(pool, "saved").await;
        assert!(set_saved(pool, c.id, true).await.unwrap());
        let row = saved(pool).await.unwrap().pop().unwrap();
        assert_eq!(row.status, c.status);
        assert!(set_saved(pool, c.id, true).await.unwrap());
        assert_eq!(dismiss_ids(pool, &[c.id]).await.unwrap(), 0);
        let mut settings = india_only();
        settings.search = crate::search::Search::india();
        save_settings(pool, &settings).await.unwrap();
        assert_eq!(saved(pool).await.unwrap()[0].saved_at, row.saved_at);
        assert!(set_saved(pool, c.id, false).await.unwrap());
        assert!(saved(pool).await.unwrap().is_empty());
        assert!(set_saved(pool, c.id, true).await.unwrap());
        assert!(set_status(pool, c.id, "applied").await.unwrap());
        assert!(!set_saved(pool, c.id, true).await.unwrap());
        assert!(saved(pool).await.unwrap().is_empty());
        assert!(get(pool, c.id).await.unwrap().unwrap().saved_at.is_none());
        insert_at(pool, "old", "India", "expired").await;
        sqlx::query("UPDATE candidates SET saved_at=unixepoch(), posted_at=unixepoch()-700000 WHERE urn='old'")
            .execute(pool).await.unwrap();
        assert!(saved(pool).await.unwrap().is_empty());
        assert_eq!(prune_candidates(pool, 7 * 86400).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn active_search_applies_before_limits_and_preserves_other_countries() {
        let (_serial, pool) = fixture().await;
        for (urn, location, tags) in [
            ("india", "Bengaluru", ",C++,"),
            ("remote", "Remote - India", ",Go,"),
            ("other", "Seattle, United States", ",Rust,"),
            ("unknown", "Remote", ",Go,"),
            ("wrong", "Pune", ",Java,"),
            ("empty", "India", ""),
        ] {
            insert_at(pool, urn, location, "scored").await;
            sqlx::query("UPDATE candidates SET tags=? WHERE urn=?")
                .bind(tags)
                .bind(urn)
                .execute(pool)
                .await
                .unwrap();
        }
        let mut settings = india_only();
        settings.search = crate::search::Search::india();
        save_settings(pool, &settings).await.unwrap();
        let window = RadarWindow::new(24, true);
        assert_eq!(recent_count(pool, window).await.unwrap(), 2);
        assert_eq!(
            recent_filtered(pool, window, &RadarFilter::default(), 1)
                .await
                .unwrap()[0]
                .urn,
            "remote"
        );
        assert_eq!(
            radar_matches(pool, window, &RadarFilter::default(), 1)
                .await
                .unwrap()
                .tags
                .len(),
            2
        );
        assert_eq!(outbox_count(pool, 0.).await.unwrap(), 2);
        assert_eq!(eligible(pool).await.unwrap().len(), 2);
        assert_eq!(purge_outside_locations(pool, &settings).await.unwrap(), 0);
        settings.search.countries = vec!["US".into()];
        save_settings(pool, &settings).await.unwrap();
        assert_eq!(recent_count(pool, window).await.unwrap(), 1);
        assert_eq!(eligible(pool).await.unwrap()[0].urn, "other");
        settings.search = Default::default();
        save_settings(pool, &settings).await.unwrap();
        assert_eq!(recent_count(pool, window).await.unwrap(), 6);
    }

    fn india_only() -> crate::settings::Settings {
        let mut s: crate::settings::Settings = serde_json::from_str("{}").unwrap();
        s.locations = vec!["india".into()];
        s.location_policy = "require".into();
        s
    }

    #[tokio::test]
    async fn switching_on_india_only_clears_what_is_already_there() {
        // The gate at ingest only ever sees arrivals, so without this the board
        // keeps every posting stored while it was off — which is exactly the
        // pile you turned it on to get rid of.
        let (_serial, pool) = fixture().await;
        insert_at(pool, "urn:blr", "Bengaluru, India", "scored").await;
        insert_at(pool, "urn:nyc", "New York, United States", "scored").await;

        let removed = purge_outside_locations(pool, &india_only()).await.unwrap();
        assert_eq!(removed, 1);

        let left: Vec<(String,)> = sqlx::query_as("SELECT urn FROM candidates")
            .fetch_all(pool)
            .await
            .unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].0, "urn:blr");
    }

    #[tokio::test]
    async fn what_you_already_acted_on_is_history_and_survives() {
        // A posting you applied to is a record of something you did, not a
        // suggestion to be withdrawn because the filter changed.
        let (_serial, pool) = fixture().await;
        insert_at(pool, "urn:applied", "Berlin, Germany", "applied").await;
        insert_at(pool, "urn:sent", "Berlin, Germany", "sent").await;
        insert_at(pool, "urn:idle", "Berlin, Germany", "scored").await;

        assert_eq!(
            purge_outside_locations(pool, &india_only()).await.unwrap(),
            1
        );
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM candidates")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(n, 2);
    }

    #[tokio::test]
    async fn an_advisory_location_list_never_deletes_anything() {
        let (_serial, pool) = fixture().await;
        insert_at(pool, "urn:nyc", "New York, United States", "scored").await;
        let mut s = india_only();
        s.location_policy = "prefer".into();
        assert_eq!(purge_outside_locations(pool, &s).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_dismissed_row_leaves_the_board_but_can_be_asked_for() {
        // Otherwise "dismiss all" reads as a button that does nothing: the rows
        // stay exactly where they were, wearing a new word.
        let (_serial, pool) = fixture().await;
        insert_at(pool, "urn:gone", "Bengaluru, India", "dismissed").await;
        insert_at(pool, "urn:here", "Pune, India", "scored").await;

        let visible = recent_filtered(
            pool,
            RadarWindow::new(24, false),
            &RadarFilter::default(),
            50,
        )
        .await
        .unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].urn, "urn:here");

        let asked = RadarFilter {
            status: "dismissed".into(),
            ..Default::default()
        };
        let back = recent_filtered(pool, RadarWindow::new(24, false), &asked, 50)
            .await
            .unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].urn, "urn:gone");
    }

    #[tokio::test]
    async fn an_application_survives_stale_dismissals_and_release_attempts() {
        let (_serial, pool) = fixture().await;
        let c = candidate(pool, "stale").await;
        assert!(set_status(pool, c.id, "applied").await.unwrap());
        assert!(set_status(pool, c.id, "applied").await.unwrap());
        assert!(!set_status(pool, c.id, "dismissed").await.unwrap());
        assert_eq!(dismiss_ids(pool, &[c.id, c.id]).await.unwrap(), 0);
        assert!(!mark_fired(pool, &c).await.unwrap());
        assert_eq!(budget_used(pool).await.unwrap(), 0);
        assert_eq!(get(pool, c.id).await.unwrap().unwrap().status, "applied");
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM feedback WHERE candidate_id=?")
            .bind(c.id)
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(events, 1);
    }

    #[tokio::test]
    async fn dismiss_all_takes_the_rows_the_filter_shows_and_no_others() {
        let (_serial, pool) = fixture().await;
        insert_at(pool, "urn:a", "Bengaluru, India", "scored").await;
        insert_at(pool, "urn:b", "Pune, India", "scored").await;
        insert_at(pool, "urn:c", "Bengaluru, India", "applied").await;

        // Narrowed to Pune: one row dismissed, and the applied row untouched
        // even though it matches nothing about the filter either way.
        let f = RadarFilter {
            q: "pune".into(),
            ..Default::default()
        };
        let visible = recent_filtered(pool, RadarWindow::new(24, false), &f, 500)
            .await
            .unwrap();
        insert_at(pool, "urn:new-arrival", "Pune, India", "scored").await;
        assert_eq!(dismiss_ids(pool, &[visible[0].id]).await.unwrap(), 1);

        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT urn, status FROM candidates ORDER BY urn")
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(rows[0], ("urn:a".into(), "scored".into()));
        assert_eq!(rows[1], ("urn:b".into(), "dismissed".into()));
        assert_eq!(rows[2], ("urn:c".into(), "applied".into()));
        assert_eq!(rows[3], ("urn:new-arrival".into(), "scored".into()));
    }

    async fn insert(pool: &SqlitePool, urn: &str, tier: &str, instant: bool) {
        let n = NewCandidate {
            urn: urn.into(),
            source: "greenhouse".into(),
            url: "https://example.com/job".into(),
            title: "Backend Engineer".into(),
            company: "Acme".into(),
            score: 88.0,
            priority: 88.0,
            tier: tier.into(),
            instant,
            detected_at: now(),
            posted_at: Some(now()),
            expires_at: now() + 3600,
            settle_until: now() - 1,
            apply_kind: "url".into(),
            ..Default::default()
        };
        insert_candidate(pool, &n, "scored").await.unwrap();
    }

    #[tokio::test]
    async fn a_marginal_posting_naming_something_you_watch_for_still_gets_released() {
        // "Tell me about every Go job" and "show me the best jobs" are
        // different requests. The tier answers the second; without this, a Go
        // role that scored badly on level or years would sit in the digest
        // until tomorrow morning, which is not what "instant" means.
        let (_serial, pool) = fixture().await;
        insert(pool, "urn:instant", "marginal", true).await;
        insert(pool, "urn:quiet", "marginal", false).await;

        let out = eligible(pool).await.unwrap();
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].urn, "urn:instant");

        // And it is not also queued for the hourly digest, which would send it
        // twice.
        let digest = digest_batch(pool, 10).await.unwrap();
        assert_eq!(digest.len(), 1);
        assert_eq!(digest[0].urn, "urn:quiet");
    }

    #[tokio::test]
    async fn a_claim_that_delivered_nothing_gives_the_slot_back() {
        // The finding this was written for: `mark_fired` writes the row that
        // *is* the hourly budget before anything is sent, and a wrong SMTP
        // password used to leave it there — a post marked notified that nobody
        // was told about, which UNIQUE(candidate_id) then made unrepeatable.
        let (_serial, pool) = fixture().await;
        let c = candidate(pool, "urn:1").await;

        assert!(mark_fired(pool, &c).await.unwrap());
        assert_eq!(budget_used(pool).await.unwrap(), 1);

        let failures = unfire(pool, c.id).await.unwrap();
        assert_eq!(failures, 1);
        assert_eq!(
            budget_used(pool).await.unwrap(),
            0,
            "the slot must come back"
        );

        // And it is eligible again, so the next tick actually retries it.
        let again = eligible(pool).await.unwrap();
        assert_eq!(again.len(), 1);
        assert!(
            mark_fired(pool, &again[0]).await.unwrap(),
            "must be re-sendable"
        );
    }

    #[tokio::test]
    async fn a_delivered_send_records_the_channel_that_worked() {
        // 'ntfy+email' was written before either had been attempted, so the
        // table recorded intent and called it delivery.
        let (_serial, pool) = fixture().await;
        let c = candidate(pool, "urn:2").await;
        mark_fired(pool, &c).await.unwrap();

        let (before,): (String,) =
            sqlx::query_as("SELECT channel FROM notifications WHERE candidate_id = ?")
                .bind(c.id)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(before, "pending");

        record_channel(pool, c.id, "ntfy").await.unwrap();
        let (after,): (String,) =
            sqlx::query_as("SELECT channel FROM notifications WHERE candidate_id = ?")
                .bind(c.id)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(after, "ntfy", "only the channel that worked");
        assert_eq!(
            budget_used(pool).await.unwrap(),
            1,
            "a real send spends a slot"
        );
    }

    #[tokio::test]
    async fn repeated_failures_accumulate_so_the_retry_can_be_given_up_on() {
        let (_serial, pool) = fixture().await;
        candidate(pool, "urn:3").await;
        for expected in 1..=3 {
            let c = eligible(pool).await.unwrap().pop().unwrap();
            mark_fired(pool, &c).await.unwrap();
            assert_eq!(unfire(pool, c.id).await.unwrap(), expected);
        }
    }
}

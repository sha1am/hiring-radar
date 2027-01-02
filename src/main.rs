mod api;
mod ats;
mod auth;
mod classify;
mod config;
mod coverage;
mod db;
mod draft;
mod enrich;
mod errlog;
mod geo;
mod llm;
mod model;
mod notify;
mod pipeline;
mod release;
mod resume;
mod score;
mod search;
mod settings;
mod sources;
mod state;
mod status;
mod storage;
mod tags;
mod text;
mod timeparse;
mod web;

use crate::config::Config;
use crate::settings::Settings;
use crate::sources::ashby::Ashby;
use crate::sources::greenhouse::Greenhouse;
use crate::sources::lever::Lever;
use crate::sources::linkedin::{LinkedInGuest, Voyager};
use crate::sources::workday::Workday;
use crate::sources::JobSource;
use crate::state::AppState;
use rand::Rng;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Two sinks: stdout as before, and an in-memory ring buffer of warnings and
    // errors that the dashboard can show and copy. `docker compose logs` has
    // all of this already and is the wrong place to send someone — the six
    // lines that matter are scattered through thousands that don't.
    {
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::util::SubscriberInitExt;
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "hiring_radar=info,tower_http=warn".into()),
            )
            .with(tracing_subscriber::fmt::layer())
            .with(errlog::CaptureLayer)
            .init();
    }

    let cfg_path = std::env::var("RADAR_CONFIG").unwrap_or_else(|_| "config.toml".into());
    let cfg = Arc::new(Config::load(&cfg_path)?);
    let auth = auth::Auth::from_env(&cfg.server.base_url)?;

    // DB path is env-driven so the container can keep state on a mounted volume.
    let mut db_path = std::env::var("RADAR_DB").unwrap_or_else(|_| "hiring.db".into());
    let backup = storage::Backup::restore(&mut db_path).await?;
    let pool = db::connect(&format!("sqlite:{db_path}?mode=rwc")).await?;
    let keep = cfg.server.prune_after_days * 86_400;
    db::prune_candidates(&pool, keep).await?;
    let auth = auth
        .with_google(
            pool.clone(),
            backup.clone(),
            cfg.server.google_share.clone(),
        )
        .await?;
    tracing::info!(db = %db_path, "database ready");

    let http = reqwest::Client::builder()
        .user_agent(cfg.crawl.user_agent.clone())
        // 30s was not enough. Stripe and GitLab publish hundreds of jobs with
        // full descriptions in one response, and the body stopped arriving
        // mid-parse — which surfaced as "unreadable response" and read like a
        // schema change. Overridable because what is generous on a good
        // connection is still short on a bad one.
        .timeout(Duration::from_secs(
            std::env::var("RADAR_HTTP_TIMEOUT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(90),
        ))
        .build()?;

    let drafter: Arc<dyn draft::Drafter> =
        Arc::from(draft::build_drafter(&cfg.draft, http.clone()));
    let enricher: Arc<dyn enrich::Enricher> =
        Arc::from(enrich::build_enricher(&cfg.llm, &cfg.draft, http.clone()));
    let (events, _) = tokio::sync::broadcast::channel::<()>(64);

    // config.toml seeds the settings the first time only; after that the stored
    // row wins, so dashboard edits survive a restart.
    let live = match db::load_settings(&pool).await? {
        Some(mut s) => {
            tracing::info!("settings loaded from database");
            // One-time corrections to a row written before a decision existed.
            // A changed default never reaches a stored row — that is what stops
            // a new field from resetting someone's configuration — so a
            // decision that has to apply to the running instance is written in
            // here, once, and said out loud.
            if s.migrate(cfg.profile.years_experience) {
                s.sanitize();
                tracing::info!(
                    version = s.settings_version,
                    policy = %s.location_policy,
                    locations = %s.locations.join(", "),
                    "settings migrated"
                );
            }
            // Ongoing jobs change the inferred years as time passes.
            // Rebuild the saved search index even without a settings edit.
            db::save_settings(&pool, &s).await?;
            s
        }
        None => {
            let mut s = Settings::from_config(&cfg);
            s.sanitize();
            db::save_settings(&pool, &s).await?;
            tracing::info!("settings seeded from config.toml");
            s
        }
    };

    // Rehydrate the IDF corpus and vectorise the stored resume before any
    // crawl runs, so the first post scored after a restart is scored against
    // the same corpus as the last post before it.
    let mut matcher = resume::Matcher {
        corpus: db::load_corpus(&pool).await.unwrap_or_default(),
        resume: None,
    };
    matcher.rebuild_resume(&live.resume);
    tracing::info!(
        corpus_docs = matcher.corpus.docs,
        corpus_terms = matcher.corpus.df.len(),
        resume = matcher.resume.is_some(),
        "matcher ready"
    );

    // The profile is derived from the resume; keep a copy of the settings
    // before they move into the lock.
    let live_for_profile = live.clone();
    let state = AppState {
        release_ready: Arc::new(tokio::sync::Notify::new()),
        backup: backup.clone(),
        pool: pool.clone(),
        cfg: cfg.clone(),
        http: http.clone(),
        drafter,
        enricher,
        events,
        settings: Arc::new(tokio::sync::RwLock::new(Arc::new(live))),
        matcher: Arc::new(tokio::sync::RwLock::new(Arc::new(matcher))),
        status: Arc::new(tokio::sync::RwLock::new(status::Status::new())),
        profile: Arc::new(tokio::sync::RwLock::new(Arc::new(
            ats::Profile::from_resume(&live_for_profile.resume, live_for_profile.years_experience),
        ))),
    };
    // Seed the status with which sources are on, so the panel is accurate
    // before the first crawl rather than showing three unknown rows.
    {
        let live = state.settings().await;
        state.status.write().await.apply_settings(&live);
    }

    // The location gate, applied backwards. It only ever sees arrivals, so
    // switching it on leaves the board full of exactly what you switched it on
    // to be rid of. Before the re-score, so nothing is scored on its way out.
    {
        let live = state.settings().await;
        match db::purge_outside_locations(&pool, &live).await {
            Ok(n) if n > 0 => tracing::info!(removed = n, "rows outside your locations removed"),
            Err(e) => tracing::warn!(%e, "location purge failed"),
            _ => {}
        }
    }

    // Bring the board onto the current scorer.
    //
    // Scores are stored, not computed on read, which is right — the number on
    // the card has to be the number the release engine acted on. The cost is
    // that changing how scoring works leaves a board full of numbers from the
    // old one, indistinguishable from the new and not comparable to them. A
    // deploy is exactly when that happens, so a deploy is when to fix it.
    // Rows you have already acted on are left alone; they are history.
    {
        let st = state.clone();
        tokio::spawn(async move {
            match pipeline::rescore_all(&st).await {
                Ok(n) if n > 0 => {
                    tracing::info!(changed = n, "board re-scored on start-up");
                    st.notify_ui();
                }
                Err(e) => tracing::warn!(%e, "start-up re-score failed"),
                _ => {}
            }
        });
    }

    // Rows that predate the region column, or whose location was worked out
    // after they were stored. Cheap, idempotent, and it means the region filter
    // is populated the first time you open it rather than only for new posts.
    match db::backfill_regions(&pool).await {
        Ok(n) if n > 0 => tracing::info!(filled = n, "regions backfilled"),
        Err(e) => tracing::warn!(%e, "region backfill failed"),
        _ => {}
    }

    // ---- assemble sources ----
    // Every source gets a loop unconditionally; each one checks the live
    // settings on every pass and no-ops when disabled. Enabling a source from
    // the dashboard therefore takes effect on its next tick, with no restart.
    let sources: Vec<(Box<dyn JobSource>, u64)> = vec![
        (
            Box::new(sources::amazon::Amazon::new(
                http.clone(),
                cfg.server.prune_after_days,
            )),
            cfg.crawl.target_search_secs.max(600),
        ),
        (
            Box::new(sources::oracle::Oracle::new(
                http.clone(),
                pool.clone(),
                cfg.server.prune_after_days,
            )),
            cfg.crawl
                .fast_board_secs
                .unwrap_or(cfg.crawl.broad_search_secs)
                .max(180),
        ),
        (
            Box::new(sources::smartrecruiters::SmartRecruiters::new(
                http.clone(),
                pool.clone(),
                cfg.server.prune_after_days,
            )),
            cfg.crawl
                .fast_board_secs
                .unwrap_or(cfg.crawl.broad_search_secs)
                .max(180),
        ),
        (
            Box::new(Ashby::new(
                http.clone(),
                pool.clone(),
                cfg.server.prune_after_days,
            )),
            cfg.crawl
                .fast_board_secs
                .unwrap_or(cfg.crawl.broad_search_secs)
                .max(90),
        ),
        (
            Box::new(Greenhouse::new(
                http.clone(),
                pool.clone(),
                cfg.server.prune_after_days,
            )),
            cfg.crawl
                .fast_board_secs
                .unwrap_or(cfg.crawl.broad_search_secs)
                .max(90),
        ),
        (
            Box::new(Lever::new(http.clone())),
            cfg.crawl
                .fast_board_secs
                .unwrap_or(cfg.crawl.broad_search_secs)
                .max(90),
        ),
        (
            Box::new(LinkedInGuest::new(http.clone(), pool.clone())),
            cfg.crawl.target_search_secs,
        ),
        (
            Box::new(Voyager::new(
                http.clone(),
                cfg.linkedin_voyager.clone(),
                cfg.crawl.user_agent.clone(),
            )),
            cfg.crawl.target_search_secs,
        ),
        // Check the front of Workday boards between full pagination sweeps.
        (
            Box::new(Workday::new(
                http.clone(),
                pool.clone(),
                cfg.crawl.broad_search_secs,
            )),
            cfg.crawl
                .target_search_secs
                .max(600)
                .min(cfg.crawl.broad_search_secs),
        ),
    ];

    // ---- spawn a crawl loop per source ----
    for (source, interval) in sources {
        let st = state.clone();
        let jitter = cfg.crawl.jitter_secs;
        tokio::spawn(async move {
            crawl_loop(st, source, interval, jitter).await;
        });
    }

    // ---- release engine: re-evaluate the pool on a short tick ----
    {
        let st = state.clone();
        let tick = cfg.release.tick_secs.max(5);
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(tick));
            loop {
                // interval fires immediately on the first tick, so a restart
                // with a full pool doesn't idle for tick_secs before releasing.
                tokio::select! {
                    _ = iv.tick() => {},
                    _ = st.release_ready.notified() => {},
                }
                if let Err(e) = release::run(&st).await {
                    tracing::warn!(%e, "release tick failed");
                }
            }
        });
    }

    // ---- LLM enrichment, in the background ----
    //
    // Deliberately not inline with the crawl. Inference takes seconds per
    // posting, and a crawl that waits for it would turn a 90-second cycle into
    // an hour and miss the posts it exists to catch. The heuristics already ran
    // at ingest, so the board is filterable the whole time this is working
    // through the backlog — this only sharpens it.
    if state.enricher.is_llm() {
        tracing::info!(model = %state.enricher.describe(), "postings will be read by a model");
        let st = state.clone();
        tokio::spawn(async move {
            enrich_loop(st).await;
        });
    } else {
        tracing::info!(
            "no model configured; scoring uses the heuristic reading (set \
             [llm] provider = \"openai\" in config.toml and OPENAI_API_KEY in \
             .env to have a model read each posting)"
        );
    }

    // ---- persist the IDF corpus periodically ----
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(900));
            iv.tick().await; // the immediate first tick would write an empty corpus
            loop {
                iv.tick().await;
                let m = st.matcher().await;
                match db::save_corpus(&st.pool, &m.corpus, 3).await {
                    Ok(n) => tracing::debug!(terms = n, docs = m.corpus.docs, "corpus persisted"),
                    Err(e) => tracing::warn!(%e, "corpus persist failed"),
                }
            }
        });
    }

    // ---- housekeeping: drop rows nobody can see any more ----
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(15 * 60));
            iv.tick().await; // Already pruned before startup.
            loop {
                iv.tick().await;
                match db::prune_candidates(&st.pool, keep).await {
                    Ok(n) if n > 0 => {
                        st.notify_ui();
                        tracing::info!(pruned = n, "old candidates dropped");
                    }
                    Err(e) => tracing::warn!(%e, "prune failed"),
                    _ => {}
                }
            }
        });
    }

    // ---- hourly digest of marginal matches ----
    {
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                sleep_to_next_hour().await;
                if let Err(e) = release::digest(&st).await {
                    tracing::warn!(%e, "digest failed");
                }
            }
        });
    }

    // ---- dashboard ----
    let listener = TcpListener::bind(&cfg.server.bind).await?;
    tracing::info!("dashboard on {}", cfg.server.base_url);
    if let Some(store) = &backup {
        store
            .clone()
            .start(pool.clone(), cfg.server.external_monitor);
    }
    axum::serve(listener, web::router(state, auth, backup)).await?;
    Ok(())
}

/// Poll one source forever: fetch -> dedup -> ingest new -> kick the release engine.
async fn crawl_loop(state: AppState, source: Box<dyn JobSource>, interval: u64, jitter: u64) {
    let name = source.name().to_string();
    loop {
        let live = state.settings().await;
        let enabled = source.is_enabled(&live);
        state
            .with_status(&name, |s| {
                s.enabled = enabled;
                s.begin_cycle();
            })
            .await;

        if enabled {
            state.notify_ui();
        }
        // Keep the backfill decision fixed across every board in this cycle.
        let backfill = enabled && !db::has_baseline(&state.pool, &name).await.unwrap_or(false);
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let mut progress = CrawlProgress::default();
        let consume = async {
            while let Some(batch) = rx.recv().await {
                progress.ingest(&state, &name, backfill, batch).await;
            }
        };
        // The source owns the only sender. Returning (including on error) closes
        // it and lets the consumer drain any completed boards before we finish.
        let (result, ()) = tokio::join!(source.fetch(&live, tx), consume);
        let mut retry_at = None;
        match result {
            Ok(batch) => {
                retry_at = batch.retry_at;
                progress.ingest(&state, &name, backfill, batch).await;
            }
            Err(e) => {
                progress.failed = true;
                tracing::warn!(source = %name, %e, "fetch failed");
                state
                    .with_status(&name, |s| s.last_error = Some(e.to_string()))
                    .await;
            }
        }
        if backfill && progress.checked && !progress.failed {
            if let Err(e) = db::record_baseline(&state.pool, &name).await {
                tracing::warn!(source = %name, %e, "could not save crawl baseline");
            } else {
                state.with_status(&name, |s| s.bootstrapped = true).await;
            }
        }
        if progress.processed > 0 {
            tracing::info!(source = %name, new_posts = progress.processed, backfill, "crawl ingested new posts");
        }

        let extra = rand::thread_rng().gen_range(0..=jitter);
        let cooldown = retry_at
            .unwrap_or_default()
            .saturating_sub(model::now())
            .max(0) as u64;
        let wait = interval.max(cooldown).saturating_add(extra);
        state
            .with_status(&name, |s| {
                s.rate_limited = cooldown > 0;
                s.end_cycle(wait, progress.checked);
            })
            .await;
        state.notify_ui();
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

#[derive(Default)]
struct CrawlProgress {
    checked: bool,
    failed: bool,
    processed: usize,
    last_update: Option<std::time::Instant>,
}

impl CrawlProgress {
    async fn ingest(
        &mut self,
        state: &AppState,
        name: &str,
        backfill: bool,
        batch: sources::Fetched,
    ) {
        self.checked |= batch.checked;
        self.failed |= batch.notes.iter().any(|n| !n.ok);
        let scanned = batch.scanned.max(batch.posts.len());
        state
            .with_status(name, |s| {
                s.notes.extend(batch.notes);
                s.fetched += scanned;
                s.total_fetched += scanned as u64;
            })
            .await;

        let mut changed = false;
        let mut new_match = false;
        let cutoff = model::now() - state.cfg.server.prune_after_days * 86_400;
        let discovered = batch.discovered_at.unwrap_or_else(model::now);
        let mut traces = batch.traces;
        let mut posts = batch.posts;
        posts.sort_by_key(|p| std::cmp::Reverse(p.posted_at));
        for mut post in posts {
            let urn = post.urn();
            let discovered = batch.listed_at.get(&urn).copied().unwrap_or(discovered);
            let mut repair = batch.repairs.get(&urn).copied();
            if post
                .posted_at
                .or_else(|| repair.map(|h| h.first_seen))
                .is_some_and(|t| t < cutoff)
            {
                continue;
            }
            let read_detail = name == "workday" && !post.body.trim().is_empty();
            let mut trace =
                coverage::Trace::from_post(&post, discovered, batch.collector, batch.sample);
            if repair.is_none() {
                match db::record_seen(&state.pool, &urn, name, backfill, discovered).await {
                    Ok(true) => {}
                    Ok(false) if read_detail => {
                        // Either crawler can win the initial insert with an incomplete card.
                        match db::pending_workday_detail(&state.pool, &urn, cutoff).await {
                            Ok(Some(mut history)) => {
                                history.first_seen = history.first_seen.min(discovered);
                                post.posted_at = post.posted_at.map(|t| t.min(history.first_seen));
                                repair = Some(history);
                            }
                            Ok(None) => {
                                trace.duplicate = true;
                                traces.push(trace);
                                continue;
                            }
                            Err(e) => {
                                self.failed = true;
                                tracing::warn!(%e, "could not check pending Workday description");
                                continue;
                            }
                        }
                    }
                    Ok(false) => {
                        trace.duplicate = true;
                        traces.push(trace);
                        continue;
                    }
                    Err(e) => {
                        self.failed = true;
                        tracing::warn!(source = name, %e, "dedup failed, will retry next crawl");
                        continue;
                    }
                }
            }
            match pipeline::ingest(state, post, backfill, repair, discovered).await {
                Err(e) => {
                    trace.reason = Some("failed");
                    traces.push(trace);
                    self.failed = true;
                    // Allow retry without dropping a candidate already inserted.
                    if repair.is_some() {
                        tracing::warn!(source = name, %e, "description recovery failed");
                        continue;
                    }
                    if let Err(cleanup) = sqlx::query(
                        "DELETE FROM seen WHERE urn=? AND NOT EXISTS(SELECT 1 FROM candidates WHERE urn=?)"
                    ).bind(&urn).bind(&urn).execute(&state.pool).await {
                        tracing::warn!(%cleanup, "could not clear failed ingest");
                    }
                    tracing::warn!(source = name, %e, "ingest failed");
                }
                Ok(outcome) => {
                    trace.decide(&outcome, name == "workday" && !read_detail);
                    traces.push(trace);
                    if read_detail {
                        if let Err(e) = db::record_detail(&state.pool, &urn, true).await {
                            tracing::warn!(%e,"could not record description");
                        }
                    }
                    if repair.is_some() {
                        changed |= matches!(outcome, status::Outcome::Stored { .. });
                        continue;
                    }
                    self.processed += 1;
                    state
                        .with_status(name, |s| {
                            s.new_posts += 1;
                            s.note_outcome(&outcome);
                        })
                        .await;
                    changed |= matches!(outcome, status::Outcome::Stored { .. });
                    new_match |= matches!(outcome, status::Outcome::Stored { .. });
                    if changed
                        && self
                            .last_update
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(3))
                    {
                        state.notify_ui();
                        self.last_update = Some(std::time::Instant::now());
                        changed = false;
                    }
                }
            }
        }
        if let Err(e) = coverage::record(&state.pool, &traces).await {
            // Diagnostics must never stop matching or suppress an alert.
            tracing::warn!(%e, "could not save job coverage");
        }
        for urn in batch.detail_failures {
            if let Err(e) = db::record_detail(&state.pool, &urn, false).await {
                tracing::warn!(%e,"could not record description retry");
            }
        }
        // Flush the tail even when the next board takes minutes to finish.
        if changed {
            state.notify_ui();
            self.last_update = Some(std::time::Instant::now());
        }
        if new_match && !backfill {
            state.release_ready.notify_one();
        }
    }
}

/// Read un-enriched candidates with the model, a few at a time, forever.
///
/// Small batches with a pause between them, rather than draining the queue as
/// fast as the model will answer: this shares a machine with whatever else you
/// are running, and a local model given unbounded work will take every core it
/// can reach. The backlog is not urgent — the row is already on the board with
/// its heuristic reading.
async fn enrich_loop(state: AppState) {
    /// Postings per pass.
    const BATCH: i64 = 5;
    /// Between passes when there was work. Long enough to stay a background
    /// task rather than a load test.
    const BUSY_PAUSE_SECS: u64 = 10;
    /// Between passes when the queue was empty.
    const IDLE_PAUSE_SECS: u64 = 120;

    loop {
        let batch = db::unenriched(&state.pool, BATCH).await.unwrap_or_default();
        if batch.is_empty() {
            tokio::time::sleep(Duration::from_secs(IDLE_PAUSE_SECS)).await;
            continue;
        }

        let me = state.profile().await;

        for c in &batch {
            let post = c.as_post();

            // Start from what is already stored and let the model refine it, so
            // a model with no opinion leaves the row exactly as it was.
            let mut facts = c.facts();
            let read = state.enricher.read(&post, &me).await;
            match &read {
                Some(e) => facts.merge_from(e.facts.clone()),
                None => tracing::debug!(id = c.id, "enricher had no opinion"),
            }

            let tags = tags::encode(&facts.stack);
            if let Err(e) = db::set_extraction(&state.pool, c.id, &facts, tags, read.as_ref()).await
            {
                tracing::warn!(id = c.id, %e, "enrichment writeback failed");
                // Leave enriched_at NULL so it is retried rather than silently
                // dropped — but sleep first, because a failing database will
                // otherwise spin this loop.
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }

            // Re-score on the new reading. Without this the model's work never
            // reaches the number anyone looks at: the row would carry sharper
            // facts, a required-versus-preferred split and a judgement, and
            // still show the score the heuristics produced at ingest.
            if let Err(e) = pipeline::rescore_one(&state, c.id).await {
                tracing::warn!(id = c.id, %e, "re-score after enrichment failed");
            }
        }

        tracing::info!(read = batch.len(), "enriched a batch");
        state.notify_ui();
        tokio::time::sleep(Duration::from_secs(BUSY_PAUSE_SECS)).await;
    }
}

/// Sleep until the top of the next hour (for the digest job).
async fn sleep_to_next_hour() {
    let now = model::now();
    let secs_into_hour = now % 3600;
    let wait = (3600 - secs_into_hour).max(1) as u64;
    tokio::time::sleep(Duration::from_secs(wait)).await;
}

use crate::model::now;
use std::collections::BTreeMap;

/// Why the board is empty.
///
/// An empty radar has at least four different causes that look identical from
/// the outside: the first crawl hasn't finished, the source is switched off,
/// every board token 404'd, or everything crawled scored below the floor and
/// was discarded. Without this, the only way to tell them apart is reading
/// container logs, which defeats the point of having a dashboard.
///
/// So the pipeline reports what it did with every post, and sources report what
/// each target returned, and the dashboard says it out loud.

#[derive(Clone, Debug, Default)]
pub struct SourceStatus {
    pub enabled: bool,
    /// Unix seconds of the last completed crawl.
    pub last_run: Option<i64>,
    /// A completed scan with actual board data, retained during the next fetch.
    pub last_success: Option<i64>,
    /// When the next one is due, so the UI can count down rather than say
    /// "soon" to someone watching an empty screen.
    pub next_run: Option<i64>,
    pub running: bool,
    pub rate_limited: bool,
    /// True once this source has completed its history-recording first crawl.
    pub bootstrapped: bool,
    /// Whole-source failure (network, etc.) from the last attempt.
    pub last_error: Option<String>,
    /// Per-target outcomes — "stripe: 412 jobs" / "figma: HTTP 404". This is
    /// the line that identifies a mistyped board token, which is otherwise a
    /// completely silent failure.
    pub notes: Vec<crate::sources::Note>,

    // --- last cycle ---
    pub fetched: usize,
    pub new_posts: usize,
    pub stored: usize,
    pub not_hiring: usize,
    pub below_floor: usize,
    pub wrong_location: usize,
    pub wrong_stack: usize,
    /// Postings for other departments — recruiters, nurses, drivers. Counted
    /// rather than silently discarded: this is the number that tells you the
    /// discipline rules have started eating jobs you wanted.
    pub off_discipline: usize,

    // --- cumulative ---
    pub total_fetched: u64,
    pub total_stored: u64,
    pub total_below_floor: u64,
    pub total_wrong_location: u64,
    /// Best score seen from this source, ever. If this sits below your floor,
    /// the floor (or the profile) is the problem, not the source.
    pub best_score: f64,
}

impl SourceStatus {
    pub fn note_outcome(&mut self, o: &Outcome) {
        match o {
            Outcome::Stored { score } => {
                self.stored += 1;
                self.total_stored += 1;
                self.best_score = self.best_score.max(*score);
            }
            Outcome::NotHiring => self.not_hiring += 1,
            Outcome::WrongLocation => {
                self.wrong_location += 1;
                self.total_wrong_location += 1;
            }
            Outcome::WrongStack => self.wrong_stack += 1,
            Outcome::OffDiscipline => self.off_discipline += 1,
            Outcome::BelowFloor { score, .. } => {
                self.below_floor += 1;
                self.total_below_floor += 1;
                self.best_score = self.best_score.max(*score);
            }
        }
    }

    /// Reset the per-cycle counters at the top of a crawl.
    pub fn begin_cycle(&mut self) {
        self.running = true;
        self.rate_limited = false;
        self.next_run = None;
        self.fetched = 0;
        self.new_posts = 0;
        self.stored = 0;
        self.not_hiring = 0;
        self.below_floor = 0;
        self.wrong_location = 0;
        self.wrong_stack = 0;
        self.off_discipline = 0;
        self.notes.clear();
        self.last_error = None;
    }

    pub fn end_cycle(&mut self, next_in_secs: u64, checked: bool) {
        self.running = false;
        self.last_run = Some(now());
        if checked || self.fetched > 0 {
            self.last_success = self.last_run;
        }
        self.next_run = Some(now() + next_in_secs as i64);
    }
}

/// What `pipeline::ingest` decided about one post.
#[derive(Clone, Debug)]
pub enum Outcome {
    Stored {
        score: f64,
    },
    NotHiring,
    BelowFloor {
        score: f64,
        floor: f64,
        tags: Option<String>,
        years_min: Option<i64>,
        years_max: Option<i64>,
    },
    /// Discarded by the location filter rather than by score. Counted
    /// separately because otherwise turning on "only India" looks identical to
    /// the profile suddenly matching nothing.
    WrongLocation,
    /// Discarded by the stack filter. Counted separately for the same reason as
    /// location: "only Go jobs" switched on must not look like the profile
    /// suddenly matching nothing.
    WrongStack,
    /// Not an engineering job at all — a recruiter, a nurse, a driver. Counted
    /// separately because it is the one filter that works off a word list of my
    /// own invention, and a number climbing into the hundreds on a board you
    /// care about is how you find out the list is wrong.
    OffDiscipline,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub sources: BTreeMap<String, SourceStatus>,
    /// When this process came up. Not currently shown; kept because "how long
    /// has it been running" is the first question after "why is it empty".
    #[allow(dead_code)]
    pub started_at: i64,
}

impl Status {
    pub fn new() -> Self {
        Self {
            sources: BTreeMap::new(),
            started_at: now(),
        }
    }

    pub fn entry(&mut self, name: &str) -> &mut SourceStatus {
        self.sources.entry(name.to_string()).or_default()
    }

    /// Re-sync the enabled flags the moment settings change.
    ///
    /// Without this, a source keeps its `enabled` value until its next crawl —
    /// which for Greenhouse is ten minutes — so switching to LinkedIn-posts
    /// mode leaves the panel still reporting the now-disabled board's 404 as a
    /// live failure. A source that has just been switched off also has its
    /// stale notes and counters cleared: they describe a crawl that is no
    /// longer happening.
    pub fn apply_settings(&mut self, s: &crate::settings::Settings) {
        for (name, on) in [
            ("greenhouse", s.greenhouse_enabled),
            ("linkedin_guest", s.linkedin_guest_enabled),
            ("linkedin_voyager", s.voyager_enabled),
            ("lever", s.lever_enabled),
            ("amazon", s.amazon_active()),
            ("oracle", s.oracle_active()),
            ("smartrecruiters", s.smartrecruiters_active()),
            ("ashby", s.ashby_enabled),
            ("workday", s.workday_enabled),
        ] {
            let e = self.entry(name);
            if e.enabled && !on {
                e.notes.clear();
                e.last_error = None;
                e.fetched = 0;
                e.new_posts = 0;
                e.stored = 0;
                e.not_hiring = 0;
                e.below_floor = 0;
                e.next_run = None;
                e.rate_limited = false;
            }
            e.enabled = on;
        }
    }

    /// Has any source finished a crawl yet?
    pub fn any_crawl_completed(&self) -> bool {
        self.sources
            .values()
            .any(|s| s.enabled && s.last_run.is_some())
    }

    pub fn any_enabled(&self) -> bool {
        self.sources.values().any(|s| s.enabled)
    }

    pub fn total_stored(&self) -> u64 {
        self.sources.values().map(|s| s.total_stored).sum()
    }

    pub fn total_wrong_location(&self) -> u64 {
        self.sources.values().map(|s| s.total_wrong_location).sum()
    }

    pub fn total_fetched(&self) -> u64 {
        self.sources.values().map(|s| s.total_fetched).sum()
    }

    pub fn best_score(&self) -> f64 {
        self.sources
            .values()
            .map(|s| s.best_score)
            .fold(0.0, f64::max)
    }

    /// Whole-source errors and individual board failures from the latest scans.
    fn failures(&self) -> impl Iterator<Item = (&str, &str)> {
        self.sources
            .iter()
            .filter(|(_, s)| s.enabled)
            .flat_map(|(name, s)| {
                s.last_error
                    .as_deref()
                    .into_iter()
                    .chain(s.notes.iter().filter(|n| !n.ok).map(|n| n.text.as_str()))
                    .map(move |text| (name.as_str(), text))
            })
    }
}

/// One sentence explaining the current state of the board, chosen by the most
/// actionable cause first. Order matters: a misconfigured source is worth
/// saying before "nothing matched", because "nothing matched" is what a broken
/// source looks like.
pub fn diagnosis(st: &Status, floor: f64, rows_in_window: i64) -> (Level, String) {
    if !st.any_enabled() {
        return (
            Level::Warn,
            "No sources are switched on. Enable one in Settings → Sources.".into(),
        );
    }
    if !st.any_crawl_completed()
        || (st.total_fetched() == 0 && st.sources.values().any(|s| s.enabled && s.running))
    {
        return (
            Level::Info,
            "First crawl in progress. Matches appear as each board finishes.".into(),
        );
    }

    // The database survives a restart. No fetches since startup doesn't
    // mean the board is empty or that every target failed.
    let mut failures = st.failures();
    if let Some((source, detail)) = failures.next() {
        if st.total_fetched() > 0 {
            return (
                Level::Warn,
                "Some boards returned incomplete results.".into(),
            );
        }
        if rows_in_window > 0 {
            return (
                Level::Error,
                "Scans hit errors and returned no postings. Earlier matches are still available."
                    .into(),
            );
        }
        if failures.next().is_some() || detail.chars().count() > 160 {
            return (
                Level::Error,
                "Scans hit errors and returned no postings. See Status for details by source."
                    .into(),
            );
        }
        // Keep a single actionable error inline. Status lists all details.
        let hint = match source {
            "greenhouse" if detail.contains("404") => {
                " Check the board token in companies/greenhouse.txt."
            }
            "workday" if detail.contains("404") => {
                " Check the tenant and site name in companies/workday.txt."
            }
            _ => "",
        };
        return (
            Level::Error,
            format!("No postings fetched. {detail}.{hint}"),
        );
    }

    // On a restart the database may already hold matching jobs, even if
    // every listing in the latest scan was known.
    if rows_in_window > 0 {
        return (Level::Ok, format!("{rows_in_window} jobs in this window."));
    }
    if st.total_fetched() == 0 && st.sources.values().any(|s| s.enabled && s.rate_limited) {
        return (
            Level::Info,
            "A source is rate limited. See Status for its next attempt.".into(),
        );
    }
    if st.total_fetched() == 0 {
        return (
            Level::Warn,
            "Crawls are succeeding but returning no postings at all. Check your \
             board tokens and LinkedIn queries in Settings → Sources."
                .into(),
        );
    }

    if st.total_stored() == 0 && st.total_wrong_location() > 0 {
        return (
            Level::Warn,
            format!(
                "Crawled {} postings and discarded {} of them for being outside your \
                 locations. Nothing was kept. Widen the locations, or set location \
                 matching back to \"prefer\" in Settings.",
                st.total_fetched(),
                st.total_wrong_location()
            ),
        );
    }

    if st.total_stored() == 0 && st.sources.values().all(|s| s.total_below_floor == 0) {
        return (
            Level::Info,
            "No new matches in this window. Try a wider time range.".into(),
        );
    }
    if st.total_stored() == 0 {
        let best = st.best_score();
        return (
            Level::Warn,
            format!(
                "Crawled {} postings, but none scored above your floor of {:.0} \
                 — the best was {:.0}, so everything was discarded. Lower the floor, \
                 widen your target titles, or load your resume so scoring has more \
                 to work with.",
                st.total_fetched(),
                floor,
                best
            ),
        );
    }

    (
        Level::Info,
        "No matches in this window. Try a wider time range.".into(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Info,
    Warn,
    Error,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(enabled: bool) -> SourceStatus {
        SourceStatus {
            enabled,
            ..Default::default()
        }
    }

    #[test]
    fn nothing_enabled_is_the_first_thing_said() {
        let mut s = Status::new();
        s.sources.insert("greenhouse".into(), src(false));
        let (lvl, msg) = diagnosis(&s, 55.0, 0);
        assert_eq!(lvl, Level::Warn);
        assert!(msg.contains("No sources"), "{msg}");
    }

    #[test]
    fn before_the_first_crawl_it_says_so() {
        let mut s = Status::new();
        s.sources.insert("greenhouse".into(), src(true));
        let (lvl, msg) = diagnosis(&s, 55.0, 0);
        assert_eq!(lvl, Level::Info);
        assert!(msg.contains("First crawl"), "{msg}");
    }

    /// Advice for the wrong subsystem is worse than no advice: this fired
    /// "check your Greenhouse board tokens" at someone whose only failure was a
    /// missing LinkedIn queryId.
    #[test]
    fn does_not_blame_greenhouse_when_greenhouse_is_not_the_problem() {
        let mut s = Status::new();
        s.sources.insert("greenhouse".into(), src(false));
        let mut v = src(true);
        v.last_run = Some(now());
        v.notes = vec![crate::sources::Note {
            text: "no queryId — grab one from DevTools".into(),
            ok: false,
        }];
        s.sources.insert("linkedin_voyager".into(), v);
        let (lvl, msg) = diagnosis(&s, 55.0, 0);
        assert_eq!(lvl, Level::Error);
        assert!(msg.contains("queryId"), "{msg}");
        assert!(
            !msg.contains("Greenhouse"),
            "must not point at Greenhouse when Greenhouse is off: {msg}"
        );
    }

    /// The case that actually bit: tokens 404, board looks simply empty.
    #[test]
    fn total_target_failure_names_the_tokens() {
        let mut s = Status::new();
        let mut g = src(true);
        g.last_run = Some(now());
        g.notes = vec![crate::sources::Note {
            text: "stripe: HTTP 404 — no such board token".into(),
            ok: false,
        }];
        s.sources.insert("greenhouse".into(), g);
        let (lvl, msg) = diagnosis(&s, 55.0, 0);
        assert_eq!(lvl, Level::Error);
        assert!(msg.contains("404"), "{msg}");
        assert!(msg.contains("token"), "{msg}");
    }

    #[test]
    fn failed_scan_distinguishes_earlier_matches_from_new_fetches() {
        let mut s = Status::new();
        let mut g = src(true);
        g.last_run = Some(now());
        g.last_error = Some("connection timed out".into());
        s.sources.insert("greenhouse".into(), g);
        let (level, msg) = diagnosis(&s, 55.0, 5);
        assert_eq!(level, Level::Error);
        assert!(msg.contains("Earlier matches"), "{msg}");
        let (_, empty) = diagnosis(&s, 55.0, 0);
        assert!(empty.contains("timed out"), "{empty}");
        assert!(!empty.contains("token"));
    }

    #[test]
    fn many_board_failures_leave_the_details_in_status() {
        let mut s = Status::new();
        let mut g = src(true);
        g.last_run = Some(now());
        g.notes = (0..90)
            .map(|i| crate::sources::Note {
                ok: false,
                text: format!("Board {i} timed out"),
            })
            .collect();
        s.sources.insert("greenhouse".into(), g);
        let (level, msg) = diagnosis(&s, 55.0, 0);
        assert_eq!(level, Level::Error);
        assert!(msg.contains("Status") && msg.len() < 120, "{msg}");
        s.sources.get_mut("greenhouse").unwrap().total_fetched = 3;
        assert_eq!(diagnosis(&s, 55.0, 0).0, Level::Warn);
    }

    #[test]
    fn a_restart_with_existing_matches_never_recommends_lowering_the_floor() {
        let mut s = Status::new();
        let mut g = src(true);
        g.last_run = Some(now());
        g.total_fetched = 200;
        g.total_below_floor = 1;
        s.sources.insert("greenhouse".into(), g);
        assert_eq!(diagnosis(&s, 55.0, 5).0, Level::Ok);
    }

    #[test]
    fn everything_below_floor_reports_the_best_score() {
        let mut s = Status::new();
        let mut g = src(true);
        g.last_run = Some(now());
        g.total_fetched = 120;
        g.total_below_floor = 120;
        g.best_score = 48.0;
        s.sources.insert("greenhouse".into(), g);
        let (lvl, msg) = diagnosis(&s, 55.0, 0);
        assert_eq!(lvl, Level::Warn);
        assert!(msg.contains("48"), "{msg}");
        assert!(msg.contains("55"), "{msg}");
    }

    #[test]
    fn stored_but_outside_the_window_says_widen_it() {
        let mut s = Status::new();
        let mut g = src(true);
        g.last_run = Some(now());
        g.total_fetched = 10;
        g.total_stored = 4;
        s.sources.insert("greenhouse".into(), g);
        let (lvl, msg) = diagnosis(&s, 55.0, 0);
        assert_eq!(lvl, Level::Info);
        assert!(msg.contains("window"), "{msg}");
    }
}

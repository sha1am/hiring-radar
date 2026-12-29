//! Applicant tracking, run from the candidate's side.
//!
//! A real ATS asks one question about a posting: *does this person meet the
//! requirements, and which ones do they miss?* Everything this file does
//! follows from taking that question literally.
//!
//! The scorer it replaces asked something much weaker. It matched job titles by
//! substring and the body by IDF cosine over a bag of words, which cannot tell
//! "five years of Go" from "we use Go, you'll pick it up", cannot tell that
//! "Software Engineer II, Server Platform" is the same job as "Backend
//! Engineer", and produces as its explanation a list of words the two documents
//! happen to share. A word list is not a reason.
//!
//! So this scores dimension by dimension against structured facts — the ones
//! `enrich` already pulls out of every posting — and every dimension is
//! something you could argue with:
//!
//! | dimension | weight | the question it asks                     |
//! |-----------|--------|------------------------------------------|
//! | stack     | 35     | do you write what they need written?      |
//! | years     | 20     | are you experienced enough for it?        |
//! | role      | 20     | is this the kind of engineering you do?   |
//! | level     | 15     | is it pitched at your level?              |
//! | location  | 10     | can you take it?                          |
//!
//! That is a weighting, not a truth, and the numbers are argued for at each
//! function below rather than tuned until the demo looked good.
//!
//! Two properties matter more than the weights:
//!
//! **It runs without a model.** Every dimension is computed from facts the
//! heuristic extractor produces, so the assessment works on a fresh install
//! with no Ollama. An LLM sharpens the *facts* (see `enrich`) and the reasoning
//! about requirements; it is not load-bearing.
//!
//! **It says what is missing.** `Assessment::missing` is the list of things the
//! posting wants that you do not have, which is the output a candidate actually
//! needs and that no real ATS ever shows them. Aggregated across the board it
//! answers "what should I learn next", which is a better question than "what
//! should I apply to".

use crate::enrich::Facts;
use crate::model::RawPost;
use crate::settings::Settings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ===================== the candidate =====================

/// What we know about the person applying.
///
/// Derived from the resume once, at upload, rather than per posting: it does
/// not change between postings, and re-deriving it for every row was most of
/// what made the old content score expensive.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// Total professional experience. The single most load-bearing number here,
    /// which is why the settings page lets you simply type it: you know it
    /// exactly, and no extraction beats being told.
    pub years: Option<f64>,
    /// Where you sit on the ladder — see `enrich::LEVELS`.
    pub level: Option<String>,
    /// The kinds of engineering you have actually done, most recent first.
    pub roles: Vec<String>,
    /// Everything you have worked with, in the tag vocabulary.
    pub stack: Vec<String>,
    /// Skills supported by a role or project outside the skills inventory.
    #[serde(default)]
    pub work_stack: Vec<String>,
    #[serde(default)]
    pub employment_stack: Vec<String>,
    #[serde(default)]
    pub project_stack: Vec<String>,
    /// Upper bound from the merged date ranges of jobs mentioning each
    /// language. A date range does not establish daily use of that language.
    #[serde(default)]
    pub role_months: BTreeMap<String, i64>,
}

impl Profile {
    /// Read a resume without a model.
    ///
    /// Stack comes from the same extractor the postings use, so the two sides
    /// of every comparison speak one vocabulary — which is the whole reason
    /// this can be compared at all. Level and role come from the title words a
    /// resume uses about itself.
    pub fn from_resume(text: &str, stated_years: Option<f64>) -> Profile {
        let hay = text.to_lowercase();
        let sections = resume_sections(&hay);
        let work = &sections.employment;
        let tenure = Tenure::read(work);
        let years = stated_years
            .or(tenure.years)
            .or_else(|| crate::enrich::years(work).0.map(|v| v as f64))
            .or_else(|| crate::enrich::years(&sections.summary).0.map(|v| v as f64));
        let mut roles = roles_from(work);
        if roles.is_empty() {
            roles = roles_from(&format!("{}\n{}", sections.summary, sections.projects));
        }
        let employment_stack = crate::tags::extract(work);
        let project_stack = crate::tags::extract(&sections.projects);
        let mut work_stack = employment_stack.clone();
        work_stack.extend(project_stack.iter().cloned());
        work_stack.sort();
        work_stack.dedup();
        Profile {
            years,
            level: level_from(work, years),
            roles,
            stack: crate::tags::extract(&hay),
            employment_stack,
            project_stack,
            work_stack,
            role_months: tenure.by_language,
        }
    }

    /// Whether the profile carries enough to assess against. Below this the
    /// caller falls back to the lexical scorer rather than producing a
    /// confident-looking number from nothing.
    pub fn is_usable(&self) -> bool {
        // Experience alone can filter openings. Without any résumé evidence
        // the lexical scorer remains the fairer way to assess skills.
        !self.stack.is_empty() || (self.years.is_some() && !self.roles.is_empty())
    }

    /// Whether this is an engineer's resume, which is what licenses ruling a
    /// posting out for belonging to another department. A profile with no
    /// discipline and no stack has said nothing about what it is, and nothing
    /// should be thrown away on its behalf.
    pub fn is_engineering(&self) -> bool {
        !self.roles.is_empty() || !self.stack.is_empty()
    }

    fn has(&self, tech: &str) -> bool {
        self.stack.iter().any(|t| t.eq_ignore_ascii_case(tech))
    }
}

// ===================== reading a resume =====================

#[derive(Default)]
struct Sections {
    employment: String,
    projects: String,
    summary: String,
}

/// Dates and job levels come from employment. Project bullets still provide
/// evidence for individual technologies. Accept inline "Skills: Go, Rust".
fn resume_sections(text: &str) -> Sections {
    enum Section {
        Intro,
        Jobs,
        Projects,
        Summary,
        Other,
    }
    use Section::*;
    let mut current = Intro;
    let mut sections = Sections::default();
    let mut intro = String::new();
    let mut has_jobs = false;
    for line in text.lines() {
        let line = line.trim().trim_start_matches('#').trim();
        let (label, rest) = line.split_once(':').unwrap_or((line, ""));
        let section = match label.trim() {
            "experience"
            | "professional experience"
            | "work experience"
            | "employment"
            | "employment history"
            | "work history"
            | "career history"
            | "relevant experience" => {
                has_jobs = true;
                Some(Jobs)
            }
            "projects" | "personal projects" | "side projects" | "key projects"
            | "selected projects" | "academic projects" | "project experience" => Some(Projects),
            "summary" | "professional summary" | "profile" | "objective" | "about" | "about me" => {
                Some(Summary)
            }
            "skills"
            | "technical skills"
            | "core skills"
            | "key skills"
            | "technologies"
            | "tech stack"
            | "education"
            | "certifications"
            | "certification"
            | "courses"
            | "coursework"
            | "achievements"
            | "awards"
            | "honors"
            | "honours"
            | "interests"
            | "hobbies"
            | "publications"
            | "activities"
            | "references"
            | "languages"
            | "programming languages" => Some(Other),
            _ => None,
        };
        let content = if let Some(section) = section {
            current = section;
            rest
        } else {
            line
        };
        let dest = match current {
            Intro => &mut intro,
            Jobs => &mut sections.employment,
            Projects => &mut sections.projects,
            Summary => &mut sections.summary,
            Other => continue,
        };
        dest.push_str(content);
        dest.push('\n');
    }
    if !has_jobs {
        // Plain text and many single-page résumés have no Experience heading.
        sections.employment = intro;
    } else {
        sections.summary.push_str(&intro);
    }
    sections
}

const MONTHS: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// Months since year zero, for arithmetic that doesn't care about days.
fn month_index(year: i64, month: i64) -> i64 {
    year * 12 + month
}

fn today_index() -> i64 {
    use chrono::Datelike;
    // chrono is built without its clock feature here, so the current time comes
    // from the same `now()` everything else in the app uses.
    chrono::DateTime::from_timestamp(crate::model::now(), 0)
        .map(|d| month_index(d.year() as i64, d.month() as i64))
        .unwrap_or_else(|| month_index(1970, 1))
}

/// Every "March 2024"-shaped date on one line, in order, plus whether the line
/// says the work is still going on.
fn dates_on(line: &str) -> (Vec<i64>, bool) {
    let mut out = Vec::new();
    let words: Vec<&str> = line.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    for (i, w) in words.iter().enumerate() {
        let lw = w.to_lowercase();
        let Some(m) = MONTHS.iter().position(|m| lw.starts_with(m)) else {
            continue;
        };
        // The year is the next token, or the one after it — enough slack for
        // "March, 2024" without reaching into the next sentence.
        for y in words.iter().skip(i + 1).take(2) {
            if y.len() == 4 {
                if let Ok(year) = y.parse::<i64>() {
                    if (1980..=2100).contains(&year) {
                        out.push(month_index(year, m as i64 + 1));
                        break;
                    }
                }
            }
        }
    }
    let l = line.to_lowercase();
    let ongoing = ["present", "current", "now", "till date", "to date"]
        .iter()
        .any(|w| crate::text::contains_word(&l, w));
    (out, ongoing)
}

#[derive(Default)]
struct Tenure {
    years: Option<f64>,
    by_language: BTreeMap<String, i64>,
}

impl Tenure {
    fn read(work: &str) -> Self {
        let today = today_index();
        let mut jobs: Vec<((i64, i64), String)> = Vec::new();
        for line in work.lines() {
            let (dates, ongoing) = dates_on(line);
            let span = match dates.as_slice() {
                [a, b] if b > a => Some((*a, *b)),
                [a] if ongoing && *a <= today => Some((*a, today)),
                _ => None,
            };
            if let Some(range) = span.filter(|(a, b)| b - a <= 15 * 12 && *b <= today + 1) {
                jobs.push((range, String::new()));
            }
            if let Some((_, body)) = jobs.last_mut() {
                body.push_str(line);
                body.push('\n');
            }
        }
        if jobs.is_empty() {
            return Self::default();
        }
        let months = merged_months(jobs.iter().map(|(range, _)| *range).collect());
        let mut by_language: BTreeMap<String, Vec<(i64, i64)>> = BTreeMap::new();
        for (range, body) in jobs {
            for tag in crate::tags::languages(&crate::tags::extract(&body)) {
                by_language.entry(tag).or_default().push(range);
            }
        }
        Self {
            years: Some(crate::search::round_years(months as f64 / 12.0)),
            by_language: by_language
                .into_iter()
                .map(|(tag, ranges)| (tag, merged_months(ranges)))
                .collect(),
        }
    }
}

/// Overlapping positions count once. Gaps never count towards tenure.
fn merged_months(mut spans: Vec<(i64, i64)>) -> i64 {
    spans.sort_unstable();
    let mut end = 0;
    let mut months = 0;
    for (start, stop) in spans {
        months += (stop - start.max(end)).max(0);
        end = end.max(stop);
    }
    months
}

/// The disciplines a resume actually demonstrates, strongest first.
///
/// Ranked by how often a role's vocabulary appears rather than whether it
/// appears at all. One mention of "full-stack" in a project title is not the
/// same claim as backend work described in nine bullet points, and treating
/// them as equal is what let a single word in a skills list decide how a
/// hundred postings scored. Anything under a third of the strongest role's
/// evidence is dropped, and at most three survive.
fn roles_from(work: &str) -> Vec<String> {
    let mut scored: Vec<(String, usize)> = crate::enrich::role_rules()
        .iter()
        .map(|(role, _)| {
            (
                (*role).to_string(),
                crate::enrich::role_evidence(work, role),
            )
        })
        .filter(|(_, n)| *n > 0)
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let top = scored.first().map(|(_, n)| *n).unwrap_or(0);
    let floor = top.div_ceil(3).max(1);
    scored
        .into_iter()
        .filter(|(_, n)| *n >= floor)
        .take(3)
        .map(|(r, _)| r)
        .collect()
}

/// Where you sit on the ladder.
///
/// Years first, because the ladder is mostly a function of them and because a
/// resume's own words are unreliable in both directions — it may never say
/// "senior", or it may say it about a school. A level claimed in the work
/// section can only raise the answer, never lower it: someone with three years
/// who is already a tech lead is a tech lead, but nobody is junior because the
/// word appears in a sentence about mentoring juniors.
fn level_from(work: &str, years: Option<f64>) -> Option<String> {
    let from_years = years.map(|y| match y {
        y if y < 2.0 => "junior",
        y if y < 5.0 => "mid",
        y if y < 8.0 => "senior",
        y if y < 12.0 => "staff",
        _ => "principal",
    });
    let claimed = crate::enrich::LEVELS
        .iter()
        .rev()
        .find(|l| {
            work.lines().any(|line| {
                let title = line.split([',', '|']).next().unwrap_or_default().trim();
                let title = title.split(". ").next().unwrap_or_default();
                !title.starts_with(['•', '-'])
                    && title.split_whitespace().count() <= 12
                    && crate::enrich::engineering_title(title)
                    && crate::enrich::level_matches(title, l)
            })
        })
        .copied();

    match (from_years, claimed) {
        (Some(y), Some(c)) => {
            let higher = match (ladder(y), ladder(c)) {
                (Some(a), Some(b)) if b > a => c,
                _ => y,
            };
            Some(higher.to_string())
        }
        (Some(y), None) => Some(y.to_string()),
        (None, c) => c.map(|c| c.to_string()),
    }
}

// ===================== the assessment =====================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// You meet what it asks. Worth the time to apply properly.
    Apply,
    /// Short on something, but close enough that a good cover note carries it.
    Stretch,
    /// Materially above you or beside you. Apply if you love it, expect silence.
    Reach,
    /// Not your job.
    Skip,
}

impl Verdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Apply => "apply",
            Verdict::Stretch => "stretch",
            Verdict::Reach => "reach",
            Verdict::Skip => "skip",
        }
    }

    pub fn parse(s: &str) -> Option<Verdict> {
        match s.trim().to_lowercase().as_str() {
            "apply" => Some(Verdict::Apply),
            "stretch" => Some(Verdict::Stretch),
            "reach" => Some(Verdict::Reach),
            "skip" => Some(Verdict::Skip),
            _ => None,
        }
    }
}

/// One dimension's contribution, kept so the score can explain itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dimension {
    pub name: String,
    /// 0.0–1.0 before weighting.
    pub fit: f64,
    pub weight: f64,
    /// What this dimension concluded, in words.
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    pub score: f64,
    pub verdict: Option<String>,
    /// Requirements you meet, in the posting's own vocabulary.
    pub met: Vec<String>,
    /// Requirements you don't. The output a candidate needs and no real ATS
    /// ever gives them.
    pub missing: Vec<String>,
    /// One sentence, suitable for a card.
    pub reason: String,
    pub dimensions: Vec<Dimension>,
}

const W_STACK: f64 = 35.0;
const W_YEARS: f64 = 20.0;
const W_ROLE: f64 = 20.0;
const W_LEVEL: f64 = 15.0;
const W_LOCATION: f64 = 10.0;
/// What a model's own read of the fit is worth, when there is one.
///
/// Added on top of the hundred rather than carved out of it, and the score is
/// divided by whatever weight is actually present. Two reasons. Without a model
/// every number on the board stays exactly what it was, so turning one on is
/// the only thing that moves scores — not an invisible rebalancing of the five
/// dimensions that were already there. And with a model, fifteen out of a
/// hundred and fifteen is about right for an opinion: enough to separate two
/// postings the dimensions score identically, never enough to carry a job you
/// cannot do past a stack score of zero.
const W_JUDGEMENT: f64 = 15.0;

/// Score one posting against one profile.
///
/// Deterministic and cheap: no network, no model, no corpus. The same posting
/// assessed twice gives the same answer, which matters because the release
/// engine acts on this number and a score that drifts between a notification
/// and the dashboard is a bug you cannot reproduce.
pub fn assess(
    profile: &Profile,
    facts: &Facts,
    post: &RawPost,
    s: &Settings,
    judgement: Option<(f64, Option<String>)>,
) -> Assessment {
    // Dealbreakers are absolute, as they are in the lexical scorer. A word you
    // said you will not work with is not a dimension to be outvoted.
    let hay = post.haystack();
    if s.dealbreakers
        .iter()
        .any(|d| hay.contains(&d.to_lowercase()))
    {
        return Assessment {
            score: 0.0,
            verdict: Some(Verdict::Skip.as_str().into()),
            missing: vec!["matches a dealbreaker".into()],
            reason: "Ruled out by one of your dealbreakers.".into(),
            ..Default::default()
        };
    }

    // A posting from another department is not a weak match, it is a category
    // error, and no combination of the five dimensions below will ever say so:
    // an HR listing names no technology and no engineering discipline, so it
    // collects the benefit of the doubt on both and then passes on years, level
    // and location — the three things true of you wherever you apply. Ruling it
    // out here rather than scoring it low is the honest shape, and the reason
    // says which department it belongs to so a misfire is visible.
    if profile.is_engineering() {
        if let Some(field) = crate::enrich::off_discipline(&post.title) {
            return Assessment {
                score: 0.0,
                verdict: Some(Verdict::Skip.as_str().into()),
                reason: format!("A {field} role, not an engineering one."),
                ..Default::default()
            };
        }
    }

    let mut met: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();

    let (stack, check) = stack_fit(profile, facts, post, &mut met, &mut missing);
    let years = years_fit(profile, facts, &mut met, &mut missing);
    let role = role_fit(profile, facts, &mut met, &mut missing);
    let level = level_fit(profile, facts, &mut met, &mut missing);
    let location = location_fit(post, s);

    // Nothing in the listing says what kind of work this is: no technologies,
    // no discipline, and a title that never says "engineer". That is not a
    // half-match, it is no evidence, and the three dimensions that still score
    // well must not be allowed to add up to a recommendation.
    let blind = facts.role.is_none()
        && facts.stack.is_empty()
        && !crate::enrich::engineering_title(&post.title);

    let mut dimensions = vec![stack, years, role, level, location];

    // The model's opinion, when one has been paid for. It is a dimension like
    // any other — weighted, visible in the breakdown, arguable — rather than a
    // number that silently adjusts the total, because a score you cannot take
    // apart is a score you cannot disagree with.
    if let Some((fit, why)) = judgement {
        dimensions.push(Dimension {
            name: "judgement".into(),
            fit: (fit / 100.0).clamp(0.0, 1.0),
            weight: W_JUDGEMENT,
            note: why.unwrap_or_else(|| "a model's read of the fit".into()),
        });
    }

    let sum: f64 = dimensions.iter().map(|d| d.fit * d.weight).sum();
    let total: f64 = dimensions.iter().map(|d| d.weight).sum();
    // Divided by the weight actually present, so a board with no model reads
    // exactly as it did before there was one.
    let score =
        ((sum / total.max(1.0)) * 100.0 * relevance_factor(&dimensions, blind)).clamp(0.0, 100.0);

    // Keep an explicitly sought language visible even when the résumé
    // doesn't establish a specific duration. Flag it for review.
    let check = check
        .or_else(|| {
            post.body.trim().is_empty().then(|| {
                "Only the title and location are available. Check the full requirements.".into()
            })
        })
        .or_else(|| {
            // A senior title may be realistic at three years if the employer
            // says so. Without a range, keep it visible but flag the step up.
            if facts.years_min.is_some() || facts.years_max.is_some() {
                return None;
            }
            let want = facts.level.as_deref()?;
            let have = profile.level.as_deref()?;
            (ladder(want)? > ladder(have)?).then(|| {
                format!(
                "This {want} role lists no experience range. Your résumé suggests {have} level."
            )
            })
        });
    let score = if check.is_some() {
        score.min(71.)
    } else {
        score
    };
    let experience_gap = match profile.years {
        Some(have) => {
            facts.years_min.is_some_and(|min| have < min as f64)
                || facts.years_max.is_some_and(|max| have > max as f64)
        }
        None => facts.years_min.is_some() || facts.years_max.is_some(),
    };
    let verdict = verdict_for(score, &dimensions, blind, experience_gap);
    let mut reason = reason_for(verdict, &dimensions, &missing, blind);
    if let Some(note) = check {
        reason = format!("{note} {reason}");
    }
    // Keep score sorting consistent with the experience and discipline limits.
    let score = score.min(match verdict {
        Verdict::Apply => 100.,
        Verdict::Stretch => 71.,
        Verdict::Reach => 54.,
        Verdict::Skip => 34.,
    });

    Assessment {
        score,
        verdict: Some(verdict.as_str().into()),
        met,
        missing,
        reason,
        dimensions,
    }
}

/// Can you do this job at all?
///
/// A flat weighted sum has a hole in it, and a test found it: a frontend
/// posting scored 49 for a backend engineer — nothing on stack, nothing on
/// role, but the right number of years in the right city at the right level.
/// Forty-five of those points came from dimensions that say nothing about
/// whether you can do the work.
///
/// So the sum is conditional rather than flat. Stack and role are the
/// *substance* — can you do it, is it your discipline — and everything else
/// only modulates. Nobody is hired for a frontend role because they live in the
/// right city, and the arithmetic should not imply otherwise.
///
/// The floor of 0.35 rather than 0 is deliberate: a posting can name no
/// technology at all, and collapsing those to nothing would punish a listing
/// for being vaguely written rather than for being wrong for you.
/// The floor is for a posting that is vague, not for one that says nothing at
/// all: `blind` is the difference between "we use a modern stack" and a title
/// and a location with no description behind them.
fn relevance_factor(dims: &[Dimension], blind: bool) -> f64 {
    if blind {
        return 0.35;
    }
    let fit = |name: &str| {
        dims.iter()
            .find(|d| d.name == name)
            .map(|d| d.fit)
            .unwrap_or(0.5)
    };
    let relevance = 0.6 * fit("stack") + 0.4 * fit("role");
    0.35 + 0.65 * relevance
}

/// Use explicit model requirements when present. Otherwise distinguish
/// optional and required clauses locally, keeping unqualified mentions neutral.
#[derive(Default)]
struct Requirements {
    required: Vec<String>,
    preferred: Vec<String>,
    alternatives: Vec<Vec<String>>,
    language_years: BTreeMap<String, i64>,
}

/// Only attach years when a language directly follows the duration.
/// "3 years of software engineering. Rust preferred" is a general minimum.
fn language_duration(line: &str) -> Option<(String, i64)> {
    let tail = line.split_once("year").or_else(|| line.split_once("yr"))?.1;
    let tail = tail.strip_prefix('s').unwrap_or(tail);
    let mut words = tail
        .split_whitespace()
        .map(|w| w.trim_matches([',', '.', '(', ')', '\'', '’', ':']));
    let first = words.find(|w| {
        !matches!(
            *w,
            "" | "of"
                | "in"
                | "with"
                | "using"
                | "experience"
                | "production"
                | "professional"
                | "hands-on"
                | "working"
                | "writing"
                | "commercial"
        )
    })?;
    let language = crate::tags::languages(&crate::tags::extract(first))
        .into_iter()
        .next()?;
    let n = crate::enrich::years(line).0?;
    (n > 0).then_some((language, n))
}

impl Requirements {
    fn read(post: &RawPost, f: &Facts) -> Self {
        let mut req = Self {
            required: crate::tags::extract_list(&f.must_have),
            preferred: crate::tags::extract_list(&f.nice_to_have),
            ..Default::default()
        };
        let structured = !req.required.is_empty() || !req.preferred.is_empty();
        use crate::enrich::Requirement::*;
        let body = post.body.to_lowercase();
        // A slash is common shorthand for either language. Explicit "C and C++"
        // still requires both, and C alone never implies C++ experience.
        let pair = format!("{}\n{}", post.title.to_lowercase(), body).replace(' ', "");
        if (pair.contains("c/c++") || pair.contains("c++/c")) && !body.contains("c and c++") {
            req.alternatives.push(vec!["C".into(), "C++".into()]);
        }
        for (line, kind) in crate::enrich::clauses(&body) {
            // A conjunction separates independent requirements. "Go or Rust
            // and Python" still needs Python. "Hybrid or remote" is unrelated.
            for part in line.split(" and ") {
                if !part.contains(" or ") && !part.contains("one of") {
                    continue;
                }
                let list = if let Some((_, list)) = part.split_once("one of") {
                    list
                } else {
                    let Some((left, right)) = part.split_once(" or ") else {
                        continue;
                    };
                    let has_language = |s: &str| {
                        crate::text::contains_word(s, "go")
                            || crate::tags::extract(s)
                                .iter()
                                .any(|tag| crate::tags::is_language(tag))
                    };
                    if !has_language(left) || !has_language(right) {
                        continue;
                    }
                    part
                };
                let languages = crate::tags::languages(&crate::tags::extract(list));
                if languages.len() > 1
                    && !req
                        .alternatives
                        .iter()
                        .flatten()
                        .any(|l| languages.contains(l))
                {
                    req.alternatives.push(languages);
                }
            }
            if kind != Preferred {
                for bit in line.split(',') {
                    if let Some((language, years)) = language_duration(bit) {
                        req.language_years
                            .entry(language)
                            .and_modify(|n| *n = (*n).max(years))
                            .or_insert(years);
                    }
                }
            }
            if !structured {
                match kind {
                    Preferred => req.preferred.extend(crate::tags::extract(line)),
                    Required => req.required.extend(crate::tags::extract(line)),
                    Context => {}
                }
            }
        }
        req
    }
}

/// A language named in the job title is stronger evidence than an incidental
/// mention. Use the strongest evidence among alternatives. Skills listed
/// without an example still count, especially for a language transition.
fn stack_fit(
    p: &Profile,
    f: &Facts,
    post: &RawPost,
    met: &mut Vec<String>,
    missing: &mut Vec<String>,
) -> (Dimension, Option<String>) {
    let req = Requirements::read(post, f);
    let title = crate::tags::extract(&post.title);
    let mut wanted = if !f.must_have.is_empty() && !req.required.is_empty() {
        req.required.clone()
    } else {
        f.stack.clone()
    };
    wanted.extend(req.required.iter().cloned());
    wanted.extend(req.preferred.iter().cloned());
    wanted.extend(title.iter().cloned());
    wanted.sort();
    wanted.dedup();
    let mut possible = 0.0;
    let mut earned = 0.0;
    let mut required = 0;
    let mut matched_required = 0;
    let mut employment = Vec::new();
    let mut projects = Vec::new();
    let mut inventory = Vec::new();
    let mut review = None;
    let mut counted = Vec::new();
    let mut optional_bonus: f64 = 0.0;
    for tech in &wanted {
        if counted.contains(tech) {
            continue;
        }
        let choices: Vec<_> = req
            .alternatives
            .iter()
            .find(|group| group.contains(tech))
            .map(|group| {
                group
                    .iter()
                    .filter(|v| wanted.contains(v))
                    .cloned()
                    .collect()
            })
            .unwrap_or_else(|| vec![tech.clone()]);
        counted.extend(choices.clone());
        let in_title = choices.iter().any(|t| title.contains(t));
        let minimum = choices
            .iter()
            .filter_map(|t| req.language_years.get(t))
            .max()
            .copied();
        let is_required =
            in_title || minimum.is_some() || choices.iter().any(|t| req.required.contains(t));
        let optional = !is_required && choices.iter().all(|t| req.preferred.contains(t));
        let base = if crate::tags::is_language(tech) {
            2.0
        } else {
            1.0
        };
        let weight = base
            * if in_title {
                2.0
            } else if is_required {
                1.5
            } else if optional {
                0.3
            } else {
                1.0
            };
        required += usize::from(is_required);
        let evidence = |skill: &String| {
            if p.employment_stack.contains(skill) {
                3
            } else if p.project_stack.contains(skill) || p.work_stack.contains(skill) {
                2
            } else if p.has(skill) {
                1
            } else {
                0
            }
        };
        let Some(skill) = choices
            .iter()
            .max_by_key(|s| (evidence(s), p.role_months.get(*s).copied().unwrap_or(0)))
        else {
            continue;
        };
        let strength = evidence(skill);
        if strength == 0 {
            if !optional {
                possible += weight;
                let label = choices.join(" or ");
                if is_required && crate::tags::is_language(tech) {
                    review.get_or_insert_with(|| format!("The résumé does not mention {label}."));
                }
                missing.push(label);
            }
            continue;
        }
        let mut credit = match strength {
            3 => {
                employment.push(skill.clone());
                1.0
            }
            2 => {
                projects.push(skill.clone());
                0.93
            }
            _ => {
                inventory.push(skill.clone());
                0.82
            }
        };
        if let Some(years) = minimum {
            let months = p.role_months.get(skill).copied();
            if months.is_none_or(|m| m < years * 12) {
                let detail = match months {
                    Some(m) => format!("Your dated jobs mentioning {skill} span {m} months."),
                    None => format!("The résumé lists {skill} without dated work in it."),
                };
                review.get_or_insert_with(|| {
                    format!(
                        "Check the {years}-year {} requirement. {detail}",
                        choices.join(" or ")
                    )
                });
                credit *= 0.80;
            }
        }
        // Optional technologies can help. Missing them can never lower fit.
        if optional {
            optional_bonus += weight * credit;
        } else {
            possible += weight;
            matched_required += usize::from(is_required);
            earned += weight * credit;
        }
        met.push(skill.clone());
    }
    let mut note = if possible == 0.0 && !wanted.is_empty() {
        "only optional skills listed".to_string()
    } else if possible == 0.0 {
        "posting names no technologies".to_string()
    } else if required > 0 && matched_required == required {
        format!("all {required} core skills matched")
    } else if required > 0 {
        format!("{matched_required} of {required} core skills matched")
    } else {
        format!("{} technologies matched", met.len())
    };
    for (label, list) in [
        ("Jobs", employment),
        ("Projects", projects),
        ("Skills list", inventory),
    ] {
        if !list.is_empty() {
            note.push_str(&format!(" · {label} · {}", list.join(", ")));
        }
    }
    (
        Dimension {
            name: "stack".into(),
            fit: if possible > 0.0 {
                (earned + optional_bonus.min(possible * 0.1)) / possible
            } else {
                0.5 + optional_bonus.min(0.15)
            }
            .min(1.0),
            weight: W_STACK,
            note,
        },
        review,
    )
}

/// Are you experienced enough for it?
///
/// A soft slope, not a cliff. "5+ years" with four years behind you is a real
/// application that people win; with one year behind you it is not. The old
/// scorer had no opinion on this at all, which is why an eight-year staff role
/// and a one-year graduate role scored identically for the same person.
fn years_fit(
    p: &Profile,
    f: &Facts,
    met: &mut Vec<String>,
    missing: &mut Vec<String>,
) -> Dimension {
    // The 'all experience levels' view and Saved can include roles outside
    // the profile range. A minimum alone cannot establish a fit there.
    if let (Some(have), Some(max)) = (p.years, f.years_max) {
        if have > max as f64 {
            return Dimension {
                name: "years".into(),
                fit: 0.55,
                weight: W_YEARS,
                note: format!("up to {max} years listed, you have {have}"),
            };
        }
    }
    let (Some(have), Some(want)) = (p.years, f.years_min) else {
        return Dimension {
            name: "years".into(),
            fit: 0.6,
            weight: W_YEARS,
            note: if p.years.is_none() {
                "your experience isn't set — put it in settings".into()
            } else {
                "posting states no requirement".into()
            },
        };
    };

    let gap = crate::search::round_years(want as f64 - have);
    // Interpolate between whole years so a six-month gap receives partial credit.
    let fit = match gap {
        g if g <= -7.0 && f.years_max.is_none() => 0.85,
        g if g <= 0.0 => 1.0,
        g if g <= 1.0 => 1.0 - 0.2 * g,
        g if g <= 3.0 => 0.8 - 0.25 * (g - 1.0),
        g => (0.3 - 0.2 * (g - 3.0)).max(0.1),
    };

    let label = f.years_max.map_or_else(
        || format!("{want}+ years"),
        |max| format!("{want}–{max} years"),
    );
    if gap <= 0.0 {
        met.push(label.clone());
    } else {
        missing.push(format!(
            "{gap} more year{}",
            if gap == 1.0 { "" } else { "s" }
        ));
    }

    Dimension {
        name: "years".into(),
        fit,
        weight: W_YEARS,
        note: match gap {
            g if g <= 0.0 => format!("{label} required, you have {have}"),
            g => format!("{label} required, you have {have} ({g} short)"),
        },
    }
}

/// Adjacent disciplines, and how far apart they really are.
///
/// SRE and DevOps are the same job at most companies. Backend and data share a
/// great deal. Backend and frontend share very little, whatever a "full stack"
/// posting claims. These numbers are judgement, and being explicit about them
/// beats the old behaviour — which had no concept of role at all, so a frontend
/// posting and a backend posting were the same to it.
const ROLE_NEIGHBOURS: &[(&str, &str, f64)] = &[
    ("sre", "devops", 0.9),
    ("backend", "fullstack", 0.7),
    ("frontend", "fullstack", 0.7),
    ("data", "ml", 0.7),
    ("backend", "data", 0.5),
    ("backend", "sre", 0.5),
    ("backend", "devops", 0.45),
    ("backend", "ml", 0.35),
    ("devops", "embedded", 0.2),
    ("frontend", "mobile", 0.4),
    ("backend", "frontend", 0.2),
];

fn role_affinity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    ROLE_NEIGHBOURS
        .iter()
        .find(|(x, y, _)| (*x == a && *y == b) || (*x == b && *y == a))
        .map(|(_, _, v)| *v)
        .unwrap_or(0.15)
}

fn role_fit(p: &Profile, f: &Facts, met: &mut Vec<String>, missing: &mut Vec<String>) -> Dimension {
    let Some(want) = f.role.as_deref() else {
        return Dimension {
            name: "role".into(),
            fit: 0.6,
            weight: W_ROLE,
            note: "couldn't tell what kind of role this is".into(),
        };
    };
    if p.roles.is_empty() {
        return Dimension {
            name: "role".into(),
            fit: 0.6,
            weight: W_ROLE,
            note: "your resume doesn't name a discipline".into(),
        };
    }

    // Best match across everything you have done — a backend engineer who has
    // also done data work should not be marked down on a data posting. But the
    // roles are ranked by evidence, and a secondary discipline is a weaker
    // claim than a primary one: one full-stack project should not make a
    // frontend posting score as though frontend were your job.
    let fit = p
        .roles
        .iter()
        .enumerate()
        .map(|(i, r)| role_affinity(r, want) * if i == 0 { 1.0 } else { 0.85 })
        .fold(0.0_f64, f64::max);

    if fit >= 0.9 {
        met.push(format!("{want} work"));
    } else if fit < 0.5 {
        missing.push(format!("{want} background"));
    }

    Dimension {
        name: "role".into(),
        fit,
        weight: W_ROLE,
        note: if fit >= 0.9 {
            format!("{want}, which is what you do")
        } else if fit >= 0.5 {
            format!("{want}, adjacent to your {}", p.roles.join("/"))
        } else {
            format!("{want}, away from your {}", p.roles.join("/"))
        },
    }
}

fn ladder(level: &str) -> Option<usize> {
    match level {
        "intern" => Some(0),
        "junior" => Some(1),
        "mid" => Some(2),
        "senior" => Some(3),
        // A manager role is a sideways step, not a rung — parked level with
        // staff so the distance maths stays sane.
        "staff" | "manager" => Some(4),
        "principal" => Some(5),
        _ => None,
    }
}

/// Is it pitched at your level?
///
/// Asymmetric on purpose. A posting one rung above you is a stretch people win
/// all the time; one rung below is a step down you probably don't want, and
/// three rungs below is a waste of an application either way.
fn level_fit(
    p: &Profile,
    f: &Facts,
    met: &mut Vec<String>,
    missing: &mut Vec<String>,
) -> Dimension {
    let (Some(want), Some(have)) = (f.level.as_deref(), p.level.as_deref()) else {
        return Dimension {
            name: "level".into(),
            fit: 0.6,
            weight: W_LEVEL,
            note: "level not stated on one side".into(),
        };
    };
    let (Some(w), Some(h)) = (ladder(want), ladder(have)) else {
        return Dimension {
            name: "level".into(),
            fit: 0.6,
            weight: W_LEVEL,
            note: "level not on the ladder".into(),
        };
    };

    let fit = match w as i64 - h as i64 {
        0 => 1.0,
        1 => 0.65, // a stretch you can win
        2 => 0.25, // two rungs up is usually a no
        n if n > 2 => 0.1,
        -1 => 0.7, // a step down, but they may still want you
        _ => 0.35, // well below you — likely a waste of an application
    };

    if fit >= 0.9 {
        met.push(format!("{want} level"));
    } else if w > h {
        missing.push(format!("{want} level"));
    }

    Dimension {
        name: "level".into(),
        fit,
        weight: W_LEVEL,
        note: format!("{want} role, you read as {have}"),
    }
}

fn location_fit(post: &RawPost, s: &Settings) -> Dimension {
    use crate::score::{location_verdict, LocationVerdict};
    let (fit, note) = match location_verdict(post, s) {
        LocationVerdict::Match => (1.0, "somewhere you want to be".to_string()),
        LocationVerdict::NoMatch => (0.3, "outside the places you listed".to_string()),
        // The pipeline drops these before scoring; if one arrives anyway, it is
        // worth nothing rather than worth arguing about.
        LocationVerdict::Rejected => (0.0, "outside a location you require".to_string()),
    };
    Dimension {
        name: "location".into(),
        fit,
        weight: W_LOCATION,
        note,
    }
}

/// Turn a score into advice.
///
/// Not purely a threshold on the total, because a total hides the shape. A
/// posting can reach 70 on stack and location alone while asking for four more
/// years than you have, and telling you to apply to that is telling you to
/// waste an afternoon. So a hard shortfall on years or stack caps the verdict
/// regardless of the sum.
fn verdict_for(score: f64, dims: &[Dimension], blind: bool, experience_gap: bool) -> Verdict {
    let fit_of = |name: &str| {
        dims.iter()
            .find(|d| d.name == name)
            .map(|d| d.fit)
            .unwrap_or(1.0)
    };

    // Never advise applying to something nobody has read. Reach at best: go and
    // open it, and if it is any good the next crawl with a description will say
    // so properly.
    if blind {
        return if score >= 25.0 {
            Verdict::Reach
        } else {
            Verdict::Skip
        };
    }

    let badly_short = fit_of("years") <= 0.3 || fit_of("stack") < 0.25 || fit_of("role") < 0.3;
    if badly_short {
        return if score >= 55.0 {
            Verdict::Reach
        } else {
            Verdict::Skip
        };
    }

    let plain = match score {
        s if s >= 72.0 => Verdict::Apply,
        s if s >= 55.0 => Verdict::Stretch,
        s if s >= 35.0 => Verdict::Reach,
        _ => Verdict::Skip,
    };

    // A great stack should not erase an explicit experience mismatch.
    if plain == Verdict::Apply && experience_gap {
        return Verdict::Stretch;
    }
    plain
}

/// One sentence that is actually a reason.
///
/// The old explanation was the list of words the resume and the posting shared,
/// which reads as evidence but says nothing — "go, kafka, systems" is true of
/// every posting you would ever look at. This names the dimension that decided
/// it, which is the thing you would have wanted to know.
fn reason_for(v: Verdict, dims: &[Dimension], missing: &[String], blind: bool) -> String {
    if blind {
        return "Too little in the listing to judge — it names no technologies \
                and no discipline. Worth opening if the company interests you."
            .into();
    }

    let weakest = dims
        .iter()
        .filter(|d| d.fit < 0.9)
        .max_by(|a, b| ((1.0 - a.fit) * a.weight).total_cmp(&((1.0 - b.fit) * b.weight)));

    let gap = if missing.is_empty() {
        String::new()
    } else {
        let shown: Vec<&str> = missing.iter().take(3).map(String::as_str).collect();
        let more = missing.len().saturating_sub(3);
        format!(
            " Missing {}{}.",
            shown.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        )
    };

    let head = match v {
        // Only claim this when it is true. An "Apply" carrying a list of gaps
        // needs different words, or the sentence argues with itself.
        Verdict::Apply if missing.is_empty() && weakest.is_none() => {
            "Meets everything assessed in this listing."
        }
        Verdict::Apply if missing.is_empty() => "Strong match on the available evidence.",
        Verdict::Apply => "Worth applying to.",
        Verdict::Stretch => "Close — worth a considered application.",
        Verdict::Reach => "A reach.",
        Verdict::Skip => "Not a fit.",
    };

    match weakest {
        Some(d) if v != Verdict::Apply => {
            format!("{head} The main limit is {} ({}).{gap}", d.name, d.note)
        }
        _ => format!("{head}{gap}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ApplyChannel;

    fn post(title: &str, body: &str, loc: &str) -> RawPost {
        RawPost {
            source: "greenhouse".into(),
            external_id: "x".into(),
            url: "https://e.com".into(),
            title: title.into(),
            company: "Acme".into(),
            location: Some(loc.into()),
            body: body.into(),
            posted_at: None,
            apply: ApplyChannel::Unknown,
            synthetic_title: false,
        }
    }

    fn settings() -> Settings {
        let mut s: Settings = serde_json::from_str("{}").unwrap();
        s.locations = vec!["india".into()];
        s.location_policy = "prefer".into();
        s
    }

    /// A backend engineer with three years and a Go/Postgres/Kafka stack.
    fn candidate() -> Profile {
        Profile {
            years: Some(3.0),
            work_stack: ["Go", "Postgres", "Kafka", "Docker"]
                .map(String::from)
                .to_vec(),
            employment_stack: ["Go", "Postgres", "Kafka", "Docker"]
                .map(String::from)
                .to_vec(),
            project_stack: vec![],
            role_months: BTreeMap::new(),
            level: Some("mid".into()),
            roles: vec!["backend".into()],
            stack: vec![
                "Go".into(),
                "Postgres".into(),
                "Kafka".into(),
                "Docker".into(),
            ],
        }
    }

    fn facts(role: &str, level: &str, years: i64, stack: &[&str]) -> Facts {
        Facts {
            role: Some(role.into()),
            level: Some(level.into()),
            years_min: Some(years),
            years_max: None,
            work_mode: None,
            employment: None,
            stack: stack.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_dated_job_project_and_skill_list_provide_different_evidence() {
        let p = Profile::from_resume(
            "Experience\nBackend Engineer II, Jan 2022 - Jan 2024\nBuilt services in Go and Kafka.\n\
            Engineer, Jan 2023 - Jan 2025\nDesigned Golang APIs.\n\
            Projects\nRust web service June 2015 - August 2022\n\
            Technical skills: Go, Rust, C++17\nEducation\nSchool 2018-2021",None);
        assert_eq!(p.years, Some(3.0));
        assert_eq!(p.role_months["Go"], 36);
        assert_eq!(p.level.as_deref(), Some("mid"));
        assert!(p.project_stack.contains(&"Rust".into()));
        assert!(!p.work_stack.contains(&"C++".into()));
        let evaluate = |lang: &str, description: &str| {
            let job = post(
                &format!("{lang} Backend Engineer"),
                description,
                "Bengaluru",
            );
            assess(&p, &crate::enrich::heuristic(&job), &job, &settings(), None)
        };
        let general = "3 years of software engineering experience. Required: Kafka.";
        let go = evaluate("Go", general);
        let rust = evaluate("Rust", general);
        let cpp = evaluate("C++", general);
        assert!(
            go.score > rust.score && rust.score > cpp.score,
            "{go:?} {rust:?} {cpp:?}"
        );
        assert_eq!(cpp.verdict.as_deref(), Some("apply"));
        assert!(cpp.dimensions[0].note.contains("Skills list · C++"));
        let specific = evaluate("Rust", "3 years of production Rust required. Kafka.");
        assert_eq!(specific.verdict.as_deref(), Some("stretch"));
        assert!(specific.reason.contains("3-year Rust"));
        assert!(specific.met.contains(&"Rust".into()));
        let alternative = evaluate(
            "Backend",
            "Required: 3 years of experience with Rust or Go. Kafka.",
        );
        assert_eq!(
            alternative.verdict.as_deref(),
            Some("apply"),
            "{alternative:?}"
        );
        assert!(alternative.met.contains(&"Go".into()));
        assert!(!alternative.missing.contains(&"Rust".into()));
        let title_only = evaluate("Go", "");
        assert_ne!(title_only.verdict.as_deref(), Some("apply"));
    }

    #[test]
    fn a_minimum_for_a_specific_language_is_separate_from_total_years() {
        let profile = Profile::from_resume(
            "Work Experience\nBackend Engineer Jan 2021 - Jan 2023\nPython and Kafka\n\
             Backend Engineer Jan 2023 - Jan 2024\nGo and Kafka\nSkills: Rust, C++, Python, Go",
            None,
        );
        let job = post(
            "Golang Backend Engineer",
            "3+ years of experience in Go. Kafka required.",
            "Pune",
        );
        let a = assess(
            &profile,
            &crate::enrich::heuristic(&job),
            &job,
            &settings(),
            None,
        );
        assert_eq!(profile.years, Some(3.0));
        assert!(a.reason.contains("12 months"), "{a:?}");
        assert_ne!(a.verdict.as_deref(), Some("apply"));
        assert!(language_duration("3 years of engineering experience using rust").is_none());
    }

    #[test]
    fn higher_level_needs_evidence_before_recommending_a_strong_fit() {
        let mut role = facts("backend", "senior", 3, &["Go", "Kafka"]);
        let evaluate = |role: &Facts| {
            assess(
                &candidate(),
                role,
                &post(
                    "Senior Backend Engineer",
                    "Go and Kafka.",
                    "Bengaluru, India",
                ),
                &settings(),
                None,
            )
        };
        assert_eq!(evaluate(&role).verdict.as_deref(), Some("apply"));
        role.years_min = None;
        let unknown = evaluate(&role);
        assert_eq!(unknown.verdict.as_deref(), Some("stretch"));
        assert!(unknown.score <= 71. && unknown.reason.contains("no experience range"));
        role.level = Some("mid".into());
        assert_eq!(evaluate(&role).verdict.as_deref(), Some("apply"));
        role.years_min = Some(1);
        role.years_max = Some(2);
        let junior = evaluate(&role);
        assert_eq!(junior.verdict.as_deref(), Some("stretch"));
        assert!(!junior.met.contains(&"1+ years".into()));
        assert!(junior.dimensions[1].note.contains("up to 2 years"));
        role.years_min = None;
        assert_eq!(evaluate(&role).verdict.as_deref(), Some("stretch"));
    }

    #[test]
    fn the_right_job_scores_well_and_says_apply() {
        let a = assess(
            &candidate(),
            &facts("backend", "mid", 3, &["Go", "Postgres", "Kafka"]),
            &post(
                "Backend Engineer",
                "Go, Postgres, Kafka.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert!(a.score >= 90.0, "{a:?}");
        assert_eq!(a.verdict.as_deref(), Some("apply"));
        assert!(a.missing.is_empty(), "{:?}", a.missing);
        assert!(a.reason.starts_with("Meets everything"), "{}", a.reason);
    }

    #[test]
    fn four_years_short_is_a_reach_however_well_the_stack_matches() {
        // This is the case the old scorer got most wrong: a perfect stack and
        // location reached the seventies while the posting wanted twice the
        // experience, and it read as a strong match.
        let a = assess(
            &candidate(),
            &facts("backend", "staff", 8, &["Go", "Postgres", "Kafka"]),
            &post(
                "Staff Backend Engineer",
                "Go, Postgres, Kafka. 8+ years.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert_eq!(a.verdict.as_deref(), Some("reach"), "{a:?}");
        assert!(
            a.missing.iter().any(|m| m.contains("year")),
            "{:?}",
            a.missing
        );
    }

    #[test]
    fn a_reason_never_contradicts_its_own_verdict() {
        // "Meets what it asks for. Missing 2 more years." shipped once, and the
        // contradiction was the scoring model telling on itself.
        let a = assess(
            &candidate(),
            &facts("backend", "senior", 5, &["Go", "Postgres", "Kafka"]),
            &post(
                "Senior Backend Engineer",
                "Go, Postgres, Kafka. 5+ years.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        if !a.missing.is_empty() {
            assert!(
                !a.reason.starts_with("Meets everything"),
                "claims to meet everything while listing gaps: {}",
                a.reason
            );
        }
        // Two years short is a considered application, not a slam dunk.
        assert_eq!(a.verdict.as_deref(), Some("stretch"), "{a:?}");
    }

    #[test]
    fn one_year_short_is_a_stretch_not_a_rejection() {
        // People win these. A cliff here would hide most of the jobs worth
        // applying to.
        let a = assess(
            &candidate(),
            &facts("backend", "senior", 4, &["Go", "Postgres"]),
            &post(
                "Senior Backend Engineer",
                "Go, Postgres. 4+ years.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert_eq!(a.verdict.as_deref(), Some("stretch"), "{a:?}");
    }

    #[test]
    fn a_language_you_dont_write_costs_more_than_a_database_you_dont() {
        // Swapping Postgres for MySQL is a Monday. Swapping Go for Scala is a
        // quarter, and the weighting has to say so.
        let base = facts("backend", "mid", 3, &["Go", "Postgres"]);
        let other_db = facts("backend", "mid", 3, &["Go", "Cassandra"]);
        let other_lang = facts("backend", "mid", 3, &["Scala", "Postgres"]);
        let p = post("Backend Engineer", "…", "Bengaluru, India");

        let a = assess(&candidate(), &base, &p, &settings(), None).score;
        let b = assess(&candidate(), &other_db, &p, &settings(), None).score;
        let c = assess(&candidate(), &other_lang, &p, &settings(), None).score;
        assert!(a > b, "an unknown database should cost something");
        assert!(
            b > c,
            "an unknown language should cost more than a database: {b} vs {c}"
        );
    }

    #[test]
    fn sre_and_devops_are_nearly_the_same_job() {
        let sre = Profile {
            roles: vec!["sre".into()],
            ..candidate()
        };
        let a = assess(
            &sre,
            &facts("devops", "mid", 3, &["Go", "Docker"]),
            &post("DevOps Engineer", "Go, Docker.", "Bengaluru, India"),
            &settings(),
            None,
        );
        let role = a.dimensions.iter().find(|d| d.name == "role").unwrap();
        assert!(role.fit >= 0.85, "{role:?}");
    }

    #[test]
    fn the_qualifiers_cannot_carry_a_job_you_cannot_do() {
        // A frontend posting for a backend engineer: right years, right level,
        // right city, and nothing else. Under a flat weighted sum that reached
        // 49 — forty-five points from dimensions that say nothing about whether
        // you can do the work. It has to collapse.
        let a = assess(
            &candidate(),
            &facts("frontend", "mid", 3, &["TypeScript", "React"]),
            &post(
                "Frontend Engineer",
                "React, TypeScript.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert!(a.score < 25.0, "{a:?}");
        assert_eq!(a.verdict.as_deref(), Some("skip"));
    }

    #[test]
    fn a_vague_posting_is_damped_but_not_destroyed() {
        // Naming no technology is a fact about the writing, not about you, so
        // the relevance floor keeps such a posting in contention.
        let vague = Facts {
            role: Some("backend".into()),
            years_min: Some(3),
            ..Default::default()
        };
        let a = assess(
            &candidate(),
            &vague,
            &post("Backend Engineer", "Own services.", "Bengaluru, India"),
            &settings(),
            None,
        );
        assert!(a.score > 45.0, "{a:?}");
    }

    #[test]
    fn a_posting_naming_no_technology_is_not_held_against_you() {
        // Half marks rather than zero: that is a fact about how the posting was
        // written, not about the candidate.
        let bare = Facts {
            role: Some("backend".into()),
            ..Default::default()
        };
        let a = assess(
            &candidate(),
            &bare,
            &post(
                "Backend Engineer",
                "You'll own services.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        let stack = a.dimensions.iter().find(|d| d.name == "stack").unwrap();
        assert_eq!(stack.fit, 0.5);
        assert!(a.missing.is_empty());
    }

    #[test]
    fn a_dealbreaker_is_absolute() {
        let mut s = settings();
        s.dealbreakers = vec!["php".into()];
        let a = assess(
            &candidate(),
            &facts("backend", "mid", 3, &["Go"]),
            &post(
                "Backend Engineer",
                "Some legacy PHP to migrate.",
                "Bengaluru, India",
            ),
            &s,
            None,
        );
        assert_eq!(a.score, 0.0);
        assert_eq!(a.verdict.as_deref(), Some("skip"));
    }

    /// A posting with everything the qualifiers like and nothing else: the
    /// right seniority, the right number of years, the right city, and not one
    /// word about what you would build.
    fn qualifiers_only(title: &str) -> (Facts, RawPost) {
        (
            Facts {
                role: None,
                level: Some("senior".into()),
                years_min: Some(3),
                years_max: None,
                work_mode: None,
                employment: None,
                stack: vec![],
                ..Default::default()
            },
            post(
                title,
                "Partner with leaders across the business.",
                "Bengaluru, India",
            ),
        )
    }

    #[test]
    fn another_department_is_not_a_weak_match_it_is_no_match() {
        // This is the bug that produced HR roles on an engineer's dashboard.
        // Scored on the five dimensions it took 52 of 100 — half marks on a
        // stack it never mentions, most of the role dimension for being
        // unreadable, and full marks on years, level and location, which are
        // true of you wherever you apply.
        let (f, p) = qualifiers_only("Senior HR Business Partner");
        let a = assess(&candidate(), &f, &p, &settings(), None);
        assert_eq!(a.score, 0.0, "{a:?}");
        assert_eq!(a.verdict.as_deref(), Some("skip"));
        assert!(a.reason.contains("recruiting"), "{}", a.reason);
    }

    #[test]
    fn a_job_on_the_sales_platform_is_still_an_engineering_job() {
        // The guard has to survive the titles engineers are actually hired
        // under, or ruling out HR quietly rules out half of payments.
        let a = assess(
            &candidate(),
            &facts("backend", "mid", 3, &["Go", "Kafka"]),
            &post(
                "Software Engineer, Sales Platform",
                "Go, Kafka.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert!(a.score >= 70.0, "{a:?}");
    }

    #[test]
    fn a_listing_that_says_nothing_is_never_advice() {
        // Workday listings arrive without descriptions when the detail budget
        // is spent. No stack, no discipline, no "engineer" in the title — the
        // qualifiers still score, and must not be allowed to add up to
        // "apply". Reach at best, and it says why.
        let (f, p) = qualifiers_only("Associate, Client Delivery");
        let a = assess(&candidate(), &f, &p, &settings(), None);
        assert!(a.score < 30.0, "{a:?}");
        assert!(
            matches!(a.verdict.as_deref(), Some("reach") | Some("skip")),
            "{a:?}"
        );
        assert!(a.reason.contains("Too little"), "{}", a.reason);
    }

    #[test]
    fn a_titled_engineering_role_is_not_treated_as_blind() {
        // "Senior Software Engineer" with no description matches no role rule
        // and names no technology, but it is plainly engineering and must not
        // be damped to the floor for arriving without a body.
        let (f, p) = qualifiers_only("Senior Software Engineer");
        let a = assess(&candidate(), &f, &p, &settings(), None);
        assert!(a.score > 40.0, "{a:?}");
    }

    #[test]
    fn the_reason_names_the_dimension_that_decided_it() {
        // The old explanation was a list of shared words, which is true of
        // every posting you would ever look at and therefore says nothing.
        let a = assess(
            &candidate(),
            &facts("backend", "staff", 9, &["Go", "Postgres"]),
            &post(
                "Staff Engineer",
                "Go, Postgres. 9+ years.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert!(a.reason.contains("years"), "{}", a.reason);
        assert!(a.reason.contains("Missing"), "{}", a.reason);
    }

    #[test]
    fn missing_is_the_list_you_could_act_on() {
        let a = assess(
            &candidate(),
            &facts("backend", "mid", 3, &["Go", "Kubernetes", "Rust"]),
            &post(
                "Backend Engineer",
                "Go, Kubernetes, Rust.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert!(a.missing.contains(&"Rust".to_string()), "{:?}", a.missing);
        assert!(
            a.missing.contains(&"Kubernetes".to_string()),
            "{:?}",
            a.missing
        );
        assert!(a.met.contains(&"Go".to_string()), "{:?}", a.met);
    }

    #[test]
    fn overqualified_scores_below_a_clean_match() {
        // Ten years against a two-year req is a real reason for silence, and
        // pretending otherwise fills the board with roles that will not reply.
        let senior = Profile {
            years: Some(12.0),
            ..candidate()
        };
        let f = facts("backend", "mid", 2, &["Go"]);
        let p = post("Backend Engineer", "Go. 2+ years.", "Bengaluru, India");
        let over = assess(&senior, &f, &p, &settings(), None);
        let exact = assess(&candidate(), &f, &p, &settings(), None);
        assert!(
            over.score < exact.score,
            "{} vs {}",
            over.score,
            exact.score
        );
    }

    #[test]
    fn an_unusable_profile_is_recognised_rather_than_scored() {
        assert!(!Profile::default().is_usable());
        assert!(!Profile::from_resume("", Some(3.5)).is_usable());
        assert!(candidate().is_usable());
    }

    #[test]
    fn resume_evidence_and_explicit_priorities_change_the_ranking() {
        let resume = Profile::from_resume(
            "Experience\nBackend engineer using Golang and Kafka\nSkills\nGo, Rust, Kafka",
            Some(3.0),
        );
        assert!(resume.stack.contains(&"Rust".into()));
        assert!(!resume.work_stack.contains(&"Rust".into()));
        let evaluate = |title: &str, body: &str| {
            let p = post(title, body, "Bengaluru");
            assess(
                &resume,
                &crate::enrich::heuristic(&p),
                &p,
                &settings(),
                None,
            )
        };
        let go = evaluate(
            "Backend Engineer",
            "Required: Go or C++. Kafka. Kubernetes is a plus.",
        );
        let both = evaluate(
            "Backend Engineer",
            "Required: Go and C++. Kafka. Kubernetes is a plus.",
        );
        assert!(go.score > both.score, "{go:?} vs {both:?}");
        assert!(!go.missing.iter().any(|t| t == "C++" || t == "Kubernetes"));
        assert!(both.missing.contains(&"C++".into()));
        assert!(both.met.contains(&"Go".into()));
        assert!(
            evaluate("Backend Engineer", "Go and C++ required, remote or hybrid.")
                .missing
                .contains(&"C++".into())
        );
        let project = evaluate("Golang Backend Engineer", "Kafka");
        let inventory = evaluate("Rust Backend Engineer", "Kafka");
        let gap = evaluate("C++17 Backend Engineer", "Kafka");
        assert!(project.score > inventory.score && inventory.score > gap.score);
    }

    #[test]
    fn reads_bullets_under_headings_and_keeps_separate_requirements() {
        let body = crate::sources::common::strip_html(
            "<h3>Requirements</h3><ul><li>Go or Rust and Python</li><li>3 years building APIs</li></ul>
             <h3>Nice to have:</h3><li>Terraform</li><li>8 years in cloud</li>
             <h3>Minimum qualifications</h3><p>Kafka</p>"
        );
        let job = post("Backend Engineer", &body, "Pune");
        let facts = crate::enrich::heuristic(&job);
        assert_eq!(facts.years_min, Some(3));
        let a = assess(&candidate(), &facts, &job, &settings(), None);
        assert!(a.missing.contains(&"Python".into()), "{a:?}");
        assert!(!a.missing.iter().any(|s| s == "Rust" || s == "Terraform"));
        assert!(a.dimensions[0].note.contains("2 of 3"));
        let optional = post(
            "Backend Engineer",
            "Preferred skills:\nRust\nTerraform",
            "Pune",
        );
        let a = assess(
            &candidate(),
            &crate::enrich::heuristic(&optional),
            &optional,
            &settings(),
            None,
        );
        assert_eq!(a.dimensions[0].fit, 0.5);
        assert!(a.dimensions[0].note.contains("optional"));
    }

    #[test]
    fn a_profile_reads_its_own_resume() {
        let p = Profile::from_resume(
            "Senior Backend Engineer at Acme. Go, Kafka, Postgres, Kubernetes. \
             Built distributed services. 6 years of experience.",
            None,
        );
        assert_eq!(p.level.as_deref(), Some("senior"));
        assert!(p.roles.contains(&"backend".to_string()), "{:?}", p.roles);
        assert!(p.has("Go") && p.has("Kafka"));
        assert_eq!(p.years, Some(6.0));
    }

    /// The shape of a real resume, with the parts that used to mislead the
    /// reader: a skills index naming a discipline nobody works in, a school
    /// abbreviated to "Sr.", and a degree's four years of dates sitting a line
    /// below the jobs.
    const RESUME: &str = "\
Software Development Engineer, Trademo Technologies Inc.   November 2025 - June 2026
  - Implemented RBAC-based ACL access control in the UMS for dependent services in Golang.
  - Enhanced the screening engine using Golang, Gin, Kubernetes, Kafka, PostgreSQL and Elasticsearch.
  - Refactored backend screening logic using the Strategy Pattern and singleton handlers.
Software Development Engineer, ParkPlus   November 2024 - November 2025
  - Expanded the Notification Service through APIs, Kafka consumers and real-time delivery tracking.
  - Engineered and refactored modules in the support service using a Golang rule engine.
  - Streamlined backend reporting workflows using Go, Kafka, MySQL, Redis, Docker and Kubernetes.
Python Developer, Viveja IT Services   June 2023 - August 2024
  - Created a monitoring dashboard using Python, Django, DRF and PostgreSQL.
  - Engineered 3 backend workflows: ingestion pipelines, dashboard APIs and scheduled jobs.

Projects
ByteVault: Full-Stack File Management Application   React | Golang/Gin | Docker
  - Created a secure full-stack file management platform with JWT authentication.

Technical Skills
Languages: Go, Python, SQL      Frontend: React, React Query, HTML5, CSS3, Responsive Design
Backend: Django, REST APIs, Microservices, Kafka     Databases: MySQL, PostgreSQL, MongoDB
DevOps & Cloud: Docker, Kubernetes, AWS, CI/CD       Tools: Linux, Git, Postman, Pandas, NumPy

Education
The NorthCap University, B.Tech. in Computer Science Engineering   Aug 2019 - Jun 2023
St. Michael's Sr. Sec. School (CBSE), Class XII: 93%   Class X: 10.0 CGPA   2017 - 2019
";

    #[test]
    fn experience_is_the_dates_in_the_jobs_not_the_dates_on_the_degree() {
        // Three jobs: 14 + 12 + 7 months, with a gap that is not counted.
        // The degree's four years sit one heading below and must not be.
        let p = Profile::from_resume(RESUME, None);
        assert_eq!(p.years, Some(2.75), "{p:?}");
    }

    #[test]
    fn a_skills_index_is_not_a_claim_to_have_done_the_work() {
        // "Frontend: React, HTML5, CSS3" is a line in a word list. Reading it
        // as experience made every frontend posting score as though frontend
        // were his discipline.
        let p = Profile::from_resume(RESUME, None);
        assert_eq!(
            p.roles.first().map(String::as_str),
            Some("backend"),
            "{:?}",
            p.roles
        );
        assert!(!p.roles.contains(&"frontend".into()), "{:?}", p.roles);
    }

    #[test]
    fn a_school_named_sr_does_not_make_you_senior() {
        // "St. Michael's Sr. Sec. School" matched the senior rule, and being
        // read as senior is worth 15 points on every senior posting and costs
        // you the ones pitched at your actual level.
        let p = Profile::from_resume(RESUME, None);
        assert_eq!(p.level.as_deref(), Some("mid"), "{p:?}");
    }

    #[test]
    fn the_stack_still_comes_from_the_whole_document() {
        // The skills list is dropped for roles and level, and kept for stack:
        // it is the one section that means exactly what it says.
        let p = Profile::from_resume(RESUME, None);
        for tech in [
            "Go",
            "Kafka",
            "Postgres",
            "Kubernetes",
            "Redis",
            "Docker",
            "MongoDB",
        ] {
            assert!(p.has(tech), "missing {tech} in {:?}", p.stack);
        }
    }

    #[test]
    fn a_frontend_posting_does_not_ride_on_one_full_stack_project() {
        let p = Profile::from_resume(RESUME, None);
        let a = assess(
            &p,
            &facts("frontend", "mid", 3, &["React", "TypeScript", "CSS"]),
            &post(
                "Frontend Engineer",
                "React, TypeScript.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert!(a.score < 55.0, "{a:?}");
        assert!(
            matches!(a.verdict.as_deref(), Some("reach") | Some("skip")),
            "{a:?}"
        );
    }

    #[test]
    fn the_job_he_is_actually_looking_for_scores_like_it() {
        let p = Profile::from_resume(RESUME, Some(3.5));
        let a = assess(
            &p,
            &facts(
                "backend",
                "mid",
                3,
                &["Go", "Kafka", "Postgres", "Kubernetes"],
            ),
            &post(
                "Backend Engineer (Go)",
                "Go, Kafka, Postgres, Kubernetes. 3+ years.",
                "Gurugram, India",
            ),
            &settings(),
            None,
        );
        assert!(a.score >= 90.0, "{a:?}");
        assert_eq!(a.verdict.as_deref(), Some("apply"));
    }

    #[test]
    fn grouped_search_does_not_claim_experience_in_both_languages() {
        let p = Profile::from_resume(
            "Experience\nBackend Engineer using C++17 and Kafka",
            Some(3.5),
        );
        assert!(!p.stack.iter().any(|t| t == "C"));
        let eval = |title| {
            let post = post(
                title,
                "Backend APIs with Kafka. 2–4 years.",
                "Gurugram, India",
            );
            assess(
                &p,
                &crate::enrich::heuristic(&post),
                &post,
                &settings(),
                None,
            )
        };
        assert!(eval("C Developer").missing.contains(&"C".to_string()));
        assert!(!eval("C/C++ Developer").missing.contains(&"C".to_string()));
        assert!(eval("C and C++ Developer")
            .missing
            .contains(&"C".to_string()));
    }

    #[test]
    fn three_and_a_half_years_meets_two_to_four_and_is_close_to_four_plus() {
        let p = Profile::from_resume(RESUME, Some(3.5));
        assert_eq!(p.level.as_deref(), Some("mid"));
        for title in [
            "Software Engineer 2-4 years",
            "SDE II (2–4 yrs)",
            "Software Engineer II, 2 to 4 years",
        ] {
            let post = post(
                title,
                "Backend APIs with Go, Kafka and Postgres.",
                "Gurugram, India",
            );
            let f = crate::enrich::heuristic(&post);
            assert_eq!((f.years_min, f.years_max), (Some(2), Some(4)));
            assert_eq!(f.level.is_some(), crate::enrich::sde2_title(title));
            let a = assess(&p, &f, &post, &settings(), None);
            assert_eq!(a.dimensions[1].fit, 1.0);
            assert!(a.met.contains(&"2–4 years".into()));
            assert!(a.dimensions[1].note.contains("3.5"));
            assert_eq!(a.verdict.as_deref(), Some("apply"), "{a:?}");
        }
        let a = assess(
            &p,
            &facts("backend", "mid", 4, &["Go", "Kafka"]),
            &post("SDE-2", "Go and Kafka", "Gurugram, India"),
            &settings(),
            None,
        );
        assert_eq!(a.dimensions[1].fit, 0.9);
        assert!(a.missing.contains(&"0.5 more years".into()));
        assert_eq!(a.verdict.as_deref(), Some("stretch"));
    }

    #[test]
    fn a_stated_year_count_beats_whatever_the_resume_says() {
        // You know your own number. No extraction beats being told.
        let p = Profile::from_resume("… 6 years of experience …", Some(3.0));
        assert_eq!(p.years, Some(3.0));
    }

    /// Facts as a model returns them: the requirement split the heuristics
    /// cannot produce.
    fn read(must: &[&str], nice: &[&str]) -> Facts {
        Facts {
            role: Some("backend".into()),
            level: Some("mid".into()),
            years_min: Some(3),
            stack: must.iter().chain(nice).map(|s| s.to_string()).collect(),
            must_have: must.iter().map(|s| s.to_string()).collect(),
            nice_to_have: nice.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_bonus_technology_is_not_a_requirement() {
        // The reason a model is worth paying for. Before the split, "Go,
        // Postgres, and Kubernetes experience a plus" scored exactly the same
        // as a posting that demanded all three — a flat list cannot express the
        // difference, and the difference is most of what a requirement means.
        let p = candidate(); // Go, Postgres, Kafka, Docker — no Rust
        let post = post("Backend Engineer", "Go, Postgres.", "Bengaluru, India");
        let s = settings();

        let demanded = assess(&p, &read(&["Go", "Postgres", "Rust"], &[]), &post, &s, None);
        let preferred = assess(&p, &read(&["Go", "Postgres"], &["Rust"]), &post, &s, None);

        assert!(
            preferred.score > demanded.score + 8.0,
            "{preferred:?} vs {demanded:?}"
        );
        // And a bonus you do not have is never something to go and learn.
        assert!(
            !preferred.missing.iter().any(|m| m == "Rust"),
            "{:?}",
            preferred.missing
        );
        assert!(
            demanded.missing.iter().any(|m| m == "Rust"),
            "{:?}",
            demanded.missing
        );
    }

    #[test]
    fn meeting_every_requirement_reads_as_meeting_every_requirement() {
        let a = assess(
            &candidate(),
            &read(&["Go", "Postgres"], &["Kafka"]),
            &post("Backend Engineer", "Go, Postgres.", "Bengaluru, India"),
            &settings(),
            None,
        );
        assert!(
            a.dimensions
                .iter()
                .any(|d| d.name == "stack" && d.note.contains("all 2")),
            "{a:?}"
        );
        assert!(a.score >= 90.0, "{a:?}");
    }

    #[test]
    fn a_models_opinion_moves_the_score_without_being_able_to_carry_it() {
        let f = facts("backend", "mid", 3, &["Go", "Postgres", "Kafka"]);
        let p = post(
            "Backend Engineer",
            "Go, Postgres, Kafka.",
            "Bengaluru, India",
        );
        let base = assess(&candidate(), &f, &p, &settings(), None).score;
        let liked = assess(&candidate(), &f, &p, &settings(), Some((95.0, None))).score;
        let disliked = assess(
            &candidate(),
            &f,
            &p,
            &settings(),
            Some((
                20.0,
                Some("the team is hiring for a lead, not an IC".into()),
            )),
        );

        assert!(
            liked >= base - 1.0,
            "a good opinion should not hurt: {liked} vs {base}"
        );
        assert!(
            disliked.score < base - 5.0,
            "a bad one should cost: {disliked:?}"
        );
        // And it has to say why, in the breakdown, like every other dimension.
        assert!(
            disliked
                .dimensions
                .iter()
                .any(|d| d.name == "judgement" && d.note.contains("lead")),
            "{disliked:?}"
        );
    }

    #[test]
    fn a_job_you_cannot_do_is_not_rescued_by_a_generous_model() {
        // Fifteen points out of a hundred and fifteen: enough to separate two
        // postings the dimensions score alike, never enough to make a Ruby job
        // worth an evening.
        let a = assess(
            &candidate(),
            &facts("frontend", "mid", 3, &["Ruby", "Rails"]),
            &post("Frontend Engineer", "Ruby on Rails.", "Bengaluru, India"),
            &settings(),
            Some((100.0, Some("great company".into()))),
        );
        assert!(a.score < 45.0, "{a:?}");
        assert!(
            matches!(a.verdict.as_deref(), Some("reach") | Some("skip")),
            "{a:?}"
        );
    }

    #[test]
    fn without_a_model_every_score_is_what_it_always_was() {
        // The judgement weight is added on top of the hundred and the total is
        // divided by the weight present, so turning a model on is the only
        // thing that moves a number. Nobody should find their board rescored
        // because a dimension they are not using exists.
        let a = assess(
            &candidate(),
            &facts("backend", "mid", 3, &["Go", "Postgres", "Kafka"]),
            &post(
                "Backend Engineer",
                "Go, Postgres, Kafka.",
                "Bengaluru, India",
            ),
            &settings(),
            None,
        );
        assert!((a.score - 100.0).abs() < 0.01, "{a:?}");
        assert_eq!(a.dimensions.len(), 5);
    }

    #[test]
    fn dimensions_sum_to_a_hundred() {
        // If these drift apart, every score silently changes meaning.
        assert_eq!(W_STACK + W_YEARS + W_ROLE + W_LEVEL + W_LOCATION, 100.0);
    }
}

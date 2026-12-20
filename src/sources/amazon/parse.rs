use crate::model::{ApplyChannel, RawPost};
use crate::sources::{
    common::{board::Row, strip_html},
    Fetched,
};
use serde::Deserialize;
use std::collections::HashSet;

pub const SOURCE: &str = "amazon";

#[derive(Deserialize)]
pub struct Job {
    id_icims: String,
    title: String,
    job_path: String,
    posted_date: String,
    country_code: String,
    city: Option<String>,
    description: Option<String>,
    basic_qualifications: Option<String>,
    preferred_qualifications: Option<String>,
}

impl Job {
    fn date(&self) -> Option<i64> {
        let day = chrono::NaiveDate::parse_from_str(self.posted_date.trim(), "%B %e, %Y").ok()?;
        Some(day.and_hms_opt(0, 0, 0)?.and_utc().timestamp())
    }

    fn into_post(self, posted_at: i64) -> Option<RawPost> {
        if self.id_icims.is_empty()
            || !self.id_icims.bytes().all(|c| c.is_ascii_digit())
            || self.title.trim().is_empty()
            || self.country_code != "IND"
            || !self
                .job_path
                .starts_with(&format!("/en/jobs/{}/", self.id_icims))
            || self.job_path.contains("..")
            || self.job_path.contains('\\')
        {
            return None;
        }
        let url = format!("https://www.amazon.jobs{}", self.job_path);
        let mut body = strip_html(self.description.as_deref().unwrap_or_default());
        for (heading, text) in [
            ("Basic qualifications", self.basic_qualifications),
            ("Preferred qualifications", self.preferred_qualifications),
        ] {
            if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                body.push_str(&format!("\n\n{heading}\n{}", strip_html(&text)));
            }
        }
        let location = self
            .city
            .filter(|s| !s.trim().is_empty())
            .map_or_else(|| "India".to_string(), |city| format!("{city}, India"));
        Some(RawPost {
            source: SOURCE.into(),
            external_id: self.id_icims,
            url: url.clone(),
            title: self.title.trim().into(),
            company: "Amazon".into(),
            location: Some(location),
            body,
            posted_at: Some(posted_at),
            apply: ApplyChannel::ExternalUrl(url),
            synthetic_title: false,
        })
    }
}

pub fn collect(rows: Vec<Row<Job>>, cutoff: i64, at: i64, seen: &mut HashSet<String>) -> Fetched {
    let mut result = Fetched {
        scanned: rows.len(),
        ..Default::default()
    };
    let mut skipped = 0;
    for row in rows {
        let Row::Valid(job) = row else {
            skipped += 1;
            continue;
        };
        let Some(date) = job.date() else {
            skipped += 1;
            continue;
        };
        if date < cutoff || date > at {
            continue;
        }
        let Some(post) = job.into_post(date) else {
            skipped += 1;
            continue;
        };
        if seen.insert(post.external_id.clone()) {
            result.posts.push(post);
        }
    }
    if skipped > 0 {
        result.fail(format!(
            "Amazon India · skipped {skipped} invalid or out-of-region listings"
        ));
    }
    if result.scanned == 0 || skipped < result.scanned {
        result.ok(format!(
            "Amazon India · {} in range from {} listings",
            result.posts.len(),
            result.scanned
        ));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_dates_and_qualifications_without_inventing_a_fresh_timestamp() {
        let job = json!({"id_icims":"42","title":"Software Development Engineer II",
            "posted_date":"December  8, 2026","country_code":"IND","city":"Hyderabad",
            "job_path":"/en/jobs/42/engineer","description":"Build a database.",
            "basic_qualifications":"3+ years of experience<br/>Experience with C++",
            "preferred_qualifications":"6+ years of Rust"});
        let mut us = job.clone();
        us["country_code"] = json!("USA");
        let mut bad = job.clone();
        bad["job_path"] = json!("//example.org");
        let mut stale = job.clone();
        stale["posted_date"] = json!("November 29, 2026");
        let mut future = job.clone();
        future["posted_date"] = json!("December 20, 2026");
        let mut invalid = job.clone();
        invalid["posted_date"] = json!("yesterday");
        let ts = chrono::NaiveDate::from_ymd_opt(2026, 12, 8)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp();
        let rows = serde_json::from_value(json!([job, null, job, us, bad, stale, future, invalid]))
            .unwrap();
        let batch = collect(rows, ts - 604800, ts + 300, &mut HashSet::new());
        assert_eq!(batch.posts.len(), 1);
        assert!(batch.checked);
        let post = &batch.posts[0];
        assert_eq!(post.posted_at, Some(ts));
        assert_eq!(post.location.as_deref(), Some("Hyderabad, India"));
        let facts = crate::enrich::heuristic(post);
        assert_eq!(facts.years_min, Some(3));
        assert!(facts.stack.contains(&"C++".into()));
        assert!(facts.stack.contains(&"Rust".into()));
    }
}

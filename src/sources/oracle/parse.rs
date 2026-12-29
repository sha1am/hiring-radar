use crate::model::{ApplyChannel, RawPost};
use crate::sources::common::{board::Row, strip_html};
use serde::Deserialize;

pub const SOURCE: &str = "oracle";

#[derive(Deserialize)]
pub struct Search {
    pub items: Vec<Page>,
}

#[derive(Deserialize)]
pub struct Page {
    #[serde(rename = "TotalJobsCount")]
    pub total: usize,
    #[serde(rename = "requisitionList")]
    pub listings: Vec<Row<Listing>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Listing {
    pub id: String,
    pub title: String,
    posted_date: String,
    primary_location_country: String,
}

impl Listing {
    pub fn day(&self) -> Option<i64> {
        if self.primary_location_country != "IN"
            || self.id.is_empty()
            || !self.id.bytes().all(|b| b.is_ascii_digit())
            || self.title.trim().is_empty()
        {
            return None;
        }
        let day = chrono::NaiveDate::parse_from_str(&self.posted_date, "%Y-%m-%d").ok()?;
        Some(day.and_hms_opt(0, 0, 0)?.and_utc().timestamp())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Detail {
    id: String,
    title: String,
    primary_location: String,
    primary_location_country: String,
    external_posted_start_date: String,
    external_posted_end_date: Option<String>,
    external_description_str: Option<String>,
    external_qualifications_str: Option<String>,
    external_responsibilities_str: Option<String>,
    short_description_str: Option<String>,
}

impl Detail {
    pub fn into_post(self, id: &str, at: i64, cutoff: i64) -> Option<RawPost> {
        // Oracle lists the calendar day in search, then gives the exact
        // offset-aware external publication time on each public requisition.
        let posted = chrono::DateTime::parse_from_rfc3339(&self.external_posted_start_date)
            .ok()?
            .timestamp();
        if self.id != id
            || self.primary_location_country != "IN"
            || self.title.trim().is_empty()
            || !(cutoff..=at).contains(&posted)
            || self
                .external_posted_end_date
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|dt| dt.timestamp() < at)
        {
            return None;
        }
        let url = format!("https://careers.oracle.com/en/sites/jobsearch/job/{id}");
        let mut sections = Vec::new();
        for html in [
            self.short_description_str,
            self.external_description_str,
            self.external_qualifications_str,
            self.external_responsibilities_str,
        ]
        .into_iter()
        .flatten()
        {
            let text = strip_html(&html);
            if !text.trim().is_empty() && !sections.contains(&text) {
                sections.push(text);
            }
        }
        if sections.is_empty() {
            return None;
        }
        let mut location = self.primary_location;
        if !location.to_lowercase().contains("india") {
            location.push_str(", India");
        }
        Some(RawPost {
            source: SOURCE.into(),
            external_id: self.id,
            company: "Oracle".into(),
            title: self.title,
            posted_at: Some(posted),
            location: Some(location),
            body: sections.join("\n\n"),
            apply: ApplyChannel::ExternalUrl(url.clone()),
            url,
            synthetic_title: false,
        })
    }
}

use crate::model::{ApplyChannel, RawPost};
use crate::sources::common::{board::Row, strip_html};
use serde::Deserialize;

pub const SOURCE: &str = "smartrecruiters";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub total_found: usize,
    pub content: Vec<Row<Listing>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub id: String,
    pub name: String,
    released_date: String,
    location: Location,
    company: Company,
}

#[derive(Deserialize)]
struct Location {
    country: String,
    city: Option<String>,
    remote: Option<bool>,
    hybrid: Option<bool>,
}

#[derive(Deserialize)]
struct Company {
    identifier: String,
    name: String,
}

impl Listing {
    pub fn published(&self, board: &str) -> Option<i64> {
        if self.id.is_empty()
            || !self.id.bytes().all(|b| b.is_ascii_digit())
            || self.name.trim().is_empty()
            || !self.location.country.eq_ignore_ascii_case("in")
            || !self.company.identifier.eq_ignore_ascii_case(board)
        {
            return None;
        }
        chrono::DateTime::parse_from_rfc3339(&self.released_date)
            .ok()
            .map(|t| t.timestamp())
    }

    pub fn key(&self) -> String {
        format!(
            "{}:{}",
            self.company.identifier.to_ascii_lowercase(),
            self.id
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    #[serde(flatten)]
    posting: Listing,
    active: bool,
    visibility: String,
    posting_url: String,
    apply_url: Option<String>,
    job_ad: Ad,
}

#[derive(Deserialize)]
struct Ad {
    sections: std::collections::HashMap<String, Section>,
}

#[derive(Deserialize)]
struct Section {
    text: Option<String>,
}

fn public_link(url: &str) -> bool {
    reqwest::Url::parse(url)
        .is_ok_and(|u| u.scheme() == "https" && u.host_str() == Some("jobs.smartrecruiters.com"))
}

impl Detail {
    pub fn into_post(self, board: &str, id: &str, cutoff: i64, now: i64) -> Option<RawPost> {
        let p = self.posting;
        let date = p.published(board)?;
        if p.id != id
            || !self.active
            || self.visibility != "PUBLIC"
            || !(cutoff..=now).contains(&date)
            || !public_link(&self.posting_url)
        {
            return None;
        }
        let body = ["jobDescription", "qualifications", "additionalInformation"]
            .iter()
            .filter_map(|k| self.job_ad.sections.get(*k)?.text.as_deref())
            .map(strip_html)
            .collect::<Vec<_>>()
            .join("\n\n");
        if body.trim().is_empty() {
            return None;
        }
        let external_id = p.key();
        let mut place = p
            .location
            .city
            .filter(|c| !c.trim().is_empty())
            .map_or_else(|| "India".to_string(), |city| format!("{city}, India"));
        if p.location.remote == Some(true) {
            place.push_str(" (Remote)");
        } else if p.location.hybrid == Some(true) {
            place.push_str(" (Hybrid)");
        }
        let apply = self
            .apply_url
            .filter(|url| public_link(url))
            .unwrap_or_else(|| self.posting_url.clone());
        Some(RawPost {
            source: SOURCE.into(),
            external_id,
            title: p.name.trim().into(),
            company: p.company.name,
            location: Some(place),
            posted_at: Some(date),
            body,
            url: self.posting_url,
            apply: ApplyChannel::ExternalUrl(apply),
            synthetic_title: false,
        })
    }
}

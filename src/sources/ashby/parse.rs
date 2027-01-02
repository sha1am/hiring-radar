use crate::model::{ApplyChannel, RawPost};
use crate::sources::common::{board::https_link, pretty_slug, strip_html};
use serde::Deserialize;

pub const SOURCE: &str = "ashby";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Posting {
    #[serde(default)]
    pub is_listed: bool,
    pub(super) title: String,
    pub(super) job_url: String,
    apply_url: Option<String>,
    published_at: String,
    location: Option<String>,
    address: Option<Address>,
    secondary_locations: Option<Vec<Location>>,
    description_plain: Option<String>,
    description_html: Option<String>,
    workplace_type: Option<String>,
}

#[derive(Deserialize)]
struct Location {
    location: Option<String>,
    address: Option<Address>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Address {
    postal_address: Option<Box<Address>>,
    address_country: Option<String>,
    address_locality: Option<String>,
}

fn add_location(sites: &mut Vec<String>, label: Option<String>, address: Option<Address>) {
    let address = address.map(|a| {
        if let Some(p) = a.postal_address {
            *p
        } else {
            a
        }
    });
    let mut place = label.unwrap_or_default().trim().to_owned();
    if let Some(a) = address {
        if place.is_empty() {
            place = a.address_locality.unwrap_or_default();
        }
        if let Some(country) = a.address_country.filter(|s| !s.is_empty()) {
            if !place.to_lowercase().contains(&country.to_lowercase()) {
                if !place.is_empty() {
                    place.push_str(", ");
                }
                place.push_str(&country);
            }
        }
    }
    if !place.is_empty() && !sites.iter().any(|s| s.eq_ignore_ascii_case(&place)) {
        sites.push(place);
    }
}

pub fn company_for(slug: &str) -> String {
    match slug {
        "signoz" => "SigNoz".into(),
        "aiprise" => "AiPrise".into(),
        "menlosecurity" => "Menlo Security".into(),
        "trailhq" => "Trail".into(),
        _ => pretty_slug(slug),
    }
}

impl Posting {
    pub fn published(&self) -> Option<i64> {
        // A day alone does not establish the first-hour publication window.
        chrono::DateTime::parse_from_rfc3339(&self.published_at)
            .ok()
            .map(|t| t.timestamp())
    }

    pub fn id(&self, board: &str) -> Option<String> {
        let url = reqwest::Url::parse(&self.job_url).ok()?;
        let mut path = url.path_segments()?;
        if url.scheme() != "https"
            || url.host_str() != Some("jobs.ashbyhq.com")
            || !path.next()?.eq_ignore_ascii_case(board)
            || self.title.trim().is_empty()
        {
            return None;
        }
        let id = path.next()?;
        if id.is_empty() || path.any(|s| !s.is_empty()) {
            return None;
        }
        Some(format!("{}:{id}", board.to_ascii_lowercase()))
    }

    pub fn into_post(self, company: &str, external_id: String, published: i64) -> RawPost {
        let mut sites = Vec::new();
        add_location(&mut sites, self.location, self.address);
        for site in self.secondary_locations.unwrap_or_default() {
            add_location(&mut sites, site.location, site.address);
        }
        let mut body = self
            .description_plain
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| strip_html(self.description_html.as_deref().unwrap_or_default()));
        if !body.trim().is_empty() {
            match self.workplace_type.as_deref() {
                Some("Remote") => body.push_str("\nRemote"),
                Some("Hybrid") => body.push_str("\nHybrid"),
                Some("OnSite") => body.push_str("\nOn-site"),
                _ => {}
            }
        }
        let target = self
            .apply_url
            .filter(|u| https_link(u))
            .unwrap_or_else(|| self.job_url.clone());
        RawPost {
            source: SOURCE.into(),
            external_id,
            url: self.job_url,
            title: self.title.trim().to_owned(),
            company: company.into(),
            location: (!sites.is_empty()).then(|| sites.join(" / ")),
            posted_at: Some(published),
            body,
            apply: ApplyChannel::ExternalUrl(target),
            synthetic_title: false,
        }
    }
}

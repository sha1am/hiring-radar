//! Workday's wire format -> `RawPost`, including its relative-date strings.

use super::client::{Detail, Posting};
use super::target::Target;
use crate::model::{ApplyChannel, RawPost};
use crate::sources::common::{pretty_slug, strip_html};

pub const SOURCE: &str = "workday";

/// Turn `postedOn` into a timestamp.
///
/// Workday sends a localised display string — "Posted Today", "Posted 5 Days
/// Ago", "Posted 30+ Days Ago" — with no machine-readable date anywhere in the
/// listing payload. The real date exists, but only on the per-job detail call,
/// which is one request per posting.
///
/// So this reads the display string, and is deliberately coarse: day
/// granularity, and "30+" means "at least 30", which we record as exactly 30 so
/// it sorts as old rather than as unknown. Anything it cannot read returns None,
/// which the pipeline treats as "no idea when" rather than "just now" — a job
/// from last quarter must never arrive as breaking news.
pub fn posted_at(display: &str, now: i64) -> Option<i64> {
    let s = display.to_lowercase();
    let day = 86_400i64;

    if s.contains("today") || s.contains("just posted") {
        return Some(now);
    }
    if s.contains("yesterday") {
        return now.checked_sub(day);
    }

    // "Posted 5 Days Ago", "Posted 30+ Days Ago"
    let n: String = s
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if n.is_empty() {
        return None;
    }
    let n: i64 = n.parse().ok()?;

    let unit = if s.contains("day") {
        day
    } else if s.contains("hour") {
        3600
    } else if s.contains("minute") {
        60
    } else if s.contains("month") {
        30 * day
    } else {
        return None;
    };
    now.checked_sub(n.checked_mul(unit)?)
}

/// Always use the same identity before and after the detail request. A
/// generic bullet like "Full time" must not collapse every job at a site.
pub fn external_id(t: &Target, p: &Posting) -> Option<String> {
    let path = p
        .external_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())?;
    let id = p
        .bullet_fields
        .first()
        .map(|s| s.trim())
        .filter(|id| id.chars().any(|c| c.is_ascii_digit()) && !id.contains(char::is_whitespace))
        .unwrap_or(path);
    Some(format!("{}:{id}", t.tenant))
}

/// `None` for a posting too incomplete to act on — no title, or no path to
/// link to. One malformed row costs one row.
pub fn to_post(
    t: &Target,
    company: &str,
    p: Posting,
    detail: Option<Detail>,
    now: i64,
) -> Option<RawPost> {
    let title = p.title.clone()?;
    let external_path = p.external_path.clone()?;
    let url = t.public_url(&external_path);

    let external_id = external_id(t, &p)?;

    // The detail call carries a real date. When we paid for it, use it.
    let posted = detail
        .as_ref()
        .and_then(|d| crate::timeparse::parse_opt(d.start_date.as_deref()))
        .or_else(|| p.posted_on.as_deref().and_then(|d| posted_at(d, now)));

    // A card can say just "3 Locations". Prefer the named sites from the
    // detail response and index every city the employer actually offers.
    let named = detail
        .as_ref()
        .and_then(|d| d.location.as_deref())
        .filter(|s| !s.trim().is_empty());
    let mut sites = Vec::new();
    let mut add_site = |s: &str| {
        let s = s.trim();
        if !s.is_empty()
            && !sites
                .iter()
                .any(|prev: &String| prev.eq_ignore_ascii_case(s))
        {
            sites.push(s.to_owned());
        }
    };
    if let Some(city) = named {
        add_site(city);
    }
    if let Some(city) = p.locations_text.as_deref() {
        if named.is_none() || !city.to_lowercase().ends_with(" locations") {
            add_site(city);
        }
    }
    if let Some(d) = detail.as_ref() {
        for item in d.additional_locations.iter().flatten() {
            if let Some(name) = item.as_str().or_else(|| item.get("descriptor")?.as_str()) {
                add_site(name);
            }
        }
    }
    let country = detail
        .as_ref()
        .and_then(|d| d.country.as_ref()?.descriptor.as_deref());
    if let Some(country) = country.filter(|s| !s.trim().is_empty()) {
        if let Some(first) = sites.first_mut() {
            if !crate::text::contains_word(&first.to_lowercase(), &country.to_lowercase()) {
                first.push_str(", ");
                first.push_str(country);
            }
        } else {
            sites.push(country.to_string());
        }
    }
    let location = (!sites.is_empty()).then(|| sites.join(" / "));

    Some(RawPost {
        source: SOURCE.into(),
        external_id,
        url: url.clone(),
        title,
        company: company.to_string(),
        location,
        body: detail
            .and_then(|d| d.job_description)
            .map(|b| strip_html(&b))
            .unwrap_or_default(),
        // Relative day labels supply a calendar date, never the scan clock.
        posted_at: posted.map(|t| t.div_euclid(86_400) * 86_400),
        apply: ApplyChannel::ExternalUrl(url),
        synthetic_title: false,
    })
}

/// The company name to show for a tenant.
pub fn company_for(t: &Target) -> String {
    match t.tenant.as_str() {
        "redhat" => "Red Hat".into(),
        "motorolasolutions" => "Motorola Solutions".into(),
        "crowdstrike" => "CrowdStrike".into(),
        _ => pretty_slug(&t.tenant),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn target() -> Target {
        super::super::target::parse("acme:wd5:Careers").unwrap()
    }

    fn posting() -> Posting {
        serde_json::from_value(serde_json::json!({
            "title": "Backend Engineer",
            "externalPath": "/job/Bengaluru/Backend_R99",
            "locationsText": "Bengaluru",
            "postedOn": "Posted 3 Days Ago",
            "bulletFields": ["R99"]
        }))
        .unwrap()
    }

    #[test]
    fn relative_dates_become_timestamps() {
        assert_eq!(posted_at("Posted Today", NOW), Some(NOW));
        assert_eq!(posted_at("Posted 5 Minutes Ago", NOW), Some(NOW - 300));
        assert_eq!(posted_at("Posted Yesterday", NOW), Some(NOW - 86_400));
        assert_eq!(posted_at("Posted 3 Days Ago", NOW), Some(NOW - 3 * 86_400));
        assert_eq!(posted_at("Posted 5 Hours Ago", NOW), Some(NOW - 5 * 3600));
    }

    #[test]
    fn thirty_plus_days_sorts_as_old_not_as_unknown() {
        let t = posted_at("Posted 30+ Days Ago", NOW).unwrap();
        assert!(t <= NOW - 30 * 86_400);
    }

    #[test]
    fn an_unreadable_date_is_unknown_rather_than_now() {
        // The alternative — defaulting to now — makes a job from last quarter
        // arrive as breaking news, which is the one thing an alert tool must
        // never do.
        assert_eq!(posted_at("Veröffentlicht vor langer Zeit", NOW), None);
        assert_eq!(posted_at("", NOW), None);
    }

    #[test]
    fn a_posting_with_no_title_is_dropped_not_stored_blank() {
        let mut p = posting();
        p.title = None;
        assert!(to_post(&target(), "Acme", p, None, NOW).is_none());
    }

    #[test]
    fn the_req_id_is_the_identity_and_it_is_tenant_scoped() {
        let p = to_post(&target(), "Acme", posting(), None, NOW).unwrap();
        assert_eq!(p.external_id, "acme:R99");
    }

    #[test]
    fn a_detail_response_cannot_change_the_listing_key() {
        let mut listing = posting();
        listing.bullet_fields = vec!["Full time".into()];
        let id = external_id(&target(), &listing).unwrap();
        assert!(id.contains("R99"));
        let detail = Detail {
            job_req_id: Some("different".into()),
            ..Default::default()
        };
        let post = to_post(&target(), "Acme", listing, Some(detail), NOW).unwrap();
        assert_eq!(id, post.external_id);
        assert!(posted_at("Posted 9223372036854775807 Days Ago", NOW).is_none());
    }

    #[test]
    fn the_card_links_to_the_human_page_not_the_api() {
        let p = to_post(&target(), "Acme", posting(), None, NOW).unwrap();
        assert!(p.url.contains("/Careers/job/Bengaluru/"), "{}", p.url);
        assert!(!p.url.contains("/wday/cxs/"), "{}", p.url);
    }

    #[test]
    fn the_country_is_appended_so_a_city_satisfies_a_country_filter() {
        // "Bengaluru" alone never matches a filter that says "India".
        let detail: Detail = serde_json::from_value(serde_json::json!({
            "jobDescription": "<p>Go &amp; Kafka</p>",
            "country": {"descriptor": "India"},
            "startDate": "2026-09-10"
        }))
        .unwrap();
        let p = to_post(&target(), "Acme", posting(), Some(detail), NOW).unwrap();
        assert_eq!(p.location.as_deref(), Some("Bengaluru, India"));
        assert_eq!(p.body, "Go & Kafka");
    }

    #[test]
    fn india_can_be_an_additional_location() {
        let mut listing = posting();
        listing.locations_text = Some("3 Locations".into());
        let detail = serde_json::from_value(serde_json::json!({
            "location": "London",
            "country": {"descriptor":"United Kingdom"},
            "additionalLocations": ["Pune",{"descriptor":"Bengaluru"},"pune",null]
        }))
        .unwrap();
        let post = to_post(&target(), "Acme", listing, Some(detail), NOW).unwrap();
        let loc = post.location.unwrap();
        assert_eq!(loc, "London, United Kingdom / Pune / Bengaluru");
        assert!(crate::search::Search::india().in_country(&loc));
    }

    #[test]
    fn a_country_already_in_the_location_is_not_repeated() {
        let mut posting = posting();
        posting.locations_text = Some("Bengaluru, India".into());
        let detail: Detail =
            serde_json::from_value(serde_json::json!({"country": {"descriptor": "India"}}))
                .unwrap();
        let p = to_post(&target(), "Acme", posting, Some(detail), NOW).unwrap();
        assert_eq!(p.location.as_deref(), Some("Bengaluru, India"));
    }

    #[test]
    fn a_real_start_date_beats_the_display_string() {
        let detail: Detail =
            serde_json::from_value(serde_json::json!({"startDate": "2026-09-10T00:00:00Z"}))
                .unwrap();
        let p = to_post(&target(), "Acme", posting(), Some(detail), NOW).unwrap();
        assert_eq!(p.posted_at, crate::timeparse::parse("2026-09-10T00:00:00Z"));
    }
}

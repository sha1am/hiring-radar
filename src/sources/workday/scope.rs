//! Workday's public location IDs belong to a particular tenant and site.
//! Discover them from the same response as the first page of openings.
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug)]
pub struct Scope {
    pub key: String,
    pub ids: Vec<String>,
}

impl Scope {
    /// Use one facet with OR semantics. Combining different facet keys would
    /// intersect them, silently dropping jobs in one of the chosen countries.
    pub fn discover(facets: &Value, countries: &[String]) -> Option<Self> {
        if countries.is_empty() {
            return None;
        }
        let country_names = crate::geo::countries();
        let mut groups = Vec::new();
        for group in facets.as_array()? {
            if group["facetParameter"] == "locationMainGroup" {
                if let Some(nested) = group["values"].as_array() {
                    groups.extend(nested);
                }
            } else {
                groups.push(group);
            }
        }
        // Prefer the country over a potentially incomplete list of cities.
        groups.sort_by_key(|group| group["facetParameter"] == "locations");
        groups.into_iter().find_map(|group| {
            let key = group["facetParameter"].as_str()?;
            let lower = key.to_ascii_lowercase();
            let offices = key == "locations";
            if !offices && !lower.contains("country") && !lower.starts_with("locationhierarchy") {
                return None;
            }
            let mut covered = BTreeSet::new();
            let mut ids = BTreeSet::new();
            for value in group["values"].as_array()? {
                let (Some(name), Some(id)) = (value["descriptor"].as_str(), value["id"].as_str())
                else {
                    continue;
                };
                if id.is_empty() || value["count"].as_u64() == Some(0) {
                    continue;
                }
                let codes = if offices {
                    crate::geo::country_codes(name)
                } else {
                    country_names
                        .iter()
                        .copied()
                        .filter(|(_, label)| label.eq_ignore_ascii_case(name.trim()))
                        .map(|(code, _)| code)
                        .collect()
                };
                for code in codes {
                    if countries.iter().any(|c| c == code) {
                        covered.insert(code);
                        ids.insert(id.to_owned());
                    }
                }
            }
            (countries.iter().all(|c| covered.contains(c.as_str())) && ids.len() <= 100).then(
                || Self {
                    key: key.into(),
                    ids: ids.into_iter().collect(),
                },
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prefers_employers_country_ids_over_sites_and_avoids_partial_filters() {
        let groups = json!([{"facetParameter":"locationMainGroup","values":[
            {"facetParameter":"locations","values":[
                {"descriptor":"Bengaluru","id":"blr"},{"descriptor":"Berlin","id":"ber"},
                {"descriptor":"Pune","id":"pne"},{"descriptor":"Pune","id":"pne"}]},
            {"facetParameter":"locationHierarchy1","values":[{"descriptor":"India","id":"in-id"}]}
        ]}]);
        let india = Scope::discover(&groups, &["IN".into()]).unwrap();
        assert_eq!(india.key, "locationHierarchy1");
        assert_eq!(india.ids, ["in-id"]);
        let both = Scope::discover(&groups, &["DE".into(), "IN".into()]).unwrap();
        assert_eq!(both.ids, ["ber", "blr", "pne"]);
        assert!(Scope::discover(&groups, &["IN".into(), "US".into()]).is_none());
        assert!(Scope::discover(&groups, &[]).is_none());
    }

    #[test]
    fn ignores_other_groups_and_handles_custom_country_names() {
        let groups = json!([null, {"facetParameter":"jobFamilyGroup","values":[{"descriptor":"India","id":"wrong"}]},
            {"facetParameter":"CF_Country_from_Job","values":[{},{"descriptor":"India","id":"correct"}]}]);
        assert_eq!(
            Scope::discover(&groups, &["IN".into()]).unwrap().ids,
            ["correct"]
        );
    }
}

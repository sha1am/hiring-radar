//! The search controls are independent of résumé skills. Choosing a language
//! should never count as evidence that the candidate has used it.
use crate::settings::Query;
use serde::{Deserialize, Serialize};

/// How far outside the advertised range a profile can be for discovery.
/// Assessment still uses the applicant's actual experience.
pub const EXPERIENCE_MARGIN: i64 = 2;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ExperienceBand {
    pub min: i64,
    pub max: i64,
}

impl ExperienceBand {
    pub fn around(years: i64) -> Self {
        Self {
            min: (years - EXPERIENCE_MARGIN).max(0),
            max: years + EXPERIENCE_MARGIN,
        }
    }

    pub fn overlaps(self, min: Option<i64>, max: Option<i64>) -> bool {
        min.is_none_or(|n| n <= self.max) && max.is_none_or(|n| n >= self.min)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub countries: Vec<String>,
    pub languages: Vec<String>,
    #[serde(default)]
    pub experience: Experience,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Experience {
    /// Accept plausible openings that omit a minimum.
    #[default]
    Profile,
    /// Only openings that give an explicit range or minimum.
    Stated,
    All,
}

impl Search {
    pub fn india() -> Self {
        Self {
            countries: vec!["IN".into()],
            experience: Experience::Profile,
            languages: vec!["C++".into(), "Go".into(), "Rust".into()],
        }
    }

    pub fn validate(&mut self) -> Result<(), &'static str> {
        for country in &mut self.countries {
            *country = country.trim().to_ascii_uppercase();
            if crate::geo::country_name(country).is_none() {
                return Err("Unknown country");
            }
        }
        for language in &mut self.languages {
            *language = crate::tags::language_label(language)
                .ok_or("Unknown programming language")?
                .to_string();
        }
        self.countries.sort();
        self.countries.dedup();
        self.languages.sort();
        self.languages.dedup();
        Ok(())
    }

    /// Keep the configured custom searches when no filters are active.
    /// Rotation and rate limiting apply across all generated combinations.
    pub fn queries(&self, custom: &[Query]) -> Vec<Query> {
        if self.countries.is_empty() && self.languages.is_empty() {
            return custom.to_vec();
        }
        let mut locations: Vec<_> = self
            .countries
            .iter()
            .filter_map(|code| crate::geo::country_name(code))
            .collect();
        if locations.is_empty() {
            locations.push("");
        }
        let mut terms: Vec<_> = self
            .languages
            .iter()
            .map(|lang| {
                let term = if lang == "Go" {
                    "Golang"
                } else {
                    lang.as_str()
                };
                format!("{term} engineer")
            })
            .collect();
        if terms.is_empty() {
            terms.push("software engineer".into());
        }
        let mut queries = Vec::new();
        for keywords in terms {
            for location in &locations {
                queries.push(Query {
                    keywords: keywords.clone(),
                    location: location.to_string(),
                });
            }
        }
        queries
    }

    pub fn in_country(&self, location: &str) -> bool {
        let codes = crate::geo::country_codes(location);
        self.countries.iter().any(|c| codes.contains(&c.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experience_band_includes_both_edges_and_stops_at_zero() {
        let band = ExperienceBand::around(3);
        assert_eq!((band.min, band.max), (1, 5));
        assert!(band.overlaps(Some(1), Some(2)));
        assert!(band.overlaps(Some(5), Some(8)));
        assert!(!band.overlaps(None, Some(0)));
        assert!(!band.overlaps(Some(6), None));
        let starter = ExperienceBand::around(0);
        assert_eq!((starter.min, starter.max), (0, 2));
    }

    #[test]
    fn defaults_cover_all_three_india_queries_without_spending_extra_calls() {
        let queries = Search::india().queries(&[]);
        assert!(queries.iter().all(|q| q.location == "India"));
        assert_eq!(
            queries
                .iter()
                .map(|q| q.keywords.as_str())
                .collect::<Vec<_>>(),
            ["C++ engineer", "Golang engineer", "Rust engineer"]
        );
    }

    #[test]
    fn aliases_are_normalized_and_invalid_filters_never_silently_broaden() {
        let mut s = Search::india();
        s.languages.push("golang".into());
        s.validate().unwrap();
        assert_eq!(s, Search::india());
        s.countries.push("ZZ".into());
        assert!(s.validate().is_err());
        s.countries.clear();
        s.languages.push("bogus".into());
        assert!(s.validate().is_err());
    }
}

//! The search controls are independent of résumé skills. Choosing a language
//! should never count as evidence that the candidate has used it.
use crate::settings::Query;
use serde::{Deserialize, Serialize};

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
            let term = language.trim();
            let term = if term.eq_ignore_ascii_case("Golang") {
                "Go"
            } else {
                term
            };
            *language = crate::tags::LANGUAGES
                .iter()
                .find(|label| label.eq_ignore_ascii_case(term))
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

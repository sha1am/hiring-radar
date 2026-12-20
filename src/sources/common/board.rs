//! Tolerate a bad listing without treating a broken board as an empty one.
use serde::{de::IgnoredAny, Deserialize};

#[derive(Deserialize, Debug)]
#[serde(untagged)]
pub enum Row<T> {
    Valid(T),
    Invalid(IgnoredAny),
}

pub struct Listings<T> {
    pub jobs: Vec<T>,
    pub skipped: usize,
}

impl<T> Listings<T> {
    pub fn collect(rows: Vec<Row<T>>, valid: impl Fn(&T) -> bool) -> Self {
        let total = rows.len();
        let jobs: Vec<_> = rows
            .into_iter()
            .filter_map(|row| match row {
                Row::Valid(job) if valid(&job) => Some(job),
                _ => None,
            })
            .collect();
        Self {
            skipped: total - jobs.len(),
            jobs,
        }
    }
}

pub fn https_link(link: &str) -> bool {
    reqwest::Url::parse(link).is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some())
}

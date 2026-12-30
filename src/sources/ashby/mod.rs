//! Public Ashby job boards. See https://developers.ashbyhq.com/docs/public-job-posting-api.
mod client;
pub(super) mod parse;
mod service;

pub use service::Ashby;

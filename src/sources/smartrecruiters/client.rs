use super::parse::{Detail, Page};
use crate::sources::common::public::{Client, Error};

pub const PAGE_SIZE: usize = 100;

impl Client {
    pub async fn smart_page(&self, board: &str, offset: usize) -> Result<Page, Error> {
        if board.is_empty()
            || !board
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(Error::Failed("Invalid company identifier".into()));
        }
        self.get(format!(
            "{board}/postings?country=in&limit={PAGE_SIZE}&offset={offset}"
        ))
        .await
    }

    pub async fn smart_detail(&self, board: &str, id: &str) -> Result<Detail, Error> {
        // Reconstruct the path from the validated board and numeric ID.
        self.get(format!("{board}/postings/{id}")).await
    }
}

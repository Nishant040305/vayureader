mod abbreviation;
mod admin;
mod pdf_document;
mod user;
mod word;

pub use abbreviation::{AbbreviationExport, AbbreviationRepository};
pub use admin::AdminRepository;
pub use pdf_document::{PdfCursor, PdfDocumentRepository};
pub use user::UserRepository;
pub use word::{WordRepository, WordSearchResult};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct PageRequest {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

impl PageRequest {
    pub fn new(limit: i64, offset: i64) -> Self {
        Self {
            limit: Some(limit.max(1)),
            offset: Some(offset.max(0)),
        }
    }

    pub(crate) fn bounded(self, default_limit: i64, max_limit: i64) -> (i64, i64) {
        (
            self.limit.unwrap_or(default_limit).clamp(1, max_limit),
            self.offset.unwrap_or(0).max(0),
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_bounds_prevent_invalid_sql_pagination() {
        assert_eq!(
            PageRequest {
                limit: Some(9000),
                offset: Some(-5)
            }
            .bounded(50, 200),
            (200, 0)
        );
        assert_eq!(PageRequest::default().bounded(50, 200), (50, 0));
    }
}

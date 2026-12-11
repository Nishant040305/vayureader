use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, FromRow)]
pub struct PdfDocument {
    pub id: Uuid,
    pub title: String,
    pub content: Option<String>,
    #[serde(rename = "pdfUrl", alias = "pdf_url")]
    pub pdf_url: String,
    pub category: Option<String>,
    #[serde(rename = "viewCount", alias = "view_count")]
    pub view_count: i32,
    pub thumbnail: Option<String>,
    #[serde(rename = "createdAt", alias = "created_at")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "updatedAt", alias = "updated_at")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewPdfDocument {
    pub title: String,
    pub content: Option<String>,
    #[serde(rename = "pdfUrl", alias = "pdf_url")]
    pub pdf_url: String,
    pub category: Option<String>,
    pub thumbnail: Option<String>,
}

impl NewPdfDocument {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.title.trim().is_empty() || self.title.chars().count() > 500 {
            return Err("title must contain 1 to 500 characters");
        }
        if self.pdf_url.trim().is_empty() || self.pdf_url.chars().count() > 1000 {
            return Err("pdf_url must contain 1 to 1000 characters");
        }
        if self
            .category
            .as_ref()
            .is_some_and(|value| value.chars().count() > 255)
        {
            return Err("category cannot exceed 255 characters");
        }
        if self
            .thumbnail
            .as_ref()
            .is_some_and(|value| value.chars().count() > 1000)
        {
            return Err("thumbnail cannot exceed 1000 characters");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_required_pdf_fields_and_schema_lengths() {
        let good = NewPdfDocument {
            title: "Guide".into(),
            content: None,
            pdf_url: "/uploads/a.pdf".into(),
            category: None,
            thumbnail: None,
        };
        assert!(good.validate().is_ok());
        assert!(
            NewPdfDocument {
                title: " ".into(),
                ..good.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            NewPdfDocument {
                pdf_url: "x".repeat(1001),
                ..good
            }
            .validate()
            .is_err()
        );
    }
}

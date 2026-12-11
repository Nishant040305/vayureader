use super::{Page, PageRequest};
use crate::models::{NewPdfDocument, PdfDocument};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Clone)]
pub struct PdfDocumentRepository {
    pool: PgPool,
}

#[derive(Clone, Debug)]
pub struct PdfCursor {
    pub created_at: DateTime<Utc>,
    pub id: Uuid,
}

impl PdfDocumentRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<PdfDocument>, sqlx::Error> {
        sqlx::query_as::<_, PdfDocument>("SELECT * FROM pdf_documents WHERE id=$1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn find_by_file_url(&self, path: &str) -> Result<Option<PdfDocument>, sqlx::Error> {
        sqlx::query_as::<_, PdfDocument>(
            "SELECT * FROM pdf_documents WHERE pdf_url=$1 OR thumbnail=$1 LIMIT 1",
        )
        .bind(path)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn categories(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT category FROM pdf_documents WHERE category IS NOT NULL AND category<>'' ORDER BY category",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn create(&self, document: &NewPdfDocument) -> Result<PdfDocument, sqlx::Error> {
        document
            .validate()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        sqlx::query_as::<_, PdfDocument>(
            "INSERT INTO pdf_documents (title,content,pdf_url,category,thumbnail) VALUES ($1,$2,$3,$4,$5) RETURNING *"
        ).bind(document.title.trim()).bind(&document.content).bind(document.pdf_url.trim()).bind(&document.category).bind(&document.thumbnail).fetch_one(&self.pool).await
    }

    pub async fn update(
        &self,
        id: Uuid,
        document: &NewPdfDocument,
    ) -> Result<Option<PdfDocument>, sqlx::Error> {
        document
            .validate()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        sqlx::query_as::<_, PdfDocument>(
            "UPDATE pdf_documents SET title=$1,content=$2,pdf_url=$3,category=$4,thumbnail=$5 WHERE id=$6 RETURNING *"
        ).bind(document.title.trim()).bind(&document.content).bind(document.pdf_url.trim()).bind(&document.category).bind(&document.thumbnail).bind(id).fetch_optional(&self.pool).await
    }

    pub async fn delete(&self, id: Uuid) -> Result<Option<PdfDocument>, sqlx::Error> {
        sqlx::query_as::<_, PdfDocument>("DELETE FROM pdf_documents WHERE id=$1 RETURNING *")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn increment_view_count(
        &self,
        id: Uuid,
        amount: i32,
    ) -> Result<Option<PdfDocument>, sqlx::Error> {
        if amount <= 0 {
            return self.find_by_id(id).await;
        }
        sqlx::query_as::<_, PdfDocument>(
            "UPDATE pdf_documents SET view_count=view_count+$1 WHERE id=$2 RETURNING *",
        )
        .bind(amount)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn search(
        &self,
        term: &str,
        category: Option<&str>,
        request: PageRequest,
    ) -> Result<Page<PdfDocument>, sqlx::Error> {
        let (limit, offset) = request.bounded(50, 200);
        let pattern = format!("%{}%", escape_like(term));
        let category = category.unwrap_or("");
        let sql = "SELECT * FROM pdf_documents WHERE ($1='' OR title ILIKE $2 ESCAPE '\\' OR content ILIKE $2 ESCAPE '\\' OR category ILIKE $2 ESCAPE '\\') AND ($3='' OR category=$3) ORDER BY created_at DESC,id DESC LIMIT $4 OFFSET $5";
        let count_pattern = format!("%{}%", escape_like(term));
        let (rows, total) = tokio::try_join!(
            sqlx::query_as::<_, PdfDocument>(sql)
                .bind(term)
                .bind(&pattern)
                .bind(category)
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool),
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pdf_documents WHERE ($1='' OR title ILIKE $2 ESCAPE '\\' OR content ILIKE $2 ESCAPE '\\' OR category ILIKE $2 ESCAPE '\\') AND ($3='' OR category=$3)")
                .bind(term)
                .bind(count_pattern)
                .bind(category)
                .fetch_one(&self.pool),
        )?;
        Ok(Page {
            items: rows,
            total,
            limit,
            offset,
        })
    }

    /// Apply queued view-count increments in one PostgreSQL statement.
    pub async fn increment_view_counts(
        &self,
        increments: &[(Uuid, i32)],
    ) -> Result<u64, sqlx::Error> {
        let mut aggregated = HashMap::<Uuid, i32>::new();
        for (id, count) in increments.iter().filter(|(_, count)| *count > 0) {
            let entry = aggregated.entry(*id).or_default();
            *entry = entry.saturating_add(*count);
        }
        if aggregated.is_empty() {
            return Ok(0);
        }
        let (ids, counts): (Vec<_>, Vec<_>) = aggregated.into_iter().unzip();
        Ok(sqlx::query("UPDATE pdf_documents AS pdf SET view_count=pdf.view_count+batch.count FROM (SELECT unnest($1::uuid[]) AS id, unnest($2::int[]) AS count) AS batch WHERE pdf.id=batch.id")
            .bind(ids).bind(counts).execute(&self.pool).await?.rows_affected())
    }

    /// Descending cursor pagination, stable for rows sharing a timestamp.
    pub async fn find_page_by_cursor(
        &self,
        category: Option<&str>,
        cursor: Option<&PdfCursor>,
        limit: i64,
    ) -> Result<Vec<PdfDocument>, sqlx::Error> {
        let category = category.unwrap_or("");
        let limit = limit.clamp(1, 200);
        match cursor {
            Some(cursor) => sqlx::query_as::<_, PdfDocument>("SELECT * FROM pdf_documents WHERE ($1='' OR category=$1) AND (created_at,id)<($2,$3) ORDER BY created_at DESC,id DESC LIMIT $4")
                .bind(category).bind(cursor.created_at).bind(cursor.id).bind(limit).fetch_all(&self.pool).await,
            None => sqlx::query_as::<_, PdfDocument>("SELECT * FROM pdf_documents WHERE ($1='' OR category=$1) ORDER BY created_at DESC,id DESC LIMIT $2")
                .bind(category).bind(limit).fetch_all(&self.pool).await,
        }
    }

    pub async fn search_with_cursor(
        &self,
        term: Option<&str>,
        cursor: Option<&PdfCursor>,
        limit: i64,
    ) -> Result<Vec<PdfDocument>, sqlx::Error> {
        let term = term.unwrap_or("");
        let pattern = format!("%{}%", escape_like(term));
        let limit = limit.clamp(1, 200);
        match cursor {
            Some(cursor) => sqlx::query_as::<_, PdfDocument>("SELECT * FROM pdf_documents WHERE ($1='' OR title ILIKE $2 ESCAPE '\\' OR content ILIKE $2 ESCAPE '\\' OR category ILIKE $2 ESCAPE '\\') AND (created_at,id)<($3,$4) ORDER BY created_at DESC,id DESC LIMIT $5")
                .bind(term).bind(pattern).bind(cursor.created_at).bind(cursor.id).bind(limit).fetch_all(&self.pool).await,
            None => sqlx::query_as::<_, PdfDocument>("SELECT * FROM pdf_documents WHERE $1='' OR title ILIKE $2 ESCAPE '\\' OR content ILIKE $2 ESCAPE '\\' OR category ILIKE $2 ESCAPE '\\' ORDER BY created_at DESC,id DESC LIMIT $3")
                .bind(term).bind(pattern).bind(limit).fetch_all(&self.pool).await,
        }
    }
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_pattern_treats_like_metacharacters_literally() {
        assert_eq!(escape_like("a_%\\"), "a\\_\\%\\\\");
    }
}

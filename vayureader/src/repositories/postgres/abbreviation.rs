use super::{Page, PageRequest};
use crate::models::{Abbreviation, NewAbbreviation};
use sqlx::{PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

#[derive(Clone)]
pub struct AbbreviationRepository {
    pool: PgPool,
}

impl AbbreviationRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<Abbreviation>, sqlx::Error> {
        sqlx::query_as::<_, Abbreviation>("SELECT * FROM abbreviations WHERE id=$1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn find_by_abbreviation(
        &self,
        abbreviation: &str,
    ) -> Result<Option<Abbreviation>, sqlx::Error> {
        sqlx::query_as::<_, Abbreviation>(
            "SELECT * FROM abbreviations WHERE upper(abbreviation)=upper($1) LIMIT 1",
        )
        .bind(abbreviation)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn create(&self, item: &NewAbbreviation) -> Result<Abbreviation, sqlx::Error> {
        item.validate()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        let abbreviation = item
            .normalized_abbreviation()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        sqlx::query_as::<_, Abbreviation>(
            "INSERT INTO abbreviations (abbreviation,full_form) VALUES ($1,$2) RETURNING *",
        )
        .bind(abbreviation)
        .bind(item.full_form.trim())
        .fetch_one(&self.pool)
        .await
    }

    pub async fn update(
        &self,
        id: Uuid,
        item: &NewAbbreviation,
    ) -> Result<Option<Abbreviation>, sqlx::Error> {
        item.validate()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        let abbreviation = item
            .normalized_abbreviation()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        sqlx::query_as::<_, Abbreviation>(
            "UPDATE abbreviations SET abbreviation=$1,full_form=$2 WHERE id=$3 RETURNING *",
        )
        .bind(abbreviation)
        .bind(item.full_form.trim())
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<Option<Abbreviation>, sqlx::Error> {
        sqlx::query_as::<_, Abbreviation>("DELETE FROM abbreviations WHERE id=$1 RETURNING *")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn search(
        &self,
        term: &str,
        request: PageRequest,
    ) -> Result<Page<Abbreviation>, sqlx::Error> {
        let (limit, offset) = request.bounded(100, 500);
        let pattern = format!("%{}%", escape_like(term));
        let (items, total) = tokio::try_join!(
            sqlx::query_as::<_, Abbreviation>("SELECT * FROM abbreviations WHERE $1='' OR abbreviation ILIKE $2 ESCAPE '\\' OR full_form ILIKE $2 ESCAPE '\\' ORDER BY abbreviation LIMIT $3 OFFSET $4")
                .bind(term).bind(&pattern).bind(limit).bind(offset).fetch_all(&self.pool),
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM abbreviations WHERE $1='' OR abbreviation ILIKE $2 ESCAPE '\\' OR full_form ILIKE $2 ESCAPE '\\'")
                .bind(term).bind(&pattern).fetch_one(&self.pool),
        )?;
        Ok(Page {
            items,
            total,
            limit,
            offset,
        })
    }

    pub async fn search_ranked_page(
        &self,
        term: &str,
        request: PageRequest,
    ) -> Result<Page<Abbreviation>, sqlx::Error> {
        let (limit, offset) = request.bounded(100, 100);
        let prefix = format!("{}%", escape_like(term));
        let contains = format!("%{}%", escape_like(term));
        let short_term = term.chars().count() < 3;
        let (items, total) = tokio::try_join!(
            sqlx::query_as::<_, Abbreviation>(
                r#"SELECT * FROM abbreviations
                   WHERE lower(abbreviation) LIKE lower($2) ESCAPE '\'
                      OR ($3::boolean = false AND (
                           abbreviation ILIKE $4 ESCAPE '\'
                           OR full_form ILIKE $4 ESCAPE '\'
                           OR abbreviation % upper($1)
                      ))
                   ORDER BY CASE WHEN lower(abbreviation) = lower($1) THEN 0
                                 WHEN lower(abbreviation) LIKE lower($2) ESCAPE '\' THEN 1 ELSE 2 END,
                            greatest(similarity(lower(abbreviation), lower($1)),
                                     similarity(lower(full_form), lower($1))) DESC,
                            abbreviation ASC
                   LIMIT $5 OFFSET $6"#,
            )
            .bind(term)
            .bind(&prefix)
            .bind(short_term)
            .bind(&contains)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool),
            sqlx::query_scalar::<_, i64>(
                r#"SELECT count(*) FROM abbreviations
                   WHERE lower(abbreviation) LIKE lower($2) ESCAPE '\'
                      OR ($3::boolean = false AND (
                           abbreviation ILIKE $4 ESCAPE '\'
                           OR full_form ILIKE $4 ESCAPE '\'
                           OR abbreviation % upper($1)
                      ))"#,
            )
            .bind(term)
            .bind(&prefix)
            .bind(short_term)
            .bind(&contains)
            .fetch_one(&self.pool),
        )?;
        Ok(Page {
            items,
            total,
            limit,
            offset,
        })
    }

    pub async fn export_all(&self) -> Result<Vec<AbbreviationExport>, sqlx::Error> {
        sqlx::query_as::<_, AbbreviationExport>(
            "SELECT abbreviation, full_form AS full_form FROM abbreviations ORDER BY abbreviation",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn find_page_after(
        &self,
        cursor: Option<&str>,
        limit: i64,
    ) -> Result<Vec<Abbreviation>, sqlx::Error> {
        let limit = limit.clamp(1, 1000);
        match cursor {
            Some(cursor) => sqlx::query_as::<_, Abbreviation>(
                "SELECT * FROM abbreviations WHERE abbreviation>$1 ORDER BY abbreviation LIMIT $2",
            )
            .bind(cursor)
            .bind(limit)
            .fetch_all(&self.pool)
            .await,
            None => {
                sqlx::query_as::<_, Abbreviation>(
                    "SELECT * FROM abbreviations ORDER BY abbreviation LIMIT $1",
                )
                .bind(limit)
                .fetch_all(&self.pool)
                .await
            }
        }
    }

    pub async fn find_page_by_created_at(
        &self,
        cursor: Option<(chrono::DateTime<chrono::Utc>, Uuid)>,
        limit: i64,
    ) -> Result<Vec<Abbreviation>, sqlx::Error> {
        let limit = limit.clamp(1, 1000);
        match cursor {
            Some((created_at, id)) => sqlx::query_as::<_, Abbreviation>("SELECT * FROM abbreviations WHERE (created_at,id)<($1,$2) ORDER BY created_at DESC,id DESC LIMIT $3")
                .bind(created_at).bind(id).bind(limit).fetch_all(&self.pool).await,
            None => sqlx::query_as::<_, Abbreviation>("SELECT * FROM abbreviations ORDER BY created_at DESC,id DESC LIMIT $1")
                .bind(limit).fetch_all(&self.pool).await,
        }
    }

    pub async fn list_page_by_created_at(
        &self,
        request: PageRequest,
    ) -> Result<Page<Abbreviation>, sqlx::Error> {
        let (limit, offset) = request.bounded(100, 500);
        let (items, total) = tokio::try_join!(
            sqlx::query_as::<_, Abbreviation>(
                "SELECT * FROM abbreviations ORDER BY created_at DESC,id DESC LIMIT $1 OFFSET $2",
            )
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool),
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM abbreviations")
                .fetch_one(&self.pool),
        )?;
        Ok(Page {
            items,
            total,
            limit,
            offset,
        })
    }

    pub async fn insert_many(&self, items: &[NewAbbreviation]) -> Result<u64, sqlx::Error> {
        if items.is_empty() {
            return Ok(0);
        }
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            item.validate()
                .map_err(|message| sqlx::Error::Protocol(message.into()))?;
            let abbreviation = item
                .normalized_abbreviation()
                .map_err(|message| sqlx::Error::Protocol(message.into()))?;
            values.push((abbreviation, item.full_form.trim().to_owned()));
        }
        let mut query =
            QueryBuilder::<Postgres>::new("INSERT INTO abbreviations (abbreviation,full_form) ");
        query.push_values(&values, |mut row, item| {
            row.push_bind(&item.0).push_bind(&item.1);
        });
        query.push(" ON CONFLICT(abbreviation) DO NOTHING");
        Ok(query.build().execute(&self.pool).await?.rows_affected())
    }
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct AbbreviationExport {
    pub abbreviation: String,
    pub full_form: String,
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
    fn special_search_characters_are_escaped() {
        assert_eq!(escape_like("x%_"), "x\\%\\_");
    }
}

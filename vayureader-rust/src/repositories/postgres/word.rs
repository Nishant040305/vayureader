use super::{Page, PageRequest};
use crate::models::{NewWord, Word};
use serde::Serialize;
use serde_json::Value;
use sqlx::FromRow;
use sqlx::{PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

#[derive(Clone)]
pub struct WordRepository {
    pool: PgPool,
}

#[derive(Clone, Debug, Serialize, FromRow)]
pub struct WordSearchResult {
    #[serde(rename = "_id")]
    pub id: Uuid,
    pub word: String,
    pub meanings: Value,
    pub synonyms: Vec<String>,
    pub antonyms: Vec<String>,
    pub score: f32,
}

impl WordRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<Word>, sqlx::Error> {
        sqlx::query_as::<_, Word>("SELECT * FROM words WHERE id=$1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn find_by_word(&self, word: &str) -> Result<Option<Word>, sqlx::Error> {
        sqlx::query_as::<_, Word>("SELECT * FROM words WHERE upper(word)=upper($1) LIMIT 1")
            .bind(word)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn create(&self, word: &NewWord) -> Result<Word, sqlx::Error> {
        word.validate()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        let normalized = word
            .normalized_word()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        let meanings = serde_json::to_value(&word.meanings)
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        sqlx::query_as::<_, Word>(
            "INSERT INTO words (word,meanings,synonyms,antonyms) VALUES ($1,$2,$3,$4) RETURNING *",
        )
        .bind(normalized)
        .bind(meanings)
        .bind(&word.synonyms)
        .bind(&word.antonyms)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn update(&self, id: Uuid, word: &NewWord) -> Result<Option<Word>, sqlx::Error> {
        word.validate()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        let normalized = word
            .normalized_word()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        let meanings = serde_json::to_value(&word.meanings)
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        sqlx::query_as::<_, Word>(
            "UPDATE words SET word=$1,meanings=$2,synonyms=$3,antonyms=$4 WHERE id=$5 RETURNING *",
        )
        .bind(normalized)
        .bind(meanings)
        .bind(&word.synonyms)
        .bind(&word.antonyms)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<Option<Word>, sqlx::Error> {
        sqlx::query_as::<_, Word>("DELETE FROM words WHERE id=$1 RETURNING *")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn search_by_pattern(
        &self,
        pattern: &str,
        limit: i64,
    ) -> Result<Vec<Word>, sqlx::Error> {
        sqlx::query_as::<_, Word>(
            "SELECT * FROM words WHERE word ILIKE $1 ESCAPE '\\' ORDER BY word LIMIT $2",
        )
        .bind(format!("%{}%", escape_like(pattern)))
        .bind(limit.clamp(1, 1000))
        .fetch_all(&self.pool)
        .await
    }

    pub async fn search_ranked(
        &self,
        term: &str,
        limit: i64,
    ) -> Result<Vec<WordSearchResult>, sqlx::Error> {
        let prefix = format!("{}%", escape_like(term));
        let contains = format!("%{}%", escape_like(term));
        let short_term = term.chars().count() < 3;
        sqlx::query_as::<_, WordSearchResult>(
            r#"SELECT id, word, meanings,
                      COALESCE(synonyms, ARRAY[]::text[]) AS synonyms,
                      COALESCE(antonyms, ARRAY[]::text[]) AS antonyms,
                      CASE WHEN lower(word) LIKE lower($2) ESCAPE '\'
                           THEN 1::real ELSE similarity(lower(word), lower($1)) END AS score
               FROM words
               WHERE lower(word) LIKE lower($2) ESCAPE '\'
                  OR ($3::boolean = false AND (
                       word ILIKE $4 ESCAPE '\' OR word % upper($1)
                  ))
               ORDER BY CASE WHEN lower(word) = lower($1) THEN 0
                             WHEN lower(word) LIKE lower($2) ESCAPE '\' THEN 1 ELSE 2 END,
                        score DESC, word ASC
               LIMIT $5"#,
        )
        .bind(term)
        .bind(prefix)
        .bind(short_term)
        .bind(contains)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await
    }

    pub async fn find_by_words(&self, words: &[String]) -> Result<Vec<Word>, sqlx::Error> {
        if words.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as::<_, Word>("SELECT * FROM words WHERE word=ANY($1) ORDER BY word")
            .bind(words)
            .fetch_all(&self.pool)
            .await
    }

    pub async fn list(&self, request: PageRequest) -> Result<Page<Word>, sqlx::Error> {
        let (limit, offset) = request.bounded(100, 1000);
        let (items, total) = tokio::try_join!(
            sqlx::query_as::<_, Word>("SELECT * FROM words ORDER BY word LIMIT $1 OFFSET $2")
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool),
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM words").fetch_one(&self.pool),
        )?;
        Ok(Page {
            items,
            total,
            limit,
            offset,
        })
    }

    pub async fn find_page_after(
        &self,
        cursor: Option<&str>,
        limit: i64,
    ) -> Result<Vec<Word>, sqlx::Error> {
        let limit = limit.clamp(1, 1000);
        match cursor {
            Some(cursor) => {
                sqlx::query_as::<_, Word>(
                    "SELECT * FROM words WHERE word>$1 ORDER BY word LIMIT $2",
                )
                .bind(cursor)
                .bind(limit)
                .fetch_all(&self.pool)
                .await
            }
            None => {
                sqlx::query_as::<_, Word>("SELECT * FROM words ORDER BY word LIMIT $1")
                    .bind(limit)
                    .fetch_all(&self.pool)
                    .await
            }
        }
    }

    pub async fn insert_many(&self, words: &[NewWord]) -> Result<u64, sqlx::Error> {
        if words.is_empty() {
            return Ok(0);
        }
        let mut values = Vec::with_capacity(words.len());
        for word in words {
            word.validate()
                .map_err(|message| sqlx::Error::Protocol(message.into()))?;
            let normalized = word
                .normalized_word()
                .map_err(|message| sqlx::Error::Protocol(message.into()))?;
            let meanings: Value = serde_json::to_value(&word.meanings)
                .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
            values.push((
                normalized,
                meanings,
                word.synonyms.clone(),
                word.antonyms.clone(),
            ));
        }
        let mut query =
            QueryBuilder::<Postgres>::new("INSERT INTO words (word,meanings,synonyms,antonyms) ");
        query.push_values(&values, |mut row, entry| {
            row.push_bind(&entry.0)
                .push_bind(&entry.1)
                .push_bind(&entry.2)
                .push_bind(&entry.3);
        });
        query.push(" ON CONFLICT(word) DO NOTHING");
        Ok(query.build().execute(&self.pool).await?.rows_affected())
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
    fn pattern_escaping_is_literal() {
        assert_eq!(escape_like("%_\\"), "\\%\\_\\\\");
    }
}

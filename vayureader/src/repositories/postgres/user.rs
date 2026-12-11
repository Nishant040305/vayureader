use super::{Page, PageRequest};
use crate::models::{NewUser, User};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone)]
pub struct UserRepository {
    pool: PgPool,
}

impl UserRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn find_by_phone(&self, phone_number: &str) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>("SELECT * FROM users WHERE phone_number = $1")
            .bind(phone_number)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn find_by_device_id(&self, device_id: &str) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>("SELECT * FROM users WHERE device_id=$1 LIMIT 1")
            .bind(device_id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn create(&self, user: &NewUser) -> Result<User, sqlx::Error> {
        user.validate()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        let security_questions = user.security_questions.clone().unwrap_or_else(|| json!([]));
        sqlx::query_as::<_, User>(
            "INSERT INTO users (name, phone_number, device_id, is_verified, security_questions, created_by_admin) VALUES ($1,$2,$3,$4,$5,$6) RETURNING *"
        ).bind(user.name.trim()).bind(user.phone_number.trim()).bind(&user.device_id).bind(user.is_verified.unwrap_or(true))
            .bind(security_questions).bind(user.created_by_admin).fetch_one(&self.pool).await
    }

    pub async fn list(
        &self,
        search: Option<&str>,
        request: PageRequest,
    ) -> Result<Page<User>, sqlx::Error> {
        let (limit, offset) = request.bounded(50, 500);
        let term = search.unwrap_or("");
        let pattern = format!("%{}%", escape_like(term));
        let (items, total) = tokio::try_join!(
            sqlx::query_as::<_, User>("SELECT * FROM users WHERE $1='' OR name ILIKE $2 ESCAPE '\\' OR phone_number ILIKE $2 ESCAPE '\\' ORDER BY created_at DESC LIMIT $3 OFFSET $4")
                .bind(term).bind(&pattern).bind(limit).bind(offset).fetch_all(&self.pool),
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users WHERE $1='' OR name ILIKE $2 ESCAPE '\\' OR phone_number ILIKE $2 ESCAPE '\\'")
                .bind(term).bind(&pattern).fetch_one(&self.pool),
        )?;
        Ok(Page {
            items,
            total,
            limit,
            offset,
        })
    }

    pub async fn update_security_questions(
        &self,
        id: Uuid,
        questions: &serde_json::Value,
    ) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>("UPDATE users SET security_questions=$1 WHERE id=$2 RETURNING *")
            .bind(questions)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn update_name(&self, id: Uuid, name: &str) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>("UPDATE users SET name=$1 WHERE id=$2 RETURNING *")
            .bind(name.trim())
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn update_device(
        &self,
        id: Uuid,
        device_id: Option<&str>,
    ) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>(
            "UPDATE users SET previous_device_id=CASE WHEN device_id IS DISTINCT FROM $1 THEN device_id ELSE previous_device_id END, device_id=$1 WHERE id=$2 RETURNING *"
        ).bind(device_id).bind(id).fetch_optional(&self.pool).await
    }

    /// Recovery preserves the current device unconditionally, matching the
    /// legacy recovery flow when binding the replacement device.
    pub async fn update_device_after_recovery(
        &self,
        id: Uuid,
        device_id: &str,
    ) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>(
            "UPDATE users SET previous_device_id=device_id,device_id=$1 WHERE id=$2 RETURNING *",
        )
        .bind(device_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn set_blocked(&self, id: Uuid, blocked: bool) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>("UPDATE users SET is_blocked=$1 WHERE id=$2 RETURNING *")
            .bind(blocked)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn set_blocked_and_revoke_tokens(
        &self,
        id: Uuid,
        blocked: bool,
    ) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>(
            "UPDATE users SET is_blocked=$1,token_version=token_version+1 WHERE id=$2 RETURNING *",
        )
        .bind(blocked)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn set_verified(
        &self,
        id: Uuid,
        verified: bool,
    ) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>("UPDATE users SET is_verified=$1 WHERE id=$2 RETURNING *")
            .bind(verified)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn record_login(&self, id: Uuid) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>("UPDATE users SET last_login=NOW() WHERE id=$1 RETURNING *")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn increment_token_version(&self, id: Uuid) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as::<_, User>(
            "UPDATE users SET token_version=token_version+1 WHERE id=$1 RETURNING *",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        Ok(sqlx::query("DELETE FROM users WHERE id=$1")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected()
            != 0)
    }
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

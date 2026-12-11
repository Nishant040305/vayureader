use super::{Page, PageRequest};
use crate::models::{Admin, NewAdmin};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone)]
pub struct AdminRepository {
    pool: PgPool,
}

impl AdminRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>("SELECT * FROM admins WHERE id=$1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn find_by_contact(&self, contact: &str) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>("SELECT * FROM admins WHERE contact=$1")
            .bind(contact)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn create(&self, admin: &NewAdmin) -> Result<Admin, sqlx::Error> {
        admin
            .validate()
            .map_err(|message| sqlx::Error::Protocol(message.into()))?;
        let security_questions = admin
            .security_questions
            .clone()
            .unwrap_or_else(|| json!([]));
        sqlx::query_as::<_, Admin>(
            "INSERT INTO admins (name,contact,permissions,created_by,password_hash,is_verified,security_questions) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING *"
        ).bind(admin.name.trim()).bind(admin.contact.trim()).bind(&admin.permissions).bind(admin.created_by.as_deref().unwrap_or("System"))
            .bind(&admin.password_hash).bind(admin.is_verified.unwrap_or(false)).bind(security_questions).fetch_one(&self.pool).await
    }

    pub async fn list(
        &self,
        search: Option<&str>,
        request: PageRequest,
    ) -> Result<Page<Admin>, sqlx::Error> {
        let (limit, offset) = request.bounded(50, 500);
        let term = search.unwrap_or("");
        let pattern = format!("%{}%", escape_like(term));
        let (items, total) = tokio::try_join!(
            sqlx::query_as::<_, Admin>("SELECT * FROM admins WHERE $1='' OR name ILIKE $2 ESCAPE '\\' OR contact ILIKE $2 ESCAPE '\\' ORDER BY created_at DESC LIMIT $3 OFFSET $4")
                .bind(term).bind(&pattern).bind(limit).bind(offset).fetch_all(&self.pool),
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM admins WHERE $1='' OR name ILIKE $2 ESCAPE '\\' OR contact ILIKE $2 ESCAPE '\\'")
                .bind(term).bind(&pattern).fetch_one(&self.pool),
        )?;
        Ok(Page {
            items,
            total,
            limit,
            offset,
        })
    }

    pub async fn update_identity(
        &self,
        id: Uuid,
        name: &str,
        contact: &str,
    ) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>("UPDATE admins SET name=$1,contact=$2 WHERE id=$3 RETURNING *")
            .bind(name.trim())
            .bind(contact.trim())
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn update_security_questions(
        &self,
        id: Uuid,
        questions: &serde_json::Value,
    ) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>(
            "UPDATE admins SET security_questions=$1 WHERE id=$2 RETURNING *",
        )
        .bind(questions)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn update_permissions(
        &self,
        id: Uuid,
        permissions: &[String],
    ) -> Result<Option<Admin>, sqlx::Error> {
        if permissions
            .iter()
            .any(|permission| !crate::models::ADMIN_PERMISSIONS.contains(&permission.as_str()))
        {
            return Err(sqlx::Error::Protocol("unknown admin permission".into()));
        }
        sqlx::query_as::<_, Admin>("UPDATE admins SET permissions=$1 WHERE id=$2 RETURNING *")
            .bind(permissions)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn update_password_hash(
        &self,
        id: Uuid,
        password_hash: &str,
    ) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>("UPDATE admins SET password_hash=$1 WHERE id=$2 RETURNING *")
            .bind(password_hash)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn update_password_and_revoke_tokens(
        &self,
        id: Uuid,
        password_hash: &str,
    ) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>(
            "UPDATE admins SET password_hash=$1,token_version=token_version+1 WHERE id=$2 RETURNING *",
        )
        .bind(password_hash)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn promote_existing_admin(
        &self,
        id: Uuid,
        permissions: &[String],
        password_hash: &str,
    ) -> Result<Option<Admin>, sqlx::Error> {
        if permissions
            .iter()
            .any(|permission| !crate::models::ADMIN_PERMISSIONS.contains(&permission.as_str()))
        {
            return Err(sqlx::Error::Protocol("unknown admin permission".into()));
        }
        sqlx::query_as::<_, Admin>(
            "UPDATE admins SET permissions=$1,password_hash=$2,token_version=token_version+1 WHERE id=$3 RETURNING *",
        )
        .bind(permissions)
        .bind(password_hash)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn force_recovery_reset(
        &self,
        id: Uuid,
        password_hash: &str,
    ) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>(
            "UPDATE admins SET password_hash=$1,is_verified=false,security_questions='[]'::jsonb,token_version=token_version+1 WHERE id=$2 RETURNING *",
        )
        .bind(password_hash)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn set_verified(
        &self,
        id: Uuid,
        verified: bool,
    ) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>("UPDATE admins SET is_verified=$1 WHERE id=$2 RETURNING *")
            .bind(verified)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Complete password recovery atomically and return the incremented token
    /// version that must be used for the new session.
    pub async fn complete_recovery(
        &self,
        id: Uuid,
        password_hash: &str,
    ) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>(
            "UPDATE admins SET password_hash=$1,token_version=token_version+1,is_verified=true WHERE id=$2 RETURNING *",
        )
        .bind(password_hash)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn increment_token_version(&self, id: Uuid) -> Result<Option<Admin>, sqlx::Error> {
        sqlx::query_as::<_, Admin>(
            "UPDATE admins SET token_version=token_version+1 WHERE id=$1 RETURNING *",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        Ok(sqlx::query("DELETE FROM admins WHERE id=$1")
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

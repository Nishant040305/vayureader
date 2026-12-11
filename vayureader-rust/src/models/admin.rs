use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

pub const PERMISSIONS: &[&str] = &[
    "manage_pdfs",
    "manage_dictionary",
    "manage_abbreviations",
    "manage_admins",
    "view_audit",
    "view_user_audit",
];

#[derive(Clone, Debug, Serialize, Deserialize, FromRow)]
pub struct Admin {
    pub id: Uuid,
    pub name: String,
    pub contact: String,
    pub permissions: Vec<String>,
    #[serde(rename = "createdBy", alias = "created_by")]
    pub created_by: String,
    #[serde(rename = "passwordHash", alias = "password_hash")]
    pub password_hash: String,
    #[serde(rename = "isVerified", alias = "is_verified")]
    pub is_verified: bool,
    #[serde(rename = "tokenVersion", alias = "token_version")]
    pub token_version: i32,
    #[serde(rename = "securityQuestions", alias = "security_questions")]
    pub security_questions: Option<Value>,
    #[serde(rename = "createdAt", alias = "created_at")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "updatedAt", alias = "updated_at")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewAdmin {
    pub name: String,
    pub contact: String,
    pub permissions: Vec<String>,
    #[serde(rename = "createdBy", alias = "created_by")]
    pub created_by: Option<String>,
    #[serde(rename = "passwordHash", alias = "password_hash")]
    pub password_hash: String,
    #[serde(rename = "isVerified", alias = "is_verified")]
    pub is_verified: Option<bool>,
    #[serde(rename = "securityQuestions", alias = "security_questions")]
    pub security_questions: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SafeAdmin {
    pub id: Uuid,
    pub name: String,
    pub contact: String,
    pub permissions: Vec<String>,
    #[serde(rename = "isVerified")]
    pub is_verified: bool,
}

impl Admin {
    pub fn safe(&self) -> SafeAdmin {
        SafeAdmin {
            id: self.id,
            name: self.name.clone(),
            contact: self.contact.clone(),
            permissions: self.permissions.clone(),
            is_verified: self.is_verified,
        }
    }

    pub fn has_permission(&self, permission: &str) -> bool {
        self.permissions.iter().any(|granted| granted == permission)
    }
}

impl NewAdmin {
    pub fn validate(&self) -> Result<(), &'static str> {
        let name_len = self.name.trim().chars().count();
        if !(2..=100).contains(&name_len) {
            return Err("name must contain 2 to 100 characters");
        }
        if self.contact.trim().is_empty() || self.contact.trim().chars().count() > 20 {
            return Err("contact must contain 1 to 20 characters");
        }
        if self.password_hash.is_empty() || self.password_hash.len() > 255 {
            return Err("password_hash must contain 1 to 255 characters");
        }
        if self
            .created_by
            .as_ref()
            .is_some_and(|value| value.chars().count() > 100)
        {
            return Err("created_by cannot exceed 100 characters");
        }
        if self
            .permissions
            .iter()
            .any(|permission| !PERMISSIONS.contains(&permission.as_str()))
        {
            return Err("unknown admin permission");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin() -> NewAdmin {
        NewAdmin {
            name: "Ada Lovelace".into(),
            contact: "123".into(),
            permissions: vec!["manage_pdfs".into()],
            created_by: None,
            password_hash: "hash".into(),
            is_verified: None,
            security_questions: None,
        }
    }

    #[test]
    fn only_declared_permissions_are_accepted() {
        assert!(admin().validate().is_ok());
        assert!(
            NewAdmin {
                permissions: vec!["root".into()],
                ..admin()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn permission_check_is_exact() {
        let value = Admin {
            id: Uuid::nil(),
            name: "Ada".into(),
            contact: "123".into(),
            permissions: vec!["manage_pdfs".into()],
            created_by: "System".into(),
            password_hash: "secret".into(),
            is_verified: true,
            token_version: 0,
            security_questions: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert!(value.has_permission("manage_pdfs"));
        assert!(!value.has_permission("manage_admins"));
        assert!(
            serde_json::to_value(value.safe())
                .unwrap()
                .get("password_hash")
                .is_none()
        );
    }
}

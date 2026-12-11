use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, FromRow)]
pub struct User {
    pub id: Uuid,
    pub name: String,
    pub phone_number: String,
    #[serde(rename = "deviceId", alias = "device_id")]
    pub device_id: Option<String>,
    #[serde(rename = "previousDeviceId", alias = "previous_device_id")]
    pub previous_device_id: Option<String>,
    #[serde(rename = "lastLogin", alias = "last_login")]
    pub last_login: Option<DateTime<Utc>>,
    #[serde(rename = "isBlocked", alias = "is_blocked")]
    pub is_blocked: bool,
    #[serde(rename = "isVerified", alias = "is_verified")]
    pub is_verified: bool,
    #[serde(rename = "tokenVersion", alias = "token_version")]
    pub token_version: i32,
    #[serde(rename = "securityQuestions", alias = "security_questions")]
    pub security_questions: Option<Value>,
    #[serde(rename = "createdByAdmin", alias = "created_by_admin")]
    pub created_by_admin: Option<Uuid>,
    #[serde(rename = "createdAt", alias = "created_at")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "updatedAt", alias = "updated_at")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NewUser {
    pub name: String,
    pub phone_number: String,
    #[serde(rename = "deviceId", alias = "device_id")]
    pub device_id: Option<String>,
    #[serde(rename = "isVerified", alias = "is_verified")]
    pub is_verified: Option<bool>,
    #[serde(rename = "securityQuestions", alias = "security_questions")]
    pub security_questions: Option<Value>,
    #[serde(rename = "createdByAdmin", alias = "created_by_admin")]
    pub created_by_admin: Option<Uuid>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SafeUser {
    pub id: Uuid,
    pub name: String,
    pub phone_number: String,
    #[serde(rename = "deviceId")]
    pub device_id: Option<String>,
}

impl User {
    pub fn safe(&self) -> SafeUser {
        SafeUser {
            id: self.id,
            name: self.name.clone(),
            phone_number: self.phone_number.clone(),
            device_id: self.device_id.clone(),
        }
    }
}

impl NewUser {
    pub fn validate(&self) -> Result<(), &'static str> {
        validate_name(&self.name)?;
        let phone = self.phone_number.trim();
        if phone.is_empty() || phone.chars().count() > 20 {
            return Err("phone_number must contain 1 to 20 characters");
        }
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<(), &'static str> {
    let name = name.trim();
    if !(2..=100).contains(&name.chars().count()) {
        return Err("name must contain 2 to 100 characters");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_creation_validation_trims_and_checks_schema_bounds() {
        let valid = NewUser {
            name: "  Ada  ".into(),
            phone_number: " +123 ".into(),
            ..Default::default()
        };
        assert!(valid.validate().is_ok());
        assert!(
            NewUser {
                name: "A".into(),
                ..valid.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            NewUser {
                phone_number: " ".into(),
                ..valid
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn safe_user_does_not_include_authentication_fields() {
        let user = User {
            id: Uuid::nil(),
            name: "Ada Lovelace".into(),
            phone_number: "123".into(),
            device_id: Some("device".into()),
            previous_device_id: None,
            last_login: None,
            is_blocked: false,
            is_verified: true,
            token_version: 4,
            security_questions: None,
            created_by_admin: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let json = serde_json::to_value(user.safe()).unwrap();
        assert!(json.get("token_version").is_none());
        assert_eq!(json["deviceId"], "device");
    }
}

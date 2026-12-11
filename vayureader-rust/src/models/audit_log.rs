use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AdminAction {
    #[serde(rename = "CREATE")]
    Create,
    #[serde(rename = "UPDATE")]
    Update,
    #[serde(rename = "DELETE")]
    Delete,
    #[serde(rename = "READ")]
    Read,
}

impl AdminAction {
    pub const ALL: [Self; 4] = [Self::Create, Self::Update, Self::Delete, Self::Read];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "CREATE",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
            Self::Read => "READ",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ResourceType {
    #[serde(rename = "PDF")]
    Pdf,
    #[serde(rename = "DICTIONARY_WORD")]
    DictionaryWord,
    #[serde(rename = "ABBREVIATION")]
    Abbreviation,
    #[serde(rename = "ADMIN")]
    Admin,
}

impl ResourceType {
    pub const ALL: [Self; 4] = [
        Self::Pdf,
        Self::DictionaryWord,
        Self::Abbreviation,
        Self::Admin,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::DictionaryWord => "DICTIONARY_WORD",
            Self::Abbreviation => "ABBREVIATION",
            Self::Admin => "ADMIN",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditLog {
    pub id: Uuid,
    pub action: AdminAction,
    pub resource_type: ResourceType,
    pub resource_id: String,
    pub admin_id: String,
    pub admin_name: String,
    pub admin_contact: String,
    #[serde(
        serialize_with = "super::clickhouse_serde::serialize_json_string",
        deserialize_with = "super::clickhouse_serde::deserialize_json_string"
    )]
    pub details: Value,
    #[serde(
        serialize_with = "super::clickhouse_serde::serialize_datetime",
        deserialize_with = "super::clickhouse_serde::deserialize_datetime"
    )]
    pub timestamp: DateTime<Utc>,
    #[serde(
        serialize_with = "super::clickhouse_serde::serialize_datetime",
        deserialize_with = "super::clickhouse_serde::deserialize_datetime"
    )]
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewAuditLog {
    pub action: AdminAction,
    #[serde(rename = "resourceType", alias = "resource_type")]
    pub resource_type: ResourceType,
    #[serde(rename = "resourceId", alias = "resource_id")]
    pub resource_id: String,
    #[serde(rename = "adminId", alias = "admin_id")]
    pub admin_id: String,
    #[serde(rename = "adminName", alias = "admin_name")]
    pub admin_name: String,
    #[serde(rename = "adminContact", alias = "admin_contact")]
    pub admin_contact: String,
    pub details: Value,
}

impl AuditLog {
    /// Legacy API-compatible projection; database fields remain ClickHouse snake_case.
    pub fn to_api_json(&self) -> Value {
        json!({
            "id": self.id, "_id": self.id, "action": self.action.as_str(),
            "resourceType": self.resource_type.as_str(), "resourceId": self.resource_id,
            "adminId": self.admin_id, "adminName": self.admin_name,
            "adminContact": self.admin_contact, "details": self.details,
            "timestamp": self.timestamp, "createdAt": self.created_at
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_use_clickhouse_enum_labels_and_reject_unknown_values() {
        assert_eq!(
            serde_json::to_string(&AdminAction::Create).unwrap(),
            "\"CREATE\""
        );
        assert_eq!(
            serde_json::to_string(&ResourceType::DictionaryWord).unwrap(),
            "\"DICTIONARY_WORD\""
        );
        assert!(serde_json::from_str::<AdminAction>("\"PURGE\"").is_err());
    }

    #[test]
    fn audit_projection_uses_legacy_camel_case_keys() {
        let now = Utc::now();
        let row = AuditLog {
            id: Uuid::nil(),
            action: AdminAction::Create,
            resource_type: ResourceType::Pdf,
            resource_id: "doc".into(),
            admin_id: "admin".into(),
            admin_name: "Ada".into(),
            admin_contact: "123".into(),
            details: json!({"changed": true}),
            timestamp: now,
            created_at: now,
        };
        let value = row.to_api_json();
        assert_eq!(value["resourceType"], "PDF");
        assert!(value.get("resource_type").is_none());
        assert_eq!(value["details"]["changed"], true);
    }
}

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum UserAction {
    #[serde(rename = "LOGIN")]
    Login,
    #[serde(rename = "DEVICE_CHANGE")]
    DeviceChange,
    #[serde(rename = "NAME_CHANGE")]
    NameChange,
    #[serde(rename = "READ_PDF")]
    ReadPdf,
}

impl UserAction {
    pub const ALL: [Self; 4] = [
        Self::Login,
        Self::DeviceChange,
        Self::NameChange,
        Self::ReadPdf,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Login => "LOGIN",
            Self::DeviceChange => "DEVICE_CHANGE",
            Self::NameChange => "NAME_CHANGE",
            Self::ReadPdf => "READ_PDF",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserAudit {
    pub id: Uuid,
    pub user_id: String,
    pub phone_number: String,
    pub action: UserAction,
    pub device_id: String,
    #[serde(
        serialize_with = "super::clickhouse_serde::serialize_json_string",
        deserialize_with = "super::clickhouse_serde::deserialize_json_string"
    )]
    pub metadata: Value,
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
pub struct NewUserAudit {
    #[serde(rename = "userId", alias = "user_id")]
    pub user_id: String,
    pub phone_number: String,
    pub action: UserAction,
    #[serde(rename = "deviceId", alias = "device_id")]
    pub device_id: Option<String>,
    pub metadata: Value,
    pub timestamp: Option<DateTime<Utc>>,
}

impl UserAudit {
    pub fn to_api_json(&self) -> Value {
        json!({
            "id": self.id, "_id": self.id, "userId": self.user_id,
            "phone_number": self.phone_number, "action": self.action.as_str(),
            "deviceId": self.device_id, "metadata": self.metadata,
            "timestamp": self.timestamp, "createdAt": self.created_at
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clickhouse_datetime_and_json_strings_map_to_typed_values() {
        let value = serde_json::json!({
            "id": Uuid::nil(), "user_id":"u", "phone_number":"1", "action":"LOGIN",
            "device_id":"", "metadata":"{\"source\":\"test\"}",
            "timestamp":"2024-01-02 03:04:05.123", "created_at":"2024-01-02 03:04:05.123"
        });
        let row: UserAudit = serde_json::from_value(value).unwrap();
        assert_eq!(row.metadata["source"], "test");
        assert_eq!(row.timestamp.timestamp_subsec_millis(), 123);
    }
}

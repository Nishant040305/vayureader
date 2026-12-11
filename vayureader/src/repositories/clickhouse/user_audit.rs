use super::{
    AuditPageRequest, ClickHouseClient, ClickHouseError, DateRange, total_pages, where_clause,
};
use crate::models::{NewUserAudit, UserAction, UserAudit};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Clone, Debug, Default)]
pub struct UserAuditFilter {
    pub action: Option<UserAction>,
    pub phone: Option<String>,
    pub device_id: Option<String>,
    pub user_id: Option<String>,
    pub date_range: DateRange,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserAuditPage {
    pub logs: Vec<UserAudit>,
    pub page: i64,
    pub limit: i64,
    pub total: u64,
    pub total_pages: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CountByKey {
    pub key: String,
    pub count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserAuditStats {
    pub by_action: Vec<CountByKey>,
    pub logins_by_day: Vec<CountByKey>,
    pub top_users: Vec<CountByKey>,
}

#[derive(Clone)]
pub struct UserAuditRepository {
    client: ClickHouseClient,
}

impl UserAuditRepository {
    pub fn new(client: ClickHouseClient) -> Self {
        Self { client }
    }

    pub async fn create(&self, entry: &NewUserAudit) -> Result<UserAudit, ClickHouseError> {
        let mut entries = self.create_batch(std::slice::from_ref(entry)).await?;
        Ok(entries.remove(0))
    }

    pub async fn create_batch(
        &self,
        entries: &[NewUserAudit],
    ) -> Result<Vec<UserAudit>, ClickHouseError> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let created_at = Utc::now();
        let rows = entries
            .iter()
            .map(|entry| {
                serde_json::to_value(UserAudit {
                    id: Uuid::new_v4(),
                    user_id: entry.user_id.clone(),
                    phone_number: entry.phone_number.clone(),
                    action: entry.action,
                    device_id: entry.device_id.clone().unwrap_or_default(),
                    metadata: entry.metadata.clone(),
                    timestamp: entry.timestamp.unwrap_or(created_at),
                    created_at,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.client.insert_rows("user_audit_logs", &rows).await?;
        rows.into_iter()
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    pub async fn find(
        &self,
        filter: &UserAuditFilter,
        request: AuditPageRequest,
    ) -> Result<UserAuditPage, ClickHouseError> {
        let (page, limit, offset) = request.normalized();
        let (condition, params) = build_filter(filter);
        let count_rows = self
            .client
            .query_rows(
                &format!("SELECT count() AS count FROM user_audit_logs {condition}"),
                &params,
            )
            .await?;
        let total = count(count_rows.first());
        let mut list_params = params;
        list_params.insert("limit".into(), limit.to_string());
        list_params.insert("offset".into(), offset.to_string());
        let rows = self.client.query_rows(
            &format!("SELECT * FROM user_audit_logs {condition} ORDER BY timestamp DESC LIMIT {{limit:UInt32}} OFFSET {{offset:UInt32}}"),
            &list_params,
        ).await?;
        let logs = rows
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(UserAuditPage {
            logs,
            page,
            limit,
            total,
            total_pages: total_pages(total, limit),
        })
    }

    pub async fn find_for_user(
        &self,
        user_id: &str,
        filter: &UserAuditFilter,
        page: AuditPageRequest,
    ) -> Result<UserAuditPage, ClickHouseError> {
        let mut filter = filter.clone();
        filter.user_id = Some(user_id.to_owned());
        self.find(&filter, page).await
    }

    pub async fn count(&self, filter: &UserAuditFilter) -> Result<u64, ClickHouseError> {
        let (condition, params) = build_filter(filter);
        let rows = self
            .client
            .query_rows(
                &format!("SELECT count() AS count FROM user_audit_logs {condition}"),
                &params,
            )
            .await?;
        Ok(count(rows.first()))
    }

    pub async fn delete_older_than(&self, cutoff: DateTime<Utc>) -> Result<(), ClickHouseError> {
        let params = HashMap::from([(
            "cutoff".into(),
            cutoff.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        )]);
        self.client
            .command(
                "ALTER TABLE user_audit_logs DELETE WHERE timestamp < {cutoff:DateTime64(3)}",
                &params,
            )
            .await
    }

    pub async fn stats(&self, login_days: u32) -> Result<UserAuditStats, ClickHouseError> {
        let rows = self.client.query_rows("SELECT action AS key, count() AS count FROM user_audit_logs GROUP BY action ORDER BY count DESC", &HashMap::new()).await?;
        let by_action = rows
            .iter()
            .map(|row| CountByKey {
                key: str_field(row, "key"),
                count: count(Some(row)),
            })
            .collect();
        let since = (Utc::now() - chrono::Duration::days(login_days.clamp(1, 365) as i64))
            .format("%Y-%m-%d %H:%M:%S%.3f")
            .to_string();
        let login_rows = self.client.query_rows(
            "SELECT formatDateTime(timestamp,'%Y-%m-%d') AS key, count() AS count FROM user_audit_logs WHERE action='LOGIN' AND timestamp >= {since:DateTime64(3)} GROUP BY key ORDER BY key ASC",
            &HashMap::from([("since".into(), since)]),
        ).await?;
        let logins_by_day = login_rows
            .iter()
            .map(|row| CountByKey {
                key: str_field(row, "key"),
                count: count(Some(row)),
            })
            .collect();
        let top_rows = self.client.query_rows(
            "SELECT phone_number AS key, count() AS count FROM user_audit_logs GROUP BY phone_number ORDER BY count DESC LIMIT {limit:UInt32}",
            &HashMap::from([("limit".into(), "10".into())]),
        ).await?;
        let top_users = top_rows
            .iter()
            .map(|row| CountByKey {
                key: str_field(row, "key"),
                count: count(Some(row)),
            })
            .collect();
        Ok(UserAuditStats {
            by_action,
            logins_by_day,
            top_users,
        })
    }
}

fn build_filter(filter: &UserAuditFilter) -> (String, HashMap<String, String>) {
    let mut conditions = Vec::new();
    let mut params = HashMap::new();
    if let Some(action) = filter.action {
        conditions.push("action={action:String}".into());
        params.insert("action".into(), action.as_str().into());
    }
    if let Some(phone) = filter.phone.as_deref().filter(|value| !value.is_empty()) {
        conditions.push("positionCaseInsensitive(phone_number,{phone:String})>0".into());
        params.insert("phone".into(), phone.to_owned());
    }
    if let Some(device) = filter
        .device_id
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        conditions.push("positionCaseInsensitive(device_id,{deviceId:String})>0".into());
        params.insert("deviceId".into(), device.to_owned());
    }
    if let Some(user_id) = filter.user_id.as_deref().filter(|value| !value.is_empty()) {
        conditions.push("user_id={userId:String}".into());
        params.insert("userId".into(), user_id.to_owned());
    }
    filter
        .date_range
        .append_conditions(&mut conditions, &mut params);
    (where_clause(conditions), params)
}

fn count(row: Option<&Value>) -> u64 {
    row.and_then(|row| {
        row["count"]
            .as_u64()
            .or_else(|| row["count"].as_str()?.parse().ok())
    })
    .unwrap_or(0)
}

fn str_field(row: &Value, field: &str) -> String {
    row[field].as_str().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filter_parameters_keep_ids_and_search_terms_out_of_query_text() {
        let filter = UserAuditFilter {
            phone: Some("+1555' OR 1=1".into()),
            user_id: Some("uuid'; DROP TABLE".into()),
            ..Default::default()
        };
        let (sql, params) = build_filter(&filter);
        assert!(sql.contains("{phone:String}"));
        assert!(!sql.contains("DROP TABLE"));
        assert_eq!(params["userId"], "uuid'; DROP TABLE");
    }
}

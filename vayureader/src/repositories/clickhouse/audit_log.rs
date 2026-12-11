use super::{
    AuditPageRequest, ClickHouseClient, ClickHouseError, DateRange, total_pages, where_clause,
};
use crate::models::{AdminAction, AuditLog, NewAuditLog, ResourceType};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Clone, Debug, Default)]
pub struct AdminAuditFilter {
    pub action: Option<AdminAction>,
    pub resource_type: Option<ResourceType>,
    pub admin_name: Option<String>,
    pub date_range: DateRange,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminAuditPage {
    pub logs: Vec<AuditLog>,
    pub page: i64,
    pub limit: i64,
    pub total: u64,
    pub total_pages: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceActionCount {
    pub action: String,
    pub count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceActionStats {
    pub resource_type: String,
    pub actions: Vec<ResourceActionCount>,
    pub total: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CountByName {
    pub name: String,
    pub count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminAuditStats {
    pub by_resource_type: Vec<ResourceActionStats>,
    pub top_admins: Vec<CountByName>,
}

#[derive(Clone)]
pub struct AdminAuditRepository {
    client: ClickHouseClient,
}

impl AdminAuditRepository {
    pub fn new(client: ClickHouseClient) -> Self {
        Self { client }
    }

    pub async fn create(&self, entry: &NewAuditLog) -> Result<AuditLog, ClickHouseError> {
        let mut entries = self.create_batch(std::slice::from_ref(entry)).await?;
        Ok(entries.remove(0))
    }

    pub async fn create_batch(
        &self,
        entries: &[NewAuditLog],
    ) -> Result<Vec<AuditLog>, ClickHouseError> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let now = Utc::now();
        let rows = entries
            .iter()
            .map(|entry| {
                let row = AuditLog {
                    id: Uuid::new_v4(),
                    action: entry.action,
                    resource_type: entry.resource_type,
                    resource_id: entry.resource_id.clone(),
                    admin_id: entry.admin_id.clone(),
                    admin_name: if entry.admin_name.is_empty() {
                        "Unknown".into()
                    } else {
                        entry.admin_name.clone()
                    },
                    admin_contact: if entry.admin_contact.is_empty() {
                        "Unknown".into()
                    } else {
                        entry.admin_contact.clone()
                    },
                    details: entry.details.clone(),
                    timestamp: now,
                    created_at: now,
                };
                serde_json::to_value(row)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.client.insert_rows("audit_logs", &rows).await?;
        rows.into_iter()
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    pub async fn find(
        &self,
        filter: &AdminAuditFilter,
        request: AuditPageRequest,
    ) -> Result<AdminAuditPage, ClickHouseError> {
        let (page, limit, offset) = request.normalized();
        let (condition, params) = build_filter(filter);
        let count_rows = self
            .client
            .query_rows(
                &format!("SELECT count() AS count FROM audit_logs {condition}"),
                &params,
            )
            .await?;
        let total = count(count_rows.first());
        let mut list_params = params;
        list_params.insert("limit".into(), limit.to_string());
        list_params.insert("offset".into(), offset.to_string());
        let rows = self.client.query_rows(
            &format!("SELECT * FROM audit_logs {condition} ORDER BY timestamp DESC LIMIT {{limit:UInt32}} OFFSET {{offset:UInt32}}"),
            &list_params,
        ).await?;
        let logs = rows
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(AdminAuditPage {
            logs,
            page,
            limit,
            total,
            total_pages: total_pages(total, limit),
        })
    }

    pub async fn count(&self, filter: &AdminAuditFilter) -> Result<u64, ClickHouseError> {
        let (condition, params) = build_filter(filter);
        let rows = self
            .client
            .query_rows(
                &format!("SELECT count() AS count FROM audit_logs {condition}"),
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
                "ALTER TABLE audit_logs DELETE WHERE timestamp < {cutoff:DateTime64(3)}",
                &params,
            )
            .await
    }

    pub async fn stats(&self) -> Result<AdminAuditStats, ClickHouseError> {
        let rows = self.client.query_rows(
            "SELECT resource_type, action, count() AS count FROM audit_logs GROUP BY resource_type, action ORDER BY resource_type, action",
            &HashMap::new(),
        ).await?;
        let mut by_type: HashMap<String, Vec<ResourceActionCount>> = HashMap::new();
        for row in rows {
            by_type
                .entry(str_field(&row, "resource_type"))
                .or_default()
                .push(ResourceActionCount {
                    action: str_field(&row, "action"),
                    count: count(Some(&row)),
                });
        }
        let mut by_resource_type = by_type
            .into_iter()
            .map(|(resource_type, actions)| {
                let total = actions.iter().map(|item| item.count).sum();
                ResourceActionStats {
                    resource_type,
                    actions,
                    total,
                }
            })
            .collect::<Vec<_>>();
        by_resource_type.sort_by(|left, right| left.resource_type.cmp(&right.resource_type));
        let rows = self.client.query_rows(
            "SELECT admin_name AS name, count() AS count FROM audit_logs GROUP BY admin_name ORDER BY count DESC LIMIT {limit:UInt32}",
            &HashMap::from([("limit".into(), "10".into())]),
        ).await?;
        let top_admins = rows
            .iter()
            .map(|row| CountByName {
                name: str_field(row, "name"),
                count: count(Some(row)),
            })
            .collect();
        Ok(AdminAuditStats {
            by_resource_type,
            top_admins,
        })
    }
}

fn build_filter(filter: &AdminAuditFilter) -> (String, HashMap<String, String>) {
    let mut conditions = Vec::new();
    let mut params = HashMap::new();
    if let Some(action) = filter.action {
        conditions.push("action={action:String}".into());
        params.insert("action".into(), action.as_str().into());
    }
    if let Some(resource) = filter.resource_type {
        conditions.push("resource_type={resourceType:String}".into());
        params.insert("resourceType".into(), resource.as_str().into());
    }
    if let Some(name) = filter
        .admin_name
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        conditions.push("positionCaseInsensitive(admin_name,{adminName:String})>0".into());
        params.insert("adminName".into(), name.to_owned());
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
    fn filter_uses_clickhouse_parameters_not_user_interpolated_sql() {
        let filter = AdminAuditFilter {
            admin_name: Some("x' OR 1=1".into()),
            ..Default::default()
        };
        let (sql, params) = build_filter(&filter);
        assert_eq!(
            sql,
            "WHERE positionCaseInsensitive(admin_name,{adminName:String})>0"
        );
        assert_eq!(params["adminName"], "x' OR 1=1");
        assert!(!sql.contains("OR 1=1"));
    }
}

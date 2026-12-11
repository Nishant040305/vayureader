mod audit_log;
mod client;
mod user_audit;

pub use audit_log::{AdminAuditFilter, AdminAuditPage, AdminAuditRepository, AdminAuditStats};
pub use client::{ClickHouseClient, ClickHouseError};
pub use user_audit::{UserAuditFilter, UserAuditPage, UserAuditRepository, UserAuditStats};

use chrono::{DateTime, Utc};

#[derive(Clone, Copy, Debug)]
pub struct AuditPageRequest {
    pub page: i64,
    pub limit: i64,
}

impl AuditPageRequest {
    pub fn new(page: i64, limit: i64) -> Self {
        Self {
            page: page.max(1),
            limit: limit.clamp(1, 100),
        }
    }
    pub(crate) fn normalized(self) -> (i64, i64, i64) {
        let page = self.page.max(1);
        let limit = self.limit.clamp(1, 100);
        (page, limit, page.saturating_sub(1).saturating_mul(limit))
    }
}

#[derive(Clone, Debug, Default)]
pub struct DateRange {
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
}

impl DateRange {
    pub(crate) fn append_conditions(
        &self,
        conditions: &mut Vec<String>,
        params: &mut std::collections::HashMap<String, String>,
    ) {
        if let Some(start) = self.start {
            conditions.push("timestamp >= {startDate:DateTime64(3)}".into());
            params.insert(
                "startDate".into(),
                start.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            );
        }
        if let Some(end) = self.end {
            conditions.push("timestamp <= {endDate:DateTime64(3)}".into());
            params.insert(
                "endDate".into(),
                end.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            );
        }
    }
}

pub(crate) fn where_clause(conditions: Vec<String>) -> String {
    if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    }
}

pub(crate) fn total_pages(total: u64, limit: i64) -> u64 {
    if total == 0 {
        0
    } else {
        (total - 1) / limit as u64 + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audit_pagination_is_bounded_and_overflow_safe() {
        assert_eq!(AuditPageRequest::new(-1, 500).normalized(), (1, 100, 0));
        assert_eq!(
            AuditPageRequest {
                page: i64::MAX,
                limit: 100
            }
            .normalized()
            .2,
            i64::MAX
        );
        assert_eq!(total_pages(0, 50), 0);
        assert_eq!(total_pages(51, 50), 2);
    }
}

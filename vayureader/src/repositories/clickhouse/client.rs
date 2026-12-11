use reqwest::{Client, StatusCode};
use serde_json::Value;
use std::{collections::HashMap, env, fmt};

#[derive(Debug)]
pub enum ClickHouseError {
    Http(reqwest::Error),
    Response { status: StatusCode, body: String },
    Json(serde_json::Error),
}

impl fmt::Display for ClickHouseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(error) => write!(formatter, "ClickHouse request failed: {error}"),
            Self::Response { status, body } => {
                write!(formatter, "ClickHouse returned {status}: {body}")
            }
            Self::Json(error) => write!(formatter, "invalid ClickHouse JSONEachRow data: {error}"),
        }
    }
}

impl std::error::Error for ClickHouseError {}

impl From<reqwest::Error> for ClickHouseError {
    fn from(value: reqwest::Error) -> Self {
        Self::Http(value)
    }
}

impl From<serde_json::Error> for ClickHouseError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

/// ClickHouse's HTTP JSONEachRow adapter. Configuration mirrors the legacy service.
#[derive(Clone)]
pub struct ClickHouseClient {
    http: Client,
    url: String,
    database: String,
    username: String,
    password: String,
}

impl Default for ClickHouseClient {
    fn default() -> Self {
        Self::from_env(Client::new())
    }
}

impl ClickHouseClient {
    pub fn new(
        http: Client,
        url: impl Into<String>,
        database: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            http,
            url: url.into(),
            database: database.into(),
            username: username.into(),
            password: password.into(),
        }
    }

    pub fn from_env(http: Client) -> Self {
        Self::new(
            http,
            env::var("CLICKHOUSE_URL").unwrap_or_else(|_| "http://localhost:8123".into()),
            env::var("CLICKHOUSE_DATABASE").unwrap_or_else(|_| "vayureader_logs".into()),
            env::var("CLICKHOUSE_USER").unwrap_or_else(|_| "default".into()),
            env::var("CLICKHOUSE_PASSWORD").unwrap_or_default(),
        )
    }

    pub async fn query_rows(
        &self,
        query: &str,
        params: &HashMap<String, String>,
    ) -> Result<Vec<Value>, ClickHouseError> {
        let mut request = self
            .http
            .post(&self.url)
            .query(&[("database", self.database.as_str())])
            .basic_auth(&self.username, Some(&self.password))
            .body(format!("{query} FORMAT JSONEachRow"));
        for (name, value) in params {
            request = request.query(&[(format!("param_{name}"), value)]);
        }
        let response = request.send().await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(ClickHouseError::Response { status, body });
        }
        body.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).map_err(Into::into))
            .collect()
    }

    pub async fn insert_rows(&self, table: &str, rows: &[Value]) -> Result<(), ClickHouseError> {
        if !matches!(table, "audit_logs" | "user_audit_logs") {
            return Err(ClickHouseError::Response {
                status: StatusCode::BAD_REQUEST,
                body: "invalid audit table".into(),
            });
        }
        if rows.is_empty() {
            return Ok(());
        }
        let mut body = format!("INSERT INTO {table} FORMAT JSONEachRow\n");
        for row in rows {
            body.push_str(&serde_json::to_string(row)?);
            body.push('\n');
        }
        let response = self
            .http
            .post(&self.url)
            .query(&[("database", self.database.as_str())])
            .basic_auth(&self.username, Some(&self.password))
            .body(body)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            return Err(ClickHouseError::Response {
                status,
                body: response.text().await.unwrap_or_default(),
            });
        }
        Ok(())
    }

    pub async fn command(
        &self,
        query: &str,
        params: &HashMap<String, String>,
    ) -> Result<(), ClickHouseError> {
        let mut request = self
            .http
            .post(&self.url)
            .query(&[("database", self.database.as_str())])
            .basic_auth(&self.username, Some(&self.password))
            .body(query.to_owned());
        for (name, value) in params {
            request = request.query(&[(format!("param_{name}"), value)]);
        }
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(ClickHouseError::Response {
                status,
                body: response.text().await.unwrap_or_default(),
            });
        }
        Ok(())
    }
}

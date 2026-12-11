use reqwest::{Client, Url};
use sqlx::postgres::PgPoolOptions;
use std::{env, error::Error, path::PathBuf, time::Duration};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let migrations_dir = env::var_os("MIGRATIONS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/db/migrations"));

    run_postgres_migrations(&migrations_dir).await?;
    run_clickhouse_migrations(&migrations_dir).await?;
    println!("All database migrations completed successfully.");
    Ok(())
}

async fn run_postgres_migrations(migrations_dir: &std::path::Path) -> Result<()> {
    let url = env::var("POSTGRES_URI")
        .or_else(|_| env::var("DATABASE_URL"))
        .unwrap_or_else(|_| {
            "postgresql://vayureader:vayureader@localhost:5432/vayureader".to_owned()
        });
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&url)
        .await?;

    println!("Running PostgreSQL migrations...");
    let mut files = std::fs::read_dir(migrations_dir)?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name().and_then(|name| name.to_str()) == Some("001_initial_schema.sql")
                || path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with("_postgres.sql"))
        })
        .collect::<Vec<_>>();
    files.sort();

    for path in files {
        let sql = std::fs::read_to_string(&path)?;
        sqlx::raw_sql(&sql).execute(&pool).await?;
        println!("  applied {}", path.display());
    }
    pool.close().await;
    Ok(())
}

async fn run_clickhouse_migrations(migrations_dir: &std::path::Path) -> Result<()> {
    let base_url =
        env::var("CLICKHOUSE_URL").unwrap_or_else(|_| "http://localhost:8123".to_owned());
    let database = env::var("CLICKHOUSE_DATABASE").unwrap_or_else(|_| "vayureader_logs".into());
    if !valid_identifier(&database) {
        return Err(format!("invalid CLICKHOUSE_DATABASE identifier: {database}").into());
    }
    let username = env::var("CLICKHOUSE_USER").unwrap_or_else(|_| "default".to_owned());
    let password = env::var("CLICKHOUSE_PASSWORD").unwrap_or_default();
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(30))
        .build()?;

    println!("Preparing ClickHouse database {database}...");
    execute_clickhouse(
        &client,
        &base_url,
        "default",
        &username,
        &password,
        &format!("CREATE DATABASE IF NOT EXISTS `{database}`"),
    )
    .await?;

    let current_db = query_clickhouse(
        &client,
        &base_url,
        &database,
        &username,
        &password,
        "SELECT currentDatabase()",
    )
    .await?;
    if current_db.trim() != database {
        return Err(format!(
            "connected to ClickHouse database {current_db:?}, expected {database:?}"
        )
        .into());
    }

    let schema_path = migrations_dir.join("002_clickhouse_schema.sql");
    let schema = std::fs::read_to_string(&schema_path)?;
    let statements = parse_clickhouse_statements(&schema);
    println!(
        "Running {} ClickHouse schema statements...",
        statements.len()
    );
    for (index, statement) in statements.iter().enumerate() {
        match execute_clickhouse(
            &client, &base_url, &database, &username, &password, statement,
        )
        .await
        {
            Ok(()) => println!("  applied [{}/{}]", index + 1, statements.len()),
            Err(error) if is_already_exists(&error.to_string()) => {
                println!(
                    "  skipped existing object [{}/{}]",
                    index + 1,
                    statements.len()
                )
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

async fn execute_clickhouse(
    client: &Client,
    base_url: &str,
    database: &str,
    username: &str,
    password: &str,
    statement: &str,
) -> Result<()> {
    let url = clickhouse_url(base_url, database)?;
    let response = client
        .post(url)
        .basic_auth(username, Some(password))
        .body(statement.to_owned())
        .send()
        .await?;
    let status = response.status();
    let body = response.text().await?;
    if !status.is_success() {
        return Err(format!("ClickHouse returned {status}: {}", body.trim()).into());
    }
    Ok(())
}

async fn query_clickhouse(
    client: &Client,
    base_url: &str,
    database: &str,
    username: &str,
    password: &str,
    query: &str,
) -> Result<String> {
    let url = clickhouse_url(base_url, database)?;
    let response = client
        .post(url)
        .basic_auth(username, Some(password))
        .body(query.to_owned())
        .send()
        .await?;
    let status = response.status();
    let body = response.text().await?;
    if !status.is_success() {
        return Err(format!("ClickHouse returned {status}: {}", body.trim()).into());
    }
    Ok(body)
}

fn clickhouse_url(base_url: &str, database: &str) -> Result<Url> {
    let mut url = Url::parse(base_url)?;
    url.query_pairs_mut().append_pair("database", database);
    Ok(url)
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn parse_clickhouse_statements(sql: &str) -> Vec<String> {
    let without_comment_lines = sql
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    without_comment_lines
        .split("\n\n")
        .map(str::trim)
        .filter(|block| !block.is_empty())
        .map(|block| block.trim_end_matches(';').trim().to_owned())
        .collect()
}

fn is_already_exists(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("already exists") || lower.contains("code: 44") || lower.contains("code: 57")
}

#[cfg(test)]
mod tests {
    use super::{is_already_exists, parse_clickhouse_statements, valid_identifier};

    #[test]
    fn clickhouse_parser_splits_only_at_blank_lines_and_strips_comment_lines() {
        let sql = "-- comment\nCREATE TABLE a (v String);\n\n-- next\nALTER TABLE a ADD INDEX x v TYPE minmax;\n";
        let statements = parse_clickhouse_statements(sql);
        assert_eq!(statements.len(), 2);
        assert_eq!(statements[0], "CREATE TABLE a (v String)");
        assert_eq!(statements[1], "ALTER TABLE a ADD INDEX x v TYPE minmax");
    }

    #[test]
    fn clickhouse_database_identifier_rejects_sql_injection() {
        assert!(valid_identifier("vayureader_logs"));
        assert!(!valid_identifier("logs`; DROP DATABASE default;--"));
    }

    #[test]
    fn recognizes_nonfatal_duplicate_object_errors() {
        assert!(is_already_exists("DB::Exception: Table already exists"));
        assert!(is_already_exists("Code: 57. TABLE_ALREADY_EXISTS"));
        assert!(!is_already_exists("Code: 62. Syntax error"));
    }
}

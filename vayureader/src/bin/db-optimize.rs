use sqlx::postgres::PgPoolOptions;
use std::{env, error::Error, time::Duration};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const TABLES: &[&str] = &["users", "admins", "pdf_documents", "words", "abbreviations"];

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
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

    println!("Analyzing PostgreSQL tables...");
    for table in TABLES {
        if let Err(error) = sqlx::query(&format!("ANALYZE {table}"))
            .execute(&pool)
            .await
        {
            eprintln!("  Could not analyze {table}: {error}");
        }
    }

    println!("Vacuuming PostgreSQL tables...");
    for table in TABLES {
        if let Err(error) = sqlx::query(&format!("VACUUM ANALYZE {table}"))
            .execute(&pool)
            .await
        {
            eprintln!("  Could not vacuum {table}: {error}");
        }
    }

    println!("\nTable statistics:");
    for table in TABLES {
        let stats = async {
            let rows: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
                .fetch_one(&pool)
                .await?;
            let (total_size, index_size): (String, String) = sqlx::query_as(
                "SELECT pg_size_pretty(pg_total_relation_size($1::regclass)), \
                        pg_size_pretty(pg_indexes_size($1::regclass))",
            )
            .bind(table)
            .fetch_one(&pool)
            .await?;
            Ok::<_, sqlx::Error>((rows, total_size, index_size))
        }
        .await;
        match stats {
            Ok((rows, total_size, index_size)) => {
                println!("  {table}: {rows} rows, total {total_size}, indexes {index_size}")
            }
            Err(error) => eprintln!("  {table}: unavailable ({error})"),
        }
    }

    println!("\nIndex usage:");
    for table in TABLES {
        let indexes = sqlx::query_as::<_, IndexUsage>(
            "SELECT indexrelname AS index_name, idx_scan AS scans, \
                    idx_tup_read AS tuples_read, \
                    pg_size_pretty(pg_relation_size(indexrelid)) AS size \
             FROM pg_stat_user_indexes WHERE relname = $1 ORDER BY idx_scan DESC",
        )
        .bind(table)
        .fetch_all(&pool)
        .await;
        match indexes {
            Ok(indexes) => {
                println!("  {table}:");
                for index in indexes {
                    println!(
                        "    {}: {} scans, {} tuples read ({})",
                        index.index_name, index.scans, index.tuples_read, index.size
                    );
                }
            }
            Err(error) => eprintln!("  {table}: could not read index stats ({error})"),
        }
    }

    let table_names = TABLES
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    match sqlx::query_as::<_, UnusedIndex>(
        "SELECT relname AS table_name, indexrelname AS index_name, \
                pg_size_pretty(pg_relation_size(indexrelid)) AS size \
         FROM pg_stat_user_indexes WHERE idx_scan = 0 AND relname = ANY($1) \
         ORDER BY pg_relation_size(indexrelid) DESC",
    )
    .bind(&table_names)
    .fetch_all(&pool)
    .await
    {
        Ok(indexes) if indexes.is_empty() => println!("\nNo unused indexes found."),
        Ok(indexes) => {
            println!("\nIndexes with zero recorded scans:");
            for index in indexes {
                println!(
                    "  {}.{} ({})",
                    index.table_name, index.index_name, index.size
                );
            }
        }
        Err(error) => eprintln!("\nCould not check unused indexes: {error}"),
    }

    println!("\nDatabase optimization complete.");
    pool.close().await;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct IndexUsage {
    index_name: String,
    scans: i64,
    tuples_read: i64,
    size: String,
}

#[derive(sqlx::FromRow)]
struct UnusedIndex {
    table_name: String,
    index_name: String,
    size: String,
}

#[cfg(test)]
mod tests {
    use super::TABLES;

    #[test]
    fn maintenance_targets_only_known_application_tables() {
        assert_eq!(TABLES.len(), 5);
        assert!(TABLES.iter().all(|table| {
            !table.is_empty()
                && table
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        }));
    }
}

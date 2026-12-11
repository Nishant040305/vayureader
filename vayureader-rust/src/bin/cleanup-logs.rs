use chrono::{Duration as ChronoDuration, Utc};
use reqwest::Client;
use std::{env, error::Error};
use vayureader_backend::repositories::clickhouse::{
    AdminAuditFilter, AdminAuditRepository, ClickHouseClient, DateRange, UserAuditFilter,
    UserAuditRepository,
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let options = parse_args(env::args().skip(1))?;
    if options.help {
        println!("Usage: cleanup-logs [--days <1..36500>] [--dry-run]");
        return Ok(());
    }
    let cutoff = Utc::now() - ChronoDuration::days(options.days as i64);
    let client = ClickHouseClient::from_env(Client::new());
    let admin_repository = AdminAuditRepository::new(client.clone());
    let user_repository = UserAuditRepository::new(client);
    let inclusive_end = cutoff - ChronoDuration::milliseconds(1);
    let admin_filter = AdminAuditFilter {
        date_range: DateRange {
            start: None,
            end: Some(inclusive_end),
        },
        ..Default::default()
    };
    let user_filter = UserAuditFilter {
        date_range: DateRange {
            start: None,
            end: Some(inclusive_end),
        },
        ..Default::default()
    };
    let admin_count = admin_repository.count(&admin_filter).await?;
    let user_count = user_repository.count(&user_filter).await?;
    println!("Cleanup retention: {} days", options.days);
    println!("Cutoff (UTC):      {}", cutoff.to_rfc3339());
    println!("User audit rows:   {user_count}");
    println!("Admin audit rows:  {admin_count}");
    if options.dry_run {
        println!("Dry run: no rows were deleted.");
        return Ok(());
    }

    println!("Deletion starts in 3 seconds; press Ctrl+C to cancel.");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            println!("Cleanup cancelled.");
            return Ok(());
        }
        _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => {}
    }
    if user_count > 0 {
        user_repository.delete_older_than(cutoff).await?;
        println!("Submitted deletion for old user audit rows.");
    }
    if admin_count > 0 {
        admin_repository.delete_older_than(cutoff).await?;
        println!("Submitted deletion for old admin audit rows.");
    }
    println!("Cleanup complete; ClickHouse mutations may finish asynchronously.");
    Ok(())
}

struct Options {
    days: u32,
    dry_run: bool,
    help: bool,
}

fn parse_args<I, S>(args: I) -> Result<Options>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args = args.into_iter().collect::<Vec<_>>();
    let mut days = 90_u32;
    let mut dry_run = false;
    let mut help = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_ref() {
            "--days" => {
                let value = args
                    .get(index + 1)
                    .ok_or("--days requires an integer argument")?
                    .as_ref()
                    .parse::<u32>()?;
                if !(1..=36_500).contains(&value) {
                    return Err("--days must be between 1 and 36500".into());
                }
                days = value;
                index += 2;
            }
            "--dry-run" => {
                dry_run = true;
                index += 1;
            }
            "--help" | "-h" => {
                help = true;
                index += 1;
            }
            unknown => return Err(format!("unknown argument: {unknown}").into()),
        }
    }
    Ok(Options {
        days,
        dry_run,
        help,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_args;

    #[test]
    fn retention_arguments_are_validated_and_dry_run_is_available() {
        let options = parse_args(["--days", "30", "--dry-run"]).unwrap();
        assert_eq!(options.days, 30);
        assert!(options.dry_run);
        assert!(!options.help);
        assert!(parse_args(["--days", "0"]).is_err());
        assert!(parse_args(["--drop-all"]).is_err());
    }
}

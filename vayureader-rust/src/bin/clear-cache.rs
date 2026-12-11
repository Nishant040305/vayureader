use redis::aio::ConnectionManager;
use std::{env, error::Error};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let Some(confirmed) = parse_args(env::args().skip(1))? else {
        println!("Usage: clear-cache --confirm");
        return Ok(());
    };
    if !confirmed {
        println!("This clears every key in Redis. Rerun with --confirm to proceed.");
        return Ok(());
    }
    let url = env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".into());
    let client = redis::Client::open(url)?;
    let mut redis = ConnectionManager::new(client).await?;
    let _: () = redis::cmd("FLUSHALL").query_async(&mut redis).await?;
    println!("All Redis keys cleared.");
    Ok(())
}

fn parse_args<I, S>(args: I) -> Result<Option<bool>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut confirmed = false;
    for argument in args {
        match argument.as_ref() {
            "--confirm" => confirmed = true,
            "--help" | "-h" => return Ok(None),
            unknown => return Err(format!("unknown argument: {unknown}").into()),
        }
    }
    Ok(Some(confirmed))
}

#[cfg(test)]
mod tests {
    use super::parse_args;

    #[test]
    fn destructive_flush_requires_explicit_confirmation() {
        assert_eq!(parse_args(Vec::<String>::new()).unwrap(), Some(false));
        assert_eq!(parse_args(["--confirm"]).unwrap(), Some(true));
        assert_eq!(parse_args(["--help"]).unwrap(), None);
        assert!(parse_args(["--all"]).is_err());
    }
}

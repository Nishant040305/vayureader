use futures_util::{StreamExt, stream};
use reqwest::{
    Client, Method,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    str::FromStr,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug)]
struct Options {
    url: String,
    method: Method,
    requests: usize,
    concurrency: usize,
    timeout: Duration,
    read_body: bool,
    headers: HeaderMap,
    body: Option<String>,
    insecure: bool,
}

#[derive(Debug)]
struct Outcome {
    status: Option<u16>,
    error: Option<String>,
    elapsed: Duration,
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let options = parse_options(env::args().skip(1).collect())?;
    let mut builder = Client::builder().connect_timeout(options.timeout);
    if options.insecure {
        eprintln!("WARNING: TLS certificate validation is disabled for this run.");
        builder = builder.danger_accept_invalid_certs(true);
    }
    let client = builder.build()?;
    let concurrency = options.concurrency.min(options.requests);
    let started = Instant::now();
    let mut outcomes = stream::iter(0..options.requests)
        .map(|_| {
            let client = client.clone();
            let options = &options;
            async move { send_one(&client, options).await }
        })
        .buffer_unordered(concurrency)
        .collect::<Vec<_>>()
        .await;
    let total_elapsed = started.elapsed();
    outcomes.sort_by_key(|outcome| outcome.elapsed);
    print_summary(&options, &outcomes, total_elapsed);
    if outcomes.iter().any(|outcome| {
        outcome.error.is_some()
            || outcome
                .status
                .is_none_or(|status| !(200..300).contains(&status))
    }) {
        std::process::exit(1);
    }
    Ok(())
}

async fn send_one(client: &Client, options: &Options) -> Outcome {
    let start = Instant::now();
    let mut request = client
        .request(options.method.clone(), &options.url)
        .headers(options.headers.clone())
        .timeout(options.timeout);
    if let Some(body) = &options.body {
        request = request.body(body.clone());
    }
    match request.send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let result = if options.read_body {
                response.bytes().await.map(|_| ())
            } else {
                Ok(())
            };
            Outcome {
                status: Some(status),
                error: result.err().map(|error| error.to_string()),
                elapsed: start.elapsed(),
            }
        }
        Err(error) => Outcome {
            status: None,
            error: Some(if error.is_timeout() {
                "TIMEOUT".to_owned()
            } else {
                error.to_string()
            }),
            elapsed: start.elapsed(),
        },
    }
}

fn parse_options(args: Vec<String>) -> Result<Options> {
    let mut values = BTreeMap::<String, String>::new();
    let mut flags = BTreeMap::<String, bool>::new();
    let mut index = 0;
    while index < args.len() {
        let Some(key) = args[index].strip_prefix("--") else {
            return Err(format!("unexpected argument: {}", args[index]).into());
        };
        if key.is_empty() {
            return Err("empty option name".into());
        }
        if let Some(value) = args.get(index + 1).filter(|value| !value.starts_with("--")) {
            values.insert(key.to_owned(), value.clone());
            index += 2;
        } else {
            flags.insert(key.to_owned(), true);
            index += 1;
        }
    }

    let url = values
        .remove("url")
        .or_else(|| env::var("LOAD_TEST_URL").ok())
        .ok_or("missing URL; pass --url <endpoint> or set LOAD_TEST_URL")?;
    let requests = positive_integer(values.remove("requests"), "requests", 100, 1_000_000)?;
    let concurrency = positive_integer(values.remove("concurrency"), "concurrency", 10, 100_000)?;
    let timeout_ms = positive_integer(values.remove("timeout"), "timeout", 10_000, 600_000)?;
    let method = values
        .remove("method")
        .unwrap_or_else(|| "GET".into())
        .to_ascii_uppercase()
        .parse::<Method>()?;
    let read_body = values
        .remove("read-body")
        .map(|value| parse_bool(&value, "read-body"))
        .transpose()?
        .unwrap_or_else(|| flags.contains_key("read-body"));
    let insecure = values
        .remove("insecure")
        .map(|value| parse_bool(&value, "insecure"))
        .transpose()?
        .unwrap_or_else(|| flags.contains_key("insecure"));

    let mut headers = HeaderMap::new();
    if let Some(raw) = values.remove("headers") {
        let parsed: Value = serde_json::from_str(&raw)?;
        let object = parsed
            .as_object()
            .ok_or("--headers must be a JSON object of string values")?;
        for (name, value) in object {
            let value = value
                .as_str()
                .ok_or("--headers values must be JSON strings")?;
            headers.insert(HeaderName::from_str(name)?, HeaderValue::from_str(value)?);
        }
    }
    let body = if let Some(raw) = values.remove("body") {
        let parsed: Value = serde_json::from_str(&raw)?;
        if !headers.contains_key(reqwest::header::CONTENT_TYPE) {
            headers.insert(
                reqwest::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        Some(serde_json::to_string(&parsed)?)
    } else {
        None
    };
    if let Some(key) = values.keys().next() {
        return Err(format!("unknown or unused option: --{key}").into());
    }

    Ok(Options {
        url,
        method,
        requests,
        concurrency,
        timeout: Duration::from_millis(timeout_ms as u64),
        read_body,
        headers,
        body,
        insecure,
    })
}

fn positive_integer(
    value: Option<String>,
    name: &str,
    default: usize,
    max: usize,
) -> Result<usize> {
    let Some(value) = value else {
        return Ok(default);
    };
    let parsed = value
        .parse::<usize>()
        .map_err(|_| format!("{name} must be a positive integer"))?;
    if parsed == 0 || parsed > max {
        return Err(format!("{name} must be between 1 and {max}").into());
    }
    Ok(parsed)
}

fn parse_bool(value: &str, name: &str) -> Result<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "y" | "on" => Ok(true),
        "0" | "false" | "no" | "n" | "off" => Ok(false),
        _ => Err(format!("{name} must be a boolean (true/false)").into()),
    }
}

fn percentile(sorted: &[Duration], percent: usize) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let rank = percent.saturating_mul(sorted.len()).div_ceil(100).max(1);
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn print_summary(options: &Options, outcomes: &[Outcome], total_elapsed: Duration) {
    let success = outcomes
        .iter()
        .filter(|outcome| {
            outcome
                .status
                .is_some_and(|status| (200..300).contains(&status))
                && outcome.error.is_none()
        })
        .count();
    let timeout = outcomes
        .iter()
        .filter(|outcome| outcome.error.as_deref() == Some("TIMEOUT"))
        .count();
    let average = outcomes
        .iter()
        .map(|outcome| outcome.elapsed.as_secs_f64())
        .sum::<f64>()
        / outcomes.len().max(1) as f64;
    let mut statuses = BTreeMap::<String, usize>::new();
    let mut errors = BTreeMap::<String, usize>::new();
    for outcome in outcomes {
        *statuses
            .entry(
                outcome
                    .status
                    .map_or_else(|| "ERROR".into(), |code| code.to_string()),
            )
            .or_default() += 1;
        if let Some(error) = &outcome.error {
            *errors.entry(error.clone()).or_default() += 1;
        }
    }
    let durations = outcomes
        .iter()
        .map(|outcome| outcome.elapsed)
        .collect::<Vec<_>>();
    let seconds = total_elapsed.as_secs_f64();
    println!("\n=== Load Test Summary ===");
    println!("URL:           {}", options.url);
    println!("Method:        {}", options.method);
    println!("Read body:     {}", options.read_body);
    println!("Insecure TLS:  {}", options.insecure);
    println!("Requests:      {}", outcomes.len());
    println!(
        "Concurrency:   {}",
        options.concurrency.min(options.requests)
    );
    println!(
        "Total time:    {:.2} ms",
        total_elapsed.as_secs_f64() * 1000.0
    );
    println!(
        "Throughput:    {:.2} req/s",
        outcomes.len() as f64 / seconds.max(0.001)
    );
    println!("Success:       {success}");
    println!("Failed:        {}", outcomes.len() - success);
    println!("Timeouts:      {timeout}");
    println!("Latency avg:   {:.2} ms", average * 1000.0);
    println!(
        "Latency p50:   {:.2} ms",
        percentile(&durations, 50).as_secs_f64() * 1000.0
    );
    println!(
        "Latency p95:   {:.2} ms",
        percentile(&durations, 95).as_secs_f64() * 1000.0
    );
    println!(
        "Latency p99:   {:.2} ms",
        percentile(&durations, 99).as_secs_f64() * 1000.0
    );
    println!("Status counts: {statuses:?}");
    if !errors.is_empty() {
        println!("Error counts: {errors:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_bool, parse_options, percentile};
    use std::time::Duration;

    #[test]
    fn parses_boolean_aliases_and_rejects_invalid_values() {
        assert!(parse_bool("YES", "flag").unwrap());
        assert!(!parse_bool("off", "flag").unwrap());
        assert!(parse_bool("maybe", "flag").is_err());
    }

    #[test]
    fn validates_options_and_requires_a_target_url() {
        assert!(parse_options(vec![]).is_err());
        let options =
            parse_options(vec!["--url".into(), "http://localhost/health".into()]).unwrap();
        assert_eq!(options.requests, 100);
        assert_eq!(options.concurrency, 10);
        assert!(options.body.is_none());
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        let durations = [1, 2, 3, 4].map(Duration::from_millis);
        assert_eq!(percentile(&durations, 50), Duration::from_millis(2));
        assert_eq!(percentile(&durations, 95), Duration::from_millis(4));
    }
}

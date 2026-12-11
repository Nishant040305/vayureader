use axum::{
    Router,
    extract::{Query, State},
    http::StatusCode,
    response::Html,
    routing::get,
};
use chrono::Local;
use serde::Deserialize;
use std::{env, net::SocketAddr, sync::Arc};
use tokio::sync::Mutex;

const MAX_MESSAGES: usize = 500;

#[derive(Clone, Default)]
struct SimulatorState(Arc<Mutex<Vec<SmsMessage>>>);

#[derive(Clone)]
struct SmsMessage {
    id: u64,
    from: String,
    to: String,
    text: String,
    timestamp: String,
}

#[derive(Deserialize)]
struct IncomingSms {
    from: Option<String>,
    to: Option<String>,
    text: Option<String>,
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    dotenvy::dotenv().ok();
    let host = env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into());
    let port = env::var("PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(8_000);
    let address: SocketAddr = format!("{host}:{port}").parse().map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid HOST/PORT: {error}"),
        )
    })?;

    let app = Router::new()
        .route("/", get(show_messages))
        .route("/smsc/sends", get(receive_sms))
        .with_state(SimulatorState::default());
    let listener = tokio::net::TcpListener::bind(address).await?;
    println!("SMS simulator UI: http://{address}/");
    println!("SMS gateway:      http://{address}/smsc/sends");
    axum::serve(listener, app).await
}

async fn receive_sms(
    State(state): State<SimulatorState>,
    Query(query): Query<IncomingSms>,
) -> (StatusCode, &'static str) {
    let (Some(to), Some(text)) = (
        query.to.filter(|value| !value.trim().is_empty()),
        query.text,
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            "Missing \"to\" or \"text\" parameters",
        );
    };
    let message = SmsMessage {
        id: now_millis(),
        from: query.from.unwrap_or_else(|| "Unknown".into()),
        to,
        text,
        timestamp: Local::now().format("%H:%M:%S").to_string(),
    };
    tracing_print(&message);
    let mut messages = state.0.lock().await;
    messages.insert(0, message);
    messages.truncate(MAX_MESSAGES);
    (StatusCode::OK, "OK: Message accepted for delivery")
}

async fn show_messages(State(state): State<SimulatorState>) -> Html<String> {
    let messages = state.0.lock().await.clone();
    let mut cards = String::new();
    for message in &messages {
        cards.push_str(&format!(
            "<article class=\"message-card\"><div class=\"meta\"><span>From: <b>{}</b> | To: <b class=\"phone\">{}</b></span><span>{}</span></div><div class=\"text\">{}</div></article>",
            escape_html(&message.from),
            escape_html(&message.to),
            escape_html(&message.timestamp),
            highlight_otp(&message.text),
        ));
    }
    if cards.is_empty() {
        cards.push_str("<p class=\"empty\">No messages received yet. Try requesting an OTP.</p>");
    }
    Html(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"refresh\" content=\"3\"><title>VayuReader SMS Simulator</title><style>body{{font:16px system-ui;background:#f0f2f5;color:#333;margin:0;padding:20px}}main{{max-width:800px;margin:auto;background:white;padding:20px;border-radius:12px}}h1{{color:#1a73e8;border-bottom:2px solid #e8eaed;padding-bottom:15px}}.message-card{{border:1px solid #e8eaed;border-radius:8px;padding:15px;margin-bottom:15px}}.meta{{font-size:12px;color:#70757a;margin-bottom:8px;display:flex;justify-content:space-between}}.phone{{color:#1e8e3e}}.text{{font-size:18px;background:#f8f9fa;padding:10px;border-left:4px solid #1a73e8;overflow-wrap:anywhere}}.empty{{text-align:center;color:#70757a;padding:40px}}.otp{{color:#d93025;font-weight:bold;font-family:monospace;font-size:20px}}</style></head><body><main><h1>VayuReader SMS Simulator</h1><p>Captured messages: {}</p>{}</main></body></html>",
        messages.len(),
        cards
    ))
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn tracing_print(message: &SmsMessage) {
    println!(
        "[SMS #{}] To: {} | Text: {}",
        message.id, message.to, message.text
    );
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn highlight_otp(value: &str) -> String {
    let bytes = value.as_bytes();
    let otp_start = bytes
        .windows(6)
        .position(|window| window.iter().all(u8::is_ascii_digit));
    let Some(start) = otp_start else {
        return escape_html(value);
    };
    let end = start + 6;
    format!(
        "{}<span class=\"otp\">{}</span>{}",
        escape_html(&value[..start]),
        &value[start..end],
        escape_html(&value[end..]),
    )
}

#[cfg(test)]
mod tests {
    use super::{escape_html, highlight_otp};

    #[test]
    fn simulator_escapes_untrusted_sms_markup() {
        assert_eq!(
            escape_html("<script>\"&'"),
            "&lt;script&gt;&quot;&amp;&#39;"
        );
        assert_eq!(
            highlight_otp("OTP <script>123456</script>"),
            "OTP &lt;script&gt;<span class=\"otp\">123456</span>&lt;/script&gt;"
        );
    }

    #[test]
    fn only_highlights_six_consecutive_digits() {
        assert_eq!(highlight_otp("code 12345"), "code 12345");
        assert_eq!(
            highlight_otp("code 123456, again 654321"),
            "code <span class=\"otp\">123456</span>, again 654321"
        );
    }
}

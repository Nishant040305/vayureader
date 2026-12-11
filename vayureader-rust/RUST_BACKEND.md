# Rust backend preview

The Rust API is an opt-in migration preview, **not a parity-complete production
replacement or approved production cutover**. Health, search, and additional
route implementations are present, but feature presence is not evidence of
behavioral, authorization, or security parity. Node remains the production API;
Rust is wired only into the separate local, loopback-only HTTPS preview proxy;
the production Nginx/Node deployment is unchanged. Follow
[`docs/RUST_MIGRATION.md`](docs/RUST_MIGRATION.md) for the required gates.

## Run locally

```sh
export POSTGRES_URI='postgresql://vayureader:vayureader@localhost:5432/vayureader'
export REDIS_URL='redis://127.0.0.1:6379'
export JWT_SECRET='replace-with-a-random-secret-of-at-least-32-bytes'
export PORT=3001
cargo run
```

PostgreSQL and Redis must be reachable. Rust uses BullMQ's native Rust
implementation against the same Redis BullMQ queues. Install `qpdf` and `pdftoppm`
(provided by `poppler-utils` on Debian) locally if exercising Rust PDF
sanitization or thumbnail operations. The Rust runtime itself is one
multi-threaded Tokio process: `RUST_WORKER_THREADS` controls its worker count;
the default is detected CPU parallelism clamped to 2–32. It does not fork a
cluster of API processes.

Or start the opt-in local HTTPS preview from this directory. Generate a
localhost-only self-signed certificate first; the profile then starts the Rust
API, dashboard, Nginx, and PostgreSQL/Redis dependencies, but not the Node API:

```sh
./scripts/generate-dev-certs.sh
docker compose --profile rust-preview up --build nginx
curl -k https://localhost/health
curl -k 'https://localhost/api/dictionary/search?search=reader'
```

HTTP on `http://localhost` redirects to HTTPS. The Rust API has no
published host port in this Compose setup; Nginx is its sole browser-facing
entry point. `-k` is required for curl only because this development certificate
is self-signed. Replace it with a trusted certificate and production-grade proxy
configuration before any real deployment.

Apply the PostgreSQL and ClickHouse schemas with `cargo run --bin migrate` (or
`npm run db:migrate` from this directory). Fresh Compose databases run the
initial schema and prefix-index migration during initialization.

### Configuration

| Variable | Behavior |
| --- | --- |
| `POSTGRES_URI` or `DATABASE_URL` | Required PostgreSQL connection string (`POSTGRES_URI` takes precedence). |
| `JWT_SECRET` | Required; at least 32 bytes. |
| `REDIS_URL` | Required reachable Redis service; defaults to `redis://127.0.0.1:6379`. Compose points it to `redis`. |
| `HOST`, `PORT` | Rust API bind address; defaults to `0.0.0.0:3000`. In preview Compose the API is internal to the Compose network and Nginx publishes loopback ports 80/443. |
| `RUST_WORKER_THREADS` | Tokio worker count; defaults to detected CPU parallelism. The configured value is clamped to 2–32. |
| `RUST_LOG` | Tracing filter; defaults to `info`. |
| Numeric/boolean settings | Invalid numeric values and unrecognized boolean values fail startup instead of silently falling back to defaults. |
| `PG_MAX_POOL_SIZE`, `PG_MIN_POOL_SIZE` | PostgreSQL pool max/min; default to 50/5, bounded to 5–100 and 1–max. |
| `CLICKHOUSE_URL`, `CLICKHOUSE_DATABASE`, `CLICKHOUSE_USER`, `CLICKHOUSE_PASSWORD` | ClickHouse audit store settings; defaults to local ClickHouse, `vayureader_logs`, and `default`. |
| `UPLOAD_DIR`, `MAX_UPLOAD_SIZE_MB` | Upload storage path (default `uploads`) and max upload size (default 100 MB, clamped to 1–512). |
| `NODE_ENV`, `ALLOWED_ORIGINS` | Mode (default `development`) and comma-separated CORS origins. Production requires explicit allowed origins for cross-origin access. |
| `TRUST_PROXY_HEADERS` | Trust the forwarded client IP header only when traffic is guaranteed to come through a trusted proxy. Defaults to `false`; the Rust preview Compose stack sets it for its private Nginx hop. |
| `SECURITY_BYPASS` | Development-only bypass for DPoP/E2EE. The Rust preview Compose stack forces it to `false`; rate limiting also rejects requests with `503` if Redis is unavailable rather than failing open. |
| `SECURITY_BYPASS`, `TESTING` | Development/test switches; never enable security bypass in production (it is rejected when `NODE_ENV=production`). |
| `RATE_LIMIT_WINDOW_MS`, `RATE_LIMIT_MAX_REQUESTS`, `OTP_RATE_LIMIT_MAX` | Rate-limit window and request ceilings. Defaults: 900000 ms, 500 requests, and 5 OTP requests. |
| `DPOP_ENABLED`, `DPOP_ALLOW_QUERY_PROOF`, `DPOP_PROOF_TTL_SECONDS`, `DPOP_MAX_IAT_SKEW_SECONDS` | DPoP proof enforcement and replay/time-window settings. |
| `OTP_EXPIRY_MINUTES`, `OTP_MAX_ATTEMPTS`, `SKIP_OTP_SEND`, `OTP_GATEWAY_URL` | OTP lifetime/attempt settings and SMS behavior. Configure a real gateway before relying on OTP delivery. |
| `FILE_URL_SECRET`, `FILE_URL_TTL_SECONDS` | Optional signed-file URL configuration; the secret is used only when at least 32 bytes. |
| `JWT_EXPIRY_DAYS`, `JWT_LIFETIME_DAYS` | JWT expiry settings (defaults: 1 and 36500 days). |
| `QUEUE_MAX_ATTEMPTS`, `QUEUE_RETRY_DELAY_MS`, `BULLMQ_WORKER_CONCURRENCY` | Native BullMQ retry/backoff and worker concurrency. Failed jobs are retained for inspection; completed and failed histories are bounded. |

PDF uploads enqueue first-page thumbnail rendering after the PDF row is saved.
If Redis enqueueing is unavailable, the upload path attempts the previous inline
render as a fallback. Audit, user-audit, and PDF-view jobs use the existing
BullMQ queue names and retain bounded retry/history settings.

The Rust PDF scanner always enforces its strict active-content policy; there is
no environment setting that relaxes it. `PDF_SECURITY_MODE` in the example env
file is a legacy Node setting and is ignored by Rust.

Preview Compose binds the Nginx entry point to host loopback on ports 80/443
and proxies HTTPS to the internal Rust API. This limits accidental exposure; it
does not make the API suitable for production. Do not route production traffic
to Rust until auth/DPoP/E2EE,
admin/recovery, PDF/file security, audit, SSE, rate-limit, and response-parity
work has passed the gates in [`docs/RUST_MIGRATION.md`](docs/RUST_MIGRATION.md).

## Checks

```sh
cargo fmt --check
cargo test
cargo clippy -- -D warnings
```

# VayuReader backend

This workspace contains the Rust backend and Rust administration/maintenance
tools. **The Rust API is not feature/security-parity complete and is not ready
for a production cutover.** The Node source has been removed from this
repository, while the production Compose file still references the existing
prebuilt Node image. See
[`docs/RUST_MIGRATION.md`](docs/RUST_MIGRATION.md) for scope and cutover gates.

The Rust service is a separate Axum/Tokio process. Some health, search, and other
route implementations exist, but a route being present does not mean its contract
or security behavior has passed parity testing. The local Rust API is opt-in
through the `rust-preview` profile and binds only to loopback.

## Safe Rust preview with Compose

1. Copy `.env.example` to `.env`. Set a unique `JWT_SECRET` of at least 32 bytes
   and a non-default `POSTGRES_PASSWORD`; do not use example credentials outside
   a disposable local environment. Keep `SECURITY_BYPASS=false`.
2. Generate a self-signed certificate for local `localhost` testing:

   ```sh
   ./scripts/generate-dev-certs.sh
   ```

   The private key and certificate are ignored by Git. Browsers will show a
   warning until you explicitly trust the development certificate.
3. Start the Rust preview, Nginx HTTPS proxy, dashboard, and dependencies:

   ```sh
   docker compose --profile rust-preview up --build nginx
   ```

   This does not start the Node API. BullMQ producers and workers run natively
   inside the Rust API process; Nginx publishes HTTP and HTTPS on loopback ports
   80 and 443.
   Use only a disposable/local database and Redis: the incomplete preview has
   write-capable routes and the Compose Redis service is intended for local
   development, not production data or credentials.
4. Check it locally:

   ```sh
   curl -k https://localhost/health
   curl -k https://localhost/ready
   curl -k 'https://localhost/api/dictionary/search?search=reader'
   ```

   `-k` is needed only because this local certificate is self-signed. For a
   trusted local certificate, use a tool such as `mkcert`. Do not use the
   development certificate or this preview proxy as a production TLS setup.

`/health` is a process check; `/ready` also checks PostgreSQL. Compose waits for
PostgreSQL and Redis before starting the API. Fresh database volumes run the
initial schema and search-index SQL at initialization. Existing volumes do not
rerun Docker initialization scripts; apply required migrations through the
project's migration process before testing against them.

Stop the preview with `docker compose --profile rust-preview down`. This does
not delete database volumes. Do not add the preview to a public ingress or
production traffic until every applicable gate in the migration plan passes.

## Dependencies and runtime

- **PostgreSQL** is required for the current schema, API data, and readiness.
- **Redis** is also required at startup; Rust uses it for transient coordination
  such as OTP/session/DPoP state and for native BullMQ queues/workers. Rust uses
  the BullMQ Rust implementation, interoperable with Node BullMQ on the same
  queue names and Redis prefix (BullMQ v5 wire format).
- The Rust container includes **qpdf** and **pdftoppm** (from Debian's
  `poppler-utils`) for PDF sanitization and thumbnail operations. They are
  operating-system executables, not Cargo dependencies.
- **Tokio multithreading:** the API runs as one process with a multi-thread
  async runtime. `RUST_WORKER_THREADS` overrides the runtime worker count; the
  default uses detected parallelism, and both values are clamped to 2–32
  threads. This is not Node-style process clustering. Blocking PDF work is
  offloaded and concurrency limited separately.
- **Configuration:** `JWT_SECRET` (minimum 32 bytes) and `POSTGRES_URI` (or
  `DATABASE_URL`) are required. `REDIS_URL` defaults to localhost for local
  development; in Compose it must resolve to `redis`. `PORT` defaults to 3000,
  `HOST` to `0.0.0.0`, and `RUST_LOG` controls tracing output (default `info`).
  Other supported settings include `PG_MAX_POOL_SIZE`, `UPLOAD_DIR`,
  `MAX_UPLOAD_SIZE_MB`, `ALLOWED_ORIGINS`, `NODE_ENV`, OTP settings, and the
  security/DPoP settings documented in [`RUST_BACKEND.md`](RUST_BACKEND.md).

## Run Rust locally

Provide reachable PostgreSQL and Redis services, then set the required values:

```sh
export POSTGRES_URI='postgresql://vayureader:password@127.0.0.1:5432/vayureader'
export REDIS_URL='redis://127.0.0.1:6379'
export JWT_SECRET='replace-with-a-random-secret-of-at-least-32-bytes'
export PORT=3001
cargo run
```

Install `qpdf` and `pdftoppm` on the host too if exercising PDF operations.
Useful checks:

```sh
cargo fmt --check
cargo test
cargo clippy -- -D warnings
```

## Rust administration and maintenance

```sh
npm run admin -- --help
npm run account:maintenance -- --help
npm run db:migrate
npm run db:optimize
npm run logs:clean -- --days 90 --dry-run
npm run cache:clear -- --confirm
```

These `npm run` entries are convenience wrappers for Cargo binaries; the Rust
backend has no Node runtime dependencies. See [`docs/SCRIPTS.md`](docs/SCRIPTS.md)
for all available tools.

## Existing Node service

The `docker-compose.prod.yml` file retains the prebuilt Node image deployment
for compatibility; do not treat it as a Rust deployment. Node backend source
is no longer present in this repository. `.env.example` also contains
legacy Node-only variables; use the Rust configuration table rather than
assuming every example variable affects the Rust process. Some copied reference
docs describe the former Node implementation; `RUST_BACKEND.md` and
`docs/RUST_MIGRATION.md` describe the current Rust architecture.

## License

PRIVATE - IAF

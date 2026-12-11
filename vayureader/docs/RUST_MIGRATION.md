# Rust backend migration

## Goal

Replace the Express backend with a Rust HTTP service while preserving the existing `/health` and `/api/*` contracts, authorization boundaries, cookies, upload/download behavior, and real-time event semantics. This is a staged migration: do not route production traffic to a Rust implementation of a feature until its compatibility and security tests pass.

**Current status:** the Rust API is not feature/security-parity complete and is
not approved for production cutover. The Node source has been removed from this
repository; the production Compose file continues to reference the existing
prebuilt Node image. Some Rust routes are implemented, but route presence alone
does not establish parity. The local Compose stack remains an opt-in,
loopback-only Rust preview.

## Preview runtime and dependencies

- PostgreSQL and Redis are both required by the Rust process at startup.
  PostgreSQL provides the existing application data; Redis supports transient
  state such as OTP/session/DPoP coordination.
- The Rust runtime is a single Tokio multi-threaded process, not a process
  cluster. `RUST_WORKER_THREADS` sets the async runtime worker count. Its default
  is detected CPU parallelism clamped to 2–32. Blocking PDF operations are
  offloaded and separately concurrency-limited.
- Rust PDF sanitization and thumbnail operations invoke the external `qpdf` and
  `pdftoppm` executables. The Rust image installs `qpdf` and Debian
  `poppler-utils`; local developers need equivalent host packages to exercise
  those operations. These are runtime OS dependencies, not Cargo crates.
- `JWT_SECRET` (at least 32 bytes) and `POSTGRES_URI` (or `DATABASE_URL`) are
  required. `REDIS_URL` defaults to `redis://127.0.0.1:6379` for local use and
  must point to the Compose `redis` service in containers. `PORT` defaults to
  3000, `HOST` to `0.0.0.0`, and `RUST_LOG` controls tracing verbosity (default
  `info`). Other relevant settings include `PG_MAX_POOL_SIZE`, `UPLOAD_DIR`,
  `MAX_UPLOAD_SIZE_MB`, `ALLOWED_ORIGINS`, `NODE_ENV`, `OTP_GATEWAY_URL`,
  `SKIP_OTP_SEND`, and the DPoP/security settings. `SECURITY_BYPASS=true` is
  forbidden when `NODE_ENV=production`.

For the local TLS setup, loopback binding, and health/readiness checks, see
[`../RUST_BACKEND.md`](../RUST_BACKEND.md). The `rust-preview` profile starts the
Rust API, dashboard, and a dedicated Nginx TLS reverse proxy plus its required
database dependencies; it does not start the Node API. `docker-compose.prod.yml`
deliberately remains the Node deployment. The preview uses a self-signed local
certificate and must not be exposed publicly or used for production traffic.
Use only local or disposable PostgreSQL/Redis data while evaluating it: some
incomplete Rust routes can write data.

## Backend layer inventory

- **Rewritten:** the HTTP server/router, route handlers, API middleware, runtime
  configuration, typed domain models, PostgreSQL/ClickHouse repositories,
  authentication/security/media/cache/search/event services, Rust job handlers,
  Rust admin CLI, and the database/load-test/SMS/maintenance tools
  that have Rust equivalents. Feature routes and services use repositories for
  persistence; direct SQL is isolated to repository implementations and
  dependency health checks.
- **Production boundary:** no Node backend implementation is copied into this
  Rust source tree. `docker-compose.prod.yml` still references the prebuilt Node
  image; this source tree does not contain Node backend code. The production
  image deployment remains separate from the Rust preview.
  `scripts/test-pdf-upload.sh` is retained as a shell smoke test, not as backend
  implementation.
- **Proxy/security details:** the local Nginx proxy overwrites forwarded client
  IPs and logs request paths without query strings (DPoP and signed URLs may
  carry short-lived secrets). Rust rate limiting trusts proxy headers only when
  explicitly configured and fails closed if Redis is unavailable. Authenticated
  routes validate DPoP against Axum's original URI, including nested route
  prefixes.
- **Queue compatibility:** the Rust preview uses the Rust-native `bullmq-rs`
  client, which implements BullMQ v5's Redis structures and Lua protocol. Rust
  producers and workers use the existing admin-audit, user-audit, and PDF-view
  queue names plus a new PDF-thumbnail queue. They can interoperate with Node
  BullMQ when using the same Redis instance and default `bull` prefix. Confirm
  payload compatibility, ownership, concurrency, and rollback behavior before
  pointing any shared production queues at Rust. Failed jobs remain inspectable
  in BullMQ; completed jobs are retained 7 days and failed jobs 30 days.
  Processing is at-least-once,
  so exactly-once effects and idempotency under worker crashes still need
  explicit parity tests.
- **Thumbnail jobs:** PDF uploads now enqueue first-page rendering into the
  Rust-native BullMQ thumbnail queue after the document is committed. If
  enqueueing fails, upload attempts inline rendering as a fallback. A
  missing/deleted document is treated
  as a completed no-op by the worker.

The Rust API and Rust operational binaries read settings from `src/config.rs`.

## Selected design

- **HTTP:** Axum + Tokio; typed request/response structs, shared middleware, and async streaming for SSE and uploads.
- **Primary data:** PostgreSQL with SQLx and compile-checked queries where practical. Keep current tables and UUID identifiers during the transition to avoid a data migration.
- **Search:** PostgreSQL `pg_trgm` (see [Search](SEARCH.md)); no Elasticsearch service or independently synchronized index.
- **Short-lived coordination:** Redis remains for OTPs, rate limits, session revocation/replay protection, caching, and Pub/Sub until each use has an explicit replacement.
- **Audit analytics:** Keep ClickHouse initially; preserve current retention and audit event shapes.
- **Files:** Keep the current uploads volume and Nginx signed-file URL behavior. Rust must validate file signatures/content, size, paths, and PDF threat policy before replacing existing upload handlers.
- **Observability:** `tracing` structured logs, request IDs, and readiness checks for required dependencies.

## Migration order / parity checklist

1. Add a Rust application in parallel with Node, with independent health/readiness checks and a separately addressable local/staging port.
2. Port shared response/error formats, configuration validation, request limits, security headers/CORS, tracing, rate limits, and database lifecycle.
3. Port dictionary and abbreviation reads/writes, import/export, caching, and search. Verify existing response payloads and permission checks.
4. Port auth, OTP, admin 2FA, session/token-version revocation, recovery/security questions, DPoP and E2EE. Security parity is a hard cutover gate; never treat a decoded JWT as authenticated.
5. Port PDF lifecycle, sanitization/scanning, signed URLs, audit writes, and SSE. Exercise interrupted uploads and reconnect/replay behavior.
6. Port admin/user audit APIs and analytics; compare Node and Rust responses against the same seeded database.
7. Shadow/compare requests in staging, then route endpoint groups gradually. Keep rollback to the Node service until error rates, latency, and authorization behavior are acceptable.
8. Retire the externally built Node production image and any remaining Node-only deployment assets only after all endpoints and operational scripts are migrated and production rollback is no longer required.

## Data model extensibility

The current PDF API and `pdf_documents` table remain unchanged for parity. New media should be introduced as a separate, typed library-item/asset abstraction rather than treating every item as a PDF. A future item can reference one or more immutable storage assets and carry a `media_type` such as `pdf`, `audio`, or `video`, plus type-specific metadata (for audio: duration, codec, language, transcript/captions). Store bytes in object/file storage, not PostgreSQL; keep media metadata and ownership/visibility in PostgreSQL. Add audio upload/transcription/playback only as a separately scoped feature with validation, quotas, and access-control rules.

Avoid premature schema changes for voice while preserving this extension point in Rust domain types and future migrations.

## Cutover policy

The production Compose deployment still references the existing prebuilt Node API image; Node source is no longer included in this repository. Do not cut production traffic over to Rust until the parity checklist is complete. PostgreSQL trigram search replaces the former Elasticsearch dependency, keeping search close to the source data and avoiding a separately synchronized index.

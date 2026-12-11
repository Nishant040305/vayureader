# Rust backend migration

## Goal

Replace the Express backend with a Rust HTTP service while preserving the existing `/health` and `/api/*` contracts, authorization boundaries, cookies, upload/download behavior, and real-time event semantics. This is a staged migration: do not route production traffic to a Rust implementation of a feature until its compatibility and security tests pass.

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
8. Remove Node-only code and dependencies only after all endpoints and operational scripts are migrated and production rollback is no longer required.

## Data model extensibility

The current PDF API and `pdf_documents` table remain unchanged for parity. New media should be introduced as a separate, typed library-item/asset abstraction rather than treating every item as a PDF. A future item can reference one or more immutable storage assets and carry a `media_type` such as `pdf`, `audio`, or `video`, plus type-specific metadata (for audio: duration, codec, language, transcript/captions). Store bytes in object/file storage, not PostgreSQL; keep media metadata and ownership/visibility in PostgreSQL. Add audio upload/transcription/playback only as a separately scoped feature with validation, quotas, and access-control rules.

Avoid premature schema changes for voice while preserving this extension point in Rust domain types and future migrations.

## Cutover policy

The existing Node service remains the production API until the parity checklist is complete. The Elasticsearch dependency has been replaced independently by PostgreSQL trigram search because that change preserves the current API behavior and has a safe, directly testable fallback in the source database.

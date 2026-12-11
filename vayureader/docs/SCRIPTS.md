# Rust administration and maintenance tools

All backend operations in this workspace are Rust binaries. Run them from the
`vayureader` directory. Copy `.env.example` to `.env` and provide the
settings required by each operation.

| Command | Purpose |
| --- | --- |
| `cargo run --bin vayu-admin` | Interactive admin CLI with OTP login, user/admin management, audit viewing, and allowlisted maintenance. |
| `cargo run --bin account-maintenance -- <command>` | Bootstrap or maintain admins/users without the interactive CLI. See `--help`. |
| `cargo run --bin migrate` | Apply the PostgreSQL and ClickHouse schema migrations. |
| `cargo run --bin db-optimize` | Analyze/vacuum application tables and print table/index statistics. |
| `cargo run --bin cleanup-logs -- [--days N] [--dry-run]` | Count and optionally delete audit records older than the retention window. Live deletion has a cancellation delay. |
| `cargo run --bin clear-cache -- --confirm` | Flush Redis keys. Explicit confirmation is required. |
| `cargo run --bin load-test -- --url URL` | Run bounded concurrent HTTP requests and report status/latency statistics. |
| `cargo run --bin sms-simulator` | Start the local OTP SMS capture UI and gateway on port 8000 by default. |

Equivalent convenience commands are available via `npm run` in `package.json`;
Node is not a backend runtime dependency. `scripts/test-pdf-upload.sh` remains a
shell-based smoke test that targets a running API.

The production Compose file still references a prebuilt Node API image. Node
source and Node operational scripts are no longer included in this repository;
do not treat the local Rust preview as a production cutover.

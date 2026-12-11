# Backend & Admin Dashboard Startup Guide

## Start the local Rust preview

From the repository root:

```bash
cd vayureader
cp -n .env.example .env
./scripts/generate-dev-certs.sh
docker compose --profile rust-preview up -d --build
```

Edit `.env` first and set non-default local credentials. The preview starts the
Rust API, PostgreSQL, Redis, ClickHouse, the admin dashboard, and a loopback-only
Nginx TLS proxy. The preview is for local testing only; it is not a production
cutover.

### Check status and logs

```bash
docker compose --profile rust-preview ps
docker compose --profile rust-preview logs -f rust-api
```

### Stop the preview

```bash
docker compose --profile rust-preview down
```

This leaves database volumes intact.

| Service | URL |
|---|---|
| Rust API through Nginx | https://localhost |
| Admin dashboard | https://localhost |
| Health / readiness | https://localhost/health and https://localhost/ready |

The development TLS certificate is self-signed, so browsers will show a
warning. `docker-compose.prod.yml` still references the existing prebuilt Node
image; Node backend source is no longer included in this repository. See
`vayureader/docs/RUST_MIGRATION.md` before changing deployment routing.

## Start the mobile app (development)

```bash
cd VayuReader_Frontend
npm run android
```

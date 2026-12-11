#!/usr/bin/env sh
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
CERT_DIR="$ROOT/nginx/certs"
CERT="$CERT_DIR/server.crt"
KEY="$CERT_DIR/server.key"

if [ -e "$CERT" ] || [ -e "$KEY" ]; then
    echo "Refusing to overwrite an existing certificate or private key in $CERT_DIR" >&2
    exit 1
fi

command -v openssl >/dev/null 2>&1 || {
    echo "openssl is required to generate a local HTTPS certificate" >&2
    exit 1
}

mkdir -p "$CERT_DIR"
umask 077
openssl req -x509 -nodes -newkey rsa:2048 -sha256 -days 365 \
    -keyout "$KEY" \
    -out "$CERT" \
    -subj "/CN=localhost" \
    -addext "subjectAltName=DNS:localhost,IP:127.0.0.1"
chmod 600 "$KEY"
chmod 644 "$CERT"

printf 'Generated self-signed local HTTPS certificate:\n  %s\n  %s\n' "$CERT" "$KEY"
echo "Browsers will warn until you explicitly trust this development certificate. Do not use it in production."

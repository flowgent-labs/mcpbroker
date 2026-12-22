#!/bin/sh
set -eu

# Append an optional local CA to the system trust bundle.
if [ -n "${MCPBROKER_RUNTIME_TLS_CA_BASE64:-}" ]; then
  trust_bundle=$(mktemp /tmp/mcpbroker-ca.XXXXXX)
  cat /etc/ssl/certs/ca-certificates.crt > "$trust_bundle"
  printf '%s' "$MCPBROKER_RUNTIME_TLS_CA_BASE64" | base64 -d >> "$trust_bundle"
  export SSL_CERT_FILE="$trust_bundle"
fi

exec /usr/local/bin/mcp-broker "$@"

#!/bin/sh
set -eu

manifest=/tmp/broker-fixture-manifest.yaml

# Redirect the checked-in manifest to the isolated Compose services.
sed \
    -e 's|http://127.0.0.1:8080/|http://mcpbroker-relay-bridge:8080/|' \
    -e 's|https://iq.example.com|http://mock-business-customer-api-service:8080/iq|' \
    -e 's|https://nexus.example.com|http://mock-business-customer-api-service:8080/nexus|' \
    /fixtures/virtualmcpserver.yaml > "$manifest"
case "$MCPBROKER__BROKER__VIRTUAL_MCP_SERVER__NAME" in
    gcp-*)
        sed -i -e 's/command-exec/cloud-command/g' -e 's/YOUR_GCP_PROJECT/fixture/g' "$manifest"
        ;;
    sonarqube)
        sed -i \
            -e 's|https://sonarqube.example.com|http://mock-business-customer-api-service:8080|' \
            -e 's|https://idp.example.com/|http://keycloak:8080/realms/mcpbroker-e2e/|' \
            -e '/^        oidc:/,+1 s/enabled: false/enabled: true/' \
            -e '/^        env: SONARQUBE_TOKEN$/d' \
            -e 's/^\([[:space:]]*\)upstream: default$/&\n\1retry: fixture-sonar/' "$manifest"
        cat >> "$manifest" <<'EOF'
  middleware:
    retry:
      fixture-sonar:
        max_retries: 1
        max_elapsed_time: 5s
EOF
        ;;
    k8s-flink-diagnosis)
        # Only the fake kubectl and its isolated Relay policy can receive these calls.
        sed -i '/^    - name: k8s_flink_deployment_\(apply\|delete\)$/,+2 s/enabled: false/enabled: true/' "$manifest"
        ;;
esac
exec mcpbroker -c /fixtures/mcpbroker.yaml broker

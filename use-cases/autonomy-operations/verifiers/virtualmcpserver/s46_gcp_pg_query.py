from util.canonical_command_vms import CloudSqlVmsVerifier


class E2ES46GcpPgQueryVerifier(CloudSqlVmsVerifier):
    manifest_name = "gcp-pg-query"
    prompt = "Inspect the federated Cloud SQL PostgreSQL columns, then sample the latest five events."

from util.canonical_command_vms import CloudSqlVmsVerifier


class E2ES45GcpBqQueryVerifier(CloudSqlVmsVerifier):
    manifest_name = "gcp-bq-query"
    prompt = "Inspect BigQuery table metadata, then sample the latest five events."

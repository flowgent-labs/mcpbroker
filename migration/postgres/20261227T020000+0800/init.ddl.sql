-- PostgreSQL 18+ provides uuidv7(). Index all natural keys by their UTF-8 bytes.
CREATE FUNCTION mcpbroker_utf8(value VARCHAR) RETURNS BYTEA
    LANGUAGE SQL IMMUTABLE STRICT PARALLEL SAFE
    AS $$ SELECT convert_to(value, 'UTF8') $$;

CREATE TABLE vms_servers (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    name VARCHAR(63) NOT NULL CHECK (octet_length(name) <= 63),
    name_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(name)) STORED UNIQUE,
    source VARCHAR(8) NOT NULL DEFAULT 'online' CHECK (source IN ('local', 'online')),
    applied_manifest VARCHAR(10485760) CHECK (octet_length(applied_manifest) <= 10485760),
    management_owner VARCHAR(256),
    desired_manifest VARCHAR(10485760) CHECK (octet_length(desired_manifest) <= 10485760),
    desired_owner VARCHAR(256),
    desired_generation BIGINT CHECK (desired_generation >= 0),
    applied_generation BIGINT NOT NULL DEFAULT 0,
    attempted_generation BIGINT NOT NULL DEFAULT 0,
    suspended INTEGER NOT NULL DEFAULT 0 CHECK (suspended IN (0,1)),
    endpoint VARCHAR(8192),
    status VARCHAR(16) NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'imported', 'provisioning', 'ready', 'failed', 'deleting', 'delete_failed', 'deleted')),
    tags VARCHAR(65536) NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(tags::jsonb) = 'object'),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK ((desired_owner IS NULL) = (desired_generation IS NULL)),
    CHECK (desired_manifest IS NULL OR desired_owner IS NOT NULL),
    CHECK (applied_manifest IS NOT NULL OR management_owner IS NULL),
    CHECK (applied_manifest IS NOT NULL OR endpoint IS NULL)
);

CREATE TABLE vms_backends (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    server_id UUID NOT NULL REFERENCES vms_servers(id),
    name VARCHAR(128) NOT NULL CHECK (octet_length(name) <= 128),
    name_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(name)) STORED,
    kind VARCHAR(16) NOT NULL CHECK (kind IN ('api','relay','command','database')),
    endpoint VARCHAR(8192),
    transport VARCHAR(128),
    config VARCHAR(10485760) NOT NULL CHECK (octet_length(config) <= 10485760),
    status VARCHAR(16) NOT NULL DEFAULT 'active',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (server_id, name_key)
);

CREATE TABLE vms_native_tools (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    server_id UUID NOT NULL REFERENCES vms_servers(id),
    backend_name VARCHAR(128) NOT NULL,
    name VARCHAR(128) NOT NULL CHECK (octet_length(name) <= 128),
    name_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(name)) STORED,
    original_operation_id VARCHAR(8192),
    input_schema VARCHAR(10485760) NOT NULL CHECK (octet_length(input_schema) <= 10485760),
    http_mapping VARCHAR(10485760) NOT NULL CHECK (octet_length(http_mapping) <= 10485760),
    enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
    status VARCHAR(16) NOT NULL DEFAULT 'active',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (server_id, name_key)
);

CREATE TABLE vms_virtual_tools (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    server_id UUID NOT NULL REFERENCES vms_servers(id),
    name VARCHAR(128) NOT NULL CHECK (octet_length(name) <= 128),
    name_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(name)) STORED,
    namespace VARCHAR(128) NOT NULL DEFAULT '' CHECK (octet_length(namespace) <= 128),
    namespace_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(namespace)) STORED,
    description VARCHAR(65536),
    input_schema VARCHAR(10485760) NOT NULL CHECK (octet_length(input_schema) <= 10485760),
    pipeline VARCHAR(10485760) NOT NULL CHECK (octet_length(pipeline) <= 10485760),
    enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
    status VARCHAR(16) NOT NULL DEFAULT 'active',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (server_id, namespace_key, name_key)
);

CREATE TABLE dep_instances (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    server_id UUID NOT NULL REFERENCES vms_servers(id),
    deployer VARCHAR(9) NOT NULL CHECK (deployer IN ('host','docker','k8s_envoy')),
    deployer_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(deployer)) STORED,
    workload_name VARCHAR(128) NOT NULL CHECK (octet_length(workload_name) <= 128),
    workload_name_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(workload_name)) STORED,
    namespace VARCHAR(63),
    endpoint VARCHAR(8192),
    details VARCHAR(65536) NOT NULL DEFAULT '{}',
    status VARCHAR(16) NOT NULL CHECK (status IN ('provisioning','running','failed','stopping','stopped','deleted')),
    started_at TIMESTAMPTZ,
    ended_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (server_id, deployer_key, workload_name_key)
);

CREATE TABLE dep_events (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    instance_id UUID NOT NULL REFERENCES dep_instances(id),
    event_type VARCHAR(32) NOT NULL,
    message VARCHAR(65536),
    status VARCHAR(16) NOT NULL DEFAULT 'recorded',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE rly_transports (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    name VARCHAR(63) NOT NULL CHECK (octet_length(name) <= 63),
    name_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(name)) STORED UNIQUE,
    kind VARCHAR(16) NOT NULL CHECK (kind IN ('FILE','CONNECT')),
    config VARCHAR(10485760) NOT NULL CHECK (octet_length(config) <= 10485760),
    status VARCHAR(16) NOT NULL DEFAULT 'unknown',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE rly_nodes (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    transport_id UUID NOT NULL REFERENCES rly_transports(id),
    role VARCHAR(8) NOT NULL CHECK (role IN ('bridge','server')) CHECK (octet_length(role) <= 8),
    role_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(role)) STORED,
    node_id VARCHAR(63) NOT NULL CHECK (octet_length(node_id) <= 63),
    node_id_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(node_id)) STORED,
    endpoint VARCHAR(8192),
    last_heartbeat_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    expires_unix BIGINT NOT NULL,
    status VARCHAR(16) NOT NULL CHECK (status IN ('online','offline')),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (transport_id, role_key, node_id_key)
);

CREATE TABLE obs_events (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    rule_name VARCHAR(128) NOT NULL CHECK (octet_length(rule_name) <= 128),
    rule_name_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(rule_name)) STORED,
    resource_id VARCHAR(128) NOT NULL CHECK (octet_length(resource_id) <= 128),
    resource_id_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(resource_id)) STORED,
    severity VARCHAR(16) NOT NULL,
    message VARCHAR(65536) NOT NULL,
    triggered_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    resolved_at TIMESTAMPTZ,
    status VARCHAR(16) NOT NULL CHECK (status IN ('firing','resolved')),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE aud_events (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    actor VARCHAR(4096),
    action VARCHAR(64) NOT NULL,
    resource_type VARCHAR(32) NOT NULL,
    resource_id VARCHAR(128) NOT NULL CHECK (octet_length(resource_id) <= 128),
    resource_id_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(resource_id)) STORED,
    status VARCHAR(16) NOT NULL DEFAULT 'ok',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX idx_dep_events_instance_time ON dep_events(instance_id, created_at DESC);
CREATE INDEX idx_obs_events_time ON obs_events(triggered_at DESC);
CREATE UNIQUE INDEX idx_obs_events_open ON obs_events(rule_name_key, resource_id_key) WHERE status = 'firing';
CREATE INDEX idx_aud_events_resource_time ON aud_events(resource_id_key, created_at DESC);
CREATE INDEX idx_rly_nodes_heartbeat ON rly_nodes(expires_unix) WHERE status = 'online';

COMMENT ON COLUMN vms_servers.suspended IS 'Operator stopped the workload; reconciliation must not restart it automatically.';
COMMENT ON COLUMN vms_servers.applied_generation IS 'Last console revision successfully deployed.';
COMMENT ON TABLE vms_backends IS 'Inventory projected from the applied manifest, with credentials redacted.';
COMMENT ON TABLE dep_events IS 'Persisted workload transitions independent of the live deployment.';
COMMENT ON TABLE obs_events IS 'Internal alert lifecycle only; runtime telemetry stays in its observability backend.';

CREATE TABLE vms_secrets (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    name VARCHAR(63) NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 63),
    name_key BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(name)) STORED UNIQUE,
    status VARCHAR(16) NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'inactive')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE vms_secret_kv (
    id UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
        CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7),
    secret_id UUID NOT NULL REFERENCES vms_secrets(id) ON DELETE CASCADE,
    key VARCHAR(128) NOT NULL CHECK (octet_length(key) BETWEEN 1 AND 128),
    key_bytes BYTEA GENERATED ALWAYS AS (mcpbroker_utf8(key)) STORED,
    value_encrypted BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (secret_id, key_bytes)
);

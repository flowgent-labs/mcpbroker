-- SQLite stores UUIDv7 identifiers and natural index keys as BLOBs.
CREATE TABLE vms_servers (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    name VARCHAR(63) NOT NULL CHECK (octet_length(name) <= 63),
    name_key BLOB GENERATED ALWAYS AS (CAST(name AS BLOB)) STORED UNIQUE,
    source VARCHAR(8) NOT NULL DEFAULT 'online' CHECK (source IN ('local', 'online')) CHECK (length(source) <= 8),
    applied_manifest VARCHAR(10485760) CHECK (octet_length(applied_manifest) <= 10485760),
    management_owner VARCHAR(256) CHECK (length(management_owner) <= 256),
    desired_manifest VARCHAR(10485760) CHECK (octet_length(desired_manifest) <= 10485760),
    desired_owner VARCHAR(256) CHECK (length(desired_owner) <= 256),
    desired_generation BIGINT CHECK (desired_generation >= 0),
    applied_generation BIGINT NOT NULL DEFAULT 0,
    attempted_generation BIGINT NOT NULL DEFAULT 0,
    suspended INTEGER NOT NULL DEFAULT 0 CHECK (suspended IN (0,1)),
    endpoint VARCHAR(8192) CHECK (length(endpoint) <= 8192),
    status VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (length(status) <= 16)
        CHECK (status IN ('pending', 'imported', 'provisioning', 'ready', 'failed', 'deleting', 'delete_failed', 'deleted')),
    tags VARCHAR(65536) NOT NULL DEFAULT '{}' CHECK (json_valid(tags) AND json_type(tags) = 'object') CHECK (length(tags) <= 65536),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    CHECK ((desired_owner IS NULL) = (desired_generation IS NULL)),
    CHECK (desired_manifest IS NULL OR desired_owner IS NOT NULL),
    CHECK (applied_manifest IS NOT NULL OR management_owner IS NULL),
    CHECK (applied_manifest IS NOT NULL OR endpoint IS NULL)
);

CREATE TABLE vms_backends (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    server_id BLOB NOT NULL REFERENCES vms_servers(id),
    name VARCHAR(128) NOT NULL CHECK (octet_length(name) <= 128),
    name_key BLOB GENERATED ALWAYS AS (CAST(name AS BLOB)) STORED,
    kind VARCHAR(16) NOT NULL CHECK (kind IN ('api','relay','command','database')) CHECK (length(kind) <= 16),
    endpoint VARCHAR(8192) CHECK (length(endpoint) <= 8192),
    transport VARCHAR(128) CHECK (length(transport) <= 128),
    config VARCHAR(10485760) NOT NULL CHECK (octet_length(config) <= 10485760),
    status VARCHAR(16) NOT NULL DEFAULT 'active' CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    UNIQUE (server_id, name_key)
);

CREATE TABLE vms_native_tools (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    server_id BLOB NOT NULL REFERENCES vms_servers(id),
    backend_name VARCHAR(128) NOT NULL CHECK (length(backend_name) <= 128),
    name VARCHAR(128) NOT NULL CHECK (octet_length(name) <= 128),
    name_key BLOB GENERATED ALWAYS AS (CAST(name AS BLOB)) STORED,
    original_operation_id VARCHAR(8192) CHECK (length(original_operation_id) <= 8192),
    input_schema VARCHAR(10485760) NOT NULL CHECK (octet_length(input_schema) <= 10485760),
    http_mapping VARCHAR(10485760) NOT NULL CHECK (octet_length(http_mapping) <= 10485760),
    enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
    status VARCHAR(16) NOT NULL DEFAULT 'active' CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    UNIQUE (server_id, name_key)
);

CREATE TABLE vms_virtual_tools (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    server_id BLOB NOT NULL REFERENCES vms_servers(id),
    name VARCHAR(128) NOT NULL CHECK (octet_length(name) <= 128),
    name_key BLOB GENERATED ALWAYS AS (CAST(name AS BLOB)) STORED,
    namespace VARCHAR(128) NOT NULL DEFAULT '' CHECK (octet_length(namespace) <= 128),
    namespace_key BLOB GENERATED ALWAYS AS (CAST(namespace AS BLOB)) STORED,
    description VARCHAR(65536) CHECK (length(description) <= 65536),
    input_schema VARCHAR(10485760) NOT NULL CHECK (octet_length(input_schema) <= 10485760),
    pipeline VARCHAR(10485760) NOT NULL CHECK (octet_length(pipeline) <= 10485760),
    enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
    status VARCHAR(16) NOT NULL DEFAULT 'active' CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    UNIQUE (server_id, namespace_key, name_key)
);

CREATE TABLE dep_instances (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    server_id BLOB NOT NULL REFERENCES vms_servers(id),
    deployer VARCHAR(9) NOT NULL CHECK (deployer IN ('host','docker','k8s_envoy')),
    deployer_key BLOB GENERATED ALWAYS AS (CAST(deployer AS BLOB)) STORED,
    workload_name VARCHAR(128) NOT NULL CHECK (octet_length(workload_name) <= 128),
    workload_name_key BLOB GENERATED ALWAYS AS (CAST(workload_name AS BLOB)) STORED,
    namespace VARCHAR(63) CHECK (length(namespace) <= 63),
    endpoint VARCHAR(8192) CHECK (length(endpoint) <= 8192),
    details VARCHAR(65536) NOT NULL DEFAULT '{}' CHECK (length(details) <= 65536),
    status VARCHAR(16) NOT NULL CHECK (status IN ('provisioning','running','failed','stopping','stopped','deleted')) CHECK (length(status) <= 16),
    started_at VARCHAR(32) CHECK (length(started_at) <= 32),
    ended_at VARCHAR(32) CHECK (length(ended_at) <= 32),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    UNIQUE (server_id, deployer_key, workload_name_key)
);

CREATE TABLE dep_events (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    instance_id BLOB NOT NULL REFERENCES dep_instances(id),
    event_type VARCHAR(32) NOT NULL CHECK (length(event_type) <= 32),
    message VARCHAR(65536) CHECK (length(message) <= 65536),
    status VARCHAR(16) NOT NULL DEFAULT 'recorded' CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    created_at_unix INTEGER GENERATED ALWAYS AS (unixepoch(created_at)) STORED NOT NULL
);

CREATE TABLE rly_transports (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    name VARCHAR(63) NOT NULL CHECK (octet_length(name) <= 63),
    name_key BLOB GENERATED ALWAYS AS (CAST(name AS BLOB)) STORED UNIQUE,
    kind VARCHAR(16) NOT NULL CHECK (kind IN ('FILE','CONNECT')) CHECK (length(kind) <= 16),
    config VARCHAR(10485760) NOT NULL CHECK (octet_length(config) <= 10485760),
    status VARCHAR(16) NOT NULL DEFAULT 'unknown' CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32)
);

CREATE TABLE rly_nodes (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    transport_id BLOB NOT NULL REFERENCES rly_transports(id),
    role VARCHAR(8) NOT NULL CHECK (role IN ('bridge','server')) CHECK (octet_length(role) <= 8),
    role_key BLOB GENERATED ALWAYS AS (CAST(role AS BLOB)) STORED,
    node_id VARCHAR(63) NOT NULL CHECK (octet_length(node_id) <= 63),
    node_id_key BLOB GENERATED ALWAYS AS (CAST(node_id AS BLOB)) STORED,
    endpoint VARCHAR(8192) CHECK (length(endpoint) <= 8192),
    last_heartbeat_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(last_heartbeat_at) <= 32),
    expires_unix BIGINT NOT NULL,
    status VARCHAR(16) NOT NULL CHECK (status IN ('online','offline')) CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    UNIQUE (transport_id, role_key, node_id_key)
);

CREATE TABLE obs_events (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    rule_name VARCHAR(128) NOT NULL CHECK (octet_length(rule_name) <= 128),
    rule_name_key BLOB GENERATED ALWAYS AS (CAST(rule_name AS BLOB)) STORED,
    resource_id VARCHAR(128) NOT NULL CHECK (octet_length(resource_id) <= 128),
    resource_id_key BLOB GENERATED ALWAYS AS (CAST(resource_id AS BLOB)) STORED,
    severity VARCHAR(16) NOT NULL CHECK (length(severity) <= 16),
    message VARCHAR(65536) NOT NULL CHECK (length(message) <= 65536),
    triggered_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(triggered_at) <= 32),
    resolved_at VARCHAR(32) CHECK (length(resolved_at) <= 32),
    status VARCHAR(16) NOT NULL CHECK (status IN ('firing','resolved')) CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    triggered_at_unix INTEGER GENERATED ALWAYS AS (unixepoch(triggered_at)) STORED NOT NULL
);

CREATE TABLE aud_events (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    actor VARCHAR(4096) CHECK (length(actor) <= 4096),
    action VARCHAR(64) NOT NULL CHECK (length(action) <= 64),
    resource_type VARCHAR(32) NOT NULL CHECK (length(resource_type) <= 32),
    resource_id VARCHAR(128) NOT NULL CHECK (octet_length(resource_id) <= 128),
    resource_id_key BLOB GENERATED ALWAYS AS (CAST(resource_id AS BLOB)) STORED,
    status VARCHAR(16) NOT NULL DEFAULT 'ok' CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    created_at_unix INTEGER GENERATED ALWAYS AS (unixepoch(created_at)) STORED NOT NULL
);

CREATE INDEX idx_dep_events_instance_time ON dep_events(instance_id, created_at_unix DESC);
CREATE INDEX idx_obs_events_time ON obs_events(triggered_at_unix DESC);
CREATE UNIQUE INDEX idx_obs_events_open ON obs_events(rule_name_key, resource_id_key) WHERE status = 'firing';
CREATE INDEX idx_aud_events_resource_time ON aud_events(resource_id_key, created_at_unix DESC);
CREATE INDEX idx_rly_nodes_heartbeat ON rly_nodes(expires_unix) WHERE status = 'online';

CREATE TABLE vms_secrets (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    name VARCHAR(63) NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 63),
    name_key BLOB GENERATED ALWAYS AS (CAST(name AS BLOB)) STORED UNIQUE,
    status VARCHAR(16) NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'inactive')),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32)
);

CREATE TABLE vms_secret_kv (
    id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
        printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
        || '7' || substr(hex(randomblob(2)), 2)
        || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
    )) CHECK (
        typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
        AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
    ),
    secret_id BLOB NOT NULL REFERENCES vms_secrets(id) ON DELETE CASCADE,
    key VARCHAR(128) NOT NULL CHECK (octet_length(key) BETWEEN 1 AND 128),
    key_bytes BLOB GENERATED ALWAYS AS (CAST(key AS BLOB)) STORED,
    value_encrypted BLOB NOT NULL,
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    UNIQUE (secret_id, key_bytes)
);

ALTER TABLE vms_backends RENAME TO vms_backends_previous;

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
    kind VARCHAR(16) NOT NULL CHECK (kind IN ('api','database','relay','command')) CHECK (length(kind) <= 16),
    endpoint VARCHAR(8192) CHECK (length(endpoint) <= 8192),
    transport VARCHAR(128) CHECK (length(transport) <= 128),
    config VARCHAR(10485760) NOT NULL CHECK (octet_length(config) <= 10485760),
    status VARCHAR(16) NOT NULL DEFAULT 'active' CHECK (length(status) <= 16),
    updated_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(updated_at) <= 32),
    created_at VARCHAR(32) NOT NULL DEFAULT CURRENT_TIMESTAMP CHECK (length(created_at) <= 32),
    UNIQUE (server_id, name_key)
);

INSERT INTO vms_backends (id, server_id, name, kind, endpoint, transport, config, status, updated_at, created_at)
SELECT id, server_id, name, CASE WHEN kind = 'upstream' THEN 'api' ELSE kind END, endpoint, transport,
       CASE WHEN kind = 'upstream' THEN json_set(config, '$.kind', 'api') ELSE config END,
       status, updated_at, created_at
FROM vms_backends_previous;
DROP TABLE vms_backends_previous;

CREATE TABLE virtual_mcp_servers (
    id TEXT NOT NULL PRIMARY KEY CHECK (
        length(id) = 36 AND length(replace(id, '-', '')) = 32
        AND substr(id, 9, 1) = '-' AND substr(id, 14, 1) = '-'
        AND substr(id, 19, 1) = '-' AND substr(id, 24, 1) = '-'
        AND substr(id, 15, 1) = '7' AND substr(id, 20, 1) IN ('8', '9', 'a', 'b')
        AND id NOT GLOB '*[^0-9a-f-]*'
    ),
    name TEXT NOT NULL UNIQUE,
    source TEXT NOT NULL DEFAULT 'online' CHECK (source IN ('local', 'online')),
    applied_manifest TEXT,
    management_owner TEXT,
    desired_manifest TEXT,
    desired_owner TEXT,
    desired_generation BIGINT CHECK (desired_generation >= 0),
    endpoint TEXT,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'imported', 'provisioning', 'ready', 'failed', 'deleting', 'delete_failed', 'deleted')),
    tags TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(tags) AND json_type(tags) = 'object'),
    updated_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    CHECK ((desired_owner IS NULL) = (desired_generation IS NULL)),
    CHECK (desired_manifest IS NULL OR desired_owner IS NOT NULL),
    CHECK (applied_manifest IS NOT NULL OR management_owner IS NULL),
    CHECK (applied_manifest IS NOT NULL OR endpoint IS NULL)
);

CREATE TABLE virtual_mcp_servers (
    id TEXT NOT NULL PRIMARY KEY CHECK (
        id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$'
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
    tags TEXT NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(tags::jsonb) = 'object'),
    updated_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    CHECK ((desired_owner IS NULL) = (desired_generation IS NULL)),
    CHECK (desired_manifest IS NULL OR desired_owner IS NOT NULL),
    CHECK (applied_manifest IS NOT NULL OR management_owner IS NULL),
    CHECK (applied_manifest IS NOT NULL OR endpoint IS NULL)
);

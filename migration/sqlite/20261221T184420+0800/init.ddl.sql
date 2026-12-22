CREATE TABLE IF NOT EXISTS virtual_mcp_servers (
    name TEXT PRIMARY KEY,
    manifest TEXT NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('local', 'online')),
    status TEXT NOT NULL CHECK (status IN ('imported', 'provisioning', 'ready', 'failed', 'deleting', 'delete_failed')),
    endpoint TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

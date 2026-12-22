ALTER TABLE virtual_mcp_servers ADD COLUMN management_owner TEXT;

CREATE TABLE virtual_mcp_server_desired (
    name TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    generation BIGINT NOT NULL CHECK (generation >= 0),
    manifest TEXT
);

CREATE TABLE automation_api_keys (
    key_id UUID PRIMARY KEY REFERENCES api_keys(id),
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    description TEXT NOT NULL CHECK (length(description) <= 1000),
    owner_admin_id UUID NOT NULL REFERENCES arc_admin_users(id),
    allowed_ips TEXT[] NOT NULL CHECK (cardinality(allowed_ips) BETWEEN 1 AND 256),
    last_used_at TIMESTAMPTZ,
    window_started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    window_count INTEGER NOT NULL DEFAULT 0 CHECK (window_count >= 0)
);

CREATE TABLE automation_command_audits (
    id UUID PRIMARY KEY,
    key_id UUID REFERENCES automation_api_keys(key_id),
    peer_ip TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('accepted', 'rejected')),
    code TEXT NOT NULL,
    route_operation_id UUID REFERENCES route_batch_operations(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX automation_command_audits_time ON automation_command_audits(created_at DESC, id);

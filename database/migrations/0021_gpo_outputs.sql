CREATE TABLE gpo_outputs (
    id UUID PRIMARY KEY,
    friendly_name TEXT NOT NULL CHECK (length(friendly_name) BETWEEN 1 AND 100),
    automation_number TEXT NOT NULL CHECK (automation_number ~ '^[1-9][0-9]{0,8}$'),
    enabled BOOLEAN NOT NULL,
    pulse_duration_ms INTEGER NOT NULL CHECK (pulse_duration_ms BETWEEN 10 AND 60000),
    driver JSONB NOT NULL,
    revision BIGINT NOT NULL DEFAULT 1 CHECK (revision > 0),
    state TEXT NOT NULL DEFAULT 'unknown' CHECK (state IN ('unknown', 'low', 'high', 'pulsing')),
    state_changed_at TIMESTAMPTZ,
    pulse_ends_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state = 'pulsing') = (pulse_ends_at IS NOT NULL))
);

CREATE UNIQUE INDEX gpo_outputs_friendly_name_unique ON gpo_outputs (lower(friendly_name));
CREATE UNIQUE INDEX gpo_outputs_automation_number_unique ON gpo_outputs (automation_number);

CREATE TABLE signal_events (
    id UUID PRIMARY KEY,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    origin TEXT NOT NULL CHECK (origin IN ('automation', 'admin', 'mapping', 'system')),
    event_type TEXT NOT NULL CHECK (event_type IN ('gpo_command', 'gpo_dispatch')),
    gpo_output_id UUID REFERENCES gpo_outputs(id) ON DELETE SET NULL,
    gpo_output_name TEXT,
    action TEXT CHECK (action IN ('high', 'low', 'pulse', 'pulse_end')),
    outcome TEXT NOT NULL CHECK (outcome IN ('accepted', 'dispatched', 'failed', 'rejected')),
    code TEXT NOT NULL,
    correlation_id UUID NOT NULL,
    detail JSONB NOT NULL DEFAULT '{}'::jsonb
);

CREATE INDEX signal_events_time ON signal_events (occurred_at DESC, id);
CREATE INDEX signal_events_gpo ON signal_events (gpo_output_id, occurred_at DESC) WHERE gpo_output_id IS NOT NULL;

ALTER TABLE automation_command_audits ADD COLUMN gpo_output_id UUID REFERENCES gpo_outputs(id) ON DELETE SET NULL;
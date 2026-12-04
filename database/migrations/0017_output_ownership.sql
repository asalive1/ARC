CREATE TABLE output_worker_incarnations (
    worker_id UUID PRIMARY KEY REFERENCES workers(id),
    incarnation_id UUID NOT NULL UNIQUE
);

CREATE TABLE output_ownership_claims (
    destination_id UUID PRIMARY KEY REFERENCES destinations(id),
    worker_id UUID NOT NULL REFERENCES output_worker_incarnations(worker_id),
    incarnation_id UUID NOT NULL,
    assignment_id UUID NOT NULL REFERENCES pipeline_assignments(id),
    pipeline_id UUID NOT NULL,
    generation BIGINT NOT NULL CHECK (generation > 0),
    acquired_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX output_ownership_claims_worker ON output_ownership_claims(worker_id);

CREATE FUNCTION check_output_worker_incarnation() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    expected UUID;
BEGIN
    PERFORM id FROM workers WHERE id = NEW.worker_id FOR KEY SHARE;
    SELECT incarnation_id INTO expected FROM output_worker_incarnations
        WHERE worker_id = NEW.worker_id FOR KEY SHARE;
    IF FOUND AND NEW.process_incarnation IS DISTINCT FROM expected THEN
        RAISE EXCEPTION 'worker process incarnation does not match output enrollment'
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER worker_control_output_incarnation
    BEFORE INSERT OR UPDATE ON worker_control_sessions
    FOR EACH ROW EXECUTE FUNCTION check_output_worker_incarnation();

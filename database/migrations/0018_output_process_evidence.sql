ALTER TABLE output_worker_incarnations ADD COLUMN process_identity JSONB;

CREATE TABLE output_fencing_policy (
    singleton BOOLEAN PRIMARY KEY CHECK (singleton),
    required BOOLEAN NOT NULL
);

INSERT INTO output_fencing_policy(singleton, required) VALUES (TRUE, FALSE);

CREATE FUNCTION protect_output_fencing_policy() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'output fencing policy cannot be removed' USING ERRCODE = '23514';
    END IF;
    IF OLD.required AND NOT NEW.required THEN
        RAISE EXCEPTION 'output fencing cannot be disabled by policy update' USING ERRCODE = '23514';
    END IF;
    IF NEW.required AND EXISTS (
        SELECT 1 FROM worker_control_sessions s
        LEFT JOIN output_worker_incarnations o ON o.worker_id = s.worker_id
        WHERE o.worker_id IS NULL OR s.process_incarnation IS DISTINCT FROM o.incarnation_id
    ) THEN
        RAISE EXCEPTION 'unfenced control sessions must be excluded before enforcement'
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER output_fencing_policy_guard
    BEFORE UPDATE OR DELETE ON output_fencing_policy
    FOR EACH ROW EXECUTE FUNCTION protect_output_fencing_policy();

CREATE OR REPLACE FUNCTION check_output_worker_incarnation() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    expected UUID;
    enforce BOOLEAN;
BEGIN
    PERFORM id FROM workers WHERE id = NEW.worker_id FOR KEY SHARE;
    SELECT required INTO enforce FROM output_fencing_policy WHERE singleton FOR SHARE;
    SELECT incarnation_id INTO expected FROM output_worker_incarnations
        WHERE worker_id = NEW.worker_id FOR KEY SHARE;
    IF FOUND THEN
        IF NEW.process_incarnation IS DISTINCT FROM expected THEN
            RAISE EXCEPTION 'worker process incarnation does not match output enrollment'
                USING ERRCODE = '23514';
        END IF;
    ELSIF enforce THEN
        RAISE EXCEPTION 'output fencing enrollment is required for every worker'
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;

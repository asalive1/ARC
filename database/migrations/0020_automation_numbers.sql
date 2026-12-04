SELECT pg_advisory_xact_lock(hashtextextended('arc-automation-source-numbers', 0));
SELECT pg_advisory_xact_lock(hashtextextended('arc-automation-destination-numbers', 0));

CREATE UNIQUE INDEX sources_automation_number_unique
    ON sources ((COALESCE(NULLIF(ltrim(automation_number, '0'), ''), '0')))
    WHERE automation_number ~ '^[0-9]+$';

CREATE UNIQUE INDEX destinations_automation_number_unique
    ON destinations ((COALESCE(NULLIF(ltrim(automation_number, '0'), ''), '0')))
    WHERE automation_number ~ '^[0-9]+$';

CREATE SEQUENCE source_automation_numbers OWNED BY sources.automation_number;
CREATE SEQUENCE destination_automation_numbers OWNED BY destinations.automation_number;

CREATE FUNCTION allocate_automation_number(resource_kind TEXT) RETURNS TEXT
LANGUAGE plpgsql AS $$
DECLARE
    candidate TEXT;
    occupied BOOLEAN;
BEGIN
    IF resource_kind NOT IN ('source', 'destination') THEN
        RAISE EXCEPTION 'invalid automation number namespace';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('arc-automation-' || resource_kind || '-numbers', 0));
    LOOP
        IF resource_kind = 'source' THEN
            candidate := nextval('source_automation_numbers')::TEXT;
            SELECT EXISTS (
                SELECT 1 FROM sources WHERE automation_number ~ '^[0-9]+$'
                AND COALESCE(NULLIF(ltrim(automation_number, '0'), ''), '0') = candidate
            ) INTO occupied;
        ELSE
            candidate := nextval('destination_automation_numbers')::TEXT;
            SELECT EXISTS (
                SELECT 1 FROM destinations WHERE automation_number ~ '^[0-9]+$'
                AND COALESCE(NULLIF(ltrim(automation_number, '0'), ''), '0') = candidate
            ) INTO occupied;
        END IF;
        IF NOT occupied THEN
            RETURN candidate;
        END IF;
    END LOOP;
END;
$$;

DO $$
DECLARE
    resource_id UUID;
BEGIN
    FOR resource_id IN SELECT id FROM sources WHERE automation_number IS NULL ORDER BY created_at, id LOOP
        UPDATE sources SET automation_number = allocate_automation_number('source') WHERE id = resource_id;
    END LOOP;
    FOR resource_id IN SELECT id FROM destinations WHERE automation_number IS NULL ORDER BY created_at, id LOOP
        UPDATE destinations SET automation_number = allocate_automation_number('destination') WHERE id = resource_id;
    END LOOP;
END;
$$;

CREATE FUNCTION assign_automation_number() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.automation_number IS NULL THEN
        NEW.automation_number := allocate_automation_number(TG_ARGV[0]);
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER sources_assign_automation_number
    BEFORE INSERT ON sources FOR EACH ROW EXECUTE FUNCTION assign_automation_number('source');

CREATE TRIGGER destinations_assign_automation_number
    BEFORE INSERT ON destinations FOR EACH ROW EXECUTE FUNCTION assign_automation_number('destination');

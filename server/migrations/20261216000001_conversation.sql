-- Phase 7: people answer an agent and the same run goes on, with its history
-- and its budget. A 'message' request carries {"text": "..."}; the engine
-- worker adds it to a finished run and drives the run again.
ALTER TABLE run_requests DROP CONSTRAINT run_requests_kind_check;
ALTER TABLE run_requests ADD CONSTRAINT run_requests_kind_check
    CHECK (kind IN ('decision', 'budget', 'cancel', 'message'));
ALTER TABLE run_requests ADD CONSTRAINT run_requests_message_text CHECK (
    kind <> 'message'
    OR (jsonb_typeof(payload->'text') = 'string'
        AND length(payload->>'text') BETWEEN 1 AND 8000)
);

-- As with task text, a message is not copied into the audit log, which can
-- never be edited: its SHA-256 and length identify it.
CREATE OR REPLACE FUNCTION audit_run_requests() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    details jsonb;
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.kind = 'message' THEN
            details := jsonb_build_object(
                'text_chars', length(NEW.payload->>'text'),
                'text_sha256', encode(sha256(convert_to(NEW.payload->>'text', 'UTF8')), 'hex'));
        ELSE
            details := NEW.payload;
        END IF;
        PERFORM audit_append('run_request.created', NEW.run_id, jsonb_build_object(
            'request_id', NEW.id, 'kind', NEW.kind, 'payload', details,
            'requested_by', NEW.requested_by));
    ELSE
        PERFORM audit_append('run_request.processed', NEW.run_id, jsonb_build_object(
            'request_id', NEW.id, 'kind', NEW.kind, 'outcome', NEW.outcome));
    END IF;
    RETURN NEW;
END;
$$;

-- Phase 6: what each agent is told and what it may do.
--
-- instructions   text an administrator writes; the engine sends it after
--                the fixed safety rules, never instead of them.
-- tools          names from the engine's tool catalog (protocol crate). The
--                server accepts only catalog names; the engine ignores any
--                name it does not know.
-- approval_tools reversible tools that must also wait for a person. Tools
--                that are irreversible always wait, whatever this says.
-- max_steps      model calls one task may make.
-- escalate_to    highest tier a task may move up to when the provider is
--                overloaded or the model keeps failing; NULL never moves up.
--
-- Agents that already exist keep the tools every agent had before this
-- change. The defaults are set in two steps so existing rows get them
-- without an UPDATE (which would write audit events with no actor).
ALTER TABLE agents
    ADD COLUMN instructions   TEXT    NOT NULL DEFAULT ''
        CHECK (length(instructions) <= 8000),
    ADD COLUMN tools          TEXT[]  NOT NULL
        DEFAULT ARRAY['get_time', 'archive_report', 'run_python']::TEXT[],
    ADD COLUMN approval_tools TEXT[]  NOT NULL DEFAULT '{}'::TEXT[],
    ADD COLUMN max_steps      INTEGER NOT NULL DEFAULT 8
        CHECK (max_steps BETWEEN 1 AND 30),
    ADD COLUMN escalate_to    TEXT
        CHECK (escalate_to IN ('small', 'standard', 'large'));

ALTER TABLE agents ALTER COLUMN tools SET DEFAULT '{}'::TEXT[];

ALTER TABLE agents
    ADD CONSTRAINT agents_tools_shape CHECK (
        cardinality(tools) <= 32
        AND array_position(tools, NULL) IS NULL
        AND array_to_string(tools, ',') ~ '^([a-z][a-z0-9_]{0,63}(,[a-z][a-z0-9_]{0,63})*)?$'
    ),
    ADD CONSTRAINT agents_approval_tools_subset CHECK (
        array_position(approval_tools, NULL) IS NULL
        AND approval_tools <@ tools
    ),
    -- Moving up only makes sense to a larger tier than the agent's own.
    ADD CONSTRAINT agents_escalate_above_tier CHECK (
        escalate_to IS NULL
        OR (CASE escalate_to WHEN 'small' THEN 1 WHEN 'standard' THEN 2 ELSE 3 END)
           > (CASE tier WHEN 'small' THEN 1 WHEN 'standard' THEN 2 ELSE 3 END)
    );

GRANT UPDATE (instructions, tools, approval_tools, max_steps, escalate_to)
    ON agents TO ao_server;

-- The same audit function with the new columns. Instructions are recorded in
-- full, so the log shows exactly what an agent was told and by whom.
CREATE OR REPLACE FUNCTION audit_agents() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    changes jsonb := '{}'::jsonb;
BEGIN
    IF TG_OP = 'INSERT' THEN
        PERFORM audit_append('agent.created', NEW.id,
                             jsonb_build_object('display_name', NEW.display_name,
                                                'tier', NEW.tier,
                                                'task_budget_micros', NEW.task_budget_micros,
                                                'instructions', NEW.instructions,
                                                'tools', to_jsonb(NEW.tools),
                                                'approval_tools', to_jsonb(NEW.approval_tools),
                                                'max_steps', NEW.max_steps,
                                                'escalate_to', NEW.escalate_to));
        RETURN NEW;
    END IF;
    IF NEW.display_name <> OLD.display_name THEN
        changes := changes || jsonb_build_object('display_name',
                   jsonb_build_object('from', OLD.display_name, 'to', NEW.display_name));
    END IF;
    IF NEW.description <> OLD.description THEN
        changes := changes || jsonb_build_object('description',
                   jsonb_build_object('from', OLD.description, 'to', NEW.description));
    END IF;
    IF NEW.tier <> OLD.tier THEN
        changes := changes || jsonb_build_object('tier',
                   jsonb_build_object('from', OLD.tier, 'to', NEW.tier));
    END IF;
    IF NEW.task_budget_micros <> OLD.task_budget_micros THEN
        changes := changes || jsonb_build_object('task_budget_micros',
                   jsonb_build_object('from', OLD.task_budget_micros, 'to', NEW.task_budget_micros));
    END IF;
    IF NEW.instructions <> OLD.instructions THEN
        changes := changes || jsonb_build_object('instructions',
                   jsonb_build_object('from', OLD.instructions, 'to', NEW.instructions));
    END IF;
    IF NEW.tools <> OLD.tools THEN
        changes := changes || jsonb_build_object('tools',
                   jsonb_build_object('from', to_jsonb(OLD.tools), 'to', to_jsonb(NEW.tools)));
    END IF;
    IF NEW.approval_tools <> OLD.approval_tools THEN
        changes := changes || jsonb_build_object('approval_tools',
                   jsonb_build_object('from', to_jsonb(OLD.approval_tools),
                                      'to', to_jsonb(NEW.approval_tools)));
    END IF;
    IF NEW.max_steps <> OLD.max_steps THEN
        changes := changes || jsonb_build_object('max_steps',
                   jsonb_build_object('from', OLD.max_steps, 'to', NEW.max_steps));
    END IF;
    IF NEW.escalate_to IS DISTINCT FROM OLD.escalate_to THEN
        changes := changes || jsonb_build_object('escalate_to',
                   jsonb_build_object('from', OLD.escalate_to, 'to', NEW.escalate_to));
    END IF;
    IF changes <> '{}'::jsonb THEN
        PERFORM audit_append('agent.changed', NEW.id, changes);
    END IF;
    IF OLD.archived_at IS NULL AND NEW.archived_at IS NOT NULL THEN
        PERFORM audit_append('agent.archived', NEW.id, '{}'::jsonb);
    ELSIF OLD.archived_at IS NOT NULL AND NEW.archived_at IS NULL THEN
        PERFORM audit_append('agent.restored', NEW.id, '{}'::jsonb);
    END IF;
    RETURN NEW;
END;
$$;

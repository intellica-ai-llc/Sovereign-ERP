-- Event store, migration 0001 (ADR eng-0018).
--
-- Guarantees enforced by the database itself, whatever the client does:
--   * events are append-only: UPDATE, DELETE and TRUNCATE are refused, for every role;
--   * each partition is a hash chain: an insert must carry the next sequence number, link to the
--     previous hash, and carry a hash that equals SHA-256 of its own canonical bytes (the same bytes
--     the Rust `event_hash` function and the Python reference produce);
--   * recorded time never goes backwards within a partition;
--   * stream versions are 1, 2, 3 without gaps; a command id is applied at most once.
-- A superuser can still drop the triggers; that is what the chain is for: `sov.verify_partition` and the
-- Rust verifier re-check history independently, and an externally recorded head exposes any rewrite.

CREATE SCHEMA IF NOT EXISTS sov;

CREATE TABLE sov.partition_head (
    partition_id     text   PRIMARY KEY,
    last_seq         bigint NOT NULL CHECK (last_seq >= 0),
    last_hash        bytea  NOT NULL CHECK (octet_length(last_hash) = 32),
    last_recorded_us bigint NOT NULL
);

CREATE TABLE sov.events (
    partition_id     text    NOT NULL CHECK (partition_id <> ''),
    seq              bigint  NOT NULL CHECK (seq >= 1),
    stream           text    NOT NULL CHECK (stream <> ''),
    stream_version   bigint  NOT NULL CHECK (stream_version >= 1),
    event_type       text    NOT NULL CHECK (event_type <> ''),
    schema_version   integer NOT NULL CHECK (schema_version >= 1),
    payload          bytea   NOT NULL,
    valid_time_us    bigint  NOT NULL,
    recorded_time_us bigint  NOT NULL,
    actor            text    NOT NULL,
    correlation_id   text    NOT NULL,
    command_id       text    NOT NULL CHECK (command_id <> ''),
    batch_index      integer NOT NULL CHECK (batch_index >= 0),
    prev_hash        bytea   NOT NULL CHECK (octet_length(prev_hash) = 32),
    hash             bytea   NOT NULL CHECK (octet_length(hash) = 32),
    PRIMARY KEY (partition_id, seq),
    UNIQUE (partition_id, stream, stream_version),
    UNIQUE (partition_id, command_id, batch_index)
);
CREATE INDEX events_stream_valid ON sov.events (partition_id, stream, valid_time_us);

COMMENT ON TABLE sov.events IS 'Immutable, hash-chained facts. Times are microseconds since the Unix epoch. See ADR eng-0018.';

-- Big-endian length prefix and text bytes, as in the Rust and Python implementations.
CREATE FUNCTION sov.lp(b bytea) RETURNS bytea
LANGUAGE sql IMMUTABLE PARALLEL SAFE
AS $$ SELECT int8send(octet_length(b)::bigint) || b $$;

CREATE FUNCTION sov.genesis_hash(partition_id text) RETURNS bytea
LANGUAGE sql IMMUTABLE PARALLEL SAFE
AS $$ SELECT sha256(convert_to('SOV-GENESIS-v1', 'UTF8') || '\x00'::bytea || convert_to(partition_id, 'UTF8')) $$;

CREATE FUNCTION sov.compute_event_hash(
    partition_id text, seq bigint, stream text, stream_version bigint, event_type text,
    schema_version integer, valid_time_us bigint, recorded_time_us bigint, actor text,
    correlation_id text, command_id text, batch_index integer, payload bytea, prev_hash bytea
) RETURNS bytea
LANGUAGE sql IMMUTABLE PARALLEL SAFE
AS $$
    SELECT sha256(
        convert_to('SOV-EVENT-v1', 'UTF8') || '\x00'::bytea
        || sov.lp(convert_to(partition_id, 'UTF8')) || int8send(seq)
        || sov.lp(convert_to(stream, 'UTF8')) || int8send(stream_version)
        || sov.lp(convert_to(event_type, 'UTF8')) || int4send(schema_version)
        || int8send(valid_time_us) || int8send(recorded_time_us)
        || sov.lp(convert_to(actor, 'UTF8')) || sov.lp(convert_to(correlation_id, 'UTF8'))
        || sov.lp(convert_to(command_id, 'UTF8')) || int4send(batch_index)
        || sov.lp(payload) || prev_hash
    )
$$;

-- Creates a partition's head row if it does not exist. The only way a head row comes into being, so a
-- client cannot forge a genesis.
CREATE FUNCTION sov.ensure_partition(p text) RETURNS void
LANGUAGE sql SECURITY DEFINER SET search_path = sov, pg_catalog
AS $$
    INSERT INTO sov.partition_head (partition_id, last_seq, last_hash, last_recorded_us)
    VALUES (p, 0, sov.genesis_hash(p), 0)
    ON CONFLICT (partition_id) DO NOTHING
$$;

-- Refuses any change to existing events.
CREATE FUNCTION sov.refuse_mutation() RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'sov.% is append-only: % is not allowed', TG_TABLE_NAME, TG_OP
        USING ERRCODE = 'integrity_constraint_violation';
END
$$;

CREATE TRIGGER events_append_only_rows BEFORE UPDATE OR DELETE ON sov.events
    FOR EACH ROW EXECUTE FUNCTION sov.refuse_mutation();
CREATE TRIGGER events_append_only_truncate BEFORE TRUNCATE ON sov.events
    FOR EACH STATEMENT EXECUTE FUNCTION sov.refuse_mutation();
CREATE TRIGGER head_no_delete BEFORE DELETE ON sov.partition_head
    FOR EACH ROW EXECUTE FUNCTION sov.refuse_mutation();
CREATE TRIGGER head_no_truncate BEFORE TRUNCATE ON sov.partition_head
    FOR EACH STATEMENT EXECUTE FUNCTION sov.refuse_mutation();

-- The head may only move as a consequence of inserting an event (trigger depth 2 or more).
CREATE FUNCTION sov.guard_head_update() RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF pg_trigger_depth() < 2 THEN
        RAISE EXCEPTION 'sov.partition_head moves only by appending events'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER head_guard BEFORE UPDATE ON sov.partition_head
    FOR EACH ROW EXECUTE FUNCTION sov.guard_head_update();

-- Validates every inserted event against the chain and advances the head, under a row lock.
CREATE FUNCTION sov.link_event() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = sov, pg_catalog
AS $$
DECLARE
    h sov.partition_head%ROWTYPE;
    current_version bigint;
    expected_hash bytea;
BEGIN
    SELECT * INTO h FROM sov.partition_head WHERE partition_id = NEW.partition_id FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'partition % has no head; call sov.ensure_partition first', NEW.partition_id
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    IF NEW.seq <> h.last_seq + 1 THEN
        RAISE EXCEPTION 'sequence gap in partition %: expected %, got %', NEW.partition_id, h.last_seq + 1, NEW.seq
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    IF NEW.prev_hash <> h.last_hash THEN
        RAISE EXCEPTION 'chain broken in partition % at %: prev_hash is not the head', NEW.partition_id, NEW.seq
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    IF NEW.recorded_time_us < h.last_recorded_us THEN
        RAISE EXCEPTION 'recorded time went backwards in partition % at %', NEW.partition_id, NEW.seq
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    SELECT COALESCE(max(e.stream_version), 0) INTO current_version
        FROM sov.events e WHERE e.partition_id = NEW.partition_id AND e.stream = NEW.stream;
    IF NEW.stream_version <> current_version + 1 THEN
        RAISE EXCEPTION 'stream version gap in %/%: expected %, got %',
            NEW.partition_id, NEW.stream, current_version + 1, NEW.stream_version
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    expected_hash := sov.compute_event_hash(
        NEW.partition_id, NEW.seq, NEW.stream, NEW.stream_version, NEW.event_type, NEW.schema_version,
        NEW.valid_time_us, NEW.recorded_time_us, NEW.actor, NEW.correlation_id, NEW.command_id,
        NEW.batch_index, NEW.payload, NEW.prev_hash);
    IF NEW.hash <> expected_hash THEN
        RAISE EXCEPTION 'hash mismatch in partition % at %', NEW.partition_id, NEW.seq
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    UPDATE sov.partition_head
        SET last_seq = NEW.seq, last_hash = NEW.hash, last_recorded_us = NEW.recorded_time_us
        WHERE partition_id = NEW.partition_id;
    RETURN NEW;
END
$$;
CREATE TRIGGER events_link BEFORE INSERT ON sov.events
    FOR EACH ROW EXECUTE FUNCTION sov.link_event();

-- Operational check, independent of the application: returns the first problem, or no row if the
-- partition's stored chain is intact.
CREATE FUNCTION sov.verify_partition(p text)
RETURNS TABLE (seq bigint, problem text)
LANGUAGE sql STABLE
AS $$
    WITH e AS (
        SELECT ev.*,
               lag(ev.hash) OVER w AS before_hash,
               lag(ev.seq) OVER w AS before_seq,
               lag(ev.recorded_time_us) OVER w AS before_recorded
        FROM sov.events ev WHERE ev.partition_id = p
        WINDOW w AS (ORDER BY ev.seq)
    )
    SELECT e.seq,
           CASE
             WHEN e.seq <> COALESCE(e.before_seq, 0) + 1 THEN 'sequence gap'
             WHEN e.prev_hash <> COALESCE(e.before_hash, sov.genesis_hash(p)) THEN 'broken link'
             WHEN e.hash <> sov.compute_event_hash(e.partition_id, e.seq, e.stream, e.stream_version,
                  e.event_type, e.schema_version, e.valid_time_us, e.recorded_time_us, e.actor,
                  e.correlation_id, e.command_id, e.batch_index, e.payload, e.prev_hash) THEN 'hash mismatch'
             WHEN e.recorded_time_us < COALESCE(e.before_recorded, e.recorded_time_us) THEN 'time went backwards'
           END
    FROM e
    WHERE e.seq <> COALESCE(e.before_seq, 0) + 1
       OR e.prev_hash <> COALESCE(e.before_hash, sov.genesis_hash(p))
       OR e.hash <> sov.compute_event_hash(e.partition_id, e.seq, e.stream, e.stream_version,
            e.event_type, e.schema_version, e.valid_time_us, e.recorded_time_us, e.actor,
            e.correlation_id, e.command_id, e.batch_index, e.payload, e.prev_hash)
       OR e.recorded_time_us < COALESCE(e.before_recorded, e.recorded_time_us)
    ORDER BY e.seq
    LIMIT 1
$$;

-- Least privilege: the application role can read, insert events and create partitions; nothing else.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'sov_app') THEN
        CREATE ROLE sov_app NOLOGIN;
    END IF;
END
$$;
GRANT USAGE ON SCHEMA sov TO sov_app;
GRANT SELECT, INSERT ON sov.events TO sov_app;
GRANT SELECT ON sov.partition_head TO sov_app;
REVOKE ALL ON FUNCTION sov.ensure_partition(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION sov.ensure_partition(text) TO sov_app;
GRANT EXECUTE ON FUNCTION sov.verify_partition(text), sov.genesis_hash(text) TO sov_app;

CREATE TABLE sov.schema_migrations (
    version    integer PRIMARY KEY,
    applied_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO sov.schema_migrations (version) VALUES (1);

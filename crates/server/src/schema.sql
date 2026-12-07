CREATE TABLE IF NOT EXISTS brokkr_logs (
    id serial PRIMARY KEY,
    plan text NOT NULL,
    record text NOT NULL
);
CREATE INDEX IF NOT EXISTS brokkr_logs_by_record ON brokkr_logs(plan, record);
CREATE TABLE IF NOT EXISTS brokkr_log_chunks (
    seq bigserial PRIMARY KEY,
    log_id integer NOT NULL REFERENCES brokkr_logs(id),
    content text NOT NULL
);
CREATE INDEX IF NOT EXISTS brokkr_log_chunks_by_log ON brokkr_log_chunks(log_id,seq);
CREATE TABLE IF NOT EXISTS brokkr_timeline (
    plan text NOT NULL,
    id text NOT NULL,
    record jsonb NOT NULL,
    PRIMARY KEY(plan,id)
);
CREATE TABLE IF NOT EXISTS brokkr_artifact_chunks (
    org text NOT NULL,
    sha text NOT NULL,
    content bytea NOT NULL,
    PRIMARY KEY (org, sha)
);
CREATE TABLE IF NOT EXISTS brokkr_live_lines (
    plan text NOT NULL,
    step text NOT NULL,
    line bigint NOT NULL,
    content text NOT NULL,
    PRIMARY KEY(plan,step,line)
);

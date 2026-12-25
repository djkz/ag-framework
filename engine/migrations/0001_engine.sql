CREATE TABLE actors (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(), name text NOT NULL,
 password_hash text
);
-- Two people can share a name. Only a demo sign-in is found by one.
CREATE UNIQUE INDEX demo_sign_in ON actors(name) WHERE password_hash IS NOT NULL;
CREATE TABLE sessions (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(), actor uuid NOT NULL REFERENCES actors ON DELETE CASCADE,
 token_hash bytea UNIQUE NOT NULL, expires_at timestamptz NOT NULL DEFAULT now() + interval '8 hours'
);
CREATE VIEW signed_in AS
 SELECT s.id,s.actor,s.token_hash,u.name FROM sessions s JOIN actors u ON u.id=s.actor
 WHERE s.expires_at > statement_timestamp();
CREATE TABLE targets (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), title text UNIQUE NOT NULL);
CREATE TYPE c1_reach AS ENUM ('own', 'whole');
-- One row grants access to this target. Every member has 'own' or 'whole' read reach.
CREATE TABLE access (
 actor uuid NOT NULL REFERENCES actors ON DELETE CASCADE,
 target uuid NOT NULL REFERENCES targets ON DELETE CASCADE,
 read_reach c1_reach NOT NULL DEFAULT 'whole',
 PRIMARY KEY(actor,target)
);
CREATE TABLE c1_known_atoms (atom text PRIMARY KEY);
-- Additional rights per actor and target. Absent means no access.
CREATE TABLE access_atoms (
 actor uuid NOT NULL,
 target uuid NOT NULL,
 atom text NOT NULL REFERENCES c1_known_atoms(atom) CHECK (atom <> 'read'),
 reach c1_reach NOT NULL DEFAULT 'whole',
 PRIMARY KEY(actor,target,atom),
 FOREIGN KEY(actor,target) REFERENCES access(actor,target) ON DELETE CASCADE
);
CREATE FUNCTION c1_grant(a uuid, t uuid, k text, r c1_reach DEFAULT 'whole') RETURNS void
LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
BEGIN
 IF k='read' THEN
   UPDATE access SET read_reach=r WHERE actor=a AND target=t;
 ELSE
   INSERT INTO access_atoms(actor,target,atom,reach) VALUES(a,t,k,r)
   ON CONFLICT(actor,target,atom) DO UPDATE SET reach=excluded.reach;
 END IF;
END $$;
CREATE FUNCTION c1_revoke(a uuid, t uuid, k text) RETURNS void
LANGUAGE sql SET search_path FROM CURRENT AS $$
 DELETE FROM access_atoms WHERE actor=a AND target=t AND atom=k
$$;

-- Coverage widens an existing target grant for one atom and one interval.
CREATE TABLE timed_grants (
 actor uuid NOT NULL, target uuid NOT NULL, atom text NOT NULL REFERENCES c1_known_atoms(atom),
 starts_at timestamptz NOT NULL, ends_at timestamptz NOT NULL,
 FOREIGN KEY(actor,target) REFERENCES access(actor,target) ON DELETE CASCADE,
 PRIMARY KEY(actor,target,atom,starts_at), CHECK (starts_at < ends_at)
);
CREATE FUNCTION c1_has(a uuid, t uuid, k text, need c1_reach DEFAULT 'whole') RETURNS boolean
LANGUAGE sql STABLE SET search_path FROM CURRENT AS $$
 SELECT CASE WHEN k='read' THEN EXISTS(SELECT FROM access g WHERE g.actor=a AND g.target=t AND g.read_reach>=need)
             ELSE EXISTS(SELECT FROM access_atoms g WHERE g.actor=a AND g.target=t AND g.atom=k AND g.reach>=need) END
     OR EXISTS(SELECT FROM timed_grants g WHERE g.actor=a AND g.target=t AND g.atom=k
               AND g.starts_at<=statement_timestamp() AND g.ends_at>statement_timestamp())
$$;
CREATE TABLE receipts (
 actor uuid REFERENCES actors, target uuid REFERENCES targets, request uuid NOT NULL,
 action text NOT NULL,
 command jsonb NOT NULL CHECK (jsonb_typeof(command)='object'),
 command_sha256 bytea NOT NULL CHECK (octet_length(command_sha256)=32),
 receipt uuid NOT NULL,
 version integer, -- the row version the request wrote, for a repeated answer
 at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(actor,target,request)
);
CREATE INDEX receipts_row ON receipts(target,receipt);
CREATE INDEX receipts_row_action ON receipts(target,receipt,action);
-- What changed, by workspace. A page that is open asks for the notes its last
-- read could not see and reads those rows. Old notes are removed by the server.
CREATE TABLE c1_log (
 scope uuid NOT NULL, xid xid8 NOT NULL DEFAULT pg_current_xact_id(),
 source text NOT NULL,
 id uuid,        -- no id: any row of that table in this workspace
 columns text[]  -- no columns: the row arrived, left, or is not known
);
CREATE INDEX c1_log_since ON c1_log(scope,xid);
CREATE INDEX c1_log_age ON c1_log(xid);
-- Take turns over something that has no row to lock, until the transaction ends.
CREATE FUNCTION c1_hold(workspace uuid, name text) RETURNS void LANGUAGE sql AS
 $$ SELECT pg_advisory_xact_lock(hashtextextended(workspace||' '||name,0)) $$;

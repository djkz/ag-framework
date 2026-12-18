CREATE TABLE actors (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(), name text UNIQUE NOT NULL,
 password_hash text
);
CREATE TABLE sessions (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(), actor uuid NOT NULL REFERENCES actors ON DELETE CASCADE,
 token_hash bytea UNIQUE NOT NULL, expires_at timestamptz NOT NULL DEFAULT now() + interval '8 hours'
);
CREATE VIEW signed_in AS
 SELECT s.id,s.actor,s.token_hash,u.name FROM sessions s JOIN actors u ON u.id=s.actor
 WHERE s.expires_at > statement_timestamp();
CREATE TABLE targets (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), title text UNIQUE NOT NULL);
-- One row grants access to this target. Only the app defines the additional rights.
CREATE TABLE access (
 actor uuid REFERENCES actors, target uuid REFERENCES targets,
 permissions jsonb NOT NULL CHECK (jsonb_typeof(permissions)='object'),
 PRIMARY KEY(actor,target)
);

-- Coverage widens an existing target grant for one atom and one interval.
CREATE TABLE timed_grants (
 actor uuid NOT NULL, target uuid NOT NULL, atom text NOT NULL,
 starts_at timestamptz NOT NULL, ends_at timestamptz NOT NULL,
 FOREIGN KEY(actor,target) REFERENCES access(actor,target) ON DELETE CASCADE,
 PRIMARY KEY(actor,target,atom,starts_at), CHECK (starts_at < ends_at)
);
CREATE TABLE receipts (
 actor uuid REFERENCES actors, target uuid REFERENCES targets, request uuid NOT NULL,
 permissions jsonb NOT NULL, command jsonb NOT NULL, receipt uuid NOT NULL,
 PRIMARY KEY(actor,target,request)
);

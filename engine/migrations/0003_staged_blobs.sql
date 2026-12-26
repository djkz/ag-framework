CREATE TABLE c1_staged_blobs (
 target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
 id uuid NOT NULL DEFAULT gen_random_uuid(),
 actor_id uuid NOT NULL REFERENCES actors(id) ON DELETE CASCADE,
 policy text NOT NULL,
 mime text NOT NULL,
 bytes bigint NOT NULL CHECK (bytes >= 0),
 sha256 text NOT NULL,
 storage_key text NOT NULL,
 created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(target_id, id)
);
CREATE INDEX c1_staged_blobs_actor ON c1_staged_blobs(target_id, actor_id, created_at);

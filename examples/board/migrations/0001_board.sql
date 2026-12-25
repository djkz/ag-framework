INSERT INTO c1_known_atoms(atom) VALUES ('read'), ('work'), ('decide') ON CONFLICT DO NOTHING;

CREATE TABLE cards (
 target_id uuid NOT NULL REFERENCES targets,
 id uuid NOT NULL DEFAULT gen_random_uuid(),
 title text NOT NULL,
 assignee_id uuid REFERENCES actors(id),
 stage text NOT NULL CHECK(stage IN ('queue','working','question','review','done')),
 version integer NOT NULL DEFAULT 1 CHECK(version > 0),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(target_id, id),
 CHECK((stage = 'queue') = (assignee_id IS NULL))
);

CREATE TABLE card_entries (
 target_id uuid NOT NULL,
 id uuid NOT NULL DEFAULT gen_random_uuid(),
 card_id uuid NOT NULL,
 position integer NOT NULL CHECK(position > 0),
 author_id uuid NOT NULL REFERENCES actors(id),
 text text NOT NULL,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(target_id, id),
 FOREIGN KEY(target_id, card_id) REFERENCES cards(target_id, id) ON DELETE CASCADE
);
CREATE INDEX card_entries_card ON card_entries(target_id, card_id, position, id);

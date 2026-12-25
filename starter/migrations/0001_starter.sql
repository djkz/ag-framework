INSERT INTO c1_known_atoms(atom) VALUES ('read'), ('edit') ON CONFLICT DO NOTHING;

CREATE TABLE tasks(
  target_id uuid NOT NULL REFERENCES targets,
  id uuid NOT NULL DEFAULT gen_random_uuid(),
  done boolean NOT NULL DEFAULT false,
  version integer NOT NULL DEFAULT 1 CHECK(version > 0),
  PRIMARY KEY(target_id, id)
);

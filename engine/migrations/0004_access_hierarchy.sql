ALTER TABLE c1_known_atoms ADD COLUMN feature text NOT NULL DEFAULT '';

CREATE TABLE target_features (
 target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
 feature text NOT NULL,
 PRIMARY KEY (target_id, feature)
);

CREATE TABLE groups (
 target_id uuid NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
 id uuid NOT NULL DEFAULT gen_random_uuid(),
 name text NOT NULL,
 PRIMARY KEY (target_id, id),
 UNIQUE (target_id, name)
);

CREATE TABLE group_members (
 target_id uuid NOT NULL,
 group_id uuid NOT NULL,
 actor uuid NOT NULL REFERENCES actors(id) ON DELETE CASCADE,
 PRIMARY KEY (target_id, group_id, actor),
 FOREIGN KEY (target_id, group_id) REFERENCES groups(target_id, id) ON DELETE CASCADE
);

CREATE TABLE roles (
 name text PRIMARY KEY
);

CREATE TABLE role_atoms (
 role text NOT NULL REFERENCES roles(name) ON DELETE CASCADE,
 atom text NOT NULL REFERENCES c1_known_atoms(atom) ON DELETE CASCADE,
 reach c1_reach NOT NULL DEFAULT 'own',
 PRIMARY KEY (role, atom)
);

CREATE TABLE user_roles (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
 actor uuid NOT NULL,
 target uuid NOT NULL,
 role text NOT NULL REFERENCES roles(name) ON DELETE CASCADE,
 scope_group uuid,
 FOREIGN KEY (actor, target) REFERENCES access(actor, target) ON DELETE CASCADE,
 FOREIGN KEY (target, scope_group) REFERENCES groups(target_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX user_roles_global_uniq ON user_roles (actor, target, role) WHERE scope_group IS NULL;
CREATE UNIQUE INDEX user_roles_scoped_uniq ON user_roles (actor, target, role, scope_group) WHERE scope_group IS NOT NULL;

CREATE TABLE access_group_atoms (
 actor uuid NOT NULL,
 target uuid NOT NULL,
 atom text NOT NULL REFERENCES c1_known_atoms(atom) ON DELETE CASCADE,
 group_id uuid NOT NULL,
 PRIMARY KEY (actor, target, atom, group_id),
 FOREIGN KEY (actor, target) REFERENCES access(actor, target) ON DELETE CASCADE,
 FOREIGN KEY (target, group_id) REFERENCES groups(target_id, id) ON DELETE CASCADE
);

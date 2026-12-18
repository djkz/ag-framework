CREATE TABLE tasks(id uuid PRIMARY KEY REFERENCES targets, done boolean NOT NULL DEFAULT false);
INSERT INTO actors(name,password_hash) VALUES
 ('Editor','$argon2id$v=19$m=19456,t=2,p=1$9lj7Xpz9pD3dVg+xDG9Uow$PfPLczmrAo2G9Nwa6TMrczMB2ewtJyjiQ1JKT/nlW5U'),
 ('Viewer','$argon2id$v=19$m=19456,t=2,p=1$loLVjPjJ3k86fXcD7cse2g$b1cBrPRSQ8vKtsqZYkZ5g2Z5m7h8zRfZw/rH+fzokLw');
INSERT INTO targets(title) VALUES('Check the packing list');
INSERT INTO tasks(id) SELECT id FROM targets;
INSERT INTO access SELECT u.id,t.id,g.permissions FROM (VALUES
 ('Editor','{"edit":true}'::jsonb),
 ('Viewer','{"edit":false}'::jsonb)
) g(alias,permissions) JOIN actors u ON u.name=g.alias CROSS JOIN targets t;

CREATE VIEW read_task AS
 SELECT id AS target_id, NULL::uuid AS owner_id, done FROM tasks;

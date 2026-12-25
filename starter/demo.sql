INSERT INTO actors(name,password_hash) VALUES
 ('Editor','$argon2id$v=19$m=19456,t=2,p=1$9lj7Xpz9pD3dVg+xDG9Uow$PfPLczmrAo2G9Nwa6TMrczMB2ewtJyjiQ1JKT/nlW5U'),
 ('Viewer','$argon2id$v=19$m=19456,t=2,p=1$loLVjPjJ3k86fXcD7cse2g$b1cBrPRSQ8vKtsqZYkZ5g2Z5m7h8zRfZw/rH+fzokLw');
INSERT INTO targets(title) VALUES('Check the packing list');
INSERT INTO tasks(target_id) SELECT id FROM targets;
INSERT INTO access(actor,target,read_reach)
 SELECT u.id,t.id,'whole' FROM actors u CROSS JOIN targets t;
INSERT INTO access_atoms(actor,target,atom,reach)
 SELECT u.id,t.id,'edit','whole' FROM actors u CROSS JOIN targets t WHERE u.name='Editor';

INSERT INTO actors(name,password_hash) VALUES
 ('Alice','$argon2id$v=19$m=19456,t=2,p=1$A5iiYkDFFzXUbLUoBa5kHA$EZnQsTpZ6ht2obG01ftNiV8vCdF/+4T/mQZKdZ/TkF0'),
 ('Bob','$argon2id$v=19$m=19456,t=2,p=1$GwbK6fjw9rfWKkFsjFbA2Q$3HHzpxevlHVaob9Of0BlP5t290WjobtHQgxDnQAaJxY'),
 ('Staff','$argon2id$v=19$m=19456,t=2,p=1$t+OcInPYDWFQ+WjOi7PC0g$wNEai7D9Z8gF0lpMmbJ+jwUAkNWGwbGGJh/Jpdj/s0Y');
INSERT INTO targets(title) VALUES ('Downtown'),('North');
INSERT INTO access(actor,target,read_reach)
 SELECT u.id,t.id,CASE WHEN u.name='Staff' THEN 'whole'::c1_reach ELSE 'own'::c1_reach END
 FROM actors u CROSS JOIN targets t;
INSERT INTO access_atoms(actor,target,atom,reach)
 SELECT u.id,t.id,g.atom,g.reach::c1_reach
 FROM (VALUES
  ('Alice','reserve','whole'),('Alice','cancel','own'),
  ('Bob','reserve','whole'),('Bob','cancel','own'),
  ('Staff','read_queue','whole'),('Staff','release','whole')
 ) g(alias,atom,reach)
 JOIN actors u ON u.name=g.alias CROSS JOIN targets t;
INSERT INTO equipment(name) VALUES ('Drill'), ('Circular saw'), ('Sander');
INSERT INTO stock(target_id,equipment,units)
 SELECT t.id,e.id,f.units FROM (VALUES
 ('Downtown','Drill',1),('Downtown','Circular saw',2),('Downtown','Sander',0),
 ('North','Drill',3),('North','Circular saw',0),('North','Sander',1)
 ) f(title,item,units) JOIN targets t ON t.title=f.title JOIN equipment e ON e.name=f.item;

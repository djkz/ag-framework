-- Public fixtures only. The human and each worker have separate project grants.
INSERT INTO actors(name,password_hash) VALUES
 ('Lead','$argon2id$v=19$m=19456,t=2,p=1$Si1OJY0p2nRN787Tko+AI6J3cXE56tFbgb58uwc55n4$jZfbDV2GXdjvEvwt1WPbmwDLGmW/Q2YLaf5roTY+oig'),
 ('Nova','$argon2id$v=19$m=19456,t=2,p=1$pahuUvNjw9OvAgnjm7R6ADs70k6U1cPUVaE5FW3dnu8$ZuVMiaRwRmFWaN51y83zKftaL8sIE45Ll4E+ZLLbUxw'),
 ('Pico','$argon2id$v=19$m=19456,t=2,p=1$SNBaWtA1xUflUL5RTmmUgiEIaObWY7h+YHGPFrZEMOY$BKBRX9jiKS/BdawsTUdIXy3mezA/RVsxVu+zEbzsf+s');
INSERT INTO targets(title) VALUES ('Pocket atlas'),('Field journal');
INSERT INTO access SELECT a.id,t.id,jsonb_build_object('work',a.name<>'Lead','decide',a.name='Lead')
 FROM actors a CROSS JOIN targets t WHERE t.title='Pocket atlas' OR a.name<>'Pico';

CREATE TABLE cards (
 target_id uuid NOT NULL REFERENCES targets,
 id uuid NOT NULL DEFAULT gen_random_uuid(),
 title text NOT NULL,
 owner text REFERENCES actors(name),
 stage text NOT NULL CHECK(stage IN ('queue','working','question','review','done')),
 version integer NOT NULL DEFAULT 1 CHECK(version>0),
 history jsonb NOT NULL DEFAULT '[]',
 updated timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(target_id,id),
 CHECK((stage='queue')=(owner IS NULL))
);
CREATE VIEW read_cards AS
 SELECT target_id,NULL::uuid owner_id,-extract(epoch from updated) sort_key,
 id,title,owner,stage,version,history FROM cards;

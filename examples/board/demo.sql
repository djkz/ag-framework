-- Public fixtures only. The human and each worker have separate project grants.
INSERT INTO actors(name,password_hash) VALUES
 ('Lead','$argon2id$v=19$m=19456,t=2,p=1$Si1OJY0p2nRN787Tko+AI6J3cXE56tFbgb58uwc55n4$jZfbDV2GXdjvEvwt1WPbmwDLGmW/Q2YLaf5roTY+oig'),
 ('Nova','$argon2id$v=19$m=19456,t=2,p=1$pahuUvNjw9OvAgnjm7R6ADs70k6U1cPUVaE5FW3dnu8$ZuVMiaRwRmFWaN51y83zKftaL8sIE45Ll4E+ZLLbUxw'),
 ('Pico','$argon2id$v=19$m=19456,t=2,p=1$SNBaWtA1xUflUL5RTmmUgiEIaObWY7h+YHGPFrZEMOY$BKBRX9jiKS/BdawsTUdIXy3mezA/RVsxVu+zEbzsf+s');
INSERT INTO targets(title) VALUES ('Pocket atlas'),('Field journal');
INSERT INTO access(actor,target,read_reach)
 SELECT a.id,t.id,'whole'
 FROM actors a CROSS JOIN targets t WHERE t.title='Pocket atlas' OR a.name<>'Pico';
INSERT INTO access_atoms(actor,target,atom,reach)
 SELECT a.id,t.id,CASE WHEN a.name='Lead' THEN 'decide' ELSE 'work' END,'whole'
 FROM actors a CROSS JOIN targets t WHERE t.title='Pocket atlas' OR a.name<>'Pico';

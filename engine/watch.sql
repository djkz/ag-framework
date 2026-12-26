-- Every change to a table that belongs to a workspace is noted once, in the
-- same transaction: which workspace, which table, which row, which columns.
-- Readers work out what they need from the note. A write never waits for
-- another write here, because notes are only ever added.
-- Installed again after every migration, so a new table is covered at once.

-- Arguments: the columns that name a workspace, then the column that names the row.
CREATE OR REPLACE FUNCTION c1_wake() RETURNS trigger LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
DECLARE
 key text := CASE WHEN coalesce(TG_ARGV[1],'')='' THEN 'NULL::uuid' ELSE format('r.%I',TG_ARGV[1]) END;
 scopes text := CASE WHEN TG_TABLE_NAME='actors'
   -- Their name can stand on old rows of any workspace, even one they have left.
   THEN CASE TG_OP WHEN 'UPDATE' THEN 'SELECT id AS scope FROM targets' ELSE 'SELECT a.target AS scope FROM access a WHERE a.actor=r.id' END
   WHEN TG_TABLE_NAME IN ('roles','role_atoms')
   -- Live role changes can affect any workspace whose members hold that role.
   THEN 'SELECT id AS scope FROM targets'
   WHEN TG_ARGV[0]='' THEN format('SELECT %I(r.id) AS scope',TG_TABLE_NAME||'_audience')
   ELSE (SELECT string_agg(format('SELECT r.%I AS scope',c),' UNION ') FROM unnest(string_to_array(TG_ARGV[0],',')) c) END;
 touched text;
 k uuid;
BEGIN
 IF TG_OP='TRUNCATE' THEN
   INSERT INTO c1_log(scope,source) SELECT id,TG_TABLE_NAME FROM targets;
   PERFORM pg_notify('c1_'||md5(TG_TABLE_SCHEMA),'');
   RETURN NULL;
 ELSIF TG_OP='UPDATE' THEN
   -- A row that kept its key is one change with its columns. Otherwise one left and one arrived.
   touched := format('SELECT r, columns FROM (
       SELECT n AS r, o AS was, nullif(%2$s, ''{}''::text[]) AS columns
       FROM fresh n JOIN stale o ON %1$s) pair WHERE columns IS NOT NULL
     UNION ALL SELECT n, NULL FROM fresh n WHERE NOT EXISTS (SELECT FROM stale o WHERE %1$s)
     UNION ALL SELECT o, NULL FROM stale o WHERE NOT EXISTS (SELECT FROM fresh n WHERE %1$s)', TG_ARGV[2], TG_ARGV[3]);
 ELSE
   touched := format('SELECT r, NULL::text[] AS columns FROM %s r', CASE TG_OP WHEN 'INSERT' THEN 'fresh' ELSE 'stale' END);
 END IF;
 -- Past a few hundred rows of one table, reading the list again is cheaper.
 FOR k IN EXECUTE format('WITH touched(r,columns) AS (%s),
   notes AS (SELECT s.scope, %s AS id, columns FROM touched t, LATERAL (SELECT (t.r).*) r, LATERAL (%s) s WHERE s.scope IS NOT NULL),
   sizes AS (SELECT scope, count(*)>200 AS many FROM notes GROUP BY scope),
   noted AS (INSERT INTO c1_log(scope,source,id,columns)
     SELECT DISTINCT n.scope,%L,CASE WHEN NOT z.many THEN n.id END,CASE WHEN NOT z.many THEN n.columns END
     FROM notes n JOIN sizes z USING(scope))
   SELECT scope FROM sizes', touched, key, scopes, TG_TABLE_NAME)
 LOOP
   PERFORM pg_notify('c1_'||md5(TG_TABLE_SCHEMA),k::text);
 END LOOP;
 RETURN NULL;
END $$;

DO $$
DECLARE r record;
BEGIN
 IF current_schema() = 'public' OR to_regclass('targets') IS NULL OR to_regclass('c1_log') IS NULL THEN
   RAISE EXCEPTION 'Choose a migrated kit schema';
 END IF;
 FOR r IN
   -- Follow the workspace key through matching foreign key positions.
   -- Referencing only a parent's unrelated primary key gives no such evidence.
   WITH RECURSIVE scoped(tbl,col) AS (
     -- Authority also concerns the person who holds it.
     SELECT attrelid,attnum FROM pg_attribute WHERE (attrelid='targets'::regclass AND attname='id')
       OR (attname='actor' AND attrelid IN ('sessions'::regclass,'access'::regclass,'access_atoms'::regclass,'timed_grants'::regclass,'user_roles'::regclass,'access_group_atoms'::regclass))
     UNION
     SELECT c.conrelid, pair.child
     FROM scoped s JOIN pg_constraint c ON c.confrelid=s.tbl
     CROSS JOIN LATERAL unnest(c.conkey,c.confkey) AS pair(child,parent)
     WHERE c.contype='f' AND c.convalidated AND pair.parent=s.col
       AND c.connamespace=current_schema()::regnamespace
   ), keys AS (
     SELECT p.conrelid AS tbl, array_agg(a.attname::text ORDER BY k.n) AS cols,
       array_agg(a.attname::text ORDER BY k.n) FILTER (WHERE a.atttypid='uuid'::regtype
         AND NOT EXISTS (SELECT FROM scoped s WHERE (s.tbl,s.col)=(a.attrelid,a.attnum) AND p.conrelid<>'targets'::regclass)) AS own
     FROM pg_constraint p CROSS JOIN LATERAL unnest(p.conkey) WITH ORDINALITY k(att,n)
     JOIN pg_attribute a ON a.attrelid=p.conrelid AND a.attnum=k.att
     WHERE p.contype='p' GROUP BY p.conrelid
   )
   SELECT t.oid::regclass AS tbl, t.relname,
     (SELECT string_agg(a.attname, ',' ORDER BY a.attnum) FROM scoped s
      JOIN pg_attribute a ON (a.attrelid,a.attnum)=(s.tbl,s.col) WHERE s.tbl=t.oid) AS scopes,
     CASE WHEN cardinality(k.own)=1 THEN k.own[1] ELSE '' END AS key,
     (SELECT string_agg(format('n.%1$I=o.%1$I',c),' AND ') FROM unnest(k.cols) c) AS same,
     (SELECT 'array_remove(ARRAY['||string_agg(format('CASE WHEN n.%1$I IS DISTINCT FROM o.%1$I THEN %1$L END',a.attname),',' ORDER BY a.attnum)||'],NULL)'
      FROM pg_attribute a WHERE a.attrelid=t.oid AND a.attnum>0 AND NOT a.attisdropped) AS diff
   FROM pg_class t LEFT JOIN keys k ON k.tbl=t.oid
   WHERE t.relnamespace=current_schema()::regnamespace AND t.relkind='r'
     AND t.relname NOT IN ('c1_log','c1_migrations','receipts','c1_staged_blobs')
 LOOP
   -- A table no workspace owns gets no note. The server refuses to start if a page reads one.
   CONTINUE WHEN r.scopes IS NULL AND r.relname NOT IN ('actors','roles','role_atoms') AND to_regprocedure(format('%I(uuid)',r.relname||'_audience')) IS NULL;
   IF r.same IS NULL THEN RAISE EXCEPTION '% needs a primary key', r.tbl; END IF;
   EXECUTE format('CREATE OR REPLACE TRIGGER c1_reset AFTER TRUNCATE ON %s FOR EACH STATEMENT EXECUTE FUNCTION c1_wake()', r.tbl);
   EXECUTE format('CREATE OR REPLACE TRIGGER c1_insert AFTER INSERT ON %s REFERENCING NEW TABLE AS fresh FOR EACH STATEMENT EXECUTE FUNCTION c1_wake(%L,%L)',r.tbl,coalesce(r.scopes,''),r.key);
   EXECUTE format('CREATE OR REPLACE TRIGGER c1_delete AFTER DELETE ON %s REFERENCING OLD TABLE AS stale FOR EACH STATEMENT EXECUTE FUNCTION c1_wake(%L,%L)',r.tbl,coalesce(r.scopes,''),r.key);
   EXECUTE format('CREATE OR REPLACE TRIGGER c1_update AFTER UPDATE ON %s REFERENCING OLD TABLE AS stale NEW TABLE AS fresh FOR EACH STATEMENT EXECUTE FUNCTION c1_wake(%L,%L,%L,%L)',r.tbl,coalesce(r.scopes,''),r.key,r.same,r.diff);
 END LOOP;
END $$;

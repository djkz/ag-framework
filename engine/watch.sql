-- Install after the application tables in a dedicated kit schema.
-- Only routing hints enter NOTIFY. Shared lookups and TRUNCATE invalidate broadly.
CREATE OR REPLACE FUNCTION c1_wake() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
 channel text := 'c1_' || md5(TG_TABLE_SCHEMA);
 affected text[];
 k text;
BEGIN
 IF TG_NARGS = 0 THEN
   affected := ARRAY['*'];
 ELSIF TG_OP = 'INSERT' THEN
   affected := ARRAY[to_jsonb(NEW)->>TG_ARGV[0]];
 ELSIF TG_OP = 'DELETE' THEN
   affected := ARRAY[to_jsonb(OLD)->>TG_ARGV[0]];
 ELSE
   affected := ARRAY[to_jsonb(OLD)->>TG_ARGV[0],to_jsonb(NEW)->>TG_ARGV[0]];
 END IF;
 -- Keep one opaque stamp per scope. Equality only, never assume that
 -- transaction IDs give commit order. Moves touch both locations.
 FOR k IN SELECT DISTINCT coalesce(v,'*') FROM unnest(affected) v ORDER BY 1 LOOP
   EXECUTE format('INSERT INTO %I.c1_stamps AS prior(scope,stamp)
       VALUES ($1,pg_current_xact_id())
       ON CONFLICT (scope) DO UPDATE SET stamp=excluded.stamp
       WHERE prior.stamp IS DISTINCT FROM excluded.stamp', TG_TABLE_SCHEMA) USING k;
   PERFORM pg_notify(channel,k);
 END LOOP;
 RETURN NULL;
END $$;

DO $$
DECLARE r record;
BEGIN
 IF current_schema() = 'public' OR to_regclass('targets') IS NULL OR to_regclass('receipts') IS NULL THEN
   RAISE EXCEPTION 'Choose a dedicated kit schema';
 END IF;
 CREATE TABLE IF NOT EXISTS c1_stamps(scope text PRIMARY KEY, stamp xid8 NOT NULL);
 FOR r IN
   -- Propagate the actual workspace column through matching foreign key positions.
   -- Referencing only a parent's unrelated primary key gives no such evidence.
   WITH RECURSIVE scoped(tbl,col) AS (
     SELECT attrelid,attnum FROM pg_attribute WHERE attrelid='targets'::regclass AND attname='id'
     UNION
     SELECT c.conrelid, pair.child
     FROM scoped s JOIN pg_constraint c ON c.confrelid=s.tbl
     CROSS JOIN LATERAL unnest(c.conkey,c.confkey) AS pair(child,parent)
     WHERE c.contype='f' AND c.convalidated AND pair.parent=s.col
       AND c.connamespace=current_schema()::regnamespace
   )
   SELECT t.oid::regclass AS tbl, CASE
     WHEN t.oid IN ('sessions'::regclass,'access'::regclass,'timed_grants'::regclass) THEN 'actor'
     WHEN count(a.attname)=1 THEN min(a.attname::text)
   END AS scope_key
   FROM pg_class t
   LEFT JOIN scoped s ON s.tbl=t.oid
   LEFT JOIN pg_attribute a ON a.attrelid=t.oid AND a.attnum=s.col
   WHERE t.relnamespace=current_schema()::regnamespace AND t.relkind='r' AND t.relname <> 'c1_stamps'
   GROUP BY t.oid
 LOOP
   EXECUTE format('CREATE OR REPLACE TRIGGER c1_reset AFTER TRUNCATE ON %s FOR EACH STATEMENT EXECUTE FUNCTION c1_wake()', r.tbl);
   IF r.scope_key IS NULL THEN
     EXECUTE format('CREATE OR REPLACE TRIGGER c1_change AFTER INSERT OR UPDATE OR DELETE ON %s FOR EACH STATEMENT EXECUTE FUNCTION c1_wake()', r.tbl);
   ELSE
     EXECUTE format('CREATE OR REPLACE TRIGGER c1_change AFTER INSERT OR UPDATE OR DELETE ON %s FOR EACH ROW EXECUTE FUNCTION c1_wake(%L)',r.tbl,r.scope_key);
   END IF;
 END LOOP;
END $$;

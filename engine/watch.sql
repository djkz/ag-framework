-- Install after the application tables in a dedicated kit schema.
-- Only routing hints enter NOTIFY. Shared lookups and TRUNCATE invalidate broadly.
CREATE OR REPLACE FUNCTION c1_wake() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
 channel text := 'c1_' || md5(TG_TABLE_SCHEMA);
 previous text;
 current_key text;
BEGIN
 IF TG_NARGS = 0 THEN
   PERFORM pg_notify(channel,'*');
 ELSE
   previous := to_jsonb(OLD)->>TG_ARGV[0];
   current_key := to_jsonb(NEW)->>TG_ARGV[0];
   IF TG_OP <> 'INSERT' THEN
     PERFORM pg_notify(channel,coalesce(previous,'*'));
   END IF;
   IF TG_OP <> 'DELETE' AND (TG_OP = 'INSERT' OR previous IS DISTINCT FROM current_key) THEN
     PERFORM pg_notify(channel,coalesce(current_key,'*'));
   END IF;
 END IF;
 RETURN NULL;
END $$;

DO $$
DECLARE r record;
BEGIN
 IF current_schema() = 'public' OR to_regclass('targets') IS NULL OR to_regclass('receipts') IS NULL THEN
   RAISE EXCEPTION 'Choose a dedicated kit schema';
 END IF;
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
   WHERE t.relnamespace=current_schema()::regnamespace AND t.relkind='r'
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

-- Disposable experiment for Drill's direct, column-based views.
-- From the repo root run psql "$KIT_DB" -Xqf checks/pg-dependencies.sql
\set ON_ERROR_STOP on
BEGIN;
SELECT 'probe_' || pg_backend_pid() AS lab \gset
CREATE SCHEMA :"lab";
SET LOCAL search_path TO :"lab";
\ir ../engine/migrations/0001_engine.sql
\ir ../engine/migrations/0002_atom_rules.sql
\ir ../engine/migrations/0003_staged_blobs.sql
\ir ../engine/migrations/0004_access_hierarchy.sql
\ir ../engine/migrations/0005_access_fixes.sql
\ir ../examples/drill/migrations/0001_drill.sql
\ir ../examples/drill/views.sql
\ir ../examples/drill/demo.sql
\ir ../engine/watch.sql

-- Exercise the planner's actual subquery alongside the underlying stock view.
\set stock_sql `./kit plan drill | env -u NODE_OPTIONS bun -e "console.log((await Bun.stdin.json()).sources.stock)"`
CREATE VIEW measured_stock AS :stock_sql;

-- Materialize once, off the write path. Column zero covers table dependencies.
CREATE TEMP TABLE links AS
SELECT DISTINCT CASE WHEN v.relname='measured_stock' THEN 'read_stock'::name ELSE v.relname END AS view_name, d.refobjid AS source, a.attname AS field
FROM pg_rewrite r
JOIN pg_class v ON v.oid=r.ev_class
JOIN pg_depend d ON d.classid='pg_rewrite'::regclass AND d.objid=r.oid
  AND d.refclassid='pg_class'::regclass AND d.refobjid<>v.oid
LEFT JOIN pg_attribute a ON a.attrelid=d.refobjid AND a.attnum=d.refobjsubid
WHERE v.relnamespace=current_schema()::regnamespace AND r.rulename='_RETURN'
  AND v.relname IN ('read_stock','measured_stock','read_customers','read_reservations');

CREATE TEMP TABLE candidates (view_name name PRIMARY KEY);
CREATE FUNCTION probe() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO candidates
  SELECT view_name FROM links
  WHERE source=TG_RELID AND (TG_OP <> 'UPDATE' OR
    (to_jsonb(OLD)->field) IS DISTINCT FROM (to_jsonb(NEW)->field))
  ON CONFLICT DO NOTHING;
  RETURN NULL;
END $$;
CREATE TRIGGER probe AFTER INSERT OR UPDATE OR DELETE ON stock FOR EACH ROW EXECUTE FUNCTION probe();
CREATE TRIGGER probe AFTER INSERT OR UPDATE OR DELETE ON reservations FOR EACH ROW EXECUTE FUNCTION probe();

-- Compare the candidate set with independent, complete materializations.
CREATE TEMP VIEW results AS
  SELECT 'read_stock'::name AS view_name, jsonb_agg(s ORDER BY id) AS rows FROM measured_stock s
  UNION ALL SELECT 'read_customers',jsonb_agg(c ORDER BY id) FROM read_customers c
  UNION ALL SELECT 'read_reservations',jsonb_agg(r ORDER BY id) FROM read_reservations r;
CREATE TEMP TABLE prior AS TABLE results;
CREATE FUNCTION check_views(label text, expected name[]) RETURNS void LANGUAGE plpgsql AS $$
DECLARE possible name[]; actual name[];
BEGIN
  SELECT ARRAY(SELECT view_name FROM candidates ORDER BY 1) INTO possible;
  SELECT ARRAY(SELECT view_name FROM results r JOIN prior p USING(view_name)
               WHERE p.rows IS DISTINCT FROM r.rows ORDER BY 1) INTO actual;
  RAISE NOTICE '% candidates % changed %',label,possible,actual;
  IF possible <> expected OR NOT actual <@ possible THEN RAISE EXCEPTION 'Unexpected candidates'; END IF;
  TRUNCATE prior, candidates;
  INSERT INTO prior TABLE results;
END $$;

DO $$
DECLARE alice uuid := (SELECT id FROM actors WHERE name='Alice');
        place uuid := (SELECT id FROM targets WHERE title='Downtown');
BEGIN
  UPDATE stock SET units=units+1 WHERE target_id=place;
  PERFORM check_views('stock', ARRAY['read_stock']::name[]);
  INSERT INTO reservations(target_id,inventory,owner_id)
    SELECT place,id,alice FROM read_stock WHERE target_id=place AND name='Drill';
  PERFORM check_views('first', ARRAY['read_customers','read_reservations','read_stock']::name[]);
  INSERT INTO reservations(target_id,inventory,owner_id)
    SELECT place,id,alice FROM read_stock WHERE target_id=place AND name='Circular saw';
  PERFORM check_views('second', ARRAY['read_customers','read_reservations','read_stock']::name[]);
  UPDATE reservations SET released_at=now() WHERE owner_id=alice;
  PERFORM check_views('release', ARRAY['read_reservations','read_stock']::name[]);
  UPDATE reservations SET cancelled=true WHERE owner_id=alice;
  PERFORM check_views('cancel flag', ARRAY['read_reservations']::name[]);
  DELETE FROM reservations;
  PERFORM check_views('delete', ARRAY['read_customers','read_reservations','read_stock']::name[]);
END $$;
ROLLBACK;

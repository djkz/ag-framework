-- Follow the mounted views through nested views. UNION collapses duplicate column edges.
WITH RECURSIVE sources(root, relation) AS (
  SELECT name, to_regclass(format('%I.%I',current_schema(),name))::oid
  FROM unnest($1::text[]) AS roots(name)
  UNION
  SELECT s.root, d.refobjid
  FROM sources s
  JOIN pg_rewrite r ON r.ev_class=s.relation AND r.rulename='_RETURN'
  JOIN pg_depend d ON d.classid='pg_rewrite'::regclass AND d.objid=r.oid
    AND d.refclassid='pg_class'::regclass AND d.refobjid<>s.relation
), triggers AS (
  SELECT * FROM pg_trigger
  WHERE tgfoid=to_regprocedure('c1_wake()') AND tgenabled IN ('O','A')
    AND tgqual IS NULL AND tgattr=''::int2vector
), routes AS (
  SELECT s.root, t.oid::regclass::text AS source,
    CASE WHEN w.tgnargs=1 THEN convert_from(trim(trailing '\x00'::bytea FROM w.tgargs),'UTF8')
         WHEN w.tgnargs=0 THEN '*' END AS wake,
    CASE
      WHEN t.oid IS NULL THEN 'missing relation'
      WHEN t.relnamespace<>current_schema()::regnamespace THEN 'external schema'
      WHEN t.relkind<>'r' THEN 'unsupported source'
      WHEN w.oid IS NULL THEN 'missing or inactive c1_change'
      WHEN z.oid IS NULL THEN 'missing or inactive c1_reset'
    END AS gap
  FROM sources s
  LEFT JOIN pg_class t ON t.oid=s.relation
  -- AFTER INSERT, DELETE and UPDATE (4+8+16), optionally FOR EACH ROW (+1).
  LEFT JOIN triggers w ON w.tgrelid=t.oid AND w.tgname='c1_change'
    AND ((w.tgtype=28 AND w.tgnargs=0) OR (w.tgtype=29 AND w.tgnargs=1))
  LEFT JOIN triggers z ON z.tgrelid=t.oid AND z.tgname='c1_reset' AND z.tgtype=32
  WHERE t.relkind IS DISTINCT FROM 'v' OR t.relnamespace<>current_schema()::regnamespace
)
SELECT jsonb_strip_nulls(to_jsonb(r)), gap IS NULL FROM routes r ORDER BY root,source

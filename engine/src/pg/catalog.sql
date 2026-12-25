-- Every table and column behind each mounted view, how a change to it reaches an
-- open page, and whether the notes that announce it are installed.
WITH RECURSIVE reads(root, relation, col) AS (
  SELECT name, to_regclass(format('%I.%I',current_schema(),name))::oid, 0
  FROM unnest($1::text[]) AS roots(name)
  UNION
  -- A view inside a view counts with every column it reads.
  SELECT s.root, d.refobjid, d.refobjsubid
  FROM reads s
  JOIN pg_rewrite r ON r.ev_class=s.relation AND r.rulename='_RETURN'
  JOIN pg_depend d ON d.classid='pg_rewrite'::regclass AND d.objid=r.oid
    AND d.refclassid='pg_class'::regclass AND d.refobjid<>s.relation
), sources AS (
  SELECT root, relation, bool_or(col=0) AS whole, array_agg(col) AS cols FROM reads GROUP BY root, relation
), parents(child, ancestor) AS (
  SELECT conrelid, confrelid FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid<>confrelid
  UNION
  SELECT p.child, f.confrelid FROM parents p
  JOIN pg_constraint f ON f.contype='f' AND f.convalidated AND f.conrelid=p.ancestor AND f.confrelid<>p.child
), triggers AS (
  SELECT tgrelid, tgname, string_to_array(encode(tgargs,'escape'),'\000') AS args FROM pg_trigger
  WHERE tgfoid=to_regprocedure('c1_wake()') AND tgenabled IN ('O','A')
    AND tgqual IS NULL AND tgattr=''::int2vector
    -- After the statement: insert 4, delete 8, update 16, truncate 32.
    AND (tgname,tgtype) IN (('c1_insert',4),('c1_delete',8),('c1_update',16),('c1_reset',32))
), routes AS (
  SELECT s.root, t.oid::regclass::text AS source,
    coalesce(nullif(w.args[1],''),CASE WHEN w.args IS NOT NULL THEN 'audience' END) AS wake,
    (SELECT coalesce(array_agg(a.attname::text ORDER BY a.attnum), ARRAY[]::text[]) FROM pg_attribute a
      WHERE a.attrelid=t.oid AND a.attnum>0 AND NOT a.attisdropped AND (s.whole OR a.attnum=ANY(s.cols))) AS columns,
    CASE
      WHEN s.root='read_'||t.relname AND w.args[2]<>'' THEN 'row'
      WHEN EXISTS (SELECT FROM parents p WHERE p.ancestor=t.oid
        AND p.child=to_regclass(format('%I.%I',current_schema(),substr(s.root,6)))) THEN 'parent'
      ELSE 'list'
    END AS follow,
    CASE
      WHEN t.oid IS NULL THEN 'missing relation'
      WHEN t.relnamespace<>current_schema()::regnamespace THEN 'external schema'
      WHEN t.relkind<>'r' THEN 'unsupported source'
      WHEN (SELECT count(*) FROM triggers x WHERE x.tgrelid=t.oid)<>4
        THEN 'no workspace owns this table, or its c1_ triggers are missing or inactive'
    END AS gap
  FROM sources s
  LEFT JOIN pg_class t ON t.oid=s.relation
  LEFT JOIN triggers w ON w.tgrelid=t.oid AND w.tgname='c1_insert'
  WHERE t.relkind IS DISTINCT FROM 'v' OR t.relnamespace<>current_schema()::regnamespace
)
SELECT root, source, wake, columns, follow, gap FROM routes r ORDER BY root,source

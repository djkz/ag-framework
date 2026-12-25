-- A request is unique within an actor's target. Only the two scope
-- columns reference other entities. A receipt cannot invalidate a read.
WITH keys AS (
 SELECT c.contype, c.confrelid,
   ARRAY(SELECT attname::text FROM unnest(c.conkey) WITH ORDINALITY k(num,ord)
     JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.num ORDER BY ord) AS cols,
   c.confkey
 FROM pg_constraint c
 WHERE c.conrelid='receipts'::regclass AND c.convalidated AND NOT c.condeferrable
)
SELECT EXISTS (SELECT FROM keys WHERE contype='p' AND cols=$1::text[])
 AND NOT EXISTS (
   SELECT FROM (VALUES ('actor','actors'::regclass), ('target','targets'::regclass)) fk(col,tbl)
   WHERE NOT EXISTS (
      SELECT FROM keys k JOIN pg_attribute parent ON parent.attrelid=k.confrelid
      WHERE k.contype='f' AND k.cols=ARRAY[fk.col] AND k.confrelid=fk.tbl
        AND parent.attname='id' AND k.confkey=ARRAY[parent.attnum]
   )
 )
 AND NOT EXISTS (
    SELECT FROM pg_trigger WHERE tgrelid='receipts'::regclass AND tgenabled IN ('O','A')
     AND tgfoid=to_regprocedure('c1_wake()') AND (tgtype & 28)<>0
 )

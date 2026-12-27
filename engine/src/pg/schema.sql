-- Exact scoped/shared parents authorize joins. Paired FK columns only carry identity.
SELECT c.relname, c.relkind='v', a.attname, format_type(a.atttypid,a.atttypmod), a.attnotnull, a.atttypid,
       (SELECT p.relname FROM pg_constraint fk
          JOIN pg_class p ON p.oid=fk.confrelid AND p.relnamespace=c.relnamespace
          JOIN pg_attribute id ON id.attrelid=p.oid AND id.attname='id'
          LEFT JOIN pg_attribute s ON s.attrelid=c.oid AND s.attname='target_id'
          LEFT JOIN pg_attribute d ON d.attrelid=p.oid AND d.attname='target_id'
         WHERE fk.conrelid=c.oid AND fk.contype='f' AND fk.convalidated AND NOT fk.condeferrable
           AND ((fk.conkey=ARRAY[a.attnum] AND fk.confkey=ARRAY[id.attnum])
             OR (fk.conkey=ARRAY[s.attnum,a.attnum] AND fk.confkey=ARRAY[d.attnum,id.attnum]))),
       (SELECT DISTINCT ARRAY[p.relname::text, dest.attname::text]
           FROM pg_constraint fk
           JOIN pg_class p ON p.oid=fk.confrelid AND p.relnamespace=c.relnamespace
           CROSS JOIN LATERAL unnest(fk.conkey, fk.confkey) AS pair(src,dst)
           JOIN pg_attribute dest ON dest.attrelid=p.oid AND dest.attnum=pair.dst
          WHERE fk.conrelid=c.oid AND fk.contype='f' AND fk.convalidated AND NOT fk.condeferrable
            AND pair.src=a.attnum AND a.atttypid='uuid'::regtype AND a.attname NOT IN ('target_id','target')
          ORDER BY 1 LIMIT 1),
       (SELECT coalesce(array_agg(pa.attname::text ORDER BY u.ord), ARRAY[]::text[])
          FROM pg_constraint pk
          CROSS JOIN LATERAL unnest(pk.conkey) WITH ORDINALITY AS u(attnum, ord)
          JOIN pg_attribute pa ON pa.attrelid=c.oid AND pa.attnum=u.attnum
         WHERE pk.conrelid=c.oid AND pk.contype='p')
FROM pg_class c JOIN pg_attribute a ON a.attrelid=c.oid
WHERE c.relnamespace=current_schema()::regnamespace AND c.relkind IN ('r','v') AND c.relname NOT LIKE 'c1~_%' ESCAPE '~'
  AND a.attnum>0 AND NOT a.attisdropped
ORDER BY c.relname COLLATE "C",a.attnum

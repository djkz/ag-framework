CREATE OR REPLACE FUNCTION c1_has(a uuid, t uuid, k text, need c1_reach DEFAULT 'whole') RETURNS boolean
LANGUAGE sql STABLE SET search_path FROM CURRENT AS $$
 SELECT (
   NOT EXISTS(
     SELECT 1 FROM c1_known_atoms ka
     WHERE ka.atom=k AND ka.feature<>''
       AND NOT EXISTS(SELECT 1 FROM target_features tf WHERE tf.target_id=t AND tf.feature=ka.feature)
   )
 ) AND (
   CASE WHEN k='read' THEN EXISTS(SELECT FROM access g WHERE g.actor=a AND g.target=t AND g.read_reach>=need)
        ELSE EXISTS(SELECT FROM access_atoms g WHERE g.actor=a AND g.target=t AND g.atom=k AND g.reach>=need) END
   OR EXISTS(
     SELECT FROM user_roles ur
     JOIN role_atoms ra ON ra.role=ur.role
     WHERE ur.actor=a AND ur.target=t
       AND ra.atom=k
       AND (
         (ur.scope_group IS NULL AND ra.reach>=need)
         OR (
           ur.scope_group IS NOT NULL
           AND need='own'
           AND (
             ra.reach='own'
             OR EXISTS(SELECT FROM group_members gm WHERE gm.target_id=ur.target AND gm.group_id=ur.scope_group)
           )
         )
       )
   )
   OR (
     need='own'
     AND EXISTS(
       SELECT FROM access_group_atoms aga
       JOIN group_members gm ON gm.target_id=aga.target AND gm.group_id=aga.group_id
       WHERE aga.actor=a AND aga.target=t AND aga.atom=k
     )
   )
   OR EXISTS(
     SELECT FROM timed_grants g
     WHERE g.actor=a AND g.target=t AND g.atom=k
       AND g.starts_at<=statement_timestamp() AND g.ends_at>statement_timestamp()
   )
 )
$$;

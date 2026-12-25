-- The active reservation is the durable work item. A local inbox stands in for delivery.
WITH due AS (
 SELECT r.target_id,r.id,r.owner_id FROM reservations r
 WHERE active AND NOT EXISTS (SELECT 1 FROM inbox i WHERE i.reservation=r.id)
 ORDER BY number FOR UPDATE OF r SKIP LOCKED
)
INSERT INTO inbox(target_id,reservation,recipient) SELECT target_id,id,owner_id FROM due
 ON CONFLICT (reservation) DO NOTHING;

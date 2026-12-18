-- The active reservation is the durable work item. A local inbox stands in for delivery.
WITH due AS (
 SELECT r.id,r.customer FROM reservations r
 WHERE released_at IS NULL AND NOT EXISTS (SELECT 1 FROM inbox i WHERE i.reservation=r.id)
 ORDER BY number FOR UPDATE OF r SKIP LOCKED
)
INSERT INTO inbox(reservation,recipient) SELECT id,customer FROM due
 ON CONFLICT (reservation) DO NOTHING;

-- The projection adds the authorized desk-wide count to these stock rows.
CREATE VIEW read_stock AS
 SELECT i.target_id, e.name AS sort_key,
        i.id, i.equipment AS equipment_id, e.name, i.units
 FROM stock i JOIN equipment e ON e.id = i.equipment;

-- Directory of holders within the caller's visible history only.
CREATE VIEW read_customers AS
 SELECT DISTINCT r.target_id, a.id AS owner_id, a.name AS sort_key,
        a.id, a.name
 FROM reservations r JOIN actors a ON a.id = r.owner_id;

CREATE VIEW read_reservations AS
 SELECT r.target_id, r.owner_id, -r.number AS sort_key,
        r.id, r.number, r.inventory, r.owner_id AS customer_id, r.cancelled,
        r.active, i.reservation IS NOT NULL AS reminded
 FROM reservations r
 LEFT JOIN inbox i ON (i.target_id, i.reservation) = (r.target_id, r.id);

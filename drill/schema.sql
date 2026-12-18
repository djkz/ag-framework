CREATE TABLE equipment (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(), name text UNIQUE NOT NULL
);
CREATE TABLE inventory (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(), desk uuid NOT NULL REFERENCES targets,
 equipment uuid NOT NULL REFERENCES equipment, units integer NOT NULL CHECK(units>=0),
 UNIQUE(desk,equipment), UNIQUE(desk,id)
);
CREATE TABLE reservations (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(), number bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
 desk uuid NOT NULL, inventory uuid NOT NULL, customer uuid NOT NULL REFERENCES actors,
 released_at timestamptz, cancelled boolean NOT NULL DEFAULT false CHECK (NOT cancelled OR released_at IS NOT NULL),
 FOREIGN KEY(desk,inventory) REFERENCES inventory(desk,id)
);
CREATE INDEX active_stock ON reservations(inventory) WHERE released_at IS NULL;
CREATE INDEX reservation_history ON reservations(desk,number DESC);
CREATE TABLE inbox (
 reservation uuid PRIMARY KEY REFERENCES reservations, recipient uuid NOT NULL REFERENCES actors,
 delivered_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO actors(name,password_hash) VALUES
 ('Alice','$argon2id$v=19$m=19456,t=2,p=1$A5iiYkDFFzXUbLUoBa5kHA$EZnQsTpZ6ht2obG01ftNiV8vCdF/+4T/mQZKdZ/TkF0'),
 ('Bob','$argon2id$v=19$m=19456,t=2,p=1$GwbK6fjw9rfWKkFsjFbA2Q$3HHzpxevlHVaob9Of0BlP5t290WjobtHQgxDnQAaJxY'),
 ('Staff','$argon2id$v=19$m=19456,t=2,p=1$t+OcInPYDWFQ+WjOi7PC0g$wNEai7D9Z8gF0lpMmbJ+jwUAkNWGwbGGJh/Jpdj/s0Y');
INSERT INTO targets(title) VALUES ('Downtown'),('North');
INSERT INTO access SELECT u.id,t.id,g.permissions FROM (VALUES
 ('Alice','{"reserve":true,"cancel":true,"read_queue":false,"release":false}'::jsonb),
 ('Bob','{"reserve":true,"cancel":true,"read_queue":false,"release":false}'::jsonb),
 ('Staff','{"reserve":false,"read_queue":true,"release":true}'::jsonb)
) g(alias,permissions) JOIN actors u ON u.name=g.alias CROSS JOIN targets t;
INSERT INTO equipment(name) VALUES ('Drill'), ('Circular saw'), ('Sander');
INSERT INTO inventory(desk,equipment,units)
 SELECT t.id,e.id,f.units FROM (VALUES
 ('Downtown','Drill',1),('Downtown','Circular saw',2),('Downtown','Sander',0),
 ('North','Drill',3),('North','Circular saw',0),('North','Sander',1)
 ) f(title,item,units) JOIN targets t ON t.title=f.title JOIN equipment e ON e.name=f.item;

-- Counts include every holder. History has a separate owner scope.
CREATE VIEW read_stock AS
 SELECT i.desk AS target_id, NULL::uuid AS owner_id, e.name AS sort_key,
        i.id,i.equipment AS equipment_id,e.name,i.units,
        (SELECT count(*) FROM reservations r
         WHERE r.inventory=i.id AND r.released_at IS NULL) AS active
 FROM inventory i JOIN equipment e ON e.id=i.equipment;

-- Directory of holders within the caller's visible history only.
CREATE VIEW read_customers AS
 SELECT DISTINCT r.desk AS target_id, a.id AS owner_id, a.name AS sort_key,
        a.id, a.name
 FROM reservations r JOIN actors a ON a.id=r.customer;

CREATE VIEW read_reservations AS
 SELECT r.desk AS target_id, r.customer AS owner_id, -r.number AS sort_key,
        r.id,r.number,r.inventory,r.customer AS customer_id,r.cancelled,
        r.released_at IS NULL AS active,i.reservation IS NOT NULL AS reminded
 FROM reservations r
 LEFT JOIN inbox i ON i.reservation=r.id;

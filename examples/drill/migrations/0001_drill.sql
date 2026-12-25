INSERT INTO c1_known_atoms(atom)
 VALUES ('read'), ('reserve'), ('release'), ('read_queue'), ('cancel')
 ON CONFLICT DO NOTHING;

CREATE TABLE equipment (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
 name text UNIQUE NOT NULL
);

CREATE TABLE stock (
 target_id uuid NOT NULL REFERENCES targets,
 id uuid NOT NULL DEFAULT gen_random_uuid(),
 equipment uuid NOT NULL REFERENCES equipment,
 units integer NOT NULL CHECK(units >= 0),
 PRIMARY KEY(target_id, id),
 UNIQUE(id),
 UNIQUE(target_id, equipment)
);

CREATE TABLE reservations (
 target_id uuid NOT NULL,
 id uuid NOT NULL DEFAULT gen_random_uuid(),
 number bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
 inventory uuid NOT NULL,
 owner_id uuid NOT NULL REFERENCES actors,
 released_at timestamptz,
 active boolean NOT NULL DEFAULT true,
 cancelled boolean NOT NULL DEFAULT false CHECK(NOT cancelled OR NOT active),
 PRIMARY KEY(target_id, id),
 UNIQUE(id),
 FOREIGN KEY(target_id, inventory) REFERENCES stock(target_id, id)
);
CREATE INDEX active_stock ON reservations(inventory) WHERE active;
CREATE INDEX reservation_history ON reservations(target_id, number DESC);

CREATE FUNCTION sync_reservation_release() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.released_at IS NOT NULL THEN NEW.active := false; END IF;
 IF NOT NEW.active AND NEW.released_at IS NULL THEN NEW.released_at := clock_timestamp(); END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER sync_reservation_release
 BEFORE INSERT OR UPDATE ON reservations
 FOR EACH ROW EXECUTE FUNCTION sync_reservation_release();

CREATE FUNCTION equipment_audience(item uuid) RETURNS SETOF uuid LANGUAGE sql STABLE AS $$
 SELECT DISTINCT target_id FROM stock WHERE equipment = item
$$;

CREATE TABLE inbox (
 target_id uuid NOT NULL,
 reservation uuid PRIMARY KEY,
 recipient uuid NOT NULL REFERENCES actors,
 delivered_at timestamptz NOT NULL DEFAULT now(),
 FOREIGN KEY(target_id, reservation) REFERENCES reservations(target_id, id)
);

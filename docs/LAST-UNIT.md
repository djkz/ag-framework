# Building the reservation app, v2

The first reservation app made the decision easy to read in TypeScript.

```ts
export function reserve(stock: Stock, customer: Customer) {
	const item = availableEquipment(stock);
	return item ? reservationFor(item, customer) : null;
}
```

You can read that aloud. Find an available item. If you find one, make a reservation for this customer.

The harder part was in `client.tsx`. It chose a desk, managed confirmation, matched replies to requests and recovered interrupted work. How many of those decisions would another feature have to repeat?

Let's build the same pickup desk in Rust. Alice and Bob can both see the last Downtown drill. Either can review it. Only one gets it. Staff can release that exact reservation. We'll also lose Alice's confirmation, give the drill to Bob, and see what Alice gets when she retries.

The shortest route through the code is [the decision](../examples/drill/src/model.rs), [the database adapter](../examples/drill/src/store.rs), then [the page](../examples/drill/src/view.rs). If you've built the TypeScript version, skip ahead to [the evidence](#7-ask-the-inspector-then-break-the-app) or [the design tradeoffs](#what-did-we-actually-subtract).

## Start with the kit

Follow the [toolchain and database setup](START.md#run-locally) in the framework checkout. Keep the demo database running. These commands create a sibling project, copy the independent benchmark checks, and borrow the starter’s package settings. All the application code you need to write appears below.

```sh
export PATH="$PWD/.lab/wasm/bin:$PATH"
./kit new ../my-desk
cp checks/drill.mjs checks/drill-change.mjs checks/resident.mjs checks/agent.mjs ../my-desk/checks/
mkdir -p ../my-desk/examples/mcp
cp examples/mcp/{client.mjs,package.json,bun.lock} ../my-desk/examples/mcp/
mkdir -p ../my-desk/examples/drill/src
cp examples/drill/Cargo.toml ../my-desk/examples/drill/
cd ../my-desk
env -u NODE_OPTIONS bun install --frozen-lockfile
sed 's/^members = .*/members = ["engine","starter","examples\/drill"]/' Cargo.toml > Cargo.next
mv Cargo.next Cargo.toml
```

You can also read along in the [finished package](../examples/drill). The links point to that copy. File paths in the instructions are relative to your new project.

The manifest enables the native MCP transport. The `#[tool]` descriptions below expose each command. The Rust payload supplies the input schema. [Agent access](START.md#expose-commands-over-mcp) still depends on what the caller may do at that desk.

## 1. Define the business in [model.rs](../examples/drill/src/model.rs)

Start with the question Bob asks after Alice gets the drill. How many units are left?

```rust
#[calculation(available = units.saturating_sub(active))]
```

Put that attribute on the keyed `Stock` struct. It creates the Rust method `stock.available()` for the browser and server. You can inspect the equivalent SQL in `./kit plan drill`. The ordinary read sends the two inputs once and both sides can compute the answer.

There is one unit and one active reservation. Bob sees zero available even though **his own reservation list is empty**. That gives us two different facts to carry through the app. Stock needs a count for the whole desk. History needs only the reservations this person can read.

One more question affects Reserve. Does this person already hold the item? Let each active reservation marked `mine` contribute its inventory ID to `MyHold`. The desk can then look up a count for each item. The model derives `c1::Replicated` so a live change replaces the old contribution automatically. The desk-wide stock count still comes from SQL because this person cannot see everyone’s reservations. On `Desk`, the declaration `#[target_count(stock.active = reservations.inventory if active, scope = desk)]` publishes one number per stock row. It explicitly allows every reader of that stock to see the total at their desk. The queue grant still controls who can see the underlying bookings.

Create `examples/drill/src/model.rs` with the following definitions. The folded block includes the calculation above. Append the decision immediately below it.

<details>
<summary>First half of model.rs · the complete data types and lookups</summary>

```rust
use c1::{Permissions, Policy, Records, Resource, Rows};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
pub struct InventoryId(pub Uuid);
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
pub struct ReservationId(pub Uuid);
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CustomerId(pub Uuid);
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EquipmentId(pub Uuid);

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
pub struct Customer {
    pub id: CustomerId,
    pub name: String,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Atom {
    Reserve,
    Release,
    ReadQueue,
    Cancel,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
#[calculation(available = units.saturating_sub(active))]
pub struct Stock {
    pub id: InventoryId,
    pub equipment_id: EquipmentId,
    pub name: String,
    pub units: u32,
    pub active: u32,
}
impl Stock {
    fn available_unit(&self) -> Result<AvailableUnit, Refusal> {
        if self.available() == 0 {
            return Err(Refusal::Unavailable);
        }
        Ok(AvailableUnit(self.id))
    }
}
#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Keyed)]
#[calculation(held_by_me = mine && active)]
#[calculation(pickup_reminded = active && reminded)]
pub struct Reservation {
    pub id: ReservationId,
    pub number: i64,
    pub inventory: InventoryId,
    pub customer_id: CustomerId,
    mine: bool,
    pub cancelled: bool,
    pub active: bool,
    pub reminded: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MyHold(InventoryId);
impl c1::Membership<Reservation> for MyHold {
    fn group(row: &Reservation) -> Option<Self> {
        row.held_by_me().then_some(MyHold(row.inventory))
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize, c1::Replicated)]
// Publish the count to everyone at this desk. Holder identities stay scoped.
#[target_count(stock.active = reservations.inventory if active, scope = desk)]
pub struct Desk {
    pub title: String,
    pub actor: String,
    access: Permissions<Atom>,
    pub stock: Rows<Stock>,
    pub customers: Rows<Customer>,
    pub reservations: Rows<Reservation, MyHold>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
pub enum Command {
    #[tool("Reserve one unit by inventory ID.")]
    Reserve(InventoryId),
    #[tool("Release a reservation as staff.")]
    Release(ReservationId),
    #[tool("Cancel your own reservation.")]
    Cancel(ReservationId),
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Refusal {
    Forbidden,
    Unavailable,
    AlreadyReserved,
    NoLongerActive,
}

pub struct AvailableUnit(InventoryId);
impl AvailableUnit {
    pub fn inventory(self) -> InventoryId {
        self.0
    }
}
pub enum Change {
    Reserve(AvailableUnit),
    Release(ReservationId),
    Cancel(ReservationId),
}

pub struct Booking<'a> {
    pub source: c1::Origin<'a, Desk>,
    pub stock: &'a Stock,
    pub customer: &'a Customer,
    pub location: &'a str,
    pub reservation: &'a Reservation,
}

#[derive(Default)]
pub struct BookingHistory<'a> {
    pub current: Vec<Booking<'a>>,
    pub past: Vec<Booking<'a>>,
}

pub enum ReservationState {
    Reserved,
    Released,
    Cancelled,
}

impl Reservation {
    pub fn state(&self) -> ReservationState {
        if self.cancelled {
            ReservationState::Cancelled
        } else if self.active {
            ReservationState::Reserved
        } else {
            ReservationState::Released
        }
    }
}

pub enum History {
    Personal,
    Queue,
}
```

</details>

A drill is a record. A customer reserves a particular inventory row, which pairs the equipment with a desk. The label can change while a review is open. The inventory ID stays the same. A new row with the old name is a different target.

Staff release a particular reservation. If staff could send `Release(Drill)`, an old button could accidentally release Bob's new booking.

```rust
impl Desk {
    pub fn history(&self) -> History {
        if self.access.holds(Atom::ReadQueue) {
            History::Queue
        } else {
            History::Personal
        }
    }

    pub fn inventory(&self, id: InventoryId) -> Option<&Stock> {
        self.stock.get(id)
    }
    pub fn reservation(&self, id: ReservationId) -> Option<&Reservation> {
        self.reservations.get(id)
    }
    fn already_reserved(&self, id: InventoryId) -> bool {
        self.reservations.count(MyHold(id)) > 0
    }
    fn reserve(&self, id: InventoryId) -> Result<Change, Refusal> {
        let stock = self.inventory(id).ok_or(Refusal::Unavailable)?;
        let unit = stock.available_unit()?;
        if self.already_reserved(id) {
            return Err(Refusal::AlreadyReserved);
        }
        Ok(Change::Reserve(unit))
    }
    fn active(&self, id: ReservationId) -> Result<ReservationId, Refusal> {
        self.reservation(id)
            .filter(|r| r.active)
            .map(|r| r.id)
            .ok_or(Refusal::NoLongerActive)
    }
}
impl Resource for Desk {
    const NAME: &'static str = "drill";
    type Command = Command;
    type Change = Change;
    type Refusal = Refusal;
    type Atom = Atom;
    const DENIED: Refusal = Refusal::Forbidden;

    fn permissions(&self) -> &Permissions<Atom> {
        &self.access
    }

    fn policy(&self, command: &Command) -> Policy<Atom> {
        match *command {
            Command::Reserve(_) => Policy::Target(Atom::Reserve),
            Command::Release(_) => Policy::Both(Atom::Release, Atom::ReadQueue),
            Command::Cancel(id) => Policy::Own {
                atom: Atom::Cancel,
                owner_matches: self.reservation(id).is_some_and(|r| r.mine),
            },
        }
    }

    fn transition(&self, command: &Command) -> Result<Change, Refusal> {
        match *command {
            Command::Reserve(id) => self.reserve(id),
            Command::Release(id) => self.active(id).map(Change::Release),
            Command::Cancel(id) => self.active(id).map(Change::Cancel),
        }
    }
}

// Only the authorized, cross-desk read can provide these facts.
pub trait ReadsBookings {
    fn bookings(&self) -> impl Iterator<Item = Booking<'_>>;
}

impl ReadsBookings for Records<Desk> {
    fn bookings(&self) -> impl Iterator<Item = Booking<'_>> {
        self.iter().flat_map(|desk| {
            desk.model
                .reservations
                .iter()
                .map(move |reservation| Booking {
                    source: desk.origin(),
                    location: &desk.model.title,
                    stock: desk
                        .model
                        .inventory(reservation.inventory)
                        .expect("checked inventory reference"),
                    customer: desk
                        .model
                        .customers
                        .get(reservation.customer_id)
                        .expect("checked customer reference"),
                    reservation,
                })
        })
    }
}

// Names are presentation. Two distinct keys must never collapse into one history.
pub type Histories<'a> = Vec<(&'a str, BookingHistory<'a>)>;
pub fn customers(data: &impl ReadsBookings) -> Histories<'_> {
    grouped(data, |b| (b.customer.id, &b.customer.name))
}
pub fn equipment_history(data: &impl ReadsBookings) -> Histories<'_> {
    grouped(data, |b| (b.stock.equipment_id, &b.stock.name))
}
fn grouped<'a, K: Ord>(
    data: &'a impl ReadsBookings,
    key: impl Fn(&Booking<'a>) -> (K, &'a str),
) -> Histories<'a> {
    let mut groups = BTreeMap::new();
    for b in data.bookings() {
        let (id, label) = key(&b);
        let (_, history) = groups
            .entry(id)
            .or_insert_with(|| (label, BookingHistory::default()));
        match b.reservation.state() {
            ReservationState::Reserved => history.current.push(b),
            ReservationState::Released | ReservationState::Cancelled => history.past.push(b),
        }
    }
    for (_, history) in groups.values_mut() {
        for list in [&mut history.current, &mut history.past] {
            list.sort_by_key(|b| std::cmp::Reverse(b.reservation.number));
        }
    }
    let mut result: Histories = groups.into_values().collect();
    result.sort_by_key(|(name, _)| *name);
    result
}

pub fn validate_queues(data: &Records<Desk>) -> Result<(), &'static str> {
    let mut ids = BTreeSet::new();
    let mut items = BTreeSet::new();
    let mut actor = None;
    let mut customers = BTreeMap::new();
    let mut equipment = BTreeMap::new();
    for desk in data.iter() {
        if actor
            .replace(&desk.model.actor)
            .is_some_and(|a| a != &desk.model.actor)
        {
            return Err("Mixed actors");
        }
        for holder in &desk.model.customers {
            if customers
                .insert(holder.id, &holder.name)
                .is_some_and(|old| old != &holder.name)
            {
                return Err("Inconsistent customer identity");
            }
        }
        for item in &desk.model.stock {
            if !items.insert(item.id) {
                return Err("Duplicate inventory");
            }
            if equipment
                .insert(item.equipment_id, &item.name)
                .is_some_and(|old| old != &item.name)
            {
                return Err("Inconsistent equipment identity");
            }
            if item.active > item.units {
                return Err("Overbooked inventory");
            }
        }
        for r in &desk.model.reservations {
            if !ids.insert(r.id) || (r.active && r.cancelled) {
                return Err("Invalid reservation");
            }
            if desk.model.customers.get(r.customer_id).is_none() {
                return Err("Incomplete customer reference");
            }
        }
    }
    Ok(())
}
```

Read `policy` and `transition` separately. The [framework](../engine/src/policy.rs) checks the policy before it runs a transition. Exhaustive matches require a decision for each new command. Avoid wildcard arms here. Cancel requires both the desk’s cancel grant and ownership of that exact booking. The database computes `mine` from the signed-in actor's ID.

Now consider the two Downtown saws. A customer can hold one active reservation for each kind of equipment at each desk. After Alice takes a saw, both customers see **1 available**. Alice sees **You already reserved this item.** Bob can take the other saw, even if a queue grant lets Bob see Alice’s reservation. The `already_reserved` calculation checks ownership, active state and the desk’s inventory ID. When stock runs out, everyone with reserve permission sees **Unavailable**.

Try following the paths with the wrong grant. Alice can know a reservation ID and still be refused a release. Staff can see a free drill and still be refused a reservation.

The TypeScript version used a branded value to carry the result of `availableEquipment`. In Rust the private constructor of `AvailableUnit` gives us the same constraint. The store receives a grant containing the transaction, actor and target scope, and admitted change. A raw inventory ID cannot stand in for an available unit. The server runs the decision again because a value observed in the browser can expire.

## 2. Connect Postgres in [migrations](../examples/drill/migrations/0001_drill.sql), [views.sql](../examples/drill/views.sql) and [store.rs](../examples/drill/src/store.rs)

Start at login. The [host](../engine/src/pg/account.rs) checks the password and creates a session. That answers who is asking. To answer where they may work, the kit lists only targets with an `access` row for that person. Each row carries the rights for that desk. Alice can reserve at one desk and have no access at another.

The desk defines four permission atoms. `read_queue` widens history to everyone at the desk. Reserve requires `reserve`. Release requires `read_queue` and `release`. Cancel requires `cancel` on the owner's own booking. Missing atoms confer no authority. Giving Bob queue visibility lets Bob see Alice's booking while leaving release unavailable. The [transaction](../engine/src/pg.rs) reads the current grant again under lock before it checks a command or returns a receipt.

Now give the desk real stock. The starter already has actors, sessions, targets, access grants and a receipt journal. A target in this app is a pickup desk. The fixture adds two desks and three people. A separate inbox will let us test reminders later.

<details>
<summary>Create examples/drill/schema.sql · tables and starting data</summary>

```sql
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
 released_at timestamptz,
 active boolean GENERATED ALWAYS AS (released_at IS NULL) STORED,
 cancelled boolean NOT NULL DEFAULT false CHECK (NOT cancelled OR NOT active),
 FOREIGN KEY(desk,inventory) REFERENCES inventory(desk,id)
);
CREATE INDEX active_stock ON reservations(inventory) WHERE active;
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

-- The projection adds the authorized desk-wide count to these stock rows.
CREATE VIEW read_stock AS
 SELECT i.desk AS target_id, NULL::uuid AS owner_id, e.name AS sort_key,
        i.id,i.equipment AS equipment_id,e.name,i.units
 FROM inventory i JOIN equipment e ON e.id=i.equipment;

-- Directory of holders within the caller's visible history only.
CREATE VIEW read_customers AS
 SELECT DISTINCT r.desk AS target_id, a.id AS owner_id, a.name AS sort_key,
        a.id, a.name
 FROM reservations r JOIN actors a ON a.id=r.customer;

CREATE VIEW read_reservations AS
 SELECT r.desk AS target_id, r.customer AS owner_id, -r.number AS sort_key,
        r.id,r.number,r.inventory,r.customer AS customer_id,r.cancelled,
        r.active,i.reservation IS NOT NULL AS reminded
 FROM reservations r
 LEFT JOIN inbox i ON i.reservation=r.id;
```

</details>

The database defines `reservations.active` once from `released_at`. The count, the history read, both closing writes and the reminder job use it. Keep the count itself out of `read_stock`. The reader adds the subquery from `Desk` and rejects a second producer of that field. Reservations carry a typed customer ID. The customer view returns one name per holder at a desk, subject to the same history grant. A customer who has never booked anything stays outside this read. A customer directory would need its own access decision.

The [reader](../engine/src/pg/reader.rs) compiles the relation list into one query at startup. All three relations require the current target. `List` includes only rows without an owner. `Owned` includes only rows with an owner, and widens from personal history to the desk queue when the actor holds `ReadQueue`. The reader computes `mine` using the authenticated identity. Use `./kit plan drill` to see the exact SQL.

In v1, `store.ts` also prepared the offer, checked the request journal and ran the transaction. Here is the entire feature adapter in `examples/drill/src/store.rs`.

```rust
use crate::model::*;
use c1::pg::{Error, Grant, Relation, Store};
use uuid::Uuid;

impl Store for Desk {
    const READ: &'static [Relation<Atom>] = &[
        Relation::List("stock"),
        Relation::Owned("customers", Atom::ReadQueue),
        Relation::Owned("reservations", Atom::ReadQueue),
    ];
    async fn persist(grant: Grant<'_, '_, Change>) -> Result<Uuid, Error> {
        let (tx, scope, change) = grant.into_parts();
        let row = match change {
            Change::Reserve(unit) => {
                tx.query_one(
                    "INSERT INTO reservations(desk, inventory, customer)
                 VALUES ($1, $2, $3) RETURNING id",
                    &[&scope.target, &unit.inventory().0, &scope.actor],
                )
                .await?
            }
            Change::Cancel(id) => {
                tx.query_one(
                    "UPDATE reservations SET released_at=now(),cancelled=true
                     WHERE desk=$1 AND id=$2 AND customer=$3 AND active RETURNING id",
                    &[&scope.target, &id.0, &scope.actor],
                )
                .await?
            }
            Change::Release(id) => {
                tx.query_one(
                    "UPDATE reservations SET released_at = now()
                 WHERE desk = $1 AND id = $2 AND active RETURNING id",
                    &[&scope.target, &id.0],
                )
                .await?
            }
        };
        Ok(row.get(0))
    }
}
```

The reservation insert takes its customer from `scope.actor`. The button cannot nominate somebody else. Release includes the desk and reservation ID and only updates an active row. Cancellation also matches the customer ID in the update. All three writes return the reservation UUID.

The [framework transaction](../engine/src/pg.rs) locks the **desk** before reading the journal or deciding on a fresh request. Alice and Bob can create different reservations, so locking each new reservation would protect nothing. Locking the desk makes the second writer wait for the first. A saw at Downtown waits too. A saw at North can proceed independently. Every writer has to follow that locking convention.

## 3. Where did wire.ts go?

The TypeScript store prepared an offer for each row. The wire schema described it again.

```ts
reserve: target.nullable()
```

In Rust, Serde decodes the Postgres result into the same `Desk` type that the browser reads. The app sends a `Command` inside the kit's request envelope. An example of the command itself is `{"Reserve":"00000000-0000-4000-8000-000000000003"}`. The kit attaches the session, target and request identity.

A mismatched Rust relationship key fails compilation. Physical column names still require a database check. The server prepares the generated query at startup for a model with target counts. It also checks the source trigger against the declared scope. A missing field in an ordinary view can still fail during decoding.

## 4. Bind the interaction and draw the page in [view.rs](../examples/drill/src/view.rs)

In TypeScript, the interesting part of the client was this binding.

```ts
BoundAction.bind(
	row.reserve,
	"Reserve",
	"Reserve " + row.item,
	(target) => start({ ...target, requestId: crypto.randomUUID() }),
)
```

Here is the equivalent line inside the equipment row.

```rust
Row::new(&s.name, form_for(s.id)).detail(format!("{} available", s.available()))
```

The [Actions derive](../engine/derive/src/lib.rs) groups command constructors by their Rust key type. An inventory ID produces Reserve. A reservation ID produces Release and Cancel. The [design system](../engine/src/design.rs) binds these candidates with `form_for`. Adding another action for the same ID type makes it a candidate on every such form. Its policy and transition still need explicit match arms.

The [browser](../engine/src/browser.rs) and Oracle use the same `page()`. A denied action is hidden when the screen maps the refusal to hidden. A sold-out item still has a disabled Reserve button. Only the native host can admit a write.

Start `examples/drill/src/view.rs` with the words the customer and staff will see.

```rust
use super::model::*;
use c1::{BoundPage, Form, Page, Records, Row, Screen, Section, View, form_for};
impl Desk {
    fn history_title(&self) -> &'static str {
        match self.history() {
            History::Queue => "Desk queue",
            History::Personal => "Your reservations",
        }
    }
    fn customer_name(&self, r: &Reservation) -> &str {
        self.customers
            .get(r.customer_id)
            .map(|c| c.name.as_str())
            .unwrap_or("Unavailable customer")
    }
    fn name(&self, id: InventoryId) -> &str {
        self.inventory(id)
            .map(|s| s.name.as_str())
            .unwrap_or("Unavailable equipment")
    }
}

impl Reservation {
    fn row(&self, title: String) -> Row<Form<Command>> {
        let status = match self.state() {
            ReservationState::Reserved => "Reserved",
            ReservationState::Released => "Released",
            ReservationState::Cancelled => "Cancelled",
        };
        let row = Row::record(title, form_for(self.id)).detail(status);
        if self.pickup_reminded() {
            row.detail("Pickup reminder sent")
        } else {
            row
        }
    }
}

fn history_page(
    page: BoundPage<Command>,
    groups: Histories<'_>,
    caption: impl Fn(&Booking<'_>) -> String,
) -> BoundPage<Command> {
    let mut page = page.intro("Current reservations and history");
    if groups.is_empty() {
        return page.section(Section::new("Reservations", []).empty("No reservations yet."));
    }
    for (name, history) in groups {
        let summary = format!(
            "{} current · {} past",
            history.current.len(),
            history.past.len()
        );
        let rows = history.current.into_iter().chain(history.past).map(|b| {
            let title = format!("{} · {} #{}", caption(&b), b.location, b.reservation.number);
            b.reservation.row(title).at(b.source)
        });
        page = page.section(Section::new(name, rows).summary(summary));
    }
    page
}

fn inventory_page(data: &Records<Desk>, page: BoundPage<Command>) -> BoundPage<Command> {
    let mut page = page.intro("Availability and bookings by location");
    let mut locations: Vec<_> = data.iter().collect();
    locations.sort_by_key(|desk| &desk.model.title);
    for desk in locations {
        for mut section in desk.page().sections {
            section.title = format!("{} · {}", desk.model.title, section.title);
            page = page.section(section);
        }
    }
    page
}

impl Screen for Desk {
    fn page(&self) -> Page<Form<Command>> {
        let stock = self.stock.iter().map(|s| {
            Row::new(&s.name, form_for(s.id)).detail(format!("{} available", s.available()))
        });
        let bookings = self.reservations.iter().map(|r| {
            r.row(format!(
                "{} · {} #{}",
                self.name(r.inventory),
                self.customer_name(r),
                r.number
            ))
        });
        Page::new(&self.title)
            .intro(format!("{} · Pickup location", self.actor))
            .section(Section::new("Equipment", stock))
            .section(Section::new(self.history_title(), bookings).empty("No reservations yet."))
    }

    const COLLECTION: Option<c1::Collection<Self>> = Some(c1::Collection {
        requires: Atom::ReadQueue,
        validate: validate_queues,
        together: Some("All views"),
        views: &[
            View {
                title: "Customers",
                render: |data, page| history_page(page, customers(data), |b| b.stock.name.clone()),
            },
            View {
                title: "Inventory",
                render: inventory_page,
            },
            View {
                title: "Equipment history",
                render: |data, page| {
                    history_page(page, equipment_history(data), |b| b.customer.name.clone())
                },
            },
        ],
    });

    const SECTION: &'static str = "Tool desk";
    fn context(&self, _command: &Command) -> String {
        format!("{} · {}", self.actor, self.title)
    }
    fn label(&self, c: &Command) -> String {
        match *c {
            Command::Reserve(id) => format!("Reserve {}", self.name(id)),
            Command::Cancel(id) => self
                .reservation(id)
                .map(|r| format!("Cancel {} #{}", self.name(r.inventory), r.number))
                .unwrap_or("Cancel reservation".into()),
            Command::Release(id) => self
                .reservation(id)
                .map(|r| {
                    format!(
                        "Release {} · {} #{}",
                        self.name(r.inventory),
                        self.customer_name(r),
                        r.number
                    )
                })
                .unwrap_or("Release reservation".into()),
        }
    }
    fn hide(reason: &Refusal) -> bool {
        matches!(reason, Refusal::Forbidden | Refusal::NoLongerActive)
    }
    fn refusal(r: &Refusal) -> &'static str {
        match r {
            Refusal::Forbidden => "You no longer have permission.",
            Refusal::Unavailable => "Unavailable",
            Refusal::AlreadyReserved => "You already reserved this item.",
            Refusal::NoLongerActive => "This reservation is no longer active.",
        }
    }
}
```

Append the standard renderer. For a custom layout, the [task starter](../starter/src/lib.rs) uses `screen_with` and renders the bound form inside ordinary Leptos markup. The shared review form owns confirmation, cancellation and retry. These forms confirm already constructed commands. A field editor still needs its own input model.

```rust
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    c1::browser::screen::<Desk>()
}
```

The view still chooses the queue heading and the text for a released record. It never decides who may release it. If a product designer wants a table instead of cards, the same commands and labels can move into the table.

### Add a second way to release a drill

Alice has a drill at Downtown and another at North. Staff cover both queues and can release equipment only at Downtown. Which button should they see?

Start with `Screen::COLLECTION`. Its `requires` atom selects which desks contribute. One statement evaluates current grants and reads those desks. A personal read cannot serve as the whole queue. One customer may have an active reservation while another sees zero bookings and zero available drills.

The browser checks the snapshot before mounting a view. For example, a full queue must contain as many active bookings as the stock count reports. A mismatch clears the collection and closes any review. This check cannot detect a missing closed reservation or an omitted desk.

The `customers` selector groups by `CustomerId`. The `equipment_history` selector uses `EquipmentId` across locations. Both use `ReadsBookings`. A booking borrows the matching stock, customer and reservation. Its `Origin` lets the row send a command to its source and lets selectors compare locations without depending on names. The framework indexes `Rows<T>` by the typed `id` field and rejects duplicate keys. The view chooses the caption.

**Inventory** reuses each desk’s existing page sections. Choose **All views** to keep the three perspectives onscreen together. The [browser check](../checks/resident.mjs) counts requests while switching views. It then releases a booking from each perspective and verifies that the others agree. No local view owns a copy of the booking.

Confirm sends the original Release command to Downtown. The open stream carries the changed stock and reservation together. North’s booking stays visible without a Release button. Withdrawing queue access to North replaces the scope and closes an open North review.

The [customers check](../checks/drill.mjs) exercises this case, including a lost reply and a grant that expires while the page is open. Feed the overview model to `./kit oracle drill` to see each candidate’s source target, policy and offer. This exercise still reads full authorized desk models. A large directory with many desks would need a narrower projection.

What happened to the rest of `client.tsx`?

| Work in v1 | Who does it here? |
| --- | --- |
| Log in and list the desks this person can open | The [demo host](../engine/src/pg/host.rs) |
| Load the current projection and ignore an older reply | The [browser replica](../engine/src/browser/replica.rs) |
| Review, cancel and confirm the intended action | The [review control](../engine/src/browser.rs) |
| Retain an unresolved request across reload | The replica and [delivery state machine](../engine/src/delivery.rs) |
| Recover the original receipt with a current read | The [transaction](../engine/src/pg.rs) |
| Bind a record to its actions | The author supplies a typed key. The derive binds every constructor for that type. |

That last row is easy to miss. Passing the saw’s inventory ID beside the drill is still type-correct. We'll deliberately make that mistake below.

## 5. Mount and try it

Create [examples/drill/src/lib.rs](../examples/drill/src/lib.rs). Only the server compiles the database adapter.

```rust
pub mod model;
#[cfg(not(target_arch = "wasm32"))]
mod store;
mod view;
```

Create [examples/drill/src/main.rs](../examples/drill/src/main.rs).

```rust
fn main() {
    c1::pg::serve::<drill::model::Desk>()
}
```

Refresh the workspace lockfile, build both targets and initialize a new demo schema. The schema name keeps the tutorial's records separate from the original app. Initialize it once. Set a free port if another copy is running.

```sh
cargo metadata --format-version 1 > /dev/null
./kit build drill
export KIT_SCHEMA=desk_tutorial
./kit init drill
PORT=5204 ./kit run drill
```

Open [the desk](http://localhost:5204/) in three tabs. Log in as **Alice**, **Bob** and **Staff**, one per tab. Each demo password is the exact username. Choose **Downtown** in the Alice and Bob tabs. Leave Staff at the workspace picker. The session cookie is scoped to that person's path. Signing Alice out leaves Bob and Staff signed in.

1. Alice and Bob both choose **Reserve Drill**. The desk still has one available. Review holds nothing.
2. Alice confirms. The server streams Bob a stock update that disables confirmation. If Bob beats the refresh, the server refuses his write. Either way he gets no reservation.
3. From the workspace picker, Staff open **Customers**, choose Alice’s **Release Drill** and cancel the review. The drill stays reserved. Open it again and confirm. Alice’s current count drops to zero and her booking stays visible as **Released**. Bob can now take the drill.
4. Return to Alice's tab. The history says **Released**. Alice sees no entry for Bob.

What updated Bob’s tab? Both tabs use the same `/state` endpoint. Alice’s confirmation is a POST. Bob has an open GET for server-sent events. [Postgres triggers](../engine/watch.sql) signal a committed change at Downtown. The [host](../engine/src/pg/live.rs) reads Downtown again with Bob’s permissions. Bob gets the new count while Alice’s reservation stays private. No feature code publishes events.

## 6. Add the second change request

The first change request was a confirmation step for staff. We got that by using the same review control for Release. The next request adds work that must survive a restart.

> Send one pickup reminder per reservation. Skip reservations released before delivery.

Save this as [examples/drill/reminders.sql](../examples/drill/reminders.sql).

```sql
-- The active reservation is the durable work item. A local inbox stands in for delivery.
WITH due AS (
 SELECT r.id,r.customer FROM reservations r
 WHERE active AND NOT EXISTS (SELECT 1 FROM inbox i WHERE i.reservation=r.id)
 ORDER BY number FOR UPDATE OF r SKIP LOCKED
)
INSERT INTO inbox(reservation,recipient) SELECT id,customer FROM due
 ON CONFLICT (reservation) DO NOTHING;
```

In another terminal in `my-desk`, run `KIT_SCHEMA=desk_tutorial ./kit reminders drill` twice. Bob gets one inbox row. Alice gets none. The active reservation is the pending work, and the inbox's primary key prevents duplicate delivery. A locked reservation waits for another pass. This example uses a local inbox. It sends no external message.

## 7. Ask the inspector, then break the app

The earlier TypeScript experiment reported the following results. That implementation lives outside this kit.

```text
PROVED_FINITE 7 reachable pairs · An interrupted confirmation can only retry. A verified answer ends submission.
client.tsx:161 binding ← row.reserve
store.ts:70 offer ← model.ts#reserve ← model.ts#availableEquipment, model.ts#reservationFor
store.ts:125 insert ← model.ts#reserve ← model.ts#availableEquipment, model.ts#reservationFor
```

Those are two separate results. The verifier checked a rule about interrupted confirmation across seven reachable pairs of delivery and connection states. The source trace showed that the offer and the insert both called `reserve`. Neither result establishes that two database writers will serialize.

The Rust starter still lacks the full ownership trace. Our inspector answers a narrower question. What does the mounted decision say about Bob's current view of the desk?

```sh
echo '[{"title":"Downtown","actor":"Bob","access":{"reserve":true,"read_queue":false,"release":false},"customers":[],"stock":[{"id":"00000000-0000-4000-8000-000000000003","equipment_id":"00000000-0000-4000-8000-000000000004","name":"Drill","units":1,"active":1}],"reservations":[]},{"Reserve":"00000000-0000-4000-8000-000000000003"}]' | ./kit observe drill
```

```json
{"label":"Reserve Drill","refusal":"Unavailable"}
```

Change `"active":1` to `"active":0` and the refusal becomes `null`. Run the same input through `./kit oracle drill` to see which edits changed the actual offer. Changing `/access/reserve` changes both refusal and visibility. In the one-unit example, editing the name changes the label. Changing the active count changes whether the offer is refused. Replacing the inventory ID affects both. The browser reuses this offer during review and shows Pending immediately on confirmation. Only a committed response supplies a receipt.

To inspect a whole screen, pipe just the model object into `./kit oracle drill`. Each candidate includes its row, command, policy and presentation. For a sold-out drill Bob sees a disabled Reserve control. On Alice’s active booking the owner sees Cancel and staff see Release. The [browser check](../checks/lab.mjs) compares the accessible buttons with the snapshot. A separate scenario asserts the intended rights and saved rows.

The `temporaryCoverage` schedule gives Bob two expiring permissions at Downtown. The actor, screen and policy definitions stay unchanged. While Bob waits on a locked desk, the grant ends. A fresh command refuses, the original receipt becomes inaccessible and the next refresh closes the review. The server resolves current permissions after acquiring the desk lock.

Compare `oneActiveReservation` and `duplicateInFlight`. Both send two requests from Alice for a saw. Two different request IDs run the decision twice. The second sees Alice’s new reservation and refuses. Reusing the same request ID returns the original receipt. Both schedules leave one free saw and one receipt.

With one active saw reservation in Alice’s snapshot, Oracle observes that changing `mine`, `active` or `inventory` on that reservation changes the Reserve offer. The browser and transaction use the same rule. Adding it took a model edit and one line of refusal copy in the view.

Which tables feed that count? Run `KIT_SCHEMA=desk_tutorial ./kit oracle drill --db`. Look for `inventory` under `read_stock` and the separate `reservations` root used by `counts`. Both should report `wake: "desk"`. Follow the foreign key from `reservations(desk, inventory)` to `inventory(desk, id)`. Its first column carries the workspace identity. A reservation at Downtown should leave North asleep.

The catalog cannot tell us whether the count includes the correct rows. Stop the server and run the two checks you copied into **my-desk**. They build your application and create separate Postgres fixtures. Your interactive reservations stay intact.

```sh
(cd examples/mcp && bun install --frozen-lockfile)
./kit test drill
./kit change drill
```

In [the browser checks](../checks/drill.mjs), `droppedReply` drops the answer after a successful commit. The browser keeps the original request in the same tab through a reload. A retry returns the same receipt. `staleReleaseAndHistory` releases Alice's reservation, allocates the drill to Bob and replays Alice's original request. The receipt still identifies Alice's reservation. The fresh read says it was released. Bob keeps the drill.

Now suppose the desk needs one unit left on the shelf. The [change exercise](../checks/drill-change.mjs) applies this one-line edit in a disposable copy.

```diff
- if self.available() == 0 {
+ if self.available() <= 1 {
```

Customers still see one physical drill. They cannot reserve it. They can take one of the two saws. The exercise also removes the Release policy to check compiler coverage. It removes the guard and substitutes the wrong item in a button, in separate builds. These are the result lines to look for.

```text
DETECTED missing Release policy at compile time
DETECTED disabled inventory trigger in catalog
PASS holdOneBack
DETECTED missing guard in native decision
DETECTED wrong row binding in browser
```

The decision about the saw is perfectly correct. The browser check catches the mistake because it expects a button named **Reserve Drill** on the page.

## What did we actually subtract?

A new way to group existing bookings needs a selector, a display label and a choice of what belongs on each row. The framework keeps the existing subscription and sends each command to its source. The same permission and review logic applies wherever the control appears.

The author still defines when a collection is trustworthy. A stock count cannot establish that a closed booking was returned. Use [an independent witness](CHECKS.md#check-coverage) for claims about history. A write keeps the subscription open. A Downtown write rechecks grants across the collection and can reuse unchanged North records. The host still reads all of Downtown before it identifies changed rows. See [the experiment and its limits](RESIDENT.md).

[Full benchmark schedules and limits](CHECKS.md) · [Start a clean project](START.md)

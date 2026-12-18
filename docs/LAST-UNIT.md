# Building the reservation app, v2

The best part of our first reservation app was four lines of TypeScript.

```ts
export function reserve(stock: Stock, customer: Customer) {
	const item = availableEquipment(stock);
	return item ? reservationFor(item, customer) : null;
}
```

You can read that aloud. Find an available item. If you find one, make a reservation for this customer.

The surprising file was `client.tsx`. It took 209 lines to choose a desk, wire up review and confirmation, check replies, and recover interrupted requests. We already had a separate 44-line page. How much of that work would the next app have to repeat?

Let's build the same pickup desk in Rust. Alice and Bob can both see the last Downtown drill. Either can review it. Only one gets it. Staff can release that exact reservation. We'll also lose Alice's confirmation, give the drill to Bob, and see what Alice gets when she retries.

The shortest route through the code is [the decision](../drill/src/model.rs), [the database adapter](../drill/src/store.rs), then [the page](../drill/src/view.rs). If you've built the TypeScript version, skip ahead to [the evidence](#7-ask-the-inspector-then-break-the-app) or [the line counts](#what-did-we-actually-subtract).

## Start with the kit

Follow the [toolchain and database setup](START.md#run-locally) in the framework checkout. Keep the demo database running. These commands create a sibling project, copy the independent benchmark checks, and borrow the starter’s package settings. All the application code you need to write appears below.

```sh
export PATH="$PWD/.lab/wasm/bin:$PATH"
./kit new ../my-desk
cp checks/drill.mjs checks/drill-change.mjs ../my-desk/checks/
cd ../my-desk
env -u NODE_OPTIONS bun install --frozen-lockfile
mkdir -p drill/src
sed 's/name="starter"/name="drill"/' starter/Cargo.toml > drill/Cargo.toml
sed 's/^members = .*/members = ["engine","starter","drill"]/' Cargo.toml > Cargo.next
mv Cargo.next Cargo.toml
```

You can also read along in the [finished package](../drill). The links point to that copy. File paths in the instructions are relative to your new project.

## 1. Define the business in [model.rs](../drill/src/model.rs)

Start with the question Bob asks after Alice gets the drill. How many units are left?

```rust
impl Stock {
    pub fn available(&self) -> u32 {
        self.units.saturating_sub(self.active)
    }
}
```

There is one unit and one active reservation. Bob sees zero available even though **his own reservation list is empty**. That gives us two different facts to carry through the app. Stock needs a count for the whole desk. History needs only the reservations this person can read.

Create `drill/src/model.rs` with the following definitions. The folded block includes the calculation above. Append the decision immediately below it.

<details>
<summary>First half of model.rs · the complete data types and lookups</summary>

```rust
use c1::{Permissions, Policy, Resource};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InventoryId(pub Uuid);
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ReservationId(pub Uuid);
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Atom {
    Reserve,
    Release,
    ReadQueue,
    Cancel,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Stock {
    pub id: InventoryId,
    pub name: String,
    pub units: u32,
    pub active: u32,
}
impl Stock {
    pub fn available(&self) -> u32 {
        self.units.saturating_sub(self.active)
    }
    fn available_unit(&self) -> Result<AvailableUnit, Refusal> {
        if self.available() == 0 {
            return Err(Refusal::Unavailable);
        }
        Ok(AvailableUnit(self.id))
    }
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Reservation {
    pub id: ReservationId,
    pub number: i64,
    pub inventory: InventoryId,
    pub customer: String,
    mine: bool,
    pub cancelled: bool,
    pub active: bool,
    pub reminded: bool,
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Desk {
    pub title: String,
    pub actor: String,
    access: Permissions<Atom>,
    pub stock: Vec<Stock>,
    pub reservations: Vec<Reservation>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
pub enum Command {
    Reserve(InventoryId),
    Release(ReservationId),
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
    pub desk: &'a c1::Workspace<Desk>,
    pub reservation: &'a Reservation,
}

#[derive(Default)]
pub struct CustomerHistory<'a> {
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
    pub fn pickup_reminded(&self) -> bool {
        self.active && self.reminded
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

    // Account names are unique. Reservation numbers are global, even across desks.
    pub fn customers(
        desks: &[c1::Workspace<Self>],
    ) -> std::collections::BTreeMap<&str, CustomerHistory<'_>> {
        let mut customers = std::collections::BTreeMap::new();
        for desk in desks {
            for r in &desk.model.reservations {
                let history = customers
                    .entry(r.customer.as_str())
                    .or_insert_with(CustomerHistory::default);
                let booking = Booking {
                    desk,
                    reservation: r,
                };
                match r.state() {
                    ReservationState::Reserved => history.current.push(booking),
                    ReservationState::Released | ReservationState::Cancelled => {
                        history.past.push(booking)
                    }
                }
            }
        }
        for history in customers.values_mut() {
            for list in [&mut history.current, &mut history.past] {
                list.sort_by_key(|b| std::cmp::Reverse(b.reservation.number));
            }
        }
        customers
    }

    pub fn inventory(&self, id: InventoryId) -> Option<&Stock> {
        self.stock.iter().find(|s| s.id == id)
    }
    pub fn reservation(&self, id: ReservationId) -> Option<&Reservation> {
        self.reservations.iter().find(|r| r.id == id)
    }
    fn already_reserved(&self, id: InventoryId) -> bool {
        self.reservations
            .iter()
            .any(|r| r.mine && r.active && r.inventory == id)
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
```

Read `policy` and `transition` separately. The [framework](../engine/src/policy.rs) checks the policy before it runs a transition. Exhaustive matches require a decision for each new command. Avoid wildcard arms here. Cancel requires both the desk’s cancel grant and ownership of that exact booking. The database computes `mine` from the signed-in actor's ID.

Now consider the two Downtown saws. A customer can hold one active reservation for each kind of equipment at each desk. After Alice takes a saw, both customers see **1 available**. Alice sees **You already reserved this item.** Bob can take the other saw, even if a queue grant lets Bob see Alice’s reservation. The `already_reserved` calculation checks ownership, active state and the desk’s inventory ID. When stock runs out, everyone with reserve permission sees **Unavailable**.

Try following the paths with the wrong grant. Alice can know a reservation ID and still be refused a release. Staff can see a free drill and still be refused a reservation.

The TypeScript version used a branded value to carry the result of `availableEquipment`. In Rust the private constructor of `AvailableUnit` gives us the same constraint. The store receives a grant containing the transaction, actor and target scope, and admitted change. A raw inventory ID cannot stand in for an available unit. The server runs the decision again because a value observed in the browser can expire.

## 2. Connect Postgres in [schema.sql](../drill/schema.sql) and [store.rs](../drill/src/store.rs)

Start at login. The [host](../engine/src/pg/account.rs) checks the password and creates a session. That answers who is asking. To answer where they may work, the kit lists only targets with an `access` row for that person. Each row carries the rights for that desk. Alice can reserve at one desk and have no access at another.

The desk defines four permission atoms. `read_queue` widens history to everyone at the desk. Reserve requires `reserve`. Release requires `read_queue` and `release`. Cancel requires `cancel` on the owner's own booking. Missing atoms confer no authority. Giving Bob queue visibility lets Bob see Alice's booking while leaving release unavailable. The [transaction](../engine/src/pg.rs) reads the current grant again under lock before it checks a command or returns a receipt.

Now give the desk real stock. The starter already has actors, sessions, targets, access grants and a receipt journal. A target in this app is a pickup desk. The fixture adds two desks and three people. A separate inbox will let us test reminders later.

<details>
<summary>Create drill/schema.sql · tables and starting data</summary>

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
        i.id,e.name,i.units,
        (SELECT count(*) FROM reservations r
         WHERE r.inventory=i.id AND r.released_at IS NULL) AS active
 FROM inventory i JOIN equipment e ON e.id=i.equipment;

CREATE VIEW read_reservations AS
 SELECT r.desk AS target_id, r.customer AS owner_id, -r.number AS sort_key,
        r.id,r.number,r.inventory,holder.name AS customer,r.cancelled,
        r.released_at IS NULL AS active,i.reservation IS NOT NULL AS reminded
 FROM reservations r JOIN actors holder ON holder.id=r.customer
 LEFT JOIN inbox i ON i.reservation=r.id;
```

</details>

Look at the two views. Stock counts every active booking for an inventory row. It exposes an aggregate and has a null owner. History reports each reservation with its owner. Keep private columns out of the projection. Review calculations separately because a computed value can reveal private facts.

The [reader](../engine/src/pg/reader.rs) compiles the relation list into one query at startup. Both relations always require the current target. `List` includes only rows without an owner. `Owned` includes only rows with an owner, and widens from personal history to the desk queue when the actor holds `ReadQueue`. The reader computes `mine` using the authenticated identity. Use `./kit plan drill` to see the exact SQL.

In v1, `store.ts` also prepared the offer, checked the request journal and ran the transaction. Here is the entire feature adapter in `drill/src/store.rs`.

```rust
use crate::model::*;
use c1::pg::{Error, Grant, Relation, Store};
use uuid::Uuid;

impl Store for Desk {
    const READ: &'static [Relation<Atom>] = &[
        Relation::List("stock"),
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
                     WHERE desk=$1 AND id=$2 AND customer=$3 AND released_at IS NULL RETURNING id",
                    &[&scope.target, &id.0, &scope.actor],
                )
                .await?
            }
            Change::Release(id) => {
                tx.query_one(
                    "UPDATE reservations SET released_at = now()
                 WHERE desk = $1 AND id = $2 AND released_at IS NULL RETURNING id",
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

That removes the separate wire file. One duplication remains. Change the projected column `active` to `reserved` and Rust can still compile. Deserializing the query result will fail. The database check earns its place here.

## 4. Bind the interaction and draw the page in [view.rs](../drill/src/view.rs)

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

Start `drill/src/view.rs` with the words the customer and staff will see.

```rust
use super::model::*;
use c1::{Form, Page, Row, Screen, Section, form_for};
impl Desk {
    fn history_title(&self) -> &'static str {
        match self.history() {
            History::Queue => "Desk queue",
            History::Personal => "Your reservations",
        }
    }
    fn name(&self, id: InventoryId) -> &str {
        self.inventory(id)
            .map(|s| s.name.as_str())
            .unwrap_or("Unavailable equipment")
    }

    fn booking(&self, r: &Reservation, title: String) -> Row<Form<Command>> {
        let status = match r.state() {
            ReservationState::Reserved => "Reserved",
            ReservationState::Released => "Released",
            ReservationState::Cancelled => "Cancelled",
        };
        let row = Row::record(title, form_for(r.id)).detail(status);
        if r.pickup_reminded() {
            row.detail("Pickup reminder sent")
        } else {
            row
        }
    }
}

const CUSTOMERS: &str = "Customers";

fn customers_page(desks: &[c1::Workspace<Desk>]) -> c1::OverviewPage<Command> {
    let customers = Desk::customers(desks);
    let mut page = Page::new(CUSTOMERS).intro("Current reservations and history");
    if customers.is_empty() {
        return page.section(Section::new("Reservations", []).empty("No customers yet."));
    }
    for (name, history) in customers {
        let summary = format!(
            "{} current · {} past",
            history.current.len(),
            history.past.len()
        );
        let rows = history.current.into_iter().chain(history.past).map(|b| {
            let desk = &b.desk.model;
            let r = b.reservation;
            let title = format!("{} · {} #{}", desk.name(r.inventory), desk.title, r.number);
            desk.booking(r, title).at(b.desk)
        });
        page = page.section(Section::new(name, rows).summary(summary));
    }
    page
}

impl Screen for Desk {
    fn page(&self) -> Page<Form<Command>> {
        let stock = self.stock.iter().map(|s| {
            Row::new(&s.name, form_for(s.id)).detail(format!("{} available", s.available()))
        });
        let bookings = self.reservations.iter().map(|r| {
            self.booking(
                r,
                format!("{} · {} #{}", self.name(r.inventory), r.customer, r.number),
            )
        });
        Page::new(&self.title)
            .intro(format!("{} · Pickup location", self.actor))
            .section(Section::new("Equipment", stock))
            .section(Section::new(self.history_title(), bookings).empty("No reservations yet."))
    }

    const OVERVIEW: Option<c1::Overview<Self>> = Some(c1::Overview {
        title: CUSTOMERS,
        requires: Atom::ReadQueue,
        page: customers_page,
    });

    const SECTION: &'static str = "Tool desk";
    fn context(&self) -> String {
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
                        r.customer,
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

Start with `Screen::OVERVIEW`. Its `requires` atom selects the workspaces that may contribute to **Customers**. One SQL statement evaluates current grants and projects each eligible desk. The browser receives one live snapshot containing those workspaces, each with its own permissions. Someone who has never booked has no entry.

`Desk::customers` groups the reservations by unique account name. It keeps the source workspace alongside every record and orders current and past items separately by the global booking number. The view calls the same `booking` helper as the queue. The one extra step is `.at(b.desk)`. It binds the form to the workspace that supplied the row.

Now the Downtown button can open the usual review, even from the global page. Confirm sends the original Release command to Downtown. A reply from that desk alone cannot refresh the whole overview, so the browser resumes the combined subscription. North’s booking stays visible without a Release button. Withdrawing queue access to North removes its records and closes an open North review.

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

Create [drill/src/lib.rs](../drill/src/lib.rs). Only the server compiles the database adapter.

```rust
pub mod model;
#[cfg(not(target_arch = "wasm32"))]
mod store;
mod view;
```

Create [drill/src/main.rs](../drill/src/main.rs).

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
2. Alice confirms. The server streams Bob a fresh snapshot that disables confirmation. If Bob beats the refresh, the server refuses his write. Either way he gets no reservation.
3. From the workspace picker, Staff open **Customers**, choose Alice’s **Release Drill** and cancel the review. The drill stays reserved. Open it again and confirm. Alice’s current count drops to zero and her booking stays visible as **Released**. Bob can now take the drill.
4. Return to Alice's tab. The history says **Released**. Alice sees no entry for Bob.

What updated Bob’s tab? Both tabs use the same `/state` endpoint. Alice’s confirmation is a POST. Bob has an open GET for server-sent events. [Postgres triggers](../engine/watch.sql) signal a committed change at Downtown. The [host](../engine/src/pg/live.rs) reads Downtown again with Bob’s permissions. Bob gets the new count while Alice’s reservation stays private. No feature code publishes events.

## 6. Add the second change request

The first change request was a confirmation step for staff. We got that by using the same review control for Release. The next request adds work that must survive a restart.

> Send one pickup reminder per reservation. Skip reservations released before delivery.

Save this as [drill/reminders.sql](../drill/reminders.sql).

```sql
-- The active reservation is the durable work item. A local inbox stands in for delivery.
WITH due AS (
 SELECT r.id,r.customer FROM reservations r
 WHERE released_at IS NULL AND NOT EXISTS (SELECT 1 FROM inbox i WHERE i.reservation=r.id)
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
echo '[{"title":"Downtown","actor":"Bob","access":{"reserve":true,"read_queue":false,"release":false},"stock":[{"id":"00000000-0000-4000-8000-000000000003","name":"Drill","units":1,"active":1}],"reservations":[]},{"Reserve":"00000000-0000-4000-8000-000000000003"}]' | ./kit observe drill
```

```json
{"label":"Reserve Drill","refusal":"Unavailable"}
```

Change `"active":1` to `"active":0` and the refusal becomes `null`. Run the same input through `./kit oracle drill` to see which edits changed the actual offer. Changing `/access/reserve` changes both refusal and visibility. In the one-unit example, editing the name changes the label. Changing the active count changes whether the offer is refused. Replacing the inventory ID affects both. The browser reuses this offer during review and shows Pending immediately on confirmation. Only a committed response supplies a receipt.

To inspect a whole screen, pipe just the model object into `./kit oracle drill`. Each candidate includes its row, command, policy and presentation. For a sold-out drill Bob sees a disabled Reserve control. On Alice’s active booking the owner sees Cancel and staff see Release. The [browser check](../checks/lab.mjs) compares the accessible buttons with the snapshot. A separate scenario asserts the intended rights and saved rows.

The `temporaryCoverage` schedule gives Bob two expiring permissions at Downtown. The actor, screen and policy definitions stay unchanged. While Bob waits on a locked desk, the grant ends. A fresh command refuses, the original receipt becomes inaccessible and the next refresh closes the review. The server resolves current permissions after acquiring the desk lock.

Compare `oneActiveReservation` and `duplicateInFlight`. Both send two requests from Alice for a saw. Two different request IDs run the decision twice. The second sees Alice’s new reservation and refuses. Reusing the same request ID returns the original receipt. Both schedules leave one free saw and one receipt.

With one active saw reservation in Alice’s snapshot, Oracle observes that changing `mine`, `active` or `inventory` on that reservation changes the Reserve offer. The browser and transaction use the same rule. Adding it took a model edit and one line of refusal copy in the view.

Which tables feed that count? Run `KIT_SCHEMA=desk_tutorial ./kit oracle drill --db`. Under `read_stock`, both `inventory` and `reservations` should report `wake: "desk"`. Follow the foreign key from `reservations(desk, inventory)` to `inventory(desk, id)`. Its first column carries the workspace identity. A reservation at Downtown should leave North asleep.

The catalog cannot tell us whether the count includes the correct rows. Stop the server and run the two checks you copied into **my-desk**. They build your application and create separate Postgres fixtures. Your interactive reservations stay intact.

```sh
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

These are source lines from the two implementations, including blank lines. The v1 column uses the original five-file accounting. Rust also covers owner cancellation, the Customers page, staff release and reminder status. The numbers describe what the author can see in each implementation. They are a poor measure of how long either took to write.

| Feature responsibility | TypeScript v1 | Rust |
| --- | ---: | ---: |
| Model and domain types | 30 | 213 |
| Store and read query | 143 | 55 |
| Separate wire schema | 30 | 0 |
| Client and page together | 253 | 120 |
| **Comparable subtotal** | **456** | **388** |

The Rust package also has seven lines of mounting, 36 lines of tables and fixtures (the 15 lines of views count toward reads), eight of reminder SQL and 17 of package configuration. That brings it to **456 lines** before tests and shared framework code. The TypeScript comparison excluded its server, fixture, reusable controls, delivery code and checks.

I would keep the Rust store boundary and the single review binding. The model also carries forward the named business steps from TypeScript. The remaining handoff to review is the SQL. A typed offer can still come from a query that returns too many rows.

[Full benchmark schedules and limits](CHECKS.md) · [Start a clean project](START.md)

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

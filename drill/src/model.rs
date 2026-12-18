use c1::{Permissions, Policy, Records, Resource};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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
    pub source: c1::Origin<'a, Desk>,
    pub equipment: &'a str,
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
    pub fn pickup_reminded(&self) -> bool {
        self.active && self.reminded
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
                    equipment: &desk
                        .model
                        .inventory(reservation.inventory)
                        .expect("checked inventory reference")
                        .name,
                    reservation,
                })
        })
    }
}

// Both equipment names and account names are unique in this schema.
// The key is a grouping label. Commands always bind the reservation ID.
pub fn customers(data: &impl ReadsBookings) -> BTreeMap<&str, BookingHistory<'_>> {
    grouped(data, |b| &b.reservation.customer)
}

pub fn equipment_history(data: &impl ReadsBookings) -> BTreeMap<&str, BookingHistory<'_>> {
    grouped(data, |b| b.equipment)
}

fn grouped<'a>(
    data: &'a impl ReadsBookings,
    key: impl Fn(&Booking<'a>) -> &'a str,
) -> BTreeMap<&'a str, BookingHistory<'a>> {
    let mut groups = BTreeMap::new();
    for b in data.bookings() {
        let history = groups
            .entry(key(&b))
            .or_insert_with(BookingHistory::default);
        match b.reservation.state() {
            ReservationState::Reserved => history.current.push(b),
            ReservationState::Released | ReservationState::Cancelled => history.past.push(b),
        }
    }
    for history in groups.values_mut() {
        for list in [&mut history.current, &mut history.past] {
            list.sort_by_key(|b| std::cmp::Reverse(b.reservation.number));
        }
    }
    groups
}

pub fn validate_queues(data: &Records<Desk>) -> Result<(), &'static str> {
    let mut ids = BTreeSet::new();
    let mut items = BTreeSet::new();
    let mut actor = None;
    for desk in data.iter() {
        if actor
            .replace(&desk.model.actor)
            .is_some_and(|a| a != &desk.model.actor)
        {
            return Err("Mixed actors");
        }
        let mut counts = BTreeMap::new();
        for item in &desk.model.stock {
            if !items.insert(item.id) {
                return Err("Duplicate inventory");
            }
            counts.insert(item.id, 0u32);
        }
        for r in &desk.model.reservations {
            if !ids.insert(r.id) || (r.active && r.cancelled) {
                return Err("Invalid reservation");
            }
            let count = counts.get_mut(&r.inventory).ok_or("Incomplete inventory")?;
            *count += u32::from(r.active);
        }
        for item in &desk.model.stock {
            if item.active != counts[&item.id] || item.active > item.units {
                return Err("Incomplete queue");
            }
        }
    }
    Ok(())
}
